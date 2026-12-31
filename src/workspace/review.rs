//! Owner-only reads. No Workspace::open, writer, recovery, or publication on this path.
use super::*;
use crate::attachments::{self, may_contain_credentials, safe_component, Attachment};
use crate::storage::{artifacts::binding_epoch, readonly_connection, ApiError, ApiResult};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::VecDeque as Queue;
use std::ffi::CStr;
use std::os::unix::fs::MetadataExt;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Binding {
    pub group_id: String,
    pub binding_epoch: String,
    pub directory_identity: String,
}

pub(super) struct Root {
    pub(super) binding: Binding,
    pub(super) path: PathBuf,
    pub(super) dir: File,
    pub(super) id: Identity,
}

pub(super) fn stale() -> ApiError {
    ApiError::new("STALE", "读取对象或授权已变化，请刷新")
}
pub(crate) fn unavailable() -> ApiError {
    ApiError::new("UNAVAILABLE", "读取对象不可用")
}
pub(super) fn failed() -> ApiError {
    ApiError::new("READ_FAILED", "无法验证读取对象")
}
pub(super) fn limited() -> ApiError {
    ApiError::new("TOO_LARGE", "读取超出安全预算")
}
pub(super) fn read_error(e: WorkspaceError) -> ApiError {
    match e.code {
        "FILE_LIMIT" => limited(),
        "UNSAFE_PATH" => unavailable(),
        "WORKSPACE_CHANGED" => stale(),
        _ => failed(),
    }
}

pub(crate) fn current_binding(data: &Path, group: &str) -> ApiResult<Binding> {
    Ok(active_root(data, &readonly_connection(data)?, group, None)?.binding)
}

pub(super) fn active_root(
    data: &Path,
    conn: &Connection,
    group: &str,
    expected: Option<&Binding>,
) -> ApiResult<Root> {
    let (path, identity): (Option<String>, Option<String>) = conn.query_row(
        "SELECT workspace_dir,workspace_identity FROM swarm_groups WHERE id=?1 AND status='active'",
        [group], |r| Ok((r.get(0)?,r.get(1)?))
    ).optional()?.ok_or_else(unavailable)?;
    let path =
        PathBuf::from(path.ok_or_else(|| ApiError::new("NO_WORKSPACE", "该群未绑定工作区"))?);
    let binding = Binding {
        group_id: group.into(),
        binding_epoch: binding_epoch(conn, group)?,
        directory_identity: identity.ok_or_else(stale)?,
    };
    checked_root(data, path, binding, expected)
}

// Project and session bindings are only valid for the four read-only browser operations.
pub(crate) fn current_view_binding(data: &Path, scope: &str) -> ApiResult<Binding> {
    Ok(view_root(data, &readonly_connection(data)?, scope, None)?.binding)
}

pub(super) fn view_root(
    data: &Path,
    conn: &Connection,
    scope: &str,
    expected: Option<&Binding>,
) -> ApiResult<Root> {
    if !scope.starts_with("project:") && !scope.starts_with("session:") {
        return active_root(data, conn, scope, expected);
    }
    let (path, identity) = crate::workbench::review_directory(conn, scope).map_err(|_| unavailable())?;
    let binding = Binding {
        group_id: scope.into(),
        binding_epoch: crate::sha256_hex(path.as_os_str().as_encoded_bytes()),
        directory_identity: format!("dev-ino:v1:{identity}"),
    };
    checked_root(data, path, binding, expected)
}

fn checked_root(data: &Path, path: PathBuf, binding: Binding, expected: Option<&Binding>) -> ApiResult<Root> {
    if expected.is_some_and(|b| *b != binding) {
        return Err(stale());
    }
    super::validate_root_spelling(&path).map_err(read_error)?;
    if path
        .iter()
        .any(|part| part.to_str().is_none_or(attachments::sensitive_component))
    {
        return Err(unavailable());
    }
    let dir = fs::open_dir(&path).map_err(|_| stale())?;
    let id = Identity::of(&dir).map_err(|_| failed())?;
    if binding.directory_identity != format!("dev-ino:v1:{}", id.tag()) {
        return Err(stale());
    }
    let private = crate::storage::validate_data_dir(data)?;
    let private_id =
        Identity::of(&fs::open_dir(&private).map_err(|_| failed())?).map_err(|_| failed())?;
    if super::overlap(&path, id, &private, private_id).map_err(read_error)? {
        return Err(unavailable());
    }
    Ok(Root {
        binding,
        path,
        dir,
        id,
    })
}

pub(super) fn safe_review_path(path: &str) -> bool {
    !path.is_empty() && path.len() <= 512 && path.split('/').all(safe_component)
}

pub(super) fn checked_dir(parent: &File, leaf: &CStr, root: Identity) -> ApiResult<File> {
    let stat = fs::stat_at(parent, leaf).map_err(|_| unavailable())?;
    if stat.st_mode & libc::S_IFMT != libc::S_IFDIR {
        return Err(unavailable());
    }
    let dir = fs::at_dir(parent, leaf).map_err(|_| unavailable())?;
    let meta = dir.metadata().map_err(|_| failed())?;
    if meta.dev() != stat.st_dev as u64
        || meta.ino() != stat.st_ino
        || !Identity::of(&dir).map_err(|_| failed())?.same_volume(root)
        || !fs::exact_leaf(&dir, leaf).map_err(|_| failed())?
    {
        return Err(unavailable());
    }
    Ok(dir)
}

impl Root {
    pub(super) fn directory(&self, path: &str) -> ApiResult<File> {
        if path.is_empty() {
            return self.dir.try_clone().map_err(|_| failed());
        }
        if !safe_review_path(path) {
            return Err(unavailable());
        }
        let mut dir = self.dir.try_clone().map_err(|_| failed())?;
        for leaf in path.split('/') {
            dir = checked_dir(&dir, &name(leaf), self.id)?;
        }
        Ok(dir)
    }

    pub(super) fn location(&self, path: &str) -> ApiResult<(File, CString)> {
        if !safe_review_path(path) {
            return Err(unavailable());
        }
        let (parent, leaf) = path.rsplit_once('/').unwrap_or(("", path));
        Ok((self.directory(parent)?, name(leaf)))
    }

    fn read(&self, path: &str, limit: usize) -> ApiResult<Option<Snapshot>> {
        let (parent, leaf) = self.location(path)?;
        let file = read_checked(&parent, &leaf, self.id, limit)?;
        let (fresh, _) = self.location(path)?;
        if Identity::of(&parent).map_err(|_| failed())?
            != Identity::of(&fresh).map_err(|_| failed())?
        {
            return Err(stale());
        }
        Ok(file)
    }
}

pub(super) fn read_checked(
    parent: &File,
    leaf: &CStr,
    root: Identity,
    limit: usize,
) -> ApiResult<Option<Snapshot>> {
    // Reject known foreign devices before opening; verify the opened inode too.
    if let Ok(stat) = fs::stat_at(parent, leaf) {
        if stat.st_dev as u64 != parent.metadata().map_err(|_| failed())?.dev() {
            return Err(unavailable());
        }
    }
    let file = fs::read(parent, leaf, limit).map_err(read_error)?;
    if let Some(s) = &file {
        if !s.id.same_volume(root) || !fs::exact_leaf(&s.file, leaf).map_err(|_| failed())? {
            return Err(unavailable());
        }
    }
    Ok(file)
}

