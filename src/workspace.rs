//! Offline, host-owned file operations only. This module never launches a process.
pub(crate) mod anchors;
pub mod cow_sandbox;
mod fs;
pub mod git_read;
mod merge;
pub mod review;

use crate::{new_uuid, sha256_hex};
use fs::{name, Identity, Snapshot};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, VecDeque};
use std::ffi::CString;
use std::fmt;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_FILES: usize = 32;
const MAX_PATCH_BYTES: usize = 4 * 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 512 * 1024;
const STATE: &std::ffi::CStr = c".swarmbot-workspaces";
const MANIFEST: &std::ffi::CStr = c"manifest.json";
const PATCH: &std::ffi::CStr = c"changes.patch";
const PENDING: &std::ffi::CStr = c"commit.pending";
const RECEIPT: &std::ffi::CStr = c"published.json";

pub type Result<T> = std::result::Result<T, WorkspaceError>;

#[derive(Debug)]
pub struct WorkspaceError {
    pub code: &'static str,
    pub message: String,
}

fn error(code: &'static str, message: impl Into<String>) -> WorkspaceError {
    WorkspaceError {
        code,
        message: message.into(),
    }
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for WorkspaceError {}

impl From<io::Error> for WorkspaceError {
    fn from(e: io::Error) -> Self {
        error("WORKSPACE_IO", e.to_string())
    }
}

impl From<serde_json::Error> for WorkspaceError {
    fn from(e: serde_json::Error) -> Self {
        error("ARTIFACT_INVALID", e.to_string())
    }
}

const STOPPED: u8 = 1;
const COMMITTING: u8 = 2;
const UNCONFIRMED: u8 = 4;

/// One per runtime root. Clone for its child branches; never reset on retry or stop.
#[derive(Clone, Default)]
pub struct RootFence(Arc<AtomicU8>, Arc<std::sync::Mutex<()>>);

impl RootFence {
    pub(crate) fn launch_guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.1.lock().expect("launch mutex poisoned")
    }

    pub fn stop(&self) {
        let _launch = self.launch_guard();
        self.0.fetch_or(STOPPED, Ordering::AcqRel);
    }
    pub fn is_stopped(&self) -> bool {
        self.0.load(Ordering::Acquire) & STOPPED != 0
    }
    /// False while writing, or when the root's write could not be confirmed.
    pub fn is_drained(&self) -> bool {
        self.0.load(Ordering::Acquire) & (COMMITTING | UNCONFIRMED) == 0
    }

    fn check(&self) -> Result<()> {
        let state = self.0.load(Ordering::Acquire);
        if state & UNCONFIRMED != 0 {
            Err(error("WORKSPACE_UNKNOWN", "本轮写回未确认，禁止重跑"))
        } else if state & STOPPED != 0 {
            Err(error("WORKSPACE_STOPPED", "本轮已停止，禁止开始或写回"))
        } else {
            Ok(())
        }
    }

    fn enter(&self) -> Result<CommitPermit<'_>> {
        if self
            .0
            .compare_exchange(0, COMMITTING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.check()?;
            return Err(error("WORKSPACE_BUSY", "本轮已有写回在途"));
        }
        Ok(CommitPermit(self))
    }

    fn unconfirmed(&self) {
        self.0.fetch_or(UNCONFIRMED, Ordering::AcqRel);
    }
}

