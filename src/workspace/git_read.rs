//! Narrow Git reader. Repository bytes enter only through the authorized directory FD.
use super::review::{self as r, Binding, Handles, Root};
use super::{fs, name, Identity, MAX_FILE_BYTES};
use crate::storage::{readonly_connection, ApiError, ApiResult};
use crate::{new_uuid, sha256_hex};
use gix_hash::{Kind as Hash, ObjectId as Oid};
use gix_object::Kind;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use unicode_normalization::UnicodeNormalization;

const HASH: Hash = Hash::Sha1;
// One inspection at a time. Disjoint sub-budgets leave room for gix's temporary buffers,
// two selected blobs, rule matching, and the bounded result maps within 16 MiB.
static SCAN: Mutex<()> = Mutex::new(());
const PACK_INPUT: usize = 4 * 1024 * 1024;
const PACK_ALLOC: usize = 2 * 1024 * 1024;
const INDEX_INPUT: usize = 1024 * 1024;
const ENTRIES: usize = 2000;
const RULE_BYTES: usize = 128 * 1024;
const MEMORY_BYTES: usize = 16 * 1024 * 1024;
// Peak byte inputs and decoder buffers are reserved before retained maps are charged.
const SCRATCH_BYTES: usize = PACK_INPUT + 2 * PACK_ALLOC + 2 * 1024 * 1024;

fn unsupported() -> ApiError {
    ApiError::new("UNSUPPORTED", "仓库格式或转换规则无法安全解释")
}
fn outside() -> ApiError {
    ApiError::new("OUTSIDE_BINDING", "Git 元数据不在授权根内")
}
fn oid(bytes: &[u8]) -> ApiResult<Oid> {
    Oid::from_hex(bytes).map_err(|_| r::failed())
}
fn hash(bytes: &[u8]) -> ApiResult<Oid> {
    let mut h = gix_hash::hasher(HASH);
    h.update(bytes);
    h.try_finalize().map_err(|_| r::failed())
}
fn exists(dir: &File, leaf: &CStr) -> ApiResult<bool> {
    match fs::stat_at(dir, leaf) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(r::failed()),
    }
}
fn raw(dir: &File, leaf: &CStr, id: Identity, cap: usize) -> ApiResult<Option<Vec<u8>>> {
    r::read_checked(dir, leaf, id, cap).map(|v| v.map(|s| s.bytes))
}

struct Pack {
    leaf: std::ffi::CString,
    index: gix_pack::index::File<Vec<u8>>,
    pack: gix_pack::data::File<Vec<u8>>,
    end: u64,
}
impl Pack {
    fn decode(&self, pos: u32, kind: Kind) -> ApiResult<Vec<u8>> {
        use gix_pack::data::{decode::entry::ResolvedBase, entry::Header};
        let (index, pack, end) = (&self.index, &self.pack, self.end);
        let entry_at = |offset| {
            if !(12..end).contains(&offset) {
                return Err(r::failed());
            }
            pack.entry(offset).map_err(|_| r::failed())
        };
        let first = entry_at(index.pack_offset_at_index(pos))?;
        let mut cur = first.clone();
        let mut seen = BTreeSet::new();
        let mut delta_bytes = 0u64;
        loop {
            if !seen.insert(cur.data_offset) {
                return Err(r::failed());
            }
            delta_bytes = delta_bytes
                .checked_add(cur.decompressed_size)
                .ok_or_else(r::limited)?;
            if seen.len() > 33 || delta_bytes > PACK_ALLOC as u64 {
                return Err(r::limited());
            }
            cur = match cur.header {
                Header::OfsDelta { base_distance } => entry_at(
                    cur.checked_base_pack_offset(base_distance)
                        .ok_or_else(r::failed)?,
                )?,
                Header::RefDelta { base_id } => entry_at(
                    index.pack_offset_at_index(index.lookup(base_id).ok_or_else(r::failed)?),
                )?,
                _ => break,
            };
        }
        let mut out = Vec::new();
        let resolved = pack
            .decode_entry(
                first,
                &mut out,
                &mut gix_zlib::Inflate::default(),
                &|id, _| {
                    index
                        .lookup(id)
                        .map(|p| {
                            pack.entry(index.pack_offset_at_index(p))
                                .map(ResolvedBase::InPack)
                        })
                        .transpose()
                },
                &mut gix_pack::cache::Never,
            )
            .map_err(|_| r::failed())?;
        if resolved.kind != kind {
            return Err(r::failed());
        }
        Ok(out)
    }
}