fn version(stamp: [u64; 9]) -> String {
    let bytes: Vec<u8> = stamp.into_iter().flat_map(u64::to_be_bytes).collect();
    sha256_hex(&bytes)
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadDiagnostic {
    pub at_ms: i64,
    pub operation: &'static str,
    pub actor_kind: &'static str,
    pub code: &'static str,
    pub elapsed_ms: u64,
    pub count: usize,
}
static DIAGNOSTICS: OnceLock<Mutex<Queue<ReadDiagnostic>>> = OnceLock::new();

pub fn read_diagnostics() -> Vec<ReadDiagnostic> {
    DIAGNOSTICS
        .get_or_init(Mutex::default)
        .lock()
        .expect("diagnostics lock")
        .iter()
        .cloned()
        .collect()
}

pub(super) fn recorded<T>(
    op: &'static str,
    f: impl FnOnce() -> ApiResult<(T, usize)>,
) -> ApiResult<T> {
    let start = Instant::now();
    let result = f();
    let (code, count) = match &result {
        Ok((_, n)) => ("OK", *n),
        Err(e) => (e.code, 0),
    };
    let mut ring = DIAGNOSTICS
        .get_or_init(Mutex::default)
        .lock()
        .expect("diagnostics lock");
    if ring.len() == 128 {
        ring.pop_front();
    }
    ring.push_back(ReadDiagnostic {
        at_ms: crate::now_ms(),
        operation: op,
        actor_kind: "owner",
        code,
        elapsed_ms: start.elapsed().as_millis() as u64,
        count,
    });
    result.map(|(v, _)| v)
}

pub(super) struct Handles<T>(Mutex<Queue<(String, Instant, T)>>);
impl<T> Default for Handles<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}
impl<T> Handles<T> {
    pub(super) fn put(&self, value: T) -> String {
        let mut items = self.0.lock().expect("review handles lock");
        if items.len() >= 16 {
            items.pop_front();
        }
        let id = new_uuid();
        items.push_back((id.clone(), Instant::now(), value));
        id
    }
    pub(super) fn get(&self, id: &str) -> ApiResult<T>
    where
        T: Clone,
    {
        let mut items = self.0.lock().expect("review handles lock");
        items.retain(|(_, instant, _)| instant.elapsed() < Duration::from_secs(300));
        items
            .iter()
            .find(|(key, _, _)| key == id)
            .map(|(_, _, v)| v.clone())
            .ok_or_else(stale)
    }
}

#[derive(Clone)]
struct Scan {
    instance: PathBuf,
    binding: Binding,
    parent: String,
    query: String,
    stack: Vec<Frame>,
    skipped: usize,
}
#[derive(Clone)]
struct Frame {
    path: String,
    stamp: [u64; 9],
    names: Arc<Vec<CString>>,
    next: usize,
}
static FILE_PAGES: OnceLock<Handles<Scan>> = OnceLock::new();

fn frame(root: &Root, path: &str) -> ApiResult<(Frame, bool)> {
    let dir = root.directory(path)?;
    let stamp = fs::stamp(&dir.metadata().map_err(|_| failed())?);
    let (mut names, complete) = fs::names(&dir, 2048).map_err(|_| failed())?;
    if stamp != fs::stamp(&dir.metadata().map_err(|_| failed())?) {
        return Err(stale());
    }
    names.sort();
    Ok((
        Frame {
            path: path.into(),
            stamp,
            names: Arc::new(names),
            next: 0,
        },
        complete,
    ))
}

pub fn list_files(
    data: &Path,
    group: &str,
    binding: Option<&Binding>,
    parent: &str,
    query: Option<&str>,
    cursor: Option<&str>,
    limit: Option<usize>,
) -> ApiResult<Value> {
    recorded("listFiles", || {
        let query = query.unwrap_or_default().trim().to_lowercase();
        let limit = limit.unwrap_or(50);
        if !(1..=100).contains(&limit) || query.len() > 512 {
            return Err(ApiError::new("INVALID_REQUEST", "文件查询参数超出范围"));
        }
        let conn = readonly_connection(data)?;
        let root = view_root(data, &conn, group, binding)?;
        let instance = crate::storage::validate_data_dir(data)?;
        let pages = FILE_PAGES.get_or_init(Handles::default);
        let mut scan = if let Some(cursor) = cursor {
            let scan = pages.get(cursor)?;
            if scan.binding != root.binding
                || scan.parent != parent
                || scan.query != query
                || scan.instance != instance
            {
                return Err(stale());
            }
            scan
        } else {
            let (frame, complete) = frame(&root, parent)?;
            Scan {
                instance,
                binding: root.binding.clone(),
                parent: parent.into(),
                query: query.clone(),
                stack: vec![frame],
                skipped: usize::from(!complete),
            }
        };
        let mut entries = Vec::new();
        for _ in 0..512 {
            if entries.len() == limit {
                break;
            }
            let Some(top) = scan.stack.last_mut() else {
                break;
            };
            let dir = root.directory(&top.path).map_err(|_| stale())?;
            if fs::stamp(&dir.metadata().map_err(|_| failed())?) != top.stamp {
                return Err(stale());
            }
            let Some(leaf) = top.names.get(top.next) else {
                scan.stack.pop();
                continue;
            };
            top.next += 1;
            let Ok(part) = leaf.to_str() else {
                continue;
            };
            if !safe_component(part) {
                continue;
            }
            let path = if top.path.is_empty() {
                part.to_owned()
            } else {
                format!("{}/{part}", top.path)
            };
            if !safe_review_path(&path) {
                continue;
            }
            let stat = match fs::stat_at(&dir, leaf) {
                Ok(s) => s,
                Err(_) => {
                    scan.skipped += 1;
                    continue;
                }
            };
            let (file, kind) = match stat.st_mode & libc::S_IFMT {
                libc::S_IFDIR => {
                    let child = match checked_dir(&dir, leaf, root.id) {
                        Ok(v) => v,
                        Err(_) => {
                            scan.skipped += 1;
                            continue;
                        }
                    };
                    if !query.is_empty() {
                        match frame(&root, &path) {
                            Ok((frame, complete)) => {
                                scan.skipped += usize::from(!complete);
                                scan.stack.push(frame);
                            }
                            Err(_) => scan.skipped += 1,
                        }
                        continue;
                    }
                    (child, "directory")
                }
                libc::S_IFREG if stat.st_nlink == 1 => {
                    if !part.to_lowercase().contains(&query) {
                        continue;
                    }
                    match fs::open_regular(&dir, leaf, usize::MAX) {
                        Ok(Some((f, _)))
                            if Identity::of(&f).is_ok_and(|id| id.same_volume(root.id)) =>
                        {
                            (f, "file")
                        }
                        _ => {
                            scan.skipped += 1;
                            continue;
                        }
                    }
                }
                _ => continue,
            };
            let meta = file.metadata().map_err(|_| failed())?;
            entries
                .push(json!({"relativePath":path,"kind":kind,"version":version(fs::stamp(&meta))}));
        }
        view_root(data, &conn, group, Some(&root.binding))?;
        let skipped = scan.skipped;
        let next = (!scan.stack.is_empty()).then(|| pages.put(scan));
        let count = entries.len();
        Ok((
            json!({"binding":root.binding,"entries":entries,"complete":next.is_none() && skipped==0,"next":next,"skipped":skipped}),
            count,
        ))
    })
}