struct CommitPermit<'a>(&'a RootFence);
impl Drop for CommitPermit<'_> {
    fn drop(&mut self) {
        let RootFence(state, _) = self.0;
        state.fetch_and(!COMMITTING, Ordering::Release);
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspacePolicy {
    /// Slash-separated globs; '*' and '?' stay in one component, '**' crosses directories.
    pub write_scope_globs: Vec<String>,
    /// Explicit literal rules, not implicit shell or regexp syntax.
    pub forbidden_patterns: Vec<ForbiddenPattern>,
    pub objective_gates: Vec<ObjectiveGate>,
    pub max_total_tokens: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum ForbiddenPattern {
    PathGlob(String),
    ContentLiteral(String),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum ObjectiveGate {
    FileExists(String),
    FileSha256 {
        path: String,
        sha256: String,
    },
    /// Only the online workbench may convert verified commands to exact content gates.
    CommandExit {
        gate_id: String,
        expected: i32,
    },
}

pub(crate) fn three_way_bytes(
    base: Option<&[u8]>,
    work: Option<&[u8]>,
    live: Option<&[u8]>,
) -> Option<Option<Vec<u8>>> {
    merge::three_way(base, work, live)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PublishMode {
    /// For a trusted runtime path that has separately authorized auto write-back.
    Auto,
    PatchOnly,
}

pub enum FileEdit {
    Write { path: String, bytes: Vec<u8> },
    Delete { path: String },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceStatus {
    Merged,
    Conflict,
    GateFailed,
    Skipped,
    Stopped,
    NoChanges,
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WorkspaceReport {
    pub status: WorkspaceStatus,
    pub patch_id: Option<String>,
    pub sha256: Option<String>,
    pub changed_paths: Vec<String>,
    pub conflicting_paths: Vec<String>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PatchPreview {
    pub report: WorkspaceReport,
    pub patch: String,
    /// The preview exactly describes the live preimage. Application rechecks this under lock.
    pub can_apply: bool,
}

/// Created only by trusted host code from an owner-selected root and its private data directory.
#[derive(Clone)]
pub struct Workspace {
    root: PathBuf,
    root_id: Identity,
    state: PathBuf,
    state_id: Identity,
}

struct LockedWorkspace {
    state: File,
    _root_lock: File,
}

struct Location {
    parent: File,
    parent_id: Identity,
    name: CString,
}

#[derive(Deserialize, Serialize)]
struct Entry {
    path: String,
    parent_id: Identity,
    base_id: Option<Identity>,
    base_sha256: Option<String>,
    work_sha256: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Manifest {
    version: u32,
    root: PathBuf,
    root_id: Identity,
    policy: WorkspacePolicy,
    tokens: u64,
    entries: Vec<Entry>,
    report: WorkspaceReport,
}

#[derive(Deserialize, Serialize)]
struct PendingCommit {
    patch_id: String,
    sha256: String,
    moves: Vec<PendingMove>,
    #[serde(flatten)]
    attempt: ApplyFields,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ApplyAttempt {
    pub apply_id: String,
    pub apply_seq: i64,
    pub review_digest: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApplyFields {
    #[serde(
        default,
        deserialize_with = "present_field",
        skip_serializing_if = "Option::is_none"
    )]
    apply_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "present_field",
        skip_serializing_if = "Option::is_none"
    )]
    apply_seq: Option<i64>,
    #[serde(
        default,
        deserialize_with = "present_field",
        skip_serializing_if = "Option::is_none"
    )]
    review_digest: Option<String>,
}

fn present_field<'de, D, T>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}
impl ApplyFields {
    fn from_attempt(a: Option<&ApplyAttempt>) -> Self {
        a.map_or_else(Self::default, |a| Self {
            apply_id: Some(a.apply_id.clone()),
            apply_seq: Some(a.apply_seq),
            review_digest: Some(a.review_digest.clone()),
        })
    }
    fn attempt(self) -> Result<Option<ApplyAttempt>> {
        match (self.apply_id, self.apply_seq, self.review_digest) {
            (None, None, None) => Ok(None),
            (Some(apply_id), Some(apply_seq), Some(review_digest))
                if apply_seq > 0
                    && uuid::Uuid::parse_str(&apply_id).is_ok()
                    && review_digest.len() == 64
                    && review_digest
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) =>
            {
                Ok(Some(ApplyAttempt {
                    apply_id,
                    apply_seq,
                    review_digest,
                }))
            }
            _ => Err(error("ARTIFACT_INVALID", "写回代次元组不完整")),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct StoredReceipt {
    #[serde(flatten)]
    report: WorkspaceReport,
    #[serde(flatten)]
    attempt: ApplyFields,
}

pub(crate) struct PreparedReview {
    dir: File,
    plan: merge::Plan,
    pub report: WorkspaceReport,
    pub revision: String,
    pub digest: String,
    pub manifest_sha: String,
}

#[derive(Deserialize, Serialize)]
struct PendingMove {
    path: String,
    staged_name: String,
    before_sha256: Option<String>,
    after_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_id: Option<Identity>,
}

pub struct WorkspaceRun {
    workspace: Workspace,
    fence: RootFence,
    policy: WorkspacePolicy,
    mode: PublishMode,
    id: String,
    dir: File,
    entries: Vec<Entry>,
    tokens: u64,
    failures: VecDeque<blake3::Hash>,
    blocked: Option<String>,
}

fn protected_component(part: &str) -> bool {
    part.eq_ignore_ascii_case(".git")
        || part.eq_ignore_ascii_case(".gemini")
        || part.eq_ignore_ascii_case(".swarmbot-workspaces")
        || part.eq_ignore_ascii_case(".swarm-context")
}

pub(crate) fn validate_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.len() > 1024
        || path.contains('\\')
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == ".." || protected_component(p))
    {
        return Err(error(
            "UNSAFE_PATH",
            format!("拒绝非规范相对路径：{path:?}"),
        ));
    }
    Ok(())
}

fn approved_dir(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute()
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(error("UNSAFE_PATH", "授权目录必须是绝对路径，不能含 .."));
    }
    validate_root_spelling(path)?;
    let canonical = std::fs::canonicalize(path)?;
    validate_root_spelling(&canonical)?;
    Ok(canonical)
}

fn validate_root_spelling(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
        || path
            .as_os_str()
            .as_encoded_bytes()
            .split(|b| *b == b'/')
            .any(|c| c == b".")
    {
        return Err(error("UNSAFE_PATH", "授权目录必须是规范绝对路径"));
    }
    let spelling = path
        .to_str()
        .ok_or_else(|| error("UNSAFE_PATH", "工作区与数据目录必须是 UTF-8 路径"))?;
    let system = [
        "/System",
        "/Library",
        "/Applications",
        "/bin",
        "/sbin",
        "/usr",
        "/dev",
        "/private/etc",
        "/private/var/db",
        "/private/var/root",
    ];
    let in_system = system.iter().any(|p| {
        let p = p.to_ascii_lowercase();
        let spelling = spelling.to_ascii_lowercase();
        spelling == p || spelling.starts_with(&(p + "/"))
    });
    let protected = |p: &Path| {
        p.iter()
            .any(|part| part.to_str().is_some_and(protected_component))
    };
    let protects_home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .into_iter()
        .chain(crate::os_proc::real_passwd_home_dir())
        .any(|home| {
            home.starts_with(path)
                || home
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .starts_with(&(spelling.to_ascii_lowercase() + "/"))
                || home.as_os_str().eq_ignore_ascii_case(path.as_os_str())
        });
    if path == Path::new("/") || in_system || protected(path) || protects_home {
        return Err(error(
            "UNSAFE_PATH",
            "拒绝系统根、用户主目录、插件与 Git 元数据目录",
        ));
    }
    Ok(())
}

fn validate_glob(glob: &str) -> Result<()> {
    validate_path(glob)
}

fn matches_glob(pattern: &str, path: &str) -> bool {
    let parts: Vec<_> = path.split('/').collect();
    let mut prev = vec![false; parts.len() + 1];
    prev[0] = true;
    for glob in pattern.split('/') {
        let mut next = vec![false; parts.len() + 1];
        if glob == "**" {
            next[0] = prev[0];
            for i in 1..next.len() {
                next[i] = prev[i] || next[i - 1];
            }
        } else {
            let glob = name(glob);
            for (i, part) in parts.iter().enumerate() {
                next[i + 1] =
                    prev[i] && unsafe { libc::fnmatch(glob.as_ptr(), name(part).as_ptr(), 0) } == 0;
            }
        }
        prev = next;
    }
    prev[parts.len()]
}

impl WorkspacePolicy {
    pub(crate) fn validate(&self) -> Result<()> {
        if self.max_total_tokens == Some(0)
            || [
                self.write_scope_globs.len(),
                self.forbidden_patterns.len(),
                self.objective_gates.len(),
            ]
            .into_iter()
            .any(|len| len > MAX_FILES)
        {
            return Err(error(
                "INVALID_POLICY",
                "预算须大于零，门禁各列表至多 32 条",
            ));
        }
        for glob in &self.write_scope_globs {
            validate_glob(glob)?;
        }
        for pattern in &self.forbidden_patterns {
            match pattern {
                ForbiddenPattern::PathGlob(glob) => validate_glob(glob)?,
                ForbiddenPattern::ContentLiteral(s) if s.is_empty() || s.len() > 1024 => {
                    return Err(error(
                        "INVALID_POLICY",
                        "禁用内容字面量长度必须为 1–1024 字节",
                    ));
                }
                ForbiddenPattern::ContentLiteral(_) => (),
            }
        }
        for gate in &self.objective_gates {
            match gate {
                ObjectiveGate::FileExists(path) => validate_path(path)?,
                ObjectiveGate::FileSha256 { path, sha256 } => {
                    validate_path(path)?;
                    if sha256.len() != 64
                        || !sha256
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                    {
                        return Err(error(
                            "INVALID_POLICY",
                            "文件散列必须为 64 位小写 SHA-256 十六进制字符",
                        ));
                    }
                }
                ObjectiveGate::CommandExit { gate_id, .. }
                    if gate_id.is_empty() || gate_id.len() > 1024 =>
                {
                    return Err(error("INVALID_POLICY", "命令门禁必须有有效的配置标识"));
                }
                ObjectiveGate::CommandExit { .. } => (),
            }
        }
        Ok(())
    }

    pub(crate) fn path_forbidden(&self, path: &str) -> bool {
        self.forbidden_patterns.iter().any(|p| match p {
            ForbiddenPattern::PathGlob(g) => matches_glob(g, path),
            ForbiddenPattern::ContentLiteral(_) => false,
        })
    }

    pub(crate) fn content_forbidden(&self, bytes: &[u8]) -> bool {
        self.forbidden_patterns.iter().any(|p| match p {
            ForbiddenPattern::PathGlob(_) => false,
            ForbiddenPattern::ContentLiteral(s) => {
                !s.is_empty() && bytes.windows(s.len()).any(|w| w == s.as_bytes())
            }
        })
    }

    pub(crate) fn write_allowed(&self, path: &str, bytes: Option<&[u8]>) -> Result<()> {
        if !self.write_scope_globs.iter().any(|g| matches_glob(g, path)) {
            return Err(error("GATE_FAILED", format!("不在写路径白名单：{path}")));
        }
        for pattern in &self.forbidden_patterns {
            let forbidden = match pattern {
                ForbiddenPattern::PathGlob(g) => matches_glob(g, path),
                ForbiddenPattern::ContentLiteral(s) => {
                    bytes.is_some_and(|b| b.windows(s.len()).any(|w| w == s.as_bytes()))
                }
            };
            if forbidden {
                return Err(error("GATE_FAILED", format!("命中禁改规则：{path}")));
            }
        }
        Ok(())
    }

    pub(crate) fn check_objectives<'a>(&self, files: impl Fn(&str) -> Option<&'a [u8]>) -> Result<()> {
        for gate in &self.objective_gates {
            let path = match gate {
                ObjectiveGate::FileExists(path) if files(path).is_some() => continue,
                ObjectiveGate::FileSha256 { path, sha256 }
                    if files(path).is_some_and(|b| sha256_hex(b) == *sha256) =>
                {
                    continue
                }
                ObjectiveGate::FileExists(path) | ObjectiveGate::FileSha256 { path, .. } => path,
                ObjectiveGate::CommandExit { .. } => {
                    return Err(error("GATE_UNPROVEN", "离线内核没有获证命令执行门禁"))
                }
            };
            return Err(error("GATE_FAILED", format!("文件门禁未满足：{path}")));
        }
        Ok(())
    }
}

fn text(bytes: &[u8]) -> Result<&str> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(error("FILE_LIMIT", "只支持至多 512 KiB 的文件"));
    }
    std::str::from_utf8(bytes)
        .ok()
        .filter(|s| !s.contains('\0'))
        .ok_or_else(|| error("UNSUPPORTED_FILE", "离线补丁只支持 UTF-8 文本文件"))
}