struct Repo {
    git: File,
    objects: File,
    volume: Identity,
    proof: Sha256,
    read_bytes: usize,
    rule_bytes: usize,
    held: usize,
    normalize: bool,
    check_mode: bool,
    pack: Option<Pack>,
}
impl Repo {
    fn open(root: &Root) -> ApiResult<Self> {
        if !exists(&root.dir, c".git")? {
            return Err(ApiError::new(
                "NO_REPOSITORY",
                "授权根内未发现仓库，未搜索上级",
            ));
        }
        // A gitfile or symlink is not a directory grant. Do not read or follow it.
        let stat = fs::stat_at(&root.dir, c".git").map_err(|_| r::failed())?;
        if stat.st_mode & libc::S_IFMT != libc::S_IFDIR {
            return Err(outside());
        }
        let git = r::checked_dir(&root.dir, c".git", root.id)?;
        if exists(&git, c"commondir")? || exists(&git, c"gitdir")? {
            return Err(outside());
        }
        let objects = r::checked_dir(&git, c"objects", root.id)?;
        if exists(&objects, c"info")? {
            let info = r::checked_dir(&objects, c"info", root.id)?;
            if exists(&info, c"alternates")? || exists(&info, c"http-alternates")? {
                return Err(outside());
            }
        }
        let mut repo = Self {
            git,
            objects,
            volume: root.id,
            proof: Sha256::new(),
            read_bytes: 0,
            rule_bytes: 0,
            held: SCRATCH_BYTES,
            normalize: false,
            check_mode: true,
            pack: None,
        };
        let git = repo.git.try_clone().map_err(|_| r::failed())?;
        if let Some(bytes) = repo.read(&git, c"config", 64 * 1024)? {
            if repo.config(&bytes)? {
                if let Some(local) = repo.read(&git, c"config.worktree", 64 * 1024)? {
                    repo.config(&local)?;
                }
            }
        }
        Ok(repo)
    }
    fn charge(&mut self, bytes: usize) -> ApiResult<()> {
        self.held = self
            .held
            .checked_add(bytes)
            .filter(|n| *n <= MEMORY_BYTES)
            .ok_or_else(r::limited)?;
        Ok(())
    }
    fn record(&mut self, key: &[u8], bytes: &[u8]) {
        r::hash_parts(&mut self.proof, &[key, sha256_hex(bytes).as_bytes()]);
    }
    fn read(&mut self, dir: &File, leaf: &CStr, cap: usize) -> ApiResult<Option<Vec<u8>>> {
        let bytes = raw(dir, leaf, self.volume, cap)?;
        if let Some(bytes) = &bytes {
            self.read_bytes += bytes.len();
            if self.read_bytes > 64 * 1024 * 1024 {
                return Err(r::limited());
            }
            self.record(leaf.to_bytes(), bytes);
        } else {
            r::hash_parts(&mut self.proof, &[leaf.to_bytes(), b"missing"]);
        }
        Ok(bytes)
    }
    fn config(&mut self, raw: &[u8]) -> ApiResult<bool> {
        let mut worktree_config = false;
        let s = std::str::from_utf8(raw).map_err(|_| unsupported())?;
        let mut section = "";
        for line in s
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with(['#', ';']))
        {
            if line.contains(['\\', '\0']) {
                return Err(unsupported());
            }
            if let Some(head) = line.strip_prefix('[') {
                // The name ends at whitespace, a quote or a legacy `.subsection`.
                let head = head.strip_suffix(']').ok_or_else(unsupported)?.trim_start();
                let end = head
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
                    .unwrap_or(head.len());
                section = &head[..end];
                if section.is_empty() {
                    return Err(unsupported());
                }
                if section.eq_ignore_ascii_case("include")
                    || section.eq_ignore_ascii_case("includeIf")
                {
                    return Err(unsupported());
                }
                continue;
            }
            let (key, v) = line.split_once('=').unwrap_or((line, "true"));
            let key = key.trim().to_ascii_lowercase();
            let v = v.trim().trim_matches('"').to_ascii_lowercase();
            if section.eq_ignore_ascii_case("extensions") {
                match (key.as_str(), v.as_str()) {
                    ("objectformat", "sha1") | ("refstorage", "files") => (),
                    ("worktreeconfig", "true" | "yes" | "on" | "1") => worktree_config = true,
                    ("worktreeconfig", "false" | "no" | "off" | "0") => worktree_config = false,
                    _ => return Err(unsupported()),
                }
            }
            if section.eq_ignore_ascii_case("core") {
                match key.as_str() {
                    "worktree" => return Err(outside()),
                    "bare" | "sparsecheckout" | "splitindex"
                        if !matches!(v.as_str(), "false" | "no" | "off" | "0") =>
                    {
                        return Err(unsupported())
                    }
                    "repositoryformatversion" if !matches!(v.as_str(), "0" | "1") => {
                        return Err(unsupported())
                    }
                    "autocrlf" | "eol" | "attributesfile" | "excludesfile"
                        if !matches!(v.as_str(), "false" | "no" | "off" | "0") =>
                    {
                        self.normalize = true
                    }
                    "filemode" => {
                        self.check_mode = !matches!(v.as_str(), "false" | "no" | "off" | "0")
                    }
                    _ => (),
                }
            }
        }
        Ok(worktree_config)
    }
    fn reference(&mut self, key: &str) -> ApiResult<Option<Vec<u8>>> {
        let mut dir = self.git.try_clone().map_err(|_| r::failed())?;
        let mut parts = key.split('/').peekable();
        while let Some(part) = parts.next() {
            let leaf = name(part);
            if parts.peek().is_none() {
                return self.read(&dir, &leaf, 4096);
            }
            if !exists(&dir, &leaf)? {
                return Ok(None);
            }
            dir = r::checked_dir(&dir, &leaf, self.volume)?;
        }
        Err(r::failed())
    }
    fn head(&mut self) -> ApiResult<Option<Oid>> {
        let mut key = "HEAD".to_owned();
        let mut seen = BTreeSet::new();
        for hop in 0..=8 {
            if !seen.insert(key.clone()) {
                return Err(r::failed());
            }
            let Some(raw) = self.reference(&key)? else {
                if hop == 0 {
                    return Err(r::failed());
                }
                let dir = self.git.try_clone().map_err(|_| r::failed())?;
                if let Some(packed) = self.read(&dir, c"packed-refs", 512 * 1024)? {
                    let packed = std::str::from_utf8(&packed).map_err(|_| r::failed())?;
                    let mut found = None;
                    for line in packed.lines().filter(|s| !s.starts_with(['#', '^'])) {
                        let (hash, reference) = line.split_once(' ').ok_or_else(r::failed)?;
                        if !valid_ref(reference) {
                            return Err(r::failed());
                        }
                        if reference == key && found.replace(oid(hash.as_bytes())?).is_some() {
                            return Err(r::failed());
                        }
                    }
                    if found.is_some() {
                        return Ok(found);
                    }
                }
                return if key.starts_with("refs/heads/") {
                    Ok(None)
                } else {
                    Err(r::failed())
                };
            };
            let line = std::str::from_utf8(&raw)
                .map_err(|_| r::failed())?
                .trim_end_matches('\n');
            if let Some(reference) = line.strip_prefix("ref: ") {
                if !valid_ref(reference) {
                    return Err(r::failed());
                }
                key = reference.into();
            } else {
                return oid(line.as_bytes()).map(Some);
            }
        }
        Err(r::failed())
    }
    fn object(&mut self, id: Oid, kind: Kind) -> ApiResult<Vec<u8>> {
        let hex = id.to_string();
        let fan = name(&hex[..2]);
        let objects = self.objects.try_clone().map_err(|_| r::failed())?;
        let mut decoded = None;
        if exists(&objects, &fan)? {
            let dir = r::checked_dir(&objects, &fan, self.volume)?;
            if let Some(bytes) = self.read(&dir, &name(&hex[2..]), MAX_FILE_BYTES + 4096)? {
                let mut z = flate2::bufread::ZlibDecoder::new(bytes.as_slice());
                let mut loose = Vec::new();
                (&mut z)
                    .take((MAX_FILE_BYTES + 64) as u64)
                    .read_to_end(&mut loose)
                    .map_err(|_| r::failed())?;
                if loose.len() >= MAX_FILE_BYTES + 64 {
                    return Err(r::limited());
                }
                if z.total_in() != bytes.len() as u64 {
                    return Err(r::failed());
                }
                let nul = loose.iter().position(|b| *b == 0).ok_or_else(r::failed)?;
                let size = loose.len() - nul - 1;
                if loose[..nul] != *format!("{} {size}", kind).as_bytes() {
                    return Err(r::failed());
                }
                decoded = Some(loose.split_off(nul + 1));
            }
        }
        let data = match decoded {
            Some(v) => v,
            None => self.packed(id, kind)?,
        };
        if data.len() > MAX_FILE_BYTES {
            return Err(r::limited());
        }
        if gix_object::compute_hash(HASH, kind, &data).map_err(|_| r::failed())? != id {
            return Err(r::failed());
        }
        Ok(data)
    }
    // shortcut: one cached pack (idx+pack stay within the PACK_INPUT scratch), multi-pack repos re-read on a switch.
    fn packed(&mut self, id: Oid, kind: Kind) -> ApiResult<Vec<u8>> {
        if let Some(c) = &self.pack {
            if let Some(pos) = c.index.lookup(id) {
                return c.decode(pos, kind);
            }
        }
        // Drop the cached pack before loading another so scratch stays within budget.
        let skip = self.pack.take().map(|c| c.leaf);
        if !exists(&self.objects, c"pack")? {
            return Err(r::failed());
        }
        let dir = r::checked_dir(&self.objects, c"pack", self.volume)?;
        let (mut names, complete) = fs::names(&dir, 128).map_err(|_| r::failed())?;
        if !complete {
            return Err(r::limited());
        }
        names.sort();
        let mut skipped = false;
        for leaf in names {
            let Ok(s) = leaf.to_str() else {
                continue;
            };
            let Some(hex) = s.strip_prefix("pack-").and_then(|s| s.strip_suffix(".idx")) else {
                continue;
            };
            // Stray names such as pack-tmp.idx are not packs.
            let Ok(pack_id) = Oid::from_hex(hex.as_bytes()) else {
                continue;
            };
            if skip.as_ref() == Some(&leaf) {
                continue;
            }
            // An unrelated local clone's hard-linked pack cannot grant access to its bytes.
            let bytes = match self.read(&dir, &leaf, INDEX_INPUT) {
                Err(e) if e.code == "UNAVAILABLE" => {
                    skipped = true;
                    r::hash_parts(&mut self.proof, &[leaf.to_bytes(), b"unavailable"]);
                    continue;
                }
                result => result?.ok_or_else(r::stale)?,
            };
            if bytes.len() < 1072
                || hash(&bytes[..bytes.len() - 20])?.as_slice() != &bytes[bytes.len() - 20..]
            {
                return Err(r::failed());
            }
            let left = PACK_INPUT - bytes.len();
            let index = gix_pack::index::File::from_data(bytes, PathBuf::new(), HASH)
                .map_err(|_| r::failed())?;
            let Some(pos) = index.lookup(id) else {
                continue;
            };
            let archive = name(&format!("pack-{hex}.pack"));
            let bytes = match self.read(&dir, &archive, left) {
                Err(e) if e.code == "UNAVAILABLE" => {
                    skipped = true;
                    r::hash_parts(&mut self.proof, &[archive.to_bytes(), b"unavailable"]);
                    continue;
                }
                result => result?.ok_or_else(r::failed)?,
            };
            if bytes.len() < 32
                || hash(&bytes[..bytes.len() - 20])? != pack_id
                || &bytes[bytes.len() - 20..] != pack_id.as_slice()
                || index.pack_checksum() != pack_id
            {
                return Err(r::failed());
            }
            let end = (bytes.len() - 20) as u64;
            let pack = gix_pack::data::File::from_data(bytes, PathBuf::new(), HASH)
                .map_err(|_| r::failed())?
                .with_alloc_limit_bytes(Some(PACK_ALLOC));
            if pack.num_objects() != index.num_objects() {
                return Err(r::failed());
            }
            let cached = self.pack.insert(Pack {
                leaf,
                index,
                pack,
                end,
            });
            return cached.decode(pos, kind);
        }
        if skipped { Err(ApiError::new("PACK_UNAVAILABLE", "所需的 Git 对象包不可安全读取")) }
        else { Err(r::failed()) }
    }
    fn rule_file(
        &mut self,
        dir: &File,
        leaf: &CStr,
        rules: &mut Vec<Rule>,
        prefix: &str,
        attributes: bool,
    ) -> ApiResult<()> {
        if let Some(raw) = self.read(dir, leaf, RULE_BYTES - self.rule_bytes)? {
            self.rule_bytes += raw.len();
            let text = std::str::from_utf8(&raw).map_err(|_| unsupported())?;
            for line in text.lines() {
                if let Some(rule) = Rule::parse(line, prefix, attributes)? {
                    self.charge(rule.prefix.len() + rule.pattern.len() + 128)?;
                    rules.push(rule);
                }
                if rules.len() > 512 {
                    return Err(r::limited());
                }
            }
        }
        Ok(())
    }
}