const DEFAULT_CHUNK: usize = 32 * 1024;
const MAX_CHUNK: usize = 64 * 1024;
pub(super) fn chunk(
    s: &str,
    offset: usize,
    limit: Option<usize>,
) -> ApiResult<(&str, Option<usize>)> {
    let limit = limit.unwrap_or(DEFAULT_CHUNK);
    if !(1..=MAX_CHUNK).contains(&limit) || !s.is_char_boundary(offset) {
        return Err(ApiError::new("INVALID_RANGE", "分块偏移或大小无效"));
    }
    let mut end = (offset + limit).min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    if end == offset && offset < s.len() {
        return Err(ApiError::new("INVALID_RANGE", "分块不足一个字符"));
    }
    Ok((&s[offset..end], (end < s.len()).then_some(end)))
}

fn extracted(path: &str, bytes: &[u8]) -> ApiResult<Option<(String, bool, bool)>> {
    let ext = Path::new(path)
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "docx" | "pptx" | "xlsx") {
        return crate::personal::files::office(bytes, &ext)
            .map(|(s, truncated)| Some((s, true, truncated)))
            .map_err(|_| failed());
    }
    Ok(std::str::from_utf8(bytes)
        .ok()
        .filter(|s| {
            !s.chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n' | '\u{c}'))
        })
        .map(|s| (s.to_owned(), false, false)))
}

pub fn read_file(
    data: &Path,
    binding: &Binding,
    path: &str,
    expected: Option<&str>,
    offset: Option<usize>,
    limit: Option<usize>,
) -> ApiResult<Value> {
    recorded("readFile", || {
        let conn = readonly_connection(data)?;
        let root = view_root(data, &conn, &binding.group_id, Some(binding))?;
        let file = root.read(path, MAX_FILE_BYTES)?.ok_or_else(stale)?;
        let version = version(file.stamp);
        if expected.is_some_and(|v| v != version) {
            return Err(stale());
        }
        let hash = sha256_hex(&file.bytes);
        let result = match extracted(path, &file.bytes)? {
            Some((text, incomplete, clipped)) => {
                let (text, next) = chunk(&text, offset.unwrap_or_default(), limit)?;
                json!({"kind":"text","version":version,"sha256":hash,"text":text,"next":next,"incomplete":incomplete,"truncated":clipped||next.is_some()})
            }
            None => {
                json!({"kind":"unsupported","version":version,"sha256":hash,"truncated":false,"reason":"仅支持 UTF-8 文本及受限 Office 文档"})
            }
        };
        view_root(data, &conn, &binding.group_id, Some(binding))?;
        Ok((result, 1))
    })
}

pub fn prepare_attachment(
    data: &Path,
    binding: &Binding,
    paths: &[String],
) -> ApiResult<Vec<Attachment>> {
    prepare_draft_attachment(data, binding, paths, &[])
}