fn overlap(a: &Path, a_id: Identity, b: &Path, b_id: Identity) -> Result<bool> {
    for p in a.ancestors() {
        if Identity::of(&fs::open_dir(p)?)? == b_id {
            return Ok(true);
        }
    }
    for p in b.ancestors() {
        if Identity::of(&fs::open_dir(p)?)? == a_id {
            return Ok(true);
        }
    }
    Ok(false)
}

fn entry_name(prefix: &str, idx: usize) -> CString {
    name(&format!("{prefix}-{idx}"))
}
fn digest(bytes: Option<&[u8]>) -> Option<String> {
    bytes.map(sha256_hex)
}
fn contents(s: &Option<Snapshot>) -> Option<&[u8]> {
    s.as_ref().map(|s| s.bytes.as_slice())
}

fn required(dir: &File, file: &std::ffi::CStr, limit: usize) -> Result<Snapshot> {
    fs::read(dir, file, limit)?.ok_or_else(|| error("ARTIFACT_GONE", "工作区工件不存在或已清理"))
}

fn read_version(
    dir: &File,
    prefix: &str,
    idx: usize,
    expected: &Option<String>,
) -> Result<Option<Vec<u8>>> {
    let file = fs::read(dir, &entry_name(prefix, idx), MAX_FILE_BYTES)?;
    if digest(contents(&file)) != *expected {
        return Err(error("ARTIFACT_INVALID", "工件文件散列与清单不符"));
    }
    Ok(file.map(|s| s.bytes))
}

impl Workspace {
    pub fn open(authorized_root: &Path, app_data_dir: &Path) -> Result<Self> {
        Self::open_impl(authorized_root, app_data_dir, true)
    }

    pub(crate) fn open_existing(authorized_root: &Path, app_data_dir: &Path) -> Result<Self> {
        Self::open_impl(authorized_root, app_data_dir, false)
    }

    fn open_impl(authorized_root: &Path, app_data_dir: &Path, create: bool) -> Result<Self> {
        let root = if create {
            approved_dir(authorized_root)?
        } else {
            validate_root_spelling(authorized_root)?;
            authorized_root.to_owned()
        };
        if create && crate::agent::binary().is_some() {
            crate::storage::require_isolated_root(&root).map_err(|e| error(e.code, e.message))?;
        }
        let data = approved_dir(app_data_dir)?;
        let root_dir = fs::open_dir(&root)?;
        let data_dir = fs::open_dir(&data)?;
        let root_id = Identity::of(&root_dir)?;
        let data_id = Identity::of(&data_dir)?;
        if overlap(&root, root_id, &data, data_id)? {
            return Err(error(
                "UNSAFE_DATA_DIR",
                "授权工作区不得与私有应用数据目录重叠",
            ));
        }
        fs::private(&data_dir)?;
        if !root_id.same_volume(data_id) || !fs::apfs(&root_dir)? || !fs::apfs(&data_dir)? {
            return Err(error(
                "COW_UNAVAILABLE",
                "工作区和私有应用数据必须同一 APFS 卷，拒绝裸写",
            ));
        }
        let dir = if create {
            fs::make_dir(&data_dir, STATE, true)?
        } else {
            fs::at_dir(&data_dir, STATE)?
        };
        fs::private(&dir)?;
        let state_id = Identity::of(&dir)?;
        if !state_id.same_volume(root_id) {
            return Err(error("COW_UNAVAILABLE", "工件目录不在工作区 APFS 卷上"));
        }
        Ok(Self {
            root,
            root_id,
            state: data.join(".swarmbot-workspaces"),
            state_id,
        })
    }

    pub fn directory_identity(&self) -> String {
        format!("dev-ino:v1:{}", self.root_id.tag())
    }