fn valid_ref(s: &str) -> bool {
    s.starts_with("refs/")
        && s.len() <= 512
        && !s.contains("..")
        && !s.contains("@{")
        && !s
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "~^:?*[\\".contains(c))
        && s.split('/').all(|p| {
            !p.is_empty() && !p.starts_with('.') && !p.ends_with('.') && !p.ends_with(".lock")
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Blob {
    oid: Oid,
    mode: u32,
}
impl Blob {
    fn regular(self) -> bool {
        matches!(self.mode, 0o100644 | 0o100755)
    }
}

fn head_tree(repo: &mut Repo) -> ApiResult<BTreeMap<String, Blob>> {
    let mut result = BTreeMap::new();
    let Some(head) = repo.head()? else {
        return Ok(result);
    };
    let commit = repo.object(head, Kind::Commit)?;
    let header = commit
        .split(|b| *b == b'\n')
        .next()
        .and_then(|s| s.strip_prefix(b"tree "))
        .ok_or_else(r::failed)?;
    let mut todo = vec![(String::new(), oid(header)?)];
    let mut visited = 0;
    while let Some((parent, tree)) = todo.pop() {
        let bytes = repo.object(tree, Kind::Tree)?;
        for entry in gix_object::TreeRefIter::from_bytes(&bytes, HASH) {
            visited += 1;
            if visited > ENTRIES {
                return Err(r::limited());
            }
            let entry = entry.map_err(|_| r::failed())?;
            let Ok(leaf) = std::str::from_utf8(entry.filename.as_ref()) else {
                continue;
            };
            if !crate::attachments::safe_component(leaf) {
                continue;
            }
            let path = join(&parent, leaf);
            if !r::safe_review_path(&path) {
                continue;
            }
            repo.charge(path.len() + 192)?;
            if entry.mode.is_tree() {
                todo.push((path, entry.oid.to_owned()));
            } else {
                let mode = match entry.mode.kind() {
                    gix_object::tree::EntryKind::Blob => 0o100644,
                    gix_object::tree::EntryKind::BlobExecutable => 0o100755,
                    gix_object::tree::EntryKind::Link => 0o120000,
                    gix_object::tree::EntryKind::Commit => 0o160000,
                    _ => return Err(r::failed()),
                };
                if result
                    .insert(
                        path,
                        Blob {
                            oid: entry.oid.to_owned(),
                            mode,
                        },
                    )
                    .is_some()
                {
                    return Err(r::failed());
                }
            }
        }
    }
    Ok(result)
}

fn index(repo: &mut Repo) -> ApiResult<BTreeMap<String, [Option<Blob>; 4]>> {
    let mut result = BTreeMap::new();
    let git = repo.git.try_clone().map_err(|_| r::failed())?;
    let Some(bytes) = repo.read(&git, c"index", INDEX_INPUT)? else {
        return Ok(result);
    };
    if bytes.len() < 32 || !bytes.starts_with(b"DIRC") {
        return Err(r::failed());
    }
    let count = u32::from_be_bytes(bytes[8..12].try_into().map_err(|_| r::failed())?) as usize;
    if count > ENTRIES {
        return Err(r::limited());
    }
    let actual = hash(&bytes[..bytes.len() - 20])?;
    if actual.as_slice() != &bytes[bytes.len() - 20..] {
        return Err(r::failed());
    }
    let (state, _) = gix_index::State::from_bytes(
        &bytes,
        std::time::SystemTime::UNIX_EPOCH.into(),
        HASH,
        gix_index::decode::Options {
            thread_limit: Some(1),
            alloc_limit_bytes: Some(INDEX_INPUT),
            ..Default::default()
        },
    )
    .map_err(|_| r::failed())?;
    if state.link().is_some() || state.is_sparse() {
        return Err(unsupported());
    }
    for e in state.entries() {
        if e.flags.intersects(
            gix_index::entry::Flags::SKIP_WORKTREE | gix_index::entry::Flags::INTENT_TO_ADD,
        ) {
            return Err(unsupported());
        }
        let Ok(path) = std::str::from_utf8(e.path(&state).as_ref()) else {
            continue;
        };
        if !r::safe_review_path(path) {
            continue;
        }
        repo.charge(path.len() + 256)?;
        let stages = result.entry(path.to_owned()).or_insert([None; 4]);
        if stages[e.stage_raw() as usize]
            .replace(Blob {
                oid: e.id,
                mode: e.mode.bits(),
            })
            .is_some()
        {
            return Err(r::failed());
        }
        if stages[0].is_some() && stages[1..].iter().any(Option::is_some) {
            return Err(r::failed());
        }
    }
    Ok(result)
}

fn join(parent: &str, leaf: &str) -> String {
    if parent.is_empty() {
        leaf.into()
    } else {
        format!("{parent}/{leaf}")
    }
}

#[derive(Clone)]
struct Rule {
    prefix: String,
    pattern: String,
    anchored: bool,
    directory: bool,
    set: bool,
    lf_text: bool,
}
impl Rule {
    fn parse(line: &str, prefix: &str, attributes: bool) -> ApiResult<Option<Self>> {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            return Ok(None);
        }
        let mut lf_text = false;
        let (s, set) = if attributes {
            if line.starts_with(['[', '"', '!']) {
                return Err(unsupported());
            }
            let Some((pattern, attrs)) = line.split_once(char::is_whitespace) else {
                return Ok(None);
            };
            lf_text = attrs.split_whitespace().all(|a| matches!(a, "text" | "text=auto" | "eol=lf"));
            let nonliteral = attrs.split_whitespace().any(|a| {
                !matches!(a, "!text" | "!diff" | "-text")
                    && (matches!(a, "binary" | "-diff" | "text" | "ident")
                        || ["text=", "eol=", "filter", "working-tree-encoding", "diff="]
                            .iter()
                            .any(|key| a.starts_with(key)))
            });
            if !nonliteral {
                return Ok(None);
            }
            (pattern, true)
        } else {
            line.strip_prefix('!').map_or((line, true), |p| (p, false))
        };
        let mut s = s;
        while s.ends_with(' ') && !s.ends_with("\\ ") {
            s = &s[..s.len() - 1];
        }
        let directory = s.ends_with('/');
        if directory {
            s = &s[..s.len() - 1];
        }
        let anchored = s.contains('/');
        let s = s.strip_prefix('/').unwrap_or(s);
        if s.is_empty() {
            return Ok(None);
        }
        if s.len() > 512 {
            return Err(r::limited());
        }
        Ok(Some(Self {
            prefix: prefix.into(),
            pattern: s.into(),
            anchored,
            directory,
            set,
            lf_text,
        }))
    }
    fn matches(&self, path: &str, is_dir: bool) -> bool {
        if self.directory && !is_dir {
            return false;
        }
        let path = if self.prefix.is_empty() {
            Some(path)
        } else {
            path.strip_prefix(&self.prefix)
                .and_then(|s| s.strip_prefix('/'))
        };
        path.is_some_and(|p| {
            wild(
                self.pattern.as_bytes(),
                if self.anchored {
                    p
                } else {
                    p.rsplit('/').next().unwrap_or(p)
                }
                .as_bytes(),
            )
        })
    }
}

// Wildmatch over raw path bytes: '*' stays within a component; component '**' spans directories.
fn wild(pattern: &[u8], path: &[u8]) -> bool {
    let mut prev = [false; 513];
    prev[0] = true;
    let mut i = 0;
    while i < pattern.len() {
        let mut next = [false; 513];
        let token = pattern[i];
        match token {
            b'*' => {
                let start = i;
                while pattern.get(i) == Some(&b'*') {
                    i += 1;
                }
                let multi = i - start > 1
                    && (start == 0 || pattern[start - 1] == b'/')
                    && (i == pattern.len() || pattern[i] == b'/');
                let mut active = false;
                if multi && pattern.get(i) == Some(&b'/') {
                    i += 1;
                    for j in 0..=path.len() {
                        active |= prev[j];
                        next[j] = prev[j] || (active && j > 0 && path[j - 1] == b'/');
                    }
                } else {
                    for j in 0..=path.len() {
                        next[j] =
                            prev[j] || (j > 0 && next[j - 1] && (multi || path[j - 1] != b'/'));
                    }
                }
            }
            b'[' if pattern[i + 1..].contains(&b']') => {
                let end = i
                    + 1
                    + pattern[i + 1..]
                        .iter()
                        .position(|b| *b == b']')
                        .unwrap_or_default();
                let mut set = &pattern[i + 1..end];
                let invert = set.first().is_some_and(|b| matches!(b, b'!' | b'^'));
                if invert {
                    set = &set[1..];
                }
                for (j, b) in path
                    .iter()
                    .enumerate()
                    .filter(|(j, b)| prev[*j] && **b != b'/')
                {
                    let mut at = 0;
                    let mut yes = false;
                    while at < set.len() {
                        if set.get(at + 1) == Some(&b'-') && at + 2 < set.len() {
                            yes |= set[at] <= *b && *b <= set[at + 2];
                            at += 3;
                        } else {
                            yes |= set[at] == *b;
                            at += 1;
                        }
                    }
                    next[j + 1] = yes != invert;
                }
                i = end + 1;
            }
            mut c => {
                let question = c == b'?';
                if c == b'\\' && i + 1 < pattern.len() {
                    i += 1;
                    c = pattern[i];
                }
                for (j, b) in path.iter().enumerate() {
                    next[j + 1] = prev[j] && (c == *b || question && *b != b'/');
                }
                i += 1;
            }
        }
        prev = next;
        if !prev[..=path.len()].iter().any(|v| *v) {
            return false;
        }
    }
    prev[path.len()]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    Staged,
    Unstaged,
    Untracked,
    Conflict,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Missing,
    Object(Blob),
    Work(Blob),
}
impl Side {
    fn blob(self) -> Option<Blob> {
        match self {
            Self::Missing => None,
            Self::Object(b) | Self::Work(b) => Some(b),
        }
    }
}
#[derive(Clone)]
struct Entry {
    id: String,
    section: Section,
    path: String,
    left: Side,
    right: Side,
    reason: Option<&'static str>,
    stages: Option<[Option<Blob>; 4]>,
}
impl Entry {
    fn json(&self) -> Value {
        let left = self.left.blob();
        let right = self.right.blob();
        let status = if self
            .reason
            .is_some_and(|r| matches!(r, "normalization_unavailable" | "attributes"))
            && self.section == Section::Unstaged
        {
            "limited"
        } else if self.section == Section::Conflict {
            "conflict"
        } else if left.is_none() {
            "added"
        } else if right.is_none() {
            "deleted"
        } else if left.map(|b| b.mode) != right.map(|b| b.mode) {
            "type_or_mode_changed"
        } else {
            "modified"
        };
        json!({"entryId":self.id,"section":self.section,"path":self.path,"status":status,"comparable":self.reason.is_none(),"reason":self.reason,
            "sides":{"oldExists":left.is_some(),"newExists":right.is_some(),"conflictStages":self.stages.map(|s|[s[1].is_some(),s[2].is_some(),s[3].is_some()])}})
    }
}

fn work_blob(
    dir: &File,
    leaf: &CStr,
    volume: Identity,
    read: &mut usize,
) -> ApiResult<(Blob, bool, bool, [u64; 9])> {
    let (file, meta) = fs::open_regular(dir, leaf, MAX_FILE_BYTES)
        .map_err(r::read_error)?
        .ok_or_else(r::stale)?;
    if !Identity::of(&file)
        .map_err(|_| r::failed())?
        .same_volume(volume)
        || !fs::exact_leaf(&file, leaf).map_err(|_| r::failed())?
    {
        return Err(r::unavailable());
    }
    *read += meta.len() as usize;
    if *read > 32 * 1024 * 1024 {
        return Err(r::limited());
    }
    let mut h = gix_hash::hasher(HASH);
    h.update(format!("blob {}\0", meta.len()).as_bytes());
    let mut length = 0;
    let mut bytes = [0; 16384];
    let mut input = (&file).take(meta.len() + 1);
    let mut binary = false;
    let mut has_cr = false;
    loop {
        let n = input.read(&mut bytes).map_err(|_| r::failed())?;
        if n == 0 {
            break;
        }
        length += n as u64;
        binary |= bytes[..n].contains(&0);
        has_cr |= bytes[..n].contains(&b'\r');
        h.update(&bytes[..n]);
    }
    if length != meta.len() {
        return Err(r::stale());
    }
    fs::verify_read(dir, leaf, &file, &meta).map_err(r::read_error)?;
    Ok((
        Blob {
            oid: h.try_finalize().map_err(|_| r::failed())?,
            mode: if meta.mode() & 0o100 != 0 {
                0o100755
            } else {
                0o100644
            },
        },
        binary,
        has_cr,
        fs::stamp(&meta),
    ))
}

struct Work {
    files: BTreeMap<String, (Blob, bool, bool)>,
    blocked: BTreeSet<String>,
    spellings: BTreeSet<String>,
    attrs: Vec<Rule>,
    complete: bool,
}
fn walk(repo: &mut Repo, root: &Root, tracked: &BTreeSet<&str>) -> ApiResult<Work> {
    let mut out = Work {
        files: BTreeMap::new(),
        blocked: BTreeSet::new(),
        spellings: BTreeSet::new(),
        attrs: Vec::new(),
        complete: true,
    };
    let mut rules = Vec::new();
    let info = if exists(&repo.git, c"info")? {
        Some(r::checked_dir(&repo.git, c"info", root.id)?)
    } else {
        None
    };
    if let Some(info) = &info {
        repo.rule_file(info, c"exclude", &mut rules, "", false)?;
    }
    let mut stack = vec![(String::new(), false)];
    let (mut visited, mut bytes) = (0, 0);
    while let Some((parent, ignored_parent)) = stack.pop() {
        let dir = root.directory(&parent)?;
        let entered = fs::stamp(&dir.metadata().map_err(|_| r::failed())?);
        r::hash_parts(
            &mut repo.proof,
            &[
                parent.as_bytes(),
                &entered
                    .into_iter()
                    .flat_map(u64::to_be_bytes)
                    .collect::<Vec<_>>(),
            ],
        );
        if !parent.is_empty() && exists(&dir, c".git")? {
            out.blocked.insert(parent);
            out.complete = false;
            continue;
        }
        rules.retain(|rule: &Rule| {
            rule.prefix.is_empty()
                || parent == rule.prefix
                || parent
                    .strip_prefix(&rule.prefix)
                    .is_some_and(|s| s.starts_with('/'))
        });
        repo.rule_file(&dir, c".gitignore", &mut rules, &parent, false)?;
        repo.rule_file(&dir, c".gitattributes", &mut out.attrs, &parent, true)?;
        let (mut names, complete) = fs::names(&dir, ENTRIES).map_err(|_| r::failed())?;
        if !complete {
            return Err(r::limited());
        }
        names.sort();
        for leaf in names {
            visited += 1;
            if visited > ENTRIES {
                return Err(r::limited());
            }
            let Ok(part) = leaf.to_str() else {
                continue;
            };
            if !crate::attachments::safe_component(part) {
                continue;
            }
            let path = join(&parent, part);
            if !r::safe_review_path(&path) {
                continue;
            }
            repo.charge(2 * path.len() + 320)?;
            out.spellings.insert(path.clone());
            let stat = fs::stat_at(&dir, &leaf).map_err(|_| r::stale())?;
            let kind = stat.st_mode & libc::S_IFMT;
            let is_dir = kind == libc::S_IFDIR;
            let ignored = ignored_parent
                || rules
                    .iter()
                    .rev()
                    .find(|f| f.matches(&path, is_dir))
                    .is_some_and(|f| f.set);
            if is_dir {
                if ignored
                    && !tracked
                        .range(path.as_str()..)
                        .any(|p| p.strip_prefix(&path).is_some_and(|s| s.starts_with('/')))
                {
                    continue;
                }
                match r::checked_dir(&dir, &leaf, root.id) {
                    Ok(_) => stack.push((path, ignored)),
                    Err(_) => {
                        out.blocked.insert(path);
                        out.complete = false;
                    }
                }
            } else if kind == libc::S_IFREG && stat.st_nlink == 1 {
                if ignored && !tracked.contains(path.as_str()) {
                    continue;
                }
                match work_blob(&dir, &leaf, root.id, &mut bytes) {
                    Ok((blob, binary, has_cr, stamp)) => {
                        r::hash_parts(
                            &mut repo.proof,
                            &[
                                path.as_bytes(),
                                blob.oid.as_slice(),
                                &stamp
                                    .into_iter()
                                    .flat_map(u64::to_be_bytes)
                                    .collect::<Vec<_>>(),
                            ],
                        );
                        out.files.insert(path, (blob, binary, has_cr));
                    }
                    Err(e) if matches!(e.code, "TOO_LARGE" | "UNAVAILABLE") => {
                        out.blocked.insert(path);
                        out.complete = false;
                    }
                    Err(e) => return Err(e),
                }
            } else {
                out.blocked.insert(path);
                out.complete = false;
            }
        }
        if entered != fs::stamp(&dir.metadata().map_err(|_| r::failed())?) {
            return Err(r::stale());
        }
    }
    if let Some(info) = info {
        repo.rule_file(&info, c"attributes", &mut out.attrs, "", true)?;
    }
    Ok(out)
}

fn read_scan(root: &Root) -> ApiResult<(Repo, Vec<Entry>, bool, bool)> {
    let mut repo = Repo::open(root)?;
    // An inaccessible HEAD pack must not turn the entire index into staged additions.
    let (head, staged_available) = match head_tree(&mut repo) {
        Ok(entries) => (entries, true),
        Err(err) if err.code == "PACK_UNAVAILABLE" => (BTreeMap::new(), false),
        Err(err) => return Err(err),
    };
    let index = index(&mut repo)?;
    if head.len() + index.len() > ENTRIES {
        return Err(r::limited());
    }
    let tracked: BTreeSet<_> = head
        .keys()
        .chain(index.keys())
        .map(String::as_str)
        .collect();
    let work = walk(&mut repo, root, &tracked)?;
    let mut done = staged_available && work.complete && !repo.normalize;
    let paths: BTreeSet<_> = tracked
        .into_iter()
        .chain(work.files.keys().map(String::as_str))
        .collect();
    let mut normalized = BTreeMap::new();
    let mut aliases = BTreeSet::new();
    for path in paths
        .iter()
        .copied()
        .chain(work.spellings.iter().map(String::as_str))
    {
        let mut prefix = String::new();
        for part in path.split('/') {
            prefix = join(&prefix, part);
            let normalized_key = prefix.to_lowercase().nfc().collect::<String>();
            if let Some(old) = normalized.get(&normalized_key) {
                if old != &prefix && !aliases.contains(&normalized_key) {
                    repo.charge(normalized_key.len() + 128)?;
                    aliases.insert(normalized_key);
                }
            } else {
                repo.charge(normalized_key.len() + prefix.len() + 160)?;
                normalized.insert(normalized_key, prefix.clone());
            }
        }
    }
    let mut entries = Vec::new();
    for path in paths {
        if work
            .blocked
            .iter()
            .any(|p| path == p || path.strip_prefix(p).is_some_and(|s| s.starts_with('/')))
            || aliases.iter().any(|p| {
                let path = path.to_lowercase().nfc().collect::<String>();
                path == *p || path.strip_prefix(p).is_some_and(|s| s.starts_with('/'))
            })
        {
            done = false;
            continue;
        }
        let a = head.get(path).copied();
        let stages = index.get(path).copied().unwrap_or_default();
        let b = stages[0];
        let w = work.files.get(path).copied();
        let mut c = w.map(|v| v.0);
        if !repo.check_mode {
            if let (Some(b), Some(c)) = (b, c.as_mut()) {
                c.mode = b.mode;
            }
        }
        // LF-only text needs no byte conversion. Filters, binaries and CR remain guarded.
        let attr = work.attrs.iter().any(|f| f.matches(path, false)
            && !(f.lf_text && w.is_none_or(|(_, binary, has_cr)| !binary && !has_cr)));
        repo.charge(2 * path.len() + 384)?;
        let mut emit = |section, left: Side, right: Side, reason: Option<&'static str>, stages| {
            let reason = reason.or_else(|| {
                let (l, r) = (left.blob(), right.blob());
                if l.into_iter().chain(r).any(|b| !b.regular()) {
                    Some("special_mode")
                } else if l.zip(r).is_some_and(|(a, b)| a.mode != b.mode) {
                    Some("mode_change")
                } else if attr {
                    Some("attributes")
                } else {
                    None
                }
            });
            entries.push(Entry {
                id: String::new(),
                section,
                path: path.into(),
                left,
                right,
                reason,
                stages,
            });
        };
        if stages[1..].iter().any(Option::is_some) {
            emit(
                Section::Conflict,
                Side::Missing,
                Side::Missing,
                Some("unmerged_index"),
                Some(stages),
            );
            continue;
        }
        let oa = a.map_or(Side::Missing, Side::Object);
        let ob = b.map_or(Side::Missing, Side::Object);
        let wc = c.map_or(Side::Missing, Side::Work);
        if staged_available && a != b {
            emit(Section::Staged, oa, ob, None, None);
        }
        if (b.is_some() && b != c) || (b.is_none() && c.is_some()) {
            let reason = if repo.normalize {
                Some("normalization_unavailable")
            } else if w.is_some_and(|(_, binary, _)| binary) {
                Some("binary")
            } else {
                None
            };
            emit(
                if b.is_none() {
                    Section::Untracked
                } else {
                    Section::Unstaged
                },
                ob,
                wc,
                reason,
                None,
            );
        }
    }
    if entries.iter().any(|e| {
        e.reason
            .is_some_and(|r| matches!(r, "attributes" | "normalization_unavailable"))
    }) {
        done = false;
    }
    Ok((repo, entries, done, staged_available))
}