pub(crate) fn prepare_draft_attachment(
    data: &Path,
    binding: &Binding,
    paths: &[String],
    retained: &[String],
) -> ApiResult<Vec<Attachment>> {
    recorded("prepareAttachment", || {
        let conn = readonly_connection(data)?;
        let root = active_root(data, &conn, &binding.group_id, Some(binding))?;
        unique_paths(paths, attachments::MAX_ATTACHMENTS.saturating_sub(retained.len()))?;
        let mut result = Vec::with_capacity(paths.len());
        for path in paths {
            let file = root
                .read(path, attachments::MAX_ATTACHMENT_TEXT_BYTES)?
                .ok_or_else(stale)?;
            let ext = Path::new(path)
                .extension()
                .and_then(|v| v.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let (text, incomplete, clipped) = if matches!(ext.as_str(), "docx" | "pptx" | "xlsx") {
                crate::personal::files::office_with_limits(
                    &file.bytes,
                    &ext,
                    attachments::MAX_ATTACHMENT_TEXT_BYTES as u64,
                    attachments::MAX_ATTACHMENT_TEXT_BYTES,
                    128,
                )
                .map(|(s, truncated)| (s, true, truncated))
                .map_err(|_| failed())?
            } else {
                extracted(path, &file.bytes)?.ok_or_else(unavailable)?
            };
            result.push(attachments::prepare_open_text(
                path.rsplit('/').next().ok_or_else(unavailable)?.into(),
                &text,
                incomplete || clipped,
            )?);
        }
        active_root(data, &conn, &binding.group_id, Some(binding))?;
        Ok((attachments::store_prepared(data, &format!("group:{}", binding.group_id), result, retained)?, paths.len()))
    })
}

fn unique_paths(paths: &[String], limit: usize) -> ApiResult<()> {
    if paths.is_empty()
        || paths.len() > limit
        || paths.iter().any(|p| !safe_review_path(p))
        || paths.iter().collect::<BTreeSet<_>>().len() != paths.len()
    {
        return Err(ApiError::new(
            "INVALID_WORKSPACE_PLAN",
            "需要唯一、合法的相对文件路径",
        ));
    }
    Ok(())
}

pub type ScopePreimages = Vec<(String, Option<Vec<u8>>)>;
pub fn prepare_workspace_scope(
    data: &Path,
    binding: &Binding,
    paths: &[String],
) -> ApiResult<ScopePreimages> {
    recorded("prepareWorkspaceScope", || {
        let conn = readonly_connection(data)?;
        let root = active_root(data, &conn, &binding.group_id, Some(binding))?;
        unique_paths(paths, MAX_FILES)?;
        let mut left = 96 * 1024;
        let mut ids = Vec::new();
        let mut result = Vec::with_capacity(paths.len());
        // Reject aliases of absent paths as conservatively as aliases of existing paths.
        let mut spellings = BTreeSet::new();
        for path in paths {
            if !spellings.insert(path.to_lowercase().nfc().collect::<String>())
                || may_contain_credentials(path)
            {
                return Err(unavailable());
            }
            let file = root.read(path, left)?;
            if let Some(file) = &file {
                let s = text(&file.bytes).map_err(read_error)?;
                if ids.contains(&file.id) || may_contain_credentials(s) {
                    return Err(unavailable());
                }
                ids.push(file.id);
                left -= file.bytes.len();
            }
            result.push((path.clone(), file.map(|f| f.bytes)));
        }
        active_root(data, &conn, &binding.group_id, Some(binding))?;
        Ok((result, paths.len()))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EditLine {
    Equal,
    Delete,
    Insert,
}
#[derive(Debug, PartialEq, Eq)]
pub enum BoundedDiff {
    Counted {
        edits: Vec<EditLine>,
        added: usize,
        removed: usize,
        eol_change: bool,
    },
    Uncountable(&'static str),
}

pub fn compute_bounded_myers(old: Option<&[u8]>, new: Option<&[u8]>) -> BoundedDiff {
    use EditLine::*;
    const STEPS: usize = 2_000_000;
    const TRACE_BYTES: usize = 8 * 1024 * 1024;
    let valid = |b: &[u8]| !b.contains(&0) && std::str::from_utf8(b).is_ok();
    let (a, b) = (old.unwrap_or_default(), new.unwrap_or_default());
    if !valid(a) || !valid(b) {
        return BoundedDiff::Uncountable("unsupported_encoding");
    }
    if a.iter().filter(|b| **b == b'\n').count()
        + b.iter().filter(|b| **b == b'\n').count()
        + usize::from(!a.is_empty() && !a.ends_with(b"\n"))
        + usize::from(!b.is_empty() && !b.ends_with(b"\n"))
        > 100_000
    {
        return BoundedDiff::Uncountable("line_limit");
    }
    let (left, right): (Vec<_>, Vec<_>) = (
        a.split_inclusive(|b| *b == b'\n').collect(),
        b.split_inclusive(|b| *b == b'\n').collect(),
    );
    let prefix = left.iter().zip(&right).take_while(|(l, r)| l == r).count();
    let suffix = left[prefix..]
        .iter()
        .rev()
        .zip(right[prefix..].iter().rev())
        .take_while(|(l, r)| l == r)
        .count();
    let (l, r) = (
        &left[prefix..left.len() - suffix],
        &right[prefix..right.len() - suffix],
    );
    let (n, m) = (l.len() as i32, r.len() as i32);
    let mut edits = vec![Equal; prefix];
    if n == 0 || m == 0 {
        edits.extend(std::iter::repeat_n(
            if n == 0 { Insert } else { Delete },
            (n + m) as usize,
        ));
    } else {
        // Each row stores only reachable diagonals (parity matches edit distance).
        let mut trace: Vec<Vec<i32>> = Vec::new();
        let mut used = 0;
        let mut steps = 0;
        let insertion =
            |prev: &[i32], i: usize| i == 0 || (i < prev.len() && prev[i - 1] < prev[i]);
        'search: for d in 0..=(n + m) as usize {
            used += (d + 1) * std::mem::size_of::<i32>() + std::mem::size_of::<Vec<i32>>();
            if used > TRACE_BYTES {
                return BoundedDiff::Uncountable("trace_limit");
            }
            let mut row = Vec::with_capacity(d + 1);
            for i in 0..=d {
                let k = 2 * i as i32 - d as i32;
                let mut x = if d == 0 {
                    0
                } else {
                    let prev = &trace[d - 1];
                    if insertion(prev, i) {
                        prev[i]
                    } else {
                        prev[i - 1] + 1
                    }
                };
                let mut y = x - k;
                steps += 1;
                while x < n && y < m && l[x as usize] == r[y as usize] {
                    x += 1;
                    y += 1;
                    steps += 1;
                }
                if steps > STEPS {
                    return BoundedDiff::Uncountable("step_limit");
                }
                if x == n && y == m {
                    let mut rev = Vec::new();
                    for depth in (1..=d).rev() {
                        let prev = &trace[depth - 1];
                        let i = ((x - y + depth as i32) / 2) as usize;
                        let insert = insertion(prev, i);
                        let old_x = prev[if insert { i } else { i - 1 }];
                        let old_k = x - y + if insert { 1 } else { -1 };
                        let old_y = old_x - old_k;
                        while x > old_x && y > old_y {
                            rev.push(Equal);
                            x -= 1;
                            y -= 1;
                        }
                        rev.push(if insert { Insert } else { Delete });
                        (x, y) = (old_x, old_y);
                    }
                    rev.extend(std::iter::repeat_n(Equal, x as usize));
                    edits.extend(rev.into_iter().rev());
                    break 'search;
                }
                row.push(x);
            }
            trace.push(row);
        }
    }
    edits.extend(std::iter::repeat_n(Equal, suffix));
    let (mut i, mut j, mut added, mut removed) = (0, 0, 0, 0);
    let (mut old_replay, mut new_replay) = (a, b);
    let empty: &[u8] = b"";
    for op in &edits {
        let (o, p) = match op {
            Equal => {
                let v = (right.get(j), left.get(i));
                i += 1;
                j += 1;
                v
            }
            Delete => {
                let v = (left.get(i), Some(&empty));
                i += 1;
                removed += 1;
                v
            }
            Insert => {
                let v = (Some(&empty), right.get(j));
                j += 1;
                added += 1;
                v
            }
        };
        let (Some(o), Some(p)) = (o, p) else {
            return BoundedDiff::Uncountable("replay_failed");
        };
        let (Some(old_rest), Some(new_rest)) =
            (old_replay.strip_prefix(*o), new_replay.strip_prefix(*p))
        else {
            return BoundedDiff::Uncountable("replay_failed");
        };
        (old_replay, new_replay) = (old_rest, new_rest);
    }
    if !old_replay.is_empty() || !new_replay.is_empty() || i != left.len() || j != right.len() {
        return BoundedDiff::Uncountable("replay_failed");
    }
    let eol = |s: &[u8]| {
        if s.ends_with(b"\r\n") {
            2
        } else if s.ends_with(b"\n") {
            1
        } else {
            0
        }
    };
    BoundedDiff::Counted {
        edits,
        added,
        removed,
        eol_change: old.zip(new).is_some() && eol(a) != eol(b),
    }
}

pub(super) fn side_blocks(
    old: Option<&[u8]>,
    new: Option<&[u8]>,
    offset: usize,
    limit: Option<usize>,
) -> ApiResult<Value> {
    // Offset is in the concatenated raw UTF-8 sides. Never alter either side's bytes.
    let texts = [old, new].map(|side| side.map(std::str::from_utf8).transpose());
    let [Ok(a), Ok(b)] = texts else {
        return Err(ApiError::new("UNSUPPORTED", "文件不是 UTF-8 文本"));
    };
    let split = a.unwrap_or("").len();
    let total = split + b.unwrap_or("").len();
    if offset > total {
        return Err(ApiError::new("INVALID_RANGE", "分块偏移超出原文"));
    }
    let (side, source, start, base) = if offset < split {
        ("old", a.unwrap_or(""), offset, 0)
    } else {
        ("new", b.unwrap_or(""), offset - split, split)
    };
    let (mut text, next) = chunk(source, start, limit)?;
    let mut next = next
        .map(|n| base + n)
        .or((side == "old" && split < total).then_some(split));
    let diff = compute_bounded_myers(old, new);
    let mapping = match &diff {
        BoundedDiff::Counted {
            edits,
            added,
            removed,
            eol_change,
        } => {
            let mut pos = 0;
            let mut indexes = [0, 0];
            let mut rows = Vec::new();
            for edit in edits {
                let advances = [*edit != EditLine::Insert, *edit != EditLine::Delete];
                let current = usize::from(side == "new");
                if advances[current] {
                    let end = source.as_bytes()[pos..]
                        .iter()
                        .position(|b| *b == b'\n')
                        .map_or(source.len(), |n| pos + n + 1);
                    if start < end && pos < start + text.len() {
                        if rows.len() == 1024 {
                            // Keep the wire response bounded without skipping any alignment rows.
                            text = &source[start..pos];
                            next = Some(base + pos);
                            break;
                        }
                        rows.push(json!([
                            edit,
                            advances[0].then_some(indexes[0] + 1),
                            advances[1].then_some(indexes[1] + 1),
                            pos,
                            end
                        ]));
                    }
                    pos = end;
                }
                for i in 0..2 {
                    indexes[i] += usize::from(advances[i]);
                }
                if pos >= start + text.len() {
                    break;
                }
            }
            json!({"counts":{"added":added,"removed":removed},"eolChange":eol_change,"rows":rows})
        }
        BoundedDiff::Uncountable(reason) => json!({"reason":reason}),
    };
    Ok(
        json!({"oldExists":old.is_some(),"newExists":new.is_some(),"oldLength":split,"newLength":total-split,
        "side":side,"offset":start,"text":text,"next":next,"mapping":mapping}),
    )
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunKey {
    pub group_id: String,
    pub turn_id: String,
    pub run_id: String,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeMode {
    Lines,
    Raw,
}

pub(crate) fn revision(epoch: &str, manifest_sha: &str, patch_sha: &str) -> String {
    let mut sha = sha2::Sha256::new();
    hash_parts(
        &mut sha,
        &[
            b"swarmbot/artifact/v1",
            epoch.as_bytes(),
            manifest_sha.as_bytes(),
            patch_sha.as_bytes(),
        ],
    );
    format!("{:x}", sha.finalize())
}

use sha2::Digest;
pub(crate) fn hash_parts(sha: &mut sha2::Sha256, parts: &[&[u8]]) {
    for part in parts {
        sha.update((part.len() as u64).to_be_bytes());
        sha.update(part);
    }
}

pub(super) fn verified_artifact(
    dir: &File,
    manifest: &Manifest,
    raw: &[u8],
    mut inspect: impl FnMut(&str, Option<&[u8]>, Option<&[u8]>),
) -> Result<()> {
    let mut paths = BTreeSet::new();
    let mut rebuilt = String::new();
    for (i, entry) in manifest.entries.iter().enumerate() {
        if !safe_review_path(&entry.path)
            || !paths.insert(entry.path.to_lowercase().nfc().collect::<String>())
            || entry.base_id.is_some() != entry.base_sha256.is_some()
        {
            return Err(error("ARTIFACT_INVALID", "工件路径或存在位无效"));
        }
        let a = read_version(dir, "base", i, &entry.base_sha256)?;
        let b = read_version(dir, "work", i, &entry.work_sha256)?;
        if a != b {
            merge::append_patch(&mut rebuilt, &entry.path, a.as_deref(), b.as_deref())?;
            inspect(&entry.path, a.as_deref(), b.as_deref());
        }
    }
    if rebuilt.as_bytes() != raw {
        return Err(error("ARTIFACT_INVALID", "重建补丁与原件不同"));
    }
    Ok(())
}

struct RunRow {
    key: RunKey,
    root: String,
    dispatch: String,
    bot: String,
    slot: Option<i64>,
    model: Option<String>,
    sender: Option<String>,
    anchor: Option<i64>,
    state: String,
    result: Option<String>,
    patch: Option<String>,
    original: Option<String>,
    drain: Option<String>,
    publication: Option<String>,
}
const RUNS: &str = "SELECT r.run_id,r.root_run_id,r.dispatch_id,r.bot_id,r.slot_epoch,d.model_key,m.sender_model,m.seq,
 d.dispatch_state,json_extract(r.terminal_receipt_json,'$.status'),json_extract(r.terminal_receipt_json,'$.outputRef'),
 m.merge_status,json_extract(r.drain_receipt_json,'$.verdict'),
 (SELECT a.status FROM swarm_patch_applies a WHERE a.turn_id=r.turn_id AND a.patch_ref=r.run_id
  ORDER BY a.updated_at_ms DESC LIMIT 1)
 FROM swarm_turn_runs r JOIN swarm_turn_dispatches d ON d.id=r.dispatch_id AND d.turn_id=r.turn_id
 LEFT JOIN swarm_group_messages m ON m.group_id=?1 AND m.turn_id=r.turn_id AND m.run_id=r.run_id AND m.msg_kind='progress'
 WHERE r.turn_id=?2";

fn run_row(group: &str, turn: &str, r: &rusqlite::Row<'_>) -> rusqlite::Result<RunRow> {
    Ok(RunRow {
        key: RunKey {
            group_id: group.into(),
            turn_id: turn.into(),
            run_id: r.get(0)?,
        },
        root: r.get(1)?,
        dispatch: r.get(2)?,
        bot: r.get(3)?,
        slot: r.get(4)?,
        model: r.get(5)?,
        sender: r.get(6)?,
        anchor: r.get(7)?,
        state: r.get(8)?,
        result: r.get(9)?,
        patch: r.get(10)?,
        original: r.get(11)?,
        drain: r.get(12)?,
        publication: r.get(13)?,
    })
}

fn visible_turn(conn: &Connection, group: &str, turn: &str) -> ApiResult<()> {
    if conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_group_turns t JOIN swarm_groups g ON g.id=t.group_id
        WHERE t.id=?2 AND g.id=?1 AND g.status='active')",
        params![group, turn],
        |r| r.get::<_, bool>(0),
    )? {
        Ok(())
    } else {
        Err(unavailable())
    }
}

fn audit_proof(conn: &Connection, id: &str, action: &str) -> ApiResult<Option<Value>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT summary_json FROM swarm_audit_logs WHERE target_type='run' AND target_id=?1
        AND action=?2 AND outcome='ok' ORDER BY at_ms DESC,id DESC LIMIT 1",
            params![id, action],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(|raw| serde_json::from_str(&raw).map_err(|_| failed()))
        .transpose()
}

struct Artifact {
    dir: File,
    manifest: Manifest,
    raw: Vec<u8>,
    revision: String,
    published: bool,
}
fn read_artifact_files(data:&Path,id:&str) -> Result<(File,Manifest,Vec<u8>,String)> {
    let private = crate::storage::validate_data_dir(data)
        .map_err(|_| error("ARTIFACT_INVALID", "私有根不可用"))?;
    let data = fs::open_dir(&private)?;
    fs::private(&data)?;
    let state = fs::at_dir(&data, STATE).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            error("ARTIFACT_GONE", "工件不可用")
        } else {
            e.into()
        }
    })?;
    fs::private(&state)?;
    if !Identity::of(&state)?.same_volume(Identity::of(&data)?) {
        return Err(error("ARTIFACT_INVALID", "工件卷不匹配"));
    }
    let dir = artifact_dir(&state, id)?;
    let stored = required(&dir, MANIFEST, MAX_MANIFEST_BYTES)?;
    let manifest: Manifest = serde_json::from_slice(&stored.bytes)?;
    let raw = required(&dir, PATCH, MAX_PATCH_BYTES)?.bytes;
    Ok((dir,manifest,raw,sha256_hex(&stored.bytes)))
}