    /// Persist alongside the owner-selected path and compare it before admitting a new run.
    pub fn binding_id(&self) -> String {
        sha256_hex(
            format!(
                "swarmbot-workspace-v1\n{}\n{}",
                self.root_id.tag(),
                self.root.display()
            )
            .as_bytes(),
        )
    }

    fn state(&self) -> Result<File> {
        let dir = fs::open_dir(&self.state)?;
        fs::private(&dir)?;
        if Identity::of(&dir)? != self.state_id {
            return Err(error("UNSAFE_DATA_DIR", "应用工件目录身份已改变"));
        }
        Ok(dir)
    }

    fn root(&self) -> Result<File> {
        let dir = fs::open_dir(&self.root)?;
        if Identity::of(&dir)? != self.root_id {
            return Err(error("WORKSPACE_CHANGED", "授权根目录身份已改变"));
        }
        Ok(dir)
    }

    fn locate(&self, path: &str) -> Result<Location> {
        validate_path(path)?;
        let mut parent = self.root()?;
        let mut parts = path.split('/').peekable();
        while let Some(part) = parts.next() {
            let part = name(part);
            if parts.peek().is_none() {
                let parent_id = Identity::of(&parent)?;
                return Ok(Location {
                    parent,
                    parent_id,
                    name: part,
                });
            }
            parent = fs::at_dir(&parent, &part)
                .map_err(|e| error("UNSAFE_PATH", format!("拒绝打开父目录：{e}")))?;
            if !Identity::of(&parent)?.same_volume(self.root_id) {
                return Err(error("UNSAFE_PATH", "拒绝跨卷子目录"));
            }
        }
        unreachable!("validated path has a component")
    }

    fn pending_name(&self) -> CString {
        name(&format!("commit-{}.pending", self.root_id.tag()))
    }