#[derive(Clone)]
struct Page {
    instance: PathBuf,
    binding: Binding,
    proof: OidProof,
    offset: usize,
    entries: Arc<Vec<Entry>>,
}
type OidProof = [u8; 32];
static PAGES: OnceLock<Handles<Page>> = OnceLock::new();

pub fn git_changes(
    data: &Path,
    group: &str,
    binding: Option<&Binding>,
    cursor: Option<&str>,
    limit: Option<usize>,
) -> ApiResult<Value> {
    r::recorded("gitChanges", || {
        let limit = limit.unwrap_or(50);
        if !(1..=100).contains(&limit) {
            return Err(ApiError::new("INVALID_REQUEST", "Git 分页大小须为 1..100"));
        }
        let _guard = SCAN
            .try_lock()
            .map_err(|_| ApiError::new("BUSY", "Git 读取器忙"))?;
        let conn = readonly_connection(data)?;
        let root = r::view_root(data, &conn, group, binding)?;
        let instance = crate::storage::validate_data_dir(data)?;
        let pages = PAGES.get_or_init(Handles::default);
        let (repo, entries, complete, staged_available) = read_scan(&root)?;
        let proof: OidProof = repo.proof.finalize().into();
        let offset = if let Some(cursor) = cursor {
            let p = pages.get(cursor)?;
            if p.instance != instance || p.binding != root.binding || p.proof != proof {
                return Err(r::stale());
            }
            p.offset
        } else {
            0
        };
        let count = entries.len();
        let page: Vec<_> = entries
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|mut e| {
                e.id = new_uuid();
                e
            })
            .collect();
        let offset = offset + page.len();
        let entries = page.iter().map(Entry::json).collect::<Vec<_>>();
        let fresh: OidProof = read_scan(&root)?.0.proof.finalize().into();
        if fresh != proof {
            return Err(r::stale());
        }
        r::view_root(data, &conn, group, Some(&root.binding))?;
        let snapshot = pages.put(Page {
            instance,
            binding: root.binding.clone(),
            proof,
            offset,
            entries: Arc::new(page),
        });
        Ok((
            json!({"binding":root.binding,"entries":entries,"snapshot":snapshot,"next":(offset<count).then_some(&snapshot),"complete":complete&&offset>=count,"limited":!complete,"stagedAvailable":staged_available}),
            entries.len(),
        ))
    })
}