fn validate_manifest(id:&str, manifest:&Manifest, raw:&[u8], patch_sha:&str) -> Result<()> {
    if manifest.version != 1
        || manifest.report.status == WorkspaceStatus::Merged
        || manifest.entries.is_empty()
        || manifest.entries.len() > MAX_FILES
        || manifest.report.patch_id.as_deref() != Some(id)
        || manifest.report.sha256.as_deref() != Some(patch_sha)
        || raw.is_empty()
        || manifest.report.changed_paths.iter().ne(manifest
            .entries
            .iter()
            .filter(|e| e.base_sha256 != e.work_sha256)
            .map(|e| &e.path))
    {
        return Err(error("ARTIFACT_INVALID", "工件与账本不匹配"));
    }
    Ok(())
}

fn load_artifact(data: &Path, conn: &Connection, root: &Root, row: &RunRow) -> Result<Artifact> {
    let id = &row.key.run_id;
    let (dir,manifest,raw,manifest_sha)=read_artifact_files(data,id)?;
    if manifest.root_id != root.id || manifest.root != root.path {
        return Err(error("ARTIFACT_UNAVAILABLE", "工件不在当前授权根"));
    }
    let patch_sha=sha256_hex(&raw);
    validate_manifest(id,&manifest,&raw,&patch_sha)?;
    if let Some(seal) = audit_proof(conn, id, "artifact.sealed")
        .map_err(|_| error("ARTIFACT_INVALID", "无法读取封存证据"))?
    {
        if seal["manifestSha256"].as_str() != Some(&manifest_sha)
            || seal["sha256"].as_str() != Some(&patch_sha)
        {
            return Err(error("ARTIFACT_INVALID", "工件与封存摘要不匹配"));
        }
    }
    let db = || error("ARTIFACT_INVALID", "无法核实持久工件来源");
    let (schema,scope):(i64,Option<String>)=conn.query_row("SELECT (SELECT max(version) FROM schema_migrations),json_extract(config_snapshot_json,'$.artifacts.scope.paths')
        FROM swarm_group_turns WHERE id=?1 AND group_id=?2",params![row.key.turn_id,row.key.group_id],|r|Ok((r.get(0)?,r.get(1)?))).map_err(|_|db())?;
    if let Some(scope) = scope {
        let scope: Vec<String> = serde_json::from_str(&scope)?;
        if manifest.entries.iter().map(|e| &e.path).ne(&scope) {
            return Err(db());
        }
    }
    if schema >= 5
        && !crate::storage::artifacts::has_seal(conn, id, &manifest_sha, &patch_sha)
            .map_err(|_| db())?
    {
        return Err(db());
    }
    let published = receipt(&dir, &manifest.report)?.is_some();
    Ok(Artifact {
        dir,
        manifest,
        raw,
        revision: revision(&root.binding.binding_epoch, &manifest_sha, &patch_sha),
        published,
    })
}

#[derive(Clone)]
struct ChangePage {
    instance: PathBuf,
    group: String,
    turn: String,
    root: String,
    run: String,
}
static CHANGE_PAGES: OnceLock<Handles<ChangePage>> = OnceLock::new();

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct ChangesRequest {
    group_id: Option<String>,
    turn_id: Option<String>,
    direct_turn_id: Option<String>,
    run_ids: Option<Vec<String>>,
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct ReadChangeRequest {
    run_key: Option<RequestKey>,
    group_id: Option<String>,
    turn_id: Option<String>,
    direct_turn_id: Option<String>,
    run_id: Option<String>,
    revision: String,
    path: Option<String>,
    mode: ChangeMode,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RequestKey {
    group_id: Option<String>,
    turn_id: Option<String>,
    direct_turn_id: Option<String>,
    run_id: String,
}

fn invalid_scope() -> ApiError {
    ApiError::new("INVALID_REQUEST", "运行归属或分页参数无效")
}

pub(crate) fn changes(data: &Path, actor: &str, q: ChangesRequest) -> ApiResult<Value> {
    let limit = q.limit.unwrap_or(20);
    if !(1..=100).contains(&limit) { return Err(invalid_scope()); }
    match (q.group_id, q.turn_id, q.direct_turn_id) {
        (Some(g), Some(t), None) => list_changes(data, &g, &t, q.run_ids.as_deref(), q.cursor.as_deref(), limit.min(20)),
        (None, None, Some(t)) => direct_changes(data,actor,&t,q.run_ids.as_deref(),q.cursor.as_deref(),limit.min(20)),
        _ => Err(invalid_scope()),
    }
}

pub(crate) fn read_change_request(data: &Path, actor: &str, q: ReadChangeRequest) -> ApiResult<Value> {
    if q.limit.is_some_and(|n| !(1..=1000).contains(&n)) { return Err(invalid_scope()); }
    let k = match (q.run_key, q.group_id, q.turn_id, q.direct_turn_id, q.run_id) {
        (Some(k), None, None, None, None) => k,
        (None, group_id, turn_id, direct_turn_id, Some(run_id)) => RequestKey {group_id,turn_id,direct_turn_id,run_id},
        _ => return Err(invalid_scope()),
    };
    match (k.group_id, k.turn_id, k.direct_turn_id) {
        (Some(group_id), Some(turn_id), None) => read_change(data, &RunKey {group_id,turn_id,run_id:k.run_id}, &q.revision, q.path.as_deref(), q.mode, q.offset, q.limit),
        (None, None, Some(t)) => recorded("readChange",|| {
            let conn=readonly_connection(data)?;
            let artifact=direct_artifact(data,&conn,actor,&t,&k.run_id)?;
            let value=artifact_block(&artifact,&q.revision,q.path.as_deref(),q.mode,q.offset,q.limit)?;
            crate::storage::delivery::direct_read_proof(&conn,data,actor,&t,&k.run_id)?;
            Ok((value,1))
        }),
        _ => Err(invalid_scope()),
    }
}

fn direct_artifact(data:&Path,conn:&Connection,actor:&str,turn:&str,run:&str) -> ApiResult<Artifact> {
    let proof=crate::storage::delivery::direct_read_proof(conn,data,actor,turn,run)?;
    let (dir,manifest,raw,manifest_sha)=read_artifact_files(data,run)
        .map_err(|e| if e.code=="ARTIFACT_GONE" { unavailable() } else { read_error(e) })?;
    let sha=sha256_hex(&raw);
    validate_manifest(run,&manifest,&raw,&sha).map_err(read_error)?;
    let scope_ok = if !proof.paths.is_empty() {
        manifest
            .entries
            .iter()
            .all(|e| proof.paths.iter().any(|p| p == &e.path))
    } else {
        manifest
            .entries
            .iter()
            .all(|e| proof.policy.write_allowed(&e.path, None).is_ok())
    };
    if manifest.root!=Path::new(&proof.root) || format!("dev-ino:v1:{}",manifest.root_id.tag())!=proof.identity
        || manifest_sha!=proof.manifest || sha!=proof.sha || !scope_ok {
        return Err(stale());
    }
    let revision=revision(&proof.epoch,&manifest_sha,&sha);
    if revision!=proof.revision { return Err(stale()); }
    let published=receipt(&dir,&manifest.report).map_err(read_error)?.is_some();
    Ok(Artifact {dir,manifest,raw,revision,published})
}

fn direct_changes(data:&Path,actor:&str,turn:&str,runs:Option<&[String]>,cursor:Option<&str>,limit:usize) -> ApiResult<Value> {
    recorded("listChanges",|| {
        let conn=readonly_connection(data)?;
        let visible=|| -> ApiResult<()> {
            if !conn.query_row("SELECT EXISTS(SELECT 1 FROM swarm_direct_turns WHERE id=?1 AND actor_id=?2)",params![turn,actor],|r|r.get::<_,bool>(0))? { return Err(unavailable()); }
            Ok(())
        };
        visible()?;
        let instance=crate::storage::validate_data_dir(data)?;
        let pages=CHANGE_PAGES.get_or_init(Handles::default);
        let (root,after)=if let Some(cursor)=cursor {
            let page=pages.get(cursor)?;
            if !page.group.is_empty() || page.turn!=turn || page.instance!=instance || runs.is_some() { return Err(stale()); }
            (page.root,page.run)
        } else { (String::new(),String::new()) };
        let mut results=if let Some(ids)=runs {
            if ids.is_empty() || ids.len()>20 || ids.iter().collect::<BTreeSet<_>>().len()!=ids.len() { return Err(invalid_scope()); }
            let mut s=conn.prepare(&format!("{RUNS} AND r.run_id=?3"))?;
            ids.iter().map(|id| s.query_row(params!["",turn,id],|r|run_row("",turn,r)).optional()?.ok_or_else(unavailable)).collect::<ApiResult<Vec<_>>>()?
        } else {
            let mut s=conn.prepare(&format!("{RUNS} AND (r.root_run_id,r.run_id)>(?3,?4) ORDER BY r.root_run_id,r.run_id LIMIT ?5"))?;
            let rows=s.query_map(params!["",turn,root,after,limit+1],|r|run_row("",turn,r))?.collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let next=if runs.is_none() && results.len()>limit {
            results.pop(); results.last().map(|r|pages.put(ChangePage{instance,group:String::new(),turn:turn.into(),root:r.root.clone(),run:r.key.run_id.clone()}))
        } else { None };
        let mut items=Vec::new();
        for row in results {
            let id=&row.key.run_id;
            let mut ver=None;
            let mut original=None;
            let mut files=vec![];
            let mut published=false;
            let state=if row.patch.as_ref()==Some(id) {
                match direct_artifact(data,&conn,actor,turn,id) {
                    Ok(artifact) => {
                        files=artifact_files(&artifact).map_err(read_error)?;
                        original=Some(json!(artifact.manifest.report.status));
                        ver=Some(artifact.revision);
                        published=artifact.published;
                        "available"
                    }
                    Err(e) if matches!(e.code,"UNAVAILABLE"|"POLICY_REVOKED"|"STALE") => "unavailable",
                    Err(e) => return Err(e),
                }
            } else if row.result.is_none() && matches!(row.state.as_str(),"queued"|"starting"|"accepted") { "running" }
            else if row.state=="unknown" { "unknown" }
            else if row.drain.as_deref()==Some("tree_exited") && audit_proof(&conn,id,"artifact.noChanges")?.is_some() { "no_changes" }
            else { "no_artifact" };
            items.push(json!({"runKey":{"directTurnId":turn,"runId":id},"dispatchId":row.dispatch,"botId":row.bot,"slotEpoch":row.slot.map(|v|v.to_string()),"modelKey":row.model,
                "originalStatus":original.unwrap_or(json!(row.result)),"publication":if published {"applied"} else {row.publication.as_deref().unwrap_or("notRecorded")},
                "availability":state,"revision":ver,"files":files}));
        }
        visible()?;
        let count=items.len();
        Ok((json!({"items":items,"next":next,"complete":next.is_none()}),count))
    })
}

fn artifact_files(artifact:&Artifact) -> Result<Vec<Value>> {
    let mut files=Vec::new();
    verified_artifact(&artifact.dir,&artifact.manifest,&artifact.raw,|path,a,b| {
        let mut item=json!({"relativePath":path,"oldExists":a.is_some(),"newExists":b.is_some(),"kind":if a.is_none(){"added"}else if b.is_none(){"deleted"}else{"modified"}});
        match compute_bounded_myers(a,b) {
            BoundedDiff::Counted { added,removed,eol_change,.. } => { item["counts"]=json!({"added":added,"removed":removed}); item["eolChange"]=json!(eol_change); }
            BoundedDiff::Uncountable(reason) => item["reason"]=json!(reason),
        }
        files.push(item);
    })?;
    Ok(files)
}

fn list_changes(
    data: &Path,
    group: &str,
    turn: &str,
    run_ids: Option<&[String]>,
    cursor: Option<&str>,
    limit: usize,
) -> ApiResult<Value> {
    recorded("listChanges", || {
        let conn = readonly_connection(data)?;
        visible_turn(&conn, group, turn)?;
        let instance = crate::storage::validate_data_dir(data)?;
        let pages = CHANGE_PAGES.get_or_init(Handles::default);
        let (after_root, after_run) = if let Some(cursor) = cursor {
            let page = pages.get(cursor)?;
            if page.group != group
                || page.turn != turn
                || page.instance != instance
                || run_ids.is_some()
            {
                return Err(stale());
            }
            (page.root, page.run)
        } else {
            (String::new(), String::new())
        };
        let mut rows_out = Vec::new();
        if let Some(ids) = run_ids {
            if ids.is_empty()
                || ids.len() > 20
                || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
            {
                return Err(ApiError::new("INVALID_REQUEST", "每批最多 20 个不同运行"));
            }
            let mut stmt = conn.prepare(&format!("{RUNS} AND r.run_id=?3"))?;
            for id in ids {
                rows_out.push(
                    stmt.query_row(params![group, turn, id], |r| run_row(group, turn, r))
                        .optional()?
                        .ok_or_else(unavailable)?,
                );
            }
        } else {
            let mut stmt=conn.prepare(&format!("{RUNS} AND (r.root_run_id,r.run_id)>(?3,?4) ORDER BY r.root_run_id,r.run_id LIMIT ?5"))?;
            rows_out = stmt
                .query_map(params![group, turn, after_root, after_run, limit + 1], |r| {
                    run_row(group, turn, r)
                })?
                .collect::<rusqlite::Result<_>>()?;
        }
        let next = if run_ids.is_none() && rows_out.len() > limit {
            rows_out.pop();
            rows_out.last().map(|r| {
                pages.put(ChangePage {
                    instance,
                    group: group.into(),
                    turn: turn.into(),
                    root: r.root.clone(),
                    run: r.key.run_id.clone(),
                })
            })
        } else {
            None
        };
        let root = active_root(data, &conn, group, None);
        let mut items = Vec::new();
        for row in rows_out {
            let mut files = Vec::new();
            let mut ver = None;
            let mut published = false;
            let id = &row.key.run_id;
            let availability = if row.patch.as_ref() == Some(id) {
                match &root {
                    Ok(root) => match load_artifact(data,&conn,root,&row) {
                        Ok(artifact) => match artifact_files(&artifact) {
                            Ok(entries) => { files=entries; ver=Some(artifact.revision); published=artifact.published;
                                if artifact.manifest.report.status==WorkspaceStatus::Unknown && !published { "unknown" } else { "available" }
                            }
                            Err(_) => "corrupt",
                        },
                        Err(e) if e.code=="ARTIFACT_GONE" => if audit_proof(&conn,id,"artifact.gc")?.is_some(){"gc_cleaned"}else{"unavailable"},
                        Err(e) if matches!(e.code,"WORKSPACE_IO"|"ARTIFACT_UNAVAILABLE") => "unavailable",
                        Err(_) => "corrupt",
                    },
                    Err(_) => "unavailable",
                }
            } else if row.state == "unknown" || row.result.as_deref() == Some("unknown") {
                "unknown"
            } else if row.result.is_none()
                && matches!(row.state.as_str(), "accepted" | "starting" | "queued")
            {
                "running"
            } else if row.drain.as_deref() == Some("tree_exited")
                && audit_proof(&conn, id, "artifact.noChanges")?.is_some()
            {
                "no_changes"
            } else {
                "no_artifact"
            };
            items.push(json!({"runKey":row.key,"dispatchId":row.dispatch,"botId":row.bot,"slotEpoch":row.slot.map(|v|v.to_string()),
                "modelKey":row.model,"senderModel":row.sender,"anchorSeq":row.anchor.map(|v|v.to_string()),
                "originalStatus":row.original.or(row.result),"publication":if published { "applied" } else { row.publication.as_deref().unwrap_or("notRecorded") },
                "availability":availability,"revision":ver,"files":files}));
        }
        visible_turn(&conn, group, turn)?;
        if let Ok(root) = root {
            active_root(data, &conn, group, Some(&root.binding))?;
        }
        let count = items.len();
        Ok((
            json!({"items":items,"next":next,"complete":next.is_none()}),
            count,
        ))
    })
}

pub fn read_change(
    data: &Path,
    key: &RunKey,
    rev: &str,
    path: Option<&str>,
    mode: ChangeMode,
    offset: Option<usize>,
    limit: Option<usize>,
) -> ApiResult<Value> {
    recorded("readChange", || {
        let conn = readonly_connection(data)?;
        visible_turn(&conn, &key.group_id, &key.turn_id)?;
        let root = active_root(data, &conn, &key.group_id, None)?;
        let row = conn
            .query_row(
                &format!("{RUNS} AND r.run_id=?3"),
                params![key.group_id, key.turn_id, key.run_id],
                |r| run_row(&key.group_id, &key.turn_id, r),
            )
            .optional()?
            .ok_or_else(unavailable)?;
        if row.patch.as_ref() != Some(&key.run_id) {
            return Err(unavailable());
        }
        let artifact = load_artifact(data, &conn, &root, &row).map_err(read_error)?;
        let value=artifact_block(&artifact,rev,path,mode,offset,limit)?;
        visible_turn(&conn, &key.group_id, &key.turn_id)?;
        active_root(data, &conn, &key.group_id, Some(&root.binding))?;
        Ok((value, 1))
    })
}

fn artifact_block(artifact:&Artifact,rev:&str,path:Option<&str>,mode:ChangeMode,offset:Option<usize>,limit:Option<usize>) -> ApiResult<Value> {
        if artifact.revision != rev { return Err(stale()); }
        let mut sides = None;
        verified_artifact(
            &artifact.dir,
            &artifact.manifest,
            &artifact.raw,
            |p, a, b| {
                if Some(p) == path && matches!(mode, ChangeMode::Lines) {
                    sides = Some((a.map(Vec::from), b.map(Vec::from)));
                }
            },
        )
        .map_err(read_error)?;
        let offset = offset.unwrap_or_default();
        let value = match mode {
            ChangeMode::Raw => {
                let raw = std::str::from_utf8(&artifact.raw).map_err(|_| failed())?;
                let (body, next) = chunk(raw, offset, limit)?;
                json!({"mode":"raw","text":body,"next":next,"length":raw.len(),"revision":rev,"sha256":artifact.manifest.report.sha256})
            }
            ChangeMode::Lines => {
                let (a, b) = sides.ok_or_else(unavailable)?;
                let mut block=side_blocks(a.as_deref(), b.as_deref(), offset, limit)?;
                block["mode"]=json!("lines");
                block["revision"]=json!(rev);
                block
            }
        };
        Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dense_alignment_keeps_the_next_byte() {
        let text = "中\n".repeat(1025);
        let bytes = Some(text.as_bytes());
        let first = side_blocks(bytes, bytes, 0, None).unwrap();
        assert_eq!(first["next"], 4096);
        assert_eq!(first["mapping"]["rows"].as_array().unwrap().len(), 1024);
        let rest = side_blocks(bytes, bytes, 4096, None).unwrap();
        assert_eq!(rest["text"], "中\n");
        assert_eq!(rest["next"], 4100);
    }

    #[test]
    fn myers_replays_and_minimizes() {
        let old = (0..38).map(|i| format!("{i}\r\n")).collect::<String>();
        let new = old.replacen("0\r\n", "0\r\ninsert\r\n", 1);
        let diff = compute_bounded_myers(Some(old.as_bytes()), Some(new.as_bytes()));
        assert!(
            matches!(diff, BoundedDiff::Counted { added: 1, removed: 0, edits, .. } if edits[1] == EditLine::Insert)
        );
        assert!(
            matches!(compute_bounded_myers(Some(b"one\n"),Some(b"one")), BoundedDiff::Counted { edits, eol_change: true, .. } if edits == [EditLine::Delete, EditLine::Insert])
        );
        for a in 0u32..64 {
            for b in 0u32..64 {
                let lines = |x: u32| {
                    (0..x.ilog2())
                        .map(|i| if x & (1 << i) == 0 { "a\n" } else { "b\n" })
                        .collect::<String>()
                };
                let (a, b) = (lines(a + 1), lines(b + 1));
                let mut dp = [0, 1, 2, 3, 4, 5, 6];
                for l in a.lines() {
                    let mut prev = dp[0];
                    dp[0] += 1;
                    for (i, r) in b.lines().enumerate() {
                        let next = dp[i + 1];
                        dp[i + 1] = if l == r { prev } else { 1 + dp[i].min(next) };
                        prev = next;
                    }
                }
                assert!(
                    matches!(compute_bounded_myers(Some(a.as_bytes()),Some(b.as_bytes())),BoundedDiff::Counted { added,removed,.. } if added+removed == dp[b.lines().count()])
                );
            }
        }
    }
}