    fn locked(&self) -> Result<LockedWorkspace> {
        let state = self.state()?;
        let root_lock = fs::make_dir(&state, &name(&format!("lock-{}", self.root_id.tag())), true)?;
        fs::lock(&root_lock)?;
        self.root()?;
        for journal_name in [PENDING, self.pending_name().as_c_str()] {
            // Legacy journals have no root in the filename and need the old shared lock for recovery.
            let legacy;
            if journal_name == PENDING {
                match fs::stat_at(&state, PENDING) {
                    Ok(_) => {
                        legacy = self.state()?;
                        fs::lock(&legacy)?;
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e.into()),
                }
            }
            let Some(pending) = fs::read(&state, journal_name, MAX_MANIFEST_BYTES)? else {
                continue;
            };
            let reconcile = || -> Result<()> {
                let journal: PendingCommit = serde_json::from_slice(&pending.bytes)?;
                let attempt = journal.attempt.attempt()?;
                let dir = artifact_dir(&state, &journal.patch_id)?;
                let manifest: Manifest =
                    serde_json::from_slice(&required(&dir, MANIFEST, MAX_MANIFEST_BYTES)?.bytes)?;
                if journal.moves.is_empty()
                    || manifest.report.patch_id.as_deref() != Some(&journal.patch_id)
                    || manifest.report.sha256.as_deref() != Some(&journal.sha256)
                    || matched_receipt(&dir, &manifest.report, attempt.as_ref())?.is_none()
                {
                    return Err(error("WORKSPACE_UNKNOWN", "提交回执与日志不符或缺失"));
                }
                if let Some(a) = attempt {
                    if manifest.root != self.root
                        || manifest.root_id != self.root_id
                        || journal
                            .moves
                            .iter()
                            .map(|m| &m.path)
                            .ne(&manifest.report.changed_paths)
                    {
                        return Err(error("WORKSPACE_UNKNOWN", "写回日志目录或路径不匹配"));
                    }
                    let data = self
                        .state
                        .parent()
                        .ok_or_else(|| error("WORKSPACE_UNKNOWN", "缺私有根"))?;
                    let conn = crate::storage::readonly_connection(data)
                        .map_err(|e| error(e.code, e.message))?;
                    let granted:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM swarm_patch_applies a
                        LEFT JOIN swarm_export_previews p ON p.patch_id=a.patch_ref AND p.turn_id=a.turn_id AND p.sha256=a.expected_sha256
                        LEFT JOIN swarm_assets s ON s.id=a.patch_ref AND s.turn_id=a.turn_id AND s.run_id=a.patch_ref AND s.kind='direct_patch'
                        WHERE a.id=?1 AND a.apply_seq=?2 AND a.review_digest=?3 AND a.patch_ref=?4 AND a.client_apply_id=?4
                           AND a.expected_sha256=?5 AND a.publish_granted=1 AND a.status IN ('starting','applied','unknown')
                           AND (p.identity=?6 OR (json_extract(s.proof_json,'$.directoryIdentity')=?6 AND json_extract(s.proof_json,'$.actor')=a.actor_id)))",
                        rusqlite::params![a.apply_id,a.apply_seq,a.review_digest,journal.patch_id,journal.sha256,self.directory_identity()],|r|r.get(0))
                        .map_err(|_|error("WORKSPACE_UNKNOWN","无法核对持久许可"))?;
                    if !granted {
                        return Err(error("WORKSPACE_UNKNOWN", "写回日志缺持久许可"));
                    }
                    for movement in journal.moves {
                        let entry = manifest
                            .entries
                            .iter()
                            .find(|e| e.path == movement.path)
                            .ok_or_else(|| error("WORKSPACE_UNKNOWN", "日志路径不在原清单"))?;
                        let stage = movement
                            .staged_name
                            .strip_prefix("stage-")
                            .and_then(|s| uuid::Uuid::parse_str(s).ok());
                        if stage.is_none()
                            || movement.parent_id != Some(entry.parent_id)
                            || movement.before_sha256 != entry.base_sha256
                            || movement.after_sha256 != entry.work_sha256
                            || digest(contents(&fs::read(
                                &dir,
                                &name(&movement.staged_name),
                                MAX_FILE_BYTES,
                            )?)) != movement.before_sha256
                        {
                            return Err(error("WORKSPACE_UNKNOWN", "暂存前后像或身份不匹配"));
                        }
                    }
                }
                dir.sync_all()?;
                fs::unlink(&state, journal_name)?;
                state.sync_all()?;
                Ok(())
            };
            reconcile().map_err(|e| {
                error(
                    "WORKSPACE_UNKNOWN",
                    format!("存在未对账提交，已阻止写回；不得自动重试：{e}"),
                )
            })?;
        }
        Ok(LockedWorkspace {
            state,
            _root_lock: root_lock,
        })
    }

    /// Paths are a trusted, explicit manifest of existing parents and writable/gate-read files.
    pub fn begin(
        &self,
        fence: &RootFence,
        policy: WorkspacePolicy,
        mode: PublishMode,
        paths: &[String],
    ) -> Result<WorkspaceRun> {
        self.begin_with_id(fence, policy, mode, paths, new_uuid())
    }

    pub(crate) fn begin_with_id(
        &self,
        fence: &RootFence,
        policy: WorkspacePolicy,
        mode: PublishMode,
        paths: &[String],
        id: String,
    ) -> Result<WorkspaceRun> {
        let items: Vec<(String, Option<Vec<u8>>)> =
            paths.iter().map(|p| (p.clone(), None)).collect();
        self.begin_with_baselines(fence, policy, mode, &items, id, false)
    }

    pub(crate) fn begin_with_frozen_baselines(
        &self,
        fence: &RootFence,
        policy: WorkspacePolicy,
        mode: PublishMode,
        baselines: &[(String, Option<Vec<u8>>)],
        id: String,
    ) -> Result<WorkspaceRun> {
        self.begin_with_baselines(fence, policy, mode, baselines, id, true)
    }

    fn begin_with_baselines(
        &self,
        fence: &RootFence,
        policy: WorkspacePolicy,
        mode: PublishMode,
        items: &[(String, Option<Vec<u8>>)],
        id: String,
        use_frozen_bytes: bool,
    ) -> Result<WorkspaceRun> {
        uuid::Uuid::parse_str(&id).map_err(|_| error("ARTIFACT_INVALID", "无效运行标识"))?;
        fence.check()?;
        policy.validate()?;
        if items.is_empty() || items.len() > MAX_FILES {
            return Err(error(
                "INVALID_WORKSPACE_PLAN",
                "必须提供 1–32 个不重复的相对路径",
            ));
        }
        let mut seen = BTreeSet::new();
        for (p, _) in items {
            if !seen.insert(p) {
                return Err(error(
                    "INVALID_WORKSPACE_PLAN",
                    "必须提供 1–32 个不重复的相对路径",
                ));
            }
        }
        let locked = self.locked()?;
        let dir = fs::make_dir(&locked.state, &name(&id), false)?;
        // Failure leaves no half-built draft behind; the original error is the one reported.
        let built = (|| -> Result<Vec<Entry>> {
            let mut entries = Vec::new();
            let mut identities = Vec::new();
            for (i, (path, frozen)) in items.iter().enumerate() {
                let loc = self.locate(path)?;
                let src = fs::read(&loc.parent, &loc.name, MAX_FILE_BYTES)?;
                if let Some(src) = &src {
                    if identities.contains(&src.id) {
                        return Err(error("UNSAFE_PATH", "多个路径指向同一个文件"));
                    }
                    identities.push(src.id);
                }
                let mut base_sha256 = None;
                if use_frozen_bytes {
                    if src.is_some() != frozen.is_some() {
                        return Err(error("WORKSPACE_CHANGED", "冻结基线的文件存在位已变化"));
                    }
                    if let Some(bytes) = frozen {
                        text(bytes)?;
                        let base_name = entry_name("base", i);
                        fs::atomic_file(&dir, &base_name, bytes)?;
                        let work_name = entry_name("work", i);
                        fs::atomic_file(&dir, &work_name, bytes)?;
                        base_sha256 = Some(sha256_hex(bytes));
                    }
                } else if let Some(src) = &src {
                    text(&src.bytes)?;
                    let base_name = entry_name("base", i);
                    fs::clone_file(&src.file, &dir, &base_name)?;
                    let base = fs::private_clone(&dir, &base_name)?;
                    if base.bytes != src.bytes {
                        return Err(error(
                            "WORKSPACE_CHANGED",
                            format!("冻结基线时源文件变化：{path}"),
                        ));
                    }
                    let work_name = entry_name("work", i);
                    fs::clone_file(&base.file, &dir, &work_name)?;
                    fs::private_clone(&dir, &work_name)?;
                    base_sha256 = Some(sha256_hex(&base.bytes));
                }
                entries.push(Entry {
                    path: path.clone(),
                    parent_id: loc.parent_id,
                    base_id: src.filter(|_| base_sha256.is_some()).map(|s| s.id),
                    work_sha256: base_sha256.clone(),
                    base_sha256,
                });
            }
            dir.sync_all()?;
            fence.check()?;
            Ok(entries)
        })();
        let entries = match built {
            Ok(entries) => entries,
            Err(e) => {
                fs::discard_dir(&locked.state, &name(&id), &dir);
                return Err(e);
            }
        };
        Ok(WorkspaceRun {
            workspace: self.clone(),
            fence: fence.clone(),
            policy,
            mode,
            id,
            dir,
            entries,
            tokens: 0,
            failures: VecDeque::new(),
            blocked: None,
        })
    }

    // A new file has an empty base. Never clone an existing destination into a private draft.
    pub(crate) fn begin_new(
        &self,
        fence: &RootFence,
        policy: WorkspacePolicy,
        mode: PublishMode,
        path: &str,
        id: &str,
        bytes: &[u8],
    ) -> Result<WorkspaceRun> {
        fence.check()?;
        policy.validate()?;
        validate_path(path)?;
        text(bytes)?;
        policy.write_allowed(path, Some(bytes))?;
        if uuid::Uuid::parse_str(id).is_err() {
            return Err(error("ARTIFACT_INVALID", "工件标识无效"));
        }
        let locked = self.locked()?;
        let loc = self.locate(path)?;
        if fs::read(&loc.parent, &loc.name, MAX_FILE_BYTES)?.is_some() {
            return Err(error(
                "DESTINATION_EXISTS",
                "仅能新建文件，不可覆盖已有内容",
            ));
        }
        let dir = fs::make_dir(&locked.state, &name(id), false)?;
        fs::atomic_file(&dir, &entry_name("work", 0), bytes)?;
        Ok(WorkspaceRun {
            workspace: self.clone(),
            fence: fence.clone(),
            policy,
            mode,
            id: id.to_owned(),
            dir,
            entries: vec![Entry {
                path: path.to_owned(),
                parent_id: loc.parent_id,
                base_id: None,
                work_sha256: Some(sha256_hex(bytes)),
                base_sha256: None,
            }],
            tokens: 0,
            failures: VecDeque::new(),
            blocked: None,
        })
    }

    fn load(&self, patch_id: &str) -> Result<(File, Manifest, Snapshot, String)> {
        self.root()?;
        let dir = artifact_dir(&self.state()?, patch_id)?;
        let saved = required(&dir, MANIFEST, MAX_MANIFEST_BYTES)?;
        let manifest: Manifest = serde_json::from_slice(&saved.bytes)?;
        if manifest.version != 1
            || manifest.root_id != self.root_id
            || manifest.root != self.root
            || manifest.report.patch_id.as_deref() != Some(patch_id)
            // The manifest is saved before publication. Only published.json proves a merge.
            || manifest.report.status == WorkspaceStatus::Merged
            || manifest.entries.len() > MAX_FILES
            || manifest.report.changed_paths.iter().ne(manifest
                .entries
                .iter()
                .filter(|e| e.base_sha256 != e.work_sha256)
                .map(|e| &e.path))
        {
            return Err(error(
                "ARTIFACT_INVALID",
                "工件不属于此授权工作区或版本无效",
            ));
        }
        let file = required(&dir, PATCH, MAX_PATCH_BYTES)?;
        if manifest.report.sha256.as_deref() != Some(&sha256_hex(&file.bytes)) {
            return Err(error("ARTIFACT_INVALID", "补丁散列与清单不一致"));
        }
        Ok((dir, manifest, file, sha256_hex(&saved.bytes)))
    }

    pub(crate) fn review_preview(
        &self,
        patch: &str,
        epoch: &str,
    ) -> Result<(PatchPreview, String)> {
        let (dir, manifest, raw, manifest_sha) = self.load(patch)?;
        review::verified_artifact(&dir, &manifest, &raw.bytes, |_, _, _| {})?;
        let rev = review::revision(
            epoch,
            &manifest_sha,
            manifest.report.sha256.as_deref().unwrap_or_default(),
        );
        let report = receipt(&dir, &manifest.report)?.unwrap_or(manifest.report);
        Ok((
            PatchPreview {
                report,
                can_apply: false,
                patch: String::from_utf8(raw.bytes)
                    .map_err(|_| error("ARTIFACT_INVALID", "补丁不是 UTF-8"))?,
            },
            rev,
        ))
    }

    pub(crate) fn prepare_review(
        &self,
        patch: &str,
        epoch: &str,
        scope: &[String],
        current: &WorkspacePolicy,
        context: &[u8],
    ) -> Result<PreparedReview> {
        let (dir, manifest, raw, manifest_sha) = self.load(patch)?;
        review::verified_artifact(&dir, &manifest, &raw.bytes, |_, _, _| {})?;
        if manifest.entries.iter().map(|e| &e.path).ne(scope)
            || !eligible(&manifest.report)
            || receipt(&dir, &manifest.report)?.is_some()
        {
            return Err(error("PATCH_NOT_APPLICABLE", "工件未获整份应用资格"));
        }
        current.validate()?;
        manifest.policy.validate()?;
        if current
            .max_total_tokens
            .is_some_and(|max| manifest.tokens > max)
        {
            return Err(error("TOKEN_BUDGET_EXCEEDED", "原运行超过当前预算"));
        }
        let plan = merge::Plan::build(self, &dir, &manifest, true)?;
        if !plan.conflicts.is_empty() {
            return Err(error("PATCH_STALE", "实时前像已变化"));
        }
        plan.check(current)?;
        plan.check(&manifest.policy)?;
        let revision = review::revision(
            epoch,
            &manifest_sha,
            manifest.report.sha256.as_deref().unwrap_or_default(),
        );
        let digest = plan.review_digest(&revision, context, current)?;
        Ok(PreparedReview {
            dir,
            plan,
            report: manifest.report,
            revision,
            digest,
            manifest_sha,
        })
    }

    pub(crate) fn publish_review(
        &self,
        review: PreparedReview,
        fence: &RootFence,
        attempt: &ApplyAttempt,
        permit: impl FnOnce() -> Result<()>,
    ) -> Result<WorkspaceReport> {
        let locked = self.locked()?;
        if review.digest != attempt.review_digest || receipt(&review.dir, &review.report)?.is_some()
        {
            return Err(error("PATCH_STALE", "审批原件已失效"));
        }
        let original = review
            .report
            .patch_id
            .as_deref()
            .ok_or_else(|| error("ARTIFACT_INVALID", "审批缺少补丁标识"))?;
        merge::publish_with_permit(
            self,
            (&locked.state, &review.dir),
            fence,
            &review.report,
            review.plan,
            Some(attempt),
            || {
                let (dir, manifest, raw, sha) = self.load(original)?;
                if Identity::of(&dir)? != Identity::of(&review.dir)?
                    || sha != review.manifest_sha
                    || manifest.report.sha256 != review.report.sha256
                {
                    return Err(error("PATCH_CHANGED", "许可前工件原件变化"));
                }
                review::verified_artifact(&dir, &manifest, &raw.bytes, |_, _, _| {})?;
                permit()
            },
        )
    }

    pub(crate) fn artifact_identity(&self, patch: &str) -> Result<(String, String)> {
        let (_, manifest, _, digest) = self.load(patch)?;
        let sha = manifest
            .report
            .sha256
            .ok_or_else(|| error("ARTIFACT_INVALID", "补丁无摘要"))?;
        Ok((digest, sha))
    }

    pub(crate) fn reconcile_review(
        &self,
        id: &str,
        sha: &str,
        attempt: Option<&ApplyAttempt>,
    ) -> Result<Option<WorkspaceReport>> {
        let (dir, manifest, patch, _) = self.load(id)?;
        if manifest.report.sha256.as_deref() != Some(sha) {
            return Err(error("ARTIFACT_INVALID", "回执补丁摘要不符"));
        }
        review::verified_artifact(&dir, &manifest, &patch.bytes, |_, _, _| {})?;
        let proof = matched_receipt(&dir, &manifest.report, attempt)?;
        if attempt.is_some() && proof.is_some() && self.has_pending()? {
            let _lock = self.locked()?;
        }
        Ok(proof)
    }

    pub(crate) fn has_pending(&self) -> Result<bool> {
        let state = self.state()?;
        for leaf in [PENDING, self.pending_name().as_c_str()] {
            match fs::stat_at(&state, leaf) {
                Ok(_) => return Ok(true),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(false)
    }

    pub fn preview(&self, patch_id: &str) -> Result<PatchPreview> {
        let (dir, manifest, patch, _) = self.load(patch_id)?;
        let published = receipt(&dir, &manifest.report)?;
        let can_apply = published.is_none()
            && eligible(&manifest.report)
            && self.locked().is_ok_and(|_state| {
                merge::Plan::build(self, &dir, &manifest, true).is_ok_and(|plan| {
                    plan.conflicts.is_empty()
                        && manifest.policy.validate().is_ok()
                        && plan.check(&manifest.policy).is_ok()
                })
            });
        Ok(PatchPreview {
            report: published.unwrap_or(manifest.report),
            patch: String::from_utf8(patch.bytes)
                .map_err(|_| error("ARTIFACT_INVALID", "补丁不是 UTF-8"))?,
            can_apply,
        })
    }

    /// Uses a new explicit owner action, not the old run's privileges. Callers must additionally
    /// bind patch ID to the owner/group/turn and recheck current authorization and stopped status.
    pub fn apply(
        &self,
        fence: &RootFence,
        patch_id: &str,
        expected_sha256: &str,
        confirm: bool,
        current_policy: &WorkspacePolicy,
    ) -> Result<WorkspaceReport> {
        if !confirm {
            return Err(error("CONFIRMATION_REQUIRED", "须先预览并二次确认补丁"));
        }
        fence.check()?;
        current_policy.validate()?;
        let locked = self.locked()?;
        let (dir, manifest, raw, _) = self.load(patch_id)?;
        review::verified_artifact(&dir, &manifest, &raw.bytes, |_, _, _| {})?;
        if manifest.report.sha256.as_deref() != Some(expected_sha256) {
            return Err(error("PATCH_CHANGED", "补丁散列已变化，请重新预览"));
        }
        if let Some(result) = receipt(&dir, &manifest.report)? {
            return Ok(result);
        }
        if !eligible(&manifest.report) {
            return Err(error(
                "PATCH_NOT_APPLICABLE",
                "此补丁只能预览或重新运行，不能应用",
            ));
        }
        manifest.policy.validate()?;
        if current_policy
            .max_total_tokens
            .is_some_and(|max| manifest.tokens > max)
        {
            return Err(error(
                "TOKEN_BUDGET_EXCEEDED",
                "冻结运行的累计 Token 超过当前预算",
            ));
        }
        let plan = merge::Plan::build(self, &dir, &manifest, true)?;
        if !plan.conflicts.is_empty() {
            return Err(error("PATCH_STALE", "实时文件已偏离预览基线，拒绝写回"));
        }
        plan.check(&manifest.policy)?;
        plan.check(current_policy)?;
        merge::publish(self, &locked.state, &dir, fence, &manifest.report, plan)
    }
}

fn artifact_dir(state: &File, id: &str) -> Result<File> {
    if uuid::Uuid::parse_str(id)
        .ok()
        .is_none_or(|uuid| uuid.hyphenated().to_string() != id)
    {
        return Err(error("ARTIFACT_GONE", "无效的补丁引用"));
    }
    let dir = fs::at_dir(state, &name(id)).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            error("ARTIFACT_GONE", "工作区工件不存在或已清理")
        } else {
            e.into()
        }
    })?;
    fs::private(&dir)?;
    if !Identity::of(&dir)?.same_volume(Identity::of(state)?) {
        return Err(error("ARTIFACT_INVALID", "补丁目录不在应用卷上"));
    }
    Ok(dir)
}