pub fn git_sides(
    data: &Path,
    binding: &Binding,
    snapshot: &str,
    section: Section,
    entry_id: &str,
    offset: Option<usize>,
) -> ApiResult<Value> {
    r::recorded("gitSides", || {
        let _guard = SCAN
            .try_lock()
            .map_err(|_| ApiError::new("BUSY", "Git 读取器忙"))?;
        let page = PAGES.get_or_init(Handles::default).get(snapshot)?;
        if &page.binding != binding || page.instance != crate::storage::validate_data_dir(data)? {
            return Err(r::stale());
        }
        let entry = page
            .entries
            .iter()
            .find(|e| e.id == entry_id && e.section == section)
            .ok_or_else(r::stale)?;
        if entry.reason.is_some() {
            return Err(unsupported());
        }
        let conn = readonly_connection(data)?;
        let root = r::view_root(data, &conn, &binding.group_id, Some(binding))?;
        let (mut repo, entries, _, _) = read_scan(&root)?;
        let proof: OidProof = repo.proof.clone().finalize().into();
        if proof != page.proof
            || !entries.iter().any(|e| {
                e.path == entry.path
                    && e.section == section
                    && e.left == entry.left
                    && e.right == entry.right
                    && e.reason == entry.reason
            })
        {
            return Err(r::stale());
        }
        let mut load = |side| match side {
            Side::Missing => Ok(None),
            Side::Object(b) => repo.object(b.oid, Kind::Blob).map(Some),
            Side::Work(b) => {
                let (dir, leaf) = root.location(&entry.path)?;
                let bytes = raw(&dir, &leaf, root.id, MAX_FILE_BYTES)?.ok_or_else(r::stale)?;
                if gix_object::compute_hash(HASH, Kind::Blob, &bytes).map_err(|_| r::failed())?
                    != b.oid
                {
                    return Err(r::stale());
                }
                let (fresh, _) = root.location(&entry.path)?;
                if Identity::of(&dir).map_err(|_| r::failed())?
                    != Identity::of(&fresh).map_err(|_| r::failed())?
                {
                    return Err(r::stale());
                }
                Ok(Some(bytes))
            }
        };
        let (a, b) = (load(entry.left)?, load(entry.right)?);
        drop(entries);
        drop(repo);
        if a.iter().chain(&b).any(|s| s.contains(&0)) {
            return Err(unsupported());
        }
        read_scan(&root).and_then(|scan| {
            let fresh: OidProof = scan.0.proof.clone().finalize().into();
            if fresh != proof {
                Err(r::stale())
            } else {
                Ok(scan)
            }
        })?;
        r::view_root(data, &conn, &binding.group_id, Some(binding))?;
        Ok((
            r::side_blocks(a.as_deref(), b.as_deref(), offset.unwrap_or_default(), None)?,
            1,
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn git_patterns_and_reference_bounds() {
        assert!(wild(b"**/src/[ab]?.rs", b"src/a1.rs"));
        assert!(wild(b"**/src/[ab]?.rs", b"a/b/src/b1.rs"));
        assert!(!wild(b"*/src/[ab]?.rs", b"a/b/src/b1.rs"));
        assert!(!Rule::parse("!src/build/", "", false).unwrap().unwrap().set);
        assert!(valid_ref("refs/heads/main"));
        assert!(!valid_ref("refs/heads/../main"));
    }

    #[test]
    fn config_rejects_unspaced_subsections() {
        let d = File::open("/").unwrap();
        let repo = || Repo {
            git: d.try_clone().unwrap(),
            objects: d.try_clone().unwrap(),
            volume: Identity::of(&d).unwrap(),
            proof: Sha256::new(),
            read_bytes: 0,
            rule_bytes: 0,
            held: 0,
            normalize: false,
            check_mode: true,
            pack: None,
        };
        for bad in [
            "[includeIf\"gitdir:/x\"]\npath=/y",
            "[include.x]\npath=/y",
            "[include \"x\"]\npath=/y",
            "[extensions\"s\"]\nobjectformat=sha256",
            "[core\"s\"]\nworktree=/x",
        ] {
            assert!(repo().config(bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(repo().config(b"[core]\nbare=false\n[remote \"o\"]\nurl=x").is_ok());
    }
}