fn eligible(report: &WorkspaceReport) -> bool {
    matches!(
        report.status,
        WorkspaceStatus::Skipped | WorkspaceStatus::Conflict
    )
}

fn receipt(dir: &File, report: &WorkspaceReport) -> Result<Option<WorkspaceReport>> {
    Ok(read_receipt(dir, report)?.map(|(report, _)| report))
}
fn matched_receipt(
    dir: &File,
    report: &WorkspaceReport,
    attempt: Option<&ApplyAttempt>,
) -> Result<Option<WorkspaceReport>> {
    let stored = read_receipt(dir, report)?;
    match stored {
        Some((report, stored)) if stored.as_ref() == attempt => Ok(Some(report)),
        Some(_) => Err(error("ARTIFACT_INVALID", "回执审批代次不匹配")),
        None => Ok(None),
    }
}
fn read_receipt(
    dir: &File,
    report: &WorkspaceReport,
) -> Result<Option<(WorkspaceReport, Option<ApplyAttempt>)>> {
    if let Some(file) = fs::read(dir, RECEIPT, MAX_MANIFEST_BYTES)? {
        let StoredReceipt {
            report: stored,
            attempt,
        } = serde_json::from_slice(&file.bytes)?;
        if stored.status != WorkspaceStatus::Merged
            || stored.patch_id != report.patch_id
            || stored.sha256 != report.sha256
            || stored.changed_paths != report.changed_paths
            || !stored.conflicting_paths.is_empty()
        {
            return Err(error("ARTIFACT_INVALID", "补丁确认回执与清单不符"));
        }
        return Ok(Some((stored, attempt.attempt()?)));
    }
    Ok(None)
}

impl WorkspaceRun {
    fn check(&self) -> Result<()> {
        self.fence.check()?;
        if let Some(blocked) = &self.blocked {
            return Err(error("GATE_FAILED", blocked.clone()));
        }
        Ok(())
    }

    fn latch<T>(&mut self, result: Result<T>) -> Result<T> {
        if let Err(e) = &result {
            self.blocked.get_or_insert_with(|| e.to_string());
        }
        result
    }

    /// Called only with trusted runtime telemetry. Offline edits themselves consume zero tokens.
    pub fn account_tokens(&mut self, tokens: u64) -> Result<()> {
        self.check()?;
        let total = self.tokens.checked_add(tokens);
        if total.is_none()
            || self
                .policy
                .max_total_tokens
                .is_some_and(|max| total.unwrap_or(u64::MAX) > max)
        {
            return self.latch(Err(error("TOKEN_BUDGET_EXCEEDED", "累计 Token 超过硬预算")));
        }
        self.tokens = total.expect("checked above");
        Ok(())
    }

    /// Input is the host's stable, non-secret failure identity (not a free-form transcript).
    pub fn record_tool_failure(&mut self, stable_identity: &[u8]) -> Result<()> {
        self.check()?;
        let fingerprint = blake3::hash(stable_identity);
        if self.failures.len() == 8 {
            self.failures.pop_front();
        }
        self.failures.push_back(fingerprint);
        if self.failures.iter().filter(|h| **h == fingerprint).count() >= 3 {
            return self.latch(Err(error(
                "REPEATED_TOOL_FAILURE",
                "最近 8 次失败工具调用中有 3 次同指纹",
            )));
        }
        Ok(())
    }

    pub(crate) fn inputs(&self) -> Result<std::collections::BTreeMap<String, Option<String>>> {
        let mut size = 0;
        let mut inputs = std::collections::BTreeMap::new();
        for (i, e) in self.entries.iter().enumerate() {
            self.check()?;
            let bytes = read_version(&self.dir, "base", i, &e.base_sha256)?;
            let content = bytes.as_deref().map(text).transpose()?;
            size += content.map_or(0, str::len);
            if size > 96 * 1024 || content.is_some_and(crate::attachments::may_contain_credentials)
            {
                return Err(error(
                    "WORKSPACE_INPUT_BLOCKED",
                    "文件合计超过 96 KiB 或含疑似凭据，未发送。",
                ));
            }
            inputs.insert(e.path.clone(), content.map(str::to_owned));
        }
        Ok(inputs)
    }

    // Collect the whole private batch even after a policy rejection. finish() cannot publish it.
    pub(crate) fn stage_proposal(&mut self, path: String, bytes: Vec<u8>) -> Result<()> {
        self.fence.check()?;
        match self.edit_private(FileEdit::Write { path, bytes }) {
            Err(e) if e.code == "GATE_FAILED" => Ok(()),
            result => result,
        }
    }
    pub(crate) fn stage_edit(&mut self, edit: FileEdit) -> Result<()> {
        self.fence.check()?;
        match self.edit_private(edit) {
            Err(e) if e.code == "GATE_FAILED" => Ok(()),
            result => result,
        }
    }
    pub fn edit(&mut self, edit: FileEdit) -> Result<()> {
        self.check()?;
        self.edit_private(edit)
    }
    fn edit_private(&mut self, edit: FileEdit) -> Result<()> {
        let result = (|| {
            let (path, bytes) = match edit {
                FileEdit::Write { path, bytes } => (path, Some(bytes)),
                FileEdit::Delete { path } => (path, None),
            };
            validate_path(&path)?;
            let permission = self.policy.write_allowed(&path, bytes.as_deref());
            let i = self
                .entries
                .iter()
                .position(|e| e.path == path)
                .ok_or_else(|| error("GATE_FAILED", format!("目标不在冻结清单：{path}")))?;
            let work_name = entry_name("work", i);
            if let Some(bytes) = &bytes {
                text(bytes)?;
                fs::atomic_file(&self.dir, &work_name, bytes)?;
            } else if self.entries[i].work_sha256.is_some() {
                fs::unlink(&self.dir, &work_name)?;
                self.dir.sync_all()?;
            }
            self.entries[i].work_sha256 = digest(bytes.as_deref());
            // Preserve the attempted diff in the private clone. A denial latches before any publication.
            permission
        })();
        self.latch(result)
    }

    pub fn finish(self) -> Result<WorkspaceReport> {
        self.finish_sealed(|_, _| Ok(()))
    }

    pub(crate) fn finish_sealed(
        self,
        seal: impl FnMut(&WorkspaceReport, Option<&str>) -> Result<()>,
    ) -> Result<WorkspaceReport> {
        self.finish_sealed_with_permit(seal, || Ok(()))
    }

    pub(crate) fn finish_sealed_with_permit(
        self,
        mut seal: impl FnMut(&WorkspaceReport, Option<&str>) -> Result<()>,
        permit: impl FnOnce() -> Result<()>,
    ) -> Result<WorkspaceReport> {
        let mut report = WorkspaceReport {
            status: WorkspaceStatus::Unknown,
            patch_id: None,
            sha256: None,
            changed_paths: Vec::new(),
            conflicting_paths: Vec::new(),
            reason: None,
        };
        let mut patch = String::new();
        let mut candidates = Vec::new();
        for (i, entry) in self.entries.iter().enumerate() {
            let base = read_version(&self.dir, "base", i, &entry.base_sha256)?;
            let work = read_version(&self.dir, "work", i, &entry.work_sha256)?;
            if base != work {
                merge::append_patch(&mut patch, &entry.path, base.as_deref(), work.as_deref())?;
                report.changed_paths.push(entry.path.clone());
            }
            candidates.push(work);
        }
        let gates = self.policy.check_objectives(|path| {
            self.entries
                .iter()
                .position(|e| e.path == path)
                .and_then(|i| candidates[i].as_deref())
        });
        if self.fence.is_stopped() {
            report.status = WorkspaceStatus::Stopped;
        } else if let Some(blocked) = self.blocked.or_else(|| gates.err().map(|e| e.to_string())) {
            report.status = WorkspaceStatus::GateFailed;
            report.reason = Some(blocked);
        } else if patch.is_empty() {
            report.status = WorkspaceStatus::NoChanges;
        } else if self.mode == PublishMode::PatchOnly {
            report.status = WorkspaceStatus::Skipped;
        }
        if patch.is_empty() {
            if report.status == WorkspaceStatus::NoChanges {
                seal(&report, None)?;
            }
            return Ok(report);
        }
        report.patch_id = Some(self.id);
        report.sha256 = Some(sha256_hex(patch.as_bytes()));
        drop(candidates);
        fs::atomic_file(&self.dir, PATCH, patch.as_bytes())?;
        let mut manifest = Manifest {
            version: 1,
            root: self.workspace.root.clone(),
            root_id: self.workspace.root_id,
            policy: self.policy,
            tokens: self.tokens,
            entries: self.entries,
            report,
        };
        let mut plan = None;
        let mut locked_workspace = None;
        if manifest.report.status == WorkspaceStatus::Unknown {
            match self.workspace.locked().and_then(|lock| {
                let plan = merge::Plan::build(&self.workspace, &self.dir, &manifest, false)?;
                Ok((lock, plan))
            }) {
                Ok((lock, candidate)) if candidate.conflicts.is_empty() => {
                    if let Err(e) = candidate.check(&manifest.policy) {
                        manifest.report.status = WorkspaceStatus::GateFailed;
                        manifest.report.reason = Some(e.to_string());
                    } else {
                        locked_workspace = Some(lock);
                        plan = Some(candidate);
                    }
                }
                Ok((_, candidate)) => {
                    manifest.report.status = WorkspaceStatus::Conflict;
                    manifest.report.conflicting_paths = candidate.conflicts;
                }
                Err(e) => {
                    manifest.report.reason = Some(e.to_string());
                }
            }
        }
        if self.fence.is_stopped() {
            manifest.report.status = WorkspaceStatus::Stopped;
        }
        let bytes = serde_json::to_vec(&manifest)?;
        fs::atomic_file(&self.dir, MANIFEST, &bytes)?;
        seal(&manifest.report, Some(&sha256_hex(&bytes)))?;
        if manifest.report.status == WorkspaceStatus::Unknown {
            if let (Some(plan), Some(locked)) = (plan, locked_workspace) {
                let mut permit_denied = false;
                match merge::publish_with_permit(
                    &self.workspace,
                    (&locked.state, &self.dir),
                    &self.fence,
                    &manifest.report,
                    plan,
                    None,
                    || permit().inspect_err(|_| permit_denied = true),
                ) {
                    Ok(report) => return Ok(report),
                    Err(e) => {
                        manifest.report.reason = Some(e.to_string());
                        if !permit_denied && e.code == "WORKSPACE_STOPPED" {
                            manifest.report.status = WorkspaceStatus::Stopped;
                        }
                        let bytes = serde_json::to_vec(&manifest)?;
                        fs::atomic_file(&self.dir, MANIFEST, &bytes)?;
                        seal(&manifest.report, Some(&sha256_hex(&bytes)))?;
                        // A denied permit is a known refusal: record why, then report it.
                        if permit_denied {
                            return Err(e);
                        }
                    }
                }
            }
        }
        Ok(manifest.report)
    }
}
