//! Mandatory APFS CoW sandbox isolation and serial three-way merge queue for writable agents.
use super::fs::{self, name, Identity};
use super::{
    error, protected_component, text, validate_path, FileEdit, PublishMode, Result, RootFence,
    Workspace, WorkspacePolicy, WorkspaceReport, WorkspaceStatus, MAX_FILES, MAX_FILE_BYTES,
};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ContextAttachmentEntry {
    pub required: bool,
    pub asset_id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct ContextPatchEntry {
    pub seq: i64,
    pub run_id: String,
    pub patch_id: String,
    pub sender_name: String,
    pub changed_paths: Vec<String>,
}

pub struct SandboxContextSpec<'a> {
    pub data_dir: &'a Path,
    pub scope_label: &'a str,
    pub messages_jsonl: &'a str,
    pub message_count: usize,
    pub attachments: &'a [ContextAttachmentEntry],
    pub patches: &'a [ContextPatchEntry],
}

pub struct SandboxChange {
    pub path: String,
    pub base: Option<Vec<u8>>,
    pub edit: FileEdit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeKind {
    File,
    Symlink,
    Other,
}

struct TreeNode {
    kind: NodeKind,
    abs: PathBuf,
    len: u64,
    nlink: u64,
    mode: u32,
    ino: u64,
}

pub struct ApfsCowSandbox {
    workspace: Workspace,
    run_id: String,
    sandbox_dir: PathBuf,
    base_dir: PathBuf,
    work_dir: PathBuf,
    pub(crate) tokens: u64,
}

impl ApfsCowSandbox {
    pub fn create(
        data_dir: &Path,
        real_root: &Path,
        expected_identity: &str,
        run_id: &str,
    ) -> Result<Self> {
        Self::create_with_cloner(data_dir, real_root, expected_identity, run_id, apfs_clone_dir)
    }

    pub fn create_from_overlay(
        data_dir: &Path,
        real_root: &Path,
        overlay: &TurnStagingOverlay,
        expected_identity: &str,
        run_id: &str,
    ) -> Result<Self> {
        // A clone must never observe a partially applied multi-file stage.
        let snapshot = overlay.inner.read().expect("turn staging lock poisoned");
        Self::create_with_source_and_cloner(
            data_dir,
            real_root,
            Some(
                snapshot
                    .inputs
                    .get(run_id)
                    .map(PathBuf::as_path)
                    .or(snapshot.stage_base.as_deref())
                    .unwrap_or(&overlay.overlay_dir),
            ),
            expected_identity,
            run_id,
            apfs_clone_dir,
        )
    }

    /// Test-friendly constructor that allows injecting a clone failure without runtime env hooks.
    pub fn create_with_cloner<F>(
        data_dir: &Path,
        real_root: &Path,
        expected_identity: &str,
        run_id: &str,
        cloner: F,
    ) -> Result<Self>
    where
        F: Fn(&Path, &Path) -> io::Result<()>,
    {
        Self::create_with_source_and_cloner(
            data_dir,
            real_root,
            None,
            expected_identity,
            run_id,
            cloner,
        )
    }

    fn create_with_source_and_cloner<F>(
        data_dir: &Path,
        real_root: &Path,
        overlay_source: Option<&Path>,
        expected_identity: &str,
        run_id: &str,
        cloner: F,
    ) -> Result<Self>
    where
        F: Fn(&Path, &Path) -> io::Result<()>,
    {
        if uuid::Uuid::parse_str(run_id)
            .ok()
            .is_none_or(|u| u.hyphenated().to_string() != run_id)
        {
            return Err(error("ARTIFACT_INVALID", "无效沙箱运行标识"));
        }

        let workspace = Workspace::open(real_root, data_dir).map_err(|e| {
            if e.code == "COW_UNAVAILABLE" {
                error("ZEROGROKD_REQUIRED", e.message)
            } else {
                e
            }
        })?;
        let tag = workspace.root_id.tag();
        if expected_identity != tag && expected_identity != workspace.directory_identity() {
            return Err(error("WORKSPACE_CHANGED", "工作区目录身份已变化，请重新绑定"));
        }

        let data_fd = fs::open_dir(workspace.state.parent().ok_or_else(|| {
            error("UNSAFE_DATA_DIR", "缺少应用私有数据目录")
        })?)?;
        fs::private(&data_fd)?;
        let sandboxes_fd = fs::make_dir(&data_fd, c"sandboxes", true)?;
        let sandbox_fd = fs::make_dir(&sandboxes_fd, &name(run_id), false)?;
        let data_canonical = workspace
            .state
            .parent()
            .ok_or_else(|| error("UNSAFE_DATA_DIR", "缺少应用私有数据目录"))?;
        let sandbox_dir = data_canonical.join("sandboxes").join(run_id);
        let base_dir = sandbox_dir.join("base");
        let work_dir = sandbox_dir.join("work");
        let clone_root = overlay_source.unwrap_or(workspace.root.as_path());

        let init = (|| -> Result<()> {
            let root_fd = workspace.root()?;
            if !fs::apfs(&root_fd)? || !fs::apfs(&sandbox_fd)? {
                return Err(error(
                    "ZEROGROKD_REQUIRED",
                    "工作区或沙箱不在 APFS 卷上，拒绝裸写",
                ));
            }
            cloner(clone_root, &base_dir).map_err(|e| {
                error(
                    "ZEROGROKD_REQUIRED",
                    format!("APFS clonefile 创建基准副本失败，拒绝复制降级与裸写：{e}"),
                )
            })?;
            cloner(&base_dir, &work_dir).map_err(|e| {
                error(
                    "ZEROGROKD_REQUIRED",
                    format!("APFS clonefile 创建工作副本失败，拒绝复制降级与裸写：{e}"),
                )
            })?;
            strip_git_locks(&work_dir);
            Ok(())
        })();

        if let Err(err) = init {
            let _ = std::fs::remove_dir_all(&sandbox_dir);
            return Err(err);
        }

        Ok(Self {
            workspace,
            run_id: run_id.to_owned(),
            tokens: 0,
            sandbox_dir,
            base_dir,
            work_dir,
        })
    }

    pub fn workspace(&self) -> &Workspace {
        &self.workspace
    }

    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    pub fn work_dir(&self) -> &Path {
        &self.work_dir
    }

    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    pub fn scratch_dir(&self) -> PathBuf {
        self.sandbox_dir.join("scratch")
    }

    /// Mounts a read-only (`0444` files inside `0700` removable directories) `.swarm-context/` view
    /// inside `work_dir`, hard-linking verified `0444` immutable staging files from `data_dir/assets/context_ro/`
    /// so `data_dir/assets/attachments/<sha>/chunk-NNNN.txt` stays `0600` and isolated from sandbox `chmod`.
    pub fn mount_context_view(&self, spec: &SandboxContextSpec<'_>) -> Result<()> {
        let ctx_root = self.work_dir.join(".swarm-context");
        if let Ok(meta) = std::fs::symlink_metadata(&ctx_root) {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                std::fs::remove_file(&ctx_root)?;
            } else {
                std::fs::remove_dir_all(&ctx_root)?;
            }
        }
        create_dir_0700(&ctx_root)?;
        let att_root = ctx_root.join("attachments");
        let turns_root = ctx_root.join("turns");
        create_dir_0700(&att_root)?;
        create_dir_0700(&turns_root)?;

        let assets_dir = spec.data_dir.join("assets");
        create_dir_0700(&assets_dir)?;
        let ro_cache = assets_dir.join("context_ro");
        create_dir_0700(&ro_cache)?;

        let mut mounted_atts = Vec::new();
        for item in spec.attachments {
            let full_text = match crate::attachments::read_attachment_full(spec.data_dir, &item.asset_id) {
                Ok(text) => text,
                Err(e) if item.required => return Err(error(e.code, e.message)),
                Err(_) => continue, // Historical assets can be evicted by the quota.
            };
            let sha = &item.asset_id[4..];
            let ro_full = ro_cache.join(format!("att-{sha}.txt"));
            ensure_verified_ro_file(&ro_full, full_text.as_bytes(), Some(sha))?;
            let rel_full = format!(".swarm-context/attachments/att-{sha}.txt");
            hard_link_or_copy_ro(&ro_full, &att_root.join(format!("att-{sha}.txt")))?;

            let ro_chunk_dir = ro_cache.join(format!("att-{sha}"));
            let dst_chunk_dir = att_root.join(format!("att-{sha}"));
            create_dir_0700(&ro_chunk_dir)?;
            create_dir_0700(&dst_chunk_dir)?;
            let chunks = crate::attachments::split_utf8_chunks(&full_text, crate::attachments::ATTACHMENT_CHUNK_BYTES);
            let chunk_count = chunks.len();
            for (idx, chunk_text) in chunks.iter().enumerate() {
                let cname = format!("chunk-{idx:04}.txt");
                let ro_chunk = ro_chunk_dir.join(&cname);
                let chunk_sha = crate::sha256_hex(chunk_text.as_bytes());
                ensure_verified_ro_file(&ro_chunk, chunk_text.as_bytes(), Some(&chunk_sha))?;
                hard_link_or_copy_ro(&ro_chunk, &dst_chunk_dir.join(&cname))?;
            }
            mounted_atts.push((
                item.asset_id.clone(),
                item.name.clone(),
                full_text.len(),
                chunk_count.max(1),
                rel_full,
            ));
        }

        let mut mounted_patches = Vec::new();
        for p in spec.patches {
            if !crate::attachments::safe_component(&p.patch_id) {
                continue;
            }
            let src_patch = spec
                .data_dir
                .join(".swarmbot-workspaces")
                .join(&p.patch_id)
                .join("changes.patch");
            let Ok(meta) = std::fs::symlink_metadata(&src_patch) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > 8 * 1024 * 1024 {
                continue;
            }
            let Ok(patch_bytes) = std::fs::read(&src_patch) else {
                continue;
            };
            let patch_sha = crate::sha256_hex(&patch_bytes);
            let ro_patch = ro_cache.join(format!("patch-{}.patch", p.patch_id));
            ensure_verified_ro_file(&ro_patch, &patch_bytes, Some(&patch_sha))?;
            let fname = format!("seq-{:04}-{}.patch", p.seq.max(0), p.patch_id);
            hard_link_or_copy_ro(&ro_patch, &turns_root.join(&fname))?;
            mounted_patches.push((
                p.seq,
                p.sender_name.clone(),
                p.patch_id.clone(),
                p.changed_paths.join(", "),
                format!(".swarm-context/turns/{fname}"),
            ));
        }

        write_ro_file(&ctx_root.join("messages.jsonl"), spec.messages_jsonl.as_bytes())?;

        let mut index = String::new();
        index.push_str("# Swarm Shared Context (Read-Only View)\n\n");
        index.push_str(&format!("- Scope: `{}`\n", spec.scope_label));
        index.push_str(&format!(
            "- Full Message Ledger: `.swarm-context/messages.jsonl` ({} entries, chronological, unclipped)\n",
            spec.message_count
        ));
        index.push_str("- Notice: Files under `.swarm-context/` are read-only (`0444`) and excluded from workspace merge.\n\n");
        index.push_str("## Attachments\n");
        if mounted_atts.is_empty() {
            index.push_str("- (none)\n");
        } else {
            for (aid, name, bytes, chunks, rel) in &mounted_atts {
                index.push_str(&format!(
                    "- `{aid}` ({name}, {bytes} bytes, {chunks} chunk(s)): `{rel}`\n"
                ));
            }
        }
        index.push_str("\n## Historical Patches\n");
        if mounted_patches.is_empty() {
            index.push_str("- (none)\n");
        } else {
            for (seq, sender, pid, paths, rel) in &mounted_patches {
                index.push_str(&format!(
                    "- seq `{seq}` by `{sender}` (patch `{pid}`, files: `{paths}`): `{rel}`\n"
                ));
            }
        }
        write_ro_file(&ctx_root.join("INDEX.md"), index.as_bytes())?;
        Ok(())
    }

    pub fn collect_changes(&self) -> Result<Vec<SandboxChange>> {
        Self::compare_trees(&self.base_dir, &self.work_dir)
    }

    fn compare_trees(base_dir: &Path, work_dir: &Path) -> Result<Vec<SandboxChange>> {
        let mut base = BTreeMap::new();
        let mut work = BTreeMap::new();
        collect_tree(base_dir, Path::new(""), &mut base, &mut { TREE_ENTRIES })?;
        collect_tree(work_dir, Path::new(""), &mut work, &mut { TREE_ENTRIES })?;

        let all_paths: BTreeSet<String> = base.keys().chain(work.keys()).cloned().collect();
        let mut changes = Vec::new();
        for rel in all_paths {
            match (base.get(&rel), work.get(&rel)) {
                (Some(b), Some(w)) => {
                    if b.kind == NodeKind::Symlink || w.kind == NodeKind::Symlink {
                        let same_link = b.kind == NodeKind::Symlink
                            && w.kind == NodeKind::Symlink
                            && std::fs::read_link(&b.abs)? == std::fs::read_link(&w.abs)?;
                        if !same_link {
                            return Err(error(
                                "UNSAFE_PATH",
                                format!("拒绝在沙箱中修改符号链接：{rel}"),
                            ));
                        }
                        continue;
                    }
                    if b.kind != NodeKind::File || w.kind != NodeKind::File {
                        return Err(error("UNSAFE_PATH", format!("拒绝特殊文件类型：{rel}")));
                    }
                    // Untouched files (including >512 KiB assets or hardlinks in the repo) are ignored.
                    if b.len == w.len && files_equal_streaming(&b.abs, b, &w.abs, w)? {
                        continue;
                    }
                    validate_path(&rel)?;
                    let base_bytes = read_checked_file(&b.abs, b, &rel)?;
                    let work_bytes = read_checked_file(&w.abs, w, &rel)?;
                    text(&base_bytes)?;
                    text(&work_bytes)?;
                    changes.push(SandboxChange {
                        path: rel.clone(),
                        base: Some(base_bytes),
                        edit: FileEdit::Write {
                            path: rel,
                            bytes: work_bytes,
                        },
                    });
                }
                (None, Some(w)) => {
                    if w.kind == NodeKind::Symlink {
                        return Err(error(
                            "UNSAFE_PATH",
                            format!("拒绝在沙箱中创建符号链接：{rel}"),
                        ));
                    }
                    if w.kind != NodeKind::File {
                        return Err(error("UNSAFE_PATH", format!("拒绝特殊文件类型：{rel}")));
                    }
                    validate_path(&rel)?;
                    let work_bytes = read_checked_file(&w.abs, w, &rel)?;
                    text(&work_bytes)?;
                    changes.push(SandboxChange {
                        path: rel.clone(),
                        base: None,
                        edit: FileEdit::Write {
                            path: rel,
                            bytes: work_bytes,
                        },
                    });
                }
                (Some(b), None) => {
                    if b.kind == NodeKind::Symlink {
                        return Err(error(
                            "UNSAFE_PATH",
                            format!("拒绝在沙箱中删除符号链接：{rel}"),
                        ));
                    }
                    if b.kind != NodeKind::File {
                        return Err(error("UNSAFE_PATH", format!("拒绝特殊文件类型：{rel}")));
                    }
                    validate_path(&rel)?;
                    let base_bytes = read_checked_file(&b.abs, b, &rel)?;
                    text(&base_bytes)?;
                    changes.push(SandboxChange {
                        path: rel.clone(),
                        base: Some(base_bytes),
                        edit: FileEdit::Delete { path: rel },
                    });
                }
                (None, None) => {}
            }
            if changes.len() > MAX_FILES {
                return Err(error(
                    "INVALID_WORKSPACE_PLAN",
                    format!("单次沙箱变更超过 {MAX_FILES} 个文件上限"),
                ));
            }
        }
        Ok(changes)
    }

    pub(crate) fn verify_base(&self, path: &str, expected: &str) -> Result<()> {
        validate_path(path)?;
        for dir in [&self.base_dir, &self.work_dir] {
            if read_tree_optional_file(dir, path)?
                .as_deref()
                .map(crate::sha256_hex)
                .as_deref()
                != Some(expected)
            {
                return Err(error("STALE", "受控修改的沙箱文件已变化"));
            }
        }
        Ok(())
    }
    pub(crate) fn apply_verified(&self, path: &str, expected: &str, bytes: &[u8]) -> Result<()> {
        self.verify_base(path, expected)?;
        apply_overlay_file(&self.work_dir, path, Some(bytes))?;
        if read_tree_optional_file(&self.work_dir, path)?.as_deref() != Some(bytes) {
            return Err(error("GATE_FAILED", "沙箱候选校验失败"));
        }
        Ok(())
    }

    pub fn collect_edits(&self) -> Result<Vec<FileEdit>> {
        Ok(self.collect_changes()?.into_iter().map(|c| c.edit).collect())
    }

    pub fn cleanup(self) {
        let _ = std::fs::remove_dir_all(&self.sandbox_dir);
    }
}

pub struct SerialMergeQueue;

impl SerialMergeQueue {
    pub fn merge_sandbox(
        workspace: &Workspace,
        fence: &RootFence,
        policy: WorkspacePolicy,
        mode: PublishMode,
        run_id: &str,
        changes: Vec<SandboxChange>,
    ) -> Result<WorkspaceReport> {
        if changes.is_empty() {
            return Ok(WorkspaceReport {
                status: WorkspaceStatus::NoChanges,
                patch_id: None,
                sha256: None,
                changed_paths: Vec::new(),
                conflicting_paths: Vec::new(),
                reason: None,
            });
        }
        let baselines: Vec<(String, Option<Vec<u8>>)> = changes
            .iter()
            .map(|c| (c.path.clone(), c.base.clone()))
            .collect();
        let draft = workspace.begin_with_frozen_baselines(
            fence,
            policy,
            mode,
            &baselines,
            run_id.to_owned(),
        )?;
        Self::finish_with_permit(draft, changes, |_, _| Ok(()), || Ok(()))
    }

    pub(crate) fn finish_with_permit(
        mut draft: super::WorkspaceRun,
        changes: Vec<SandboxChange>,
        seal: impl FnMut(&WorkspaceReport, Option<&str>) -> Result<()>,
        permit: impl FnOnce() -> Result<()>,
    ) -> Result<WorkspaceReport> {
        for change in changes {
            draft.stage_edit(change.edit)?;
        }
        draft.finish_sealed_with_permit(seal, permit)
    }
}

type PreimageEntry = (String, Option<Vec<u8>>);

pub struct TurnReadonlyView {
    dir: PathBuf,
}

impl TurnReadonlyView {
    pub fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for TurnReadonlyView {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[derive(Default)]
struct StagingState {
    staged_runs: Vec<String>,
    required_changes: BTreeSet<String>,
    stage_base: Option<PathBuf>,
    inputs: BTreeMap<String, PathBuf>,
    blocked: Option<WorkspaceReport>,
    closed: bool,
}

impl StagingState {
    fn block(&mut self, reason: Option<String>) {
        self.blocked.get_or_insert_with(|| WorkspaceReport {
            status: WorkspaceStatus::Skipped,
            reason,
            patch_id: None,
            sha256: None,
            changed_paths: Vec::new(),
            conflicting_paths: Vec::new(),
        });
    }
}

/// Per-turn APFS CoW staging overlay (`data_dir/staging/turn-<turn_id>/`) enabling Stage 2+
/// agents to inherit Stage 1's modified workspace tree while keeping user `real_root` untouched
/// until atomic turn-end `SerialMergeQueue` publication.
pub struct TurnStagingOverlay {
    workspace: Workspace,
    turn_dir: PathBuf,
    base_dir: PathBuf,
    overlay_dir: PathBuf,
    frozen_scope: Option<Vec<PreimageEntry>>,
    inner: std::sync::RwLock<StagingState>,
}

impl Drop for TurnStagingOverlay {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.turn_dir);
    }
}

impl TurnStagingOverlay {
    pub fn create(
        data_dir: &Path,
        real_root: &Path,
        expected_identity: &str,
        turn_id: &str,
    ) -> Result<Self> {
        if !crate::attachments::safe_component(turn_id) {
            return Err(error("ARTIFACT_INVALID", "无效轮次暂存标识"));
        }
        let workspace = Workspace::open(real_root, data_dir).map_err(|e| {
            if e.code == "COW_UNAVAILABLE" {
                error("ZEROGROKD_REQUIRED", e.message)
            } else {
                e
            }
        })?;
        let tag = workspace.root_id.tag();
        if expected_identity != tag && expected_identity != workspace.directory_identity() {
            return Err(error("WORKSPACE_CHANGED", "工作区目录身份已变化，请重新绑定"));
        }
        let data_canonical = workspace
            .state
            .parent()
            .ok_or_else(|| error("UNSAFE_DATA_DIR", "缺少应用私有数据目录"))?;
        let data_fd = fs::open_dir(data_canonical)?;
        fs::private(&data_fd)?;
        let staging_fd = fs::make_dir(&data_fd, c"staging", true)?;
        let folder = format!("turn-{turn_id}");
        let turn_fd = fs::make_dir(&staging_fd, &name(&folder), false)?;
        let turn_dir = data_canonical.join("staging").join(&folder);
        let base_dir = turn_dir.join("base");
        let overlay_dir = turn_dir.join("overlay");

        let init = (|| -> Result<()> {
            let root_fd = workspace.root()?;
            if !fs::apfs(&root_fd)? || !fs::apfs(&turn_fd)? {
                return Err(error(
                    "ZEROGROKD_REQUIRED",
                    "工作区或暂存目录不在 APFS 卷上，拒绝裸写",
                ));
            }
            apfs_clone_dir(&workspace.root, &base_dir).map_err(|e| {
                error(
                    "ZEROGROKD_REQUIRED",
                    format!("APFS clonefile 创建轮次暂存基准失败：{e}"),
                )
            })?;
            strip_git_locks(&base_dir);
            apfs_clone_dir(&base_dir, &overlay_dir).map_err(|e| {
                error(
                    "ZEROGROKD_REQUIRED",
                    format!("APFS clonefile 创建轮次暂存叠加层失败：{e}"),
                )
            })?;
            strip_git_locks(&overlay_dir);
            Ok(())
        })();
        if let Err(e) = init {
            let _ = std::fs::remove_dir_all(&turn_dir);
            return Err(e);
        }
        Ok(Self {
            workspace,
            turn_dir,
            base_dir,
            overlay_dir,
            frozen_scope: None,
            inner: std::sync::RwLock::new(StagingState::default()),
        })
    }

    pub fn with_frozen_scope(mut self, scope: Option<Vec<PreimageEntry>>) -> Self {
        self.frozen_scope = scope;
        self
    }

    pub fn workspace(&self) -> &Workspace {
        &self.workspace
    }

    pub fn staged_runs(&self) -> Vec<String> {
        self.inner
            .read()
            .expect("turn staging lock poisoned")
            .staged_runs
            .clone()
    }

    pub(crate) fn block_publication(&self, reason: &str) {
        self.inner
            .write()
            .expect("turn staging lock poisoned")
            .block(Some(reason.to_owned()));
    }

    // Branches never clone the live aggregate. Replay only the exact accepted
    // dependency files into a private clone of the turn base.
    pub(crate) fn prepare_input(
        &self,
        run: &str,
        dependencies: &BTreeMap<String, Option<String>>,
    ) -> Result<()> {
        let mut guard = self.inner.write().expect("turn staging lock poisoned");
        if guard.closed || guard.blocked.is_some() {
            return Err(error("WORKSPACE_STOPPED", "本轮暂存不可用"));
        }
        let source = if dependencies.is_empty() {
            self.base_dir.clone()
        } else {
            let dst = self.turn_dir.join(format!("input-{}", crate::new_uuid()));
            apfs_clone_dir(&self.base_dir, &dst)
                .map_err(|e| error("ZEROGROKD_REQUIRED", format!("APFS 依赖基线克隆失败：{e}")))?;
            for (path, expected) in dependencies {
                let bytes = match expected {
                    Some(digest) => {
                        read_tree_optional_file(&self.turn_dir, &format!("version-{digest}"))?
                    }
                    None => None,
                };
                if &bytes.as_deref().map(crate::sha256_hex) != expected {
                    return Err(error("STALE", "上游文件版本已变化"));
                }
                apply_overlay_file(&dst, path, bytes.as_deref())?;
            }
            dst
        };
        guard.inputs.insert(run.to_owned(), source);
        Ok(())
    }

    pub(crate) fn inherit_input(&self, parent: &str, child: &str) -> Result<()> {
        let mut guard = self.inner.write().expect("turn staging lock poisoned");
        if guard.closed || guard.blocked.is_some() {
            return Err(error("WORKSPACE_STOPPED", "本轮暂存不可用"));
        }
        if let Some(source) = guard.inputs.get(parent).cloned() {
            guard.inputs.insert(child.to_owned(), source);
        }
        Ok(())
    }

    pub(crate) fn versions(
        &self,
        paths: &[String],
        base: bool,
    ) -> Result<BTreeMap<String, Option<String>>> {
        let guard = self.inner.read().expect("turn staging lock poisoned");
        if guard.closed || guard.blocked.is_some() {
            return Err(error("WORKSPACE_STOPPED", "本轮暂存不可用"));
        }
        let source = if base {
            &self.base_dir
        } else {
            &self.overlay_dir
        };
        paths
            .iter()
            .map(|p| {
                let bytes = read_tree_optional_file(source, p)?;
                let version = bytes.as_deref().map(crate::sha256_hex);
                if !base {
                    if let Some(digest) = &version {
                        // Save by content, not by path. A later dependent writer
                        // may legitimately replace this file before a sibling starts.
                        let frozen = self.turn_dir.join(format!("version-{digest}"));
                        if !frozen.exists() {
                            apfs_clone_dir(&source.join(p), &frozen).map_err(|e| {
                                error("ZEROGROKD_REQUIRED", format!("无法冻结依赖文件：{e}"))
                            })?;
                        }
                    }
                }
                Ok((p.clone(), version))
            })
            .collect()
    }

    pub(crate) fn verification_inputs(&self) -> Result<Vec<PreimageEntry>> {
        let guard = self.inner.read().expect("turn staging lock poisoned");
        if guard.closed || guard.blocked.is_some() {
            return Err(error("WORKSPACE_STOPPED", "本轮暂存不可用"));
        }
        self.check_inputs()?;
        self.frozen_scope.iter().flatten().map(|(path, _)| {
            Ok((path.clone(), read_tree_optional_file(&self.overlay_dir, path)?))
        }).collect()
    }

    pub(crate) fn net_changed_paths(&self) -> Result<Vec<String>> {
        let guard = self.inner.read().expect("turn staging lock poisoned");
        if guard.closed || guard.blocked.is_some() {
            return Err(error("WORKSPACE_STOPPED", "本轮暂存不可用"));
        }
        Ok(ApfsCowSandbox::compare_trees(&self.base_dir, &self.overlay_dir)?
            .into_iter()
            .map(|c| c.path)
            .collect())
    }

    pub(crate) fn read_paths(&self, paths: &[String]) -> Result<BTreeMap<String, Option<Vec<u8>>>> {
        let guard = self.inner.read().expect("turn staging lock poisoned");
        if guard.closed || guard.blocked.is_some() {
            return Err(error("WORKSPACE_STOPPED", "本轮暂存不可用"));
        }
        paths
            .iter()
            .map(|p| Ok((p.clone(), read_tree_optional_file(&self.overlay_dir, p)?)))
            .collect()
    }

    pub(crate) fn check_inputs(&self) -> Result<()> {
        for (path, frozen) in self.frozen_scope.iter().flatten() {
            if &read_tree_optional_file(&self.base_dir, path)? != frozen
                || &read_tree_optional_file(&self.workspace.root, path)? != frozen
            {
                return Err(error("STALE", format!("已授权输入发生变化：{path}")));
            }
        }
        Ok(())
    }

    // Parallel siblings must see the same preimage even when one worker starts late.
    pub fn begin_stage(&self, parallel: bool) -> Result<()> {
        let mut guard = self.inner.write().expect("turn staging lock poisoned");
        guard.stage_base = if !parallel {
            None
        } else if guard.staged_runs.is_empty() {
            Some(self.base_dir.clone())
        } else {
            let path = self.turn_dir.join(format!("stage-{}", crate::new_uuid()));
            apfs_clone_dir(&self.overlay_dir, &path)
                .map_err(|e| error("ZEROGROKD_REQUIRED", format!("APFS 阶段基线克隆失败：{e}")))?;
            Some(path)
        };
        Ok(())
    }

    pub fn create_readonly_view(&self, run_id: &str) -> Result<Option<TurnReadonlyView>> {
        if !crate::attachments::safe_component(run_id) {
            return Err(error("ARTIFACT_INVALID", "无效只读视图标识"));
        }
        let guard = self.inner.read().expect("turn staging lock poisoned");
        if guard.staged_runs.is_empty()
            && guard.stage_base.is_none()
            && !guard.inputs.contains_key(run_id)
        {
            return Ok(None);
        }
        let views_root = self.turn_dir.join("ro_views");
        create_dir_0700(&views_root)?;
        let view_dir = views_root.join(format!("view-{run_id}"));
        let source = guard
            .inputs
            .get(run_id)
            .map(PathBuf::as_path)
            .or(guard.stage_base.as_deref())
            .unwrap_or(&self.overlay_dir);
        apfs_clone_dir(source, &view_dir).map_err(|e| {
            error(
                "ZEROGROKD_REQUIRED",
                format!("APFS clonefile 创建只读暂存视图失败：{e}"),
            )
        })?;
        Ok(Some(TurnReadonlyView { dir: view_dir }))
    }

    pub fn stage_run_changes(
        &self,
        sb: &ApfsCowSandbox,
        policy: &WorkspacePolicy,
        frozen_scope: Option<&[PreimageEntry]>,
        fence: &RootFence,
        edits: Vec<SandboxChange>,
        seal: impl FnMut(&WorkspaceReport, Option<&str>) -> Result<()>,
    ) -> Result<(WorkspaceReport, bool)> {
        let mut guard = self.inner.write().expect("turn staging lock poisoned");
        if guard.closed {
            return Err(error("WORKSPACE_STOPPED", "本轮暂存已结束"));
        }
        let required = guard.inputs.contains_key(sb.run_id());
        if required {
            for edit in &edits {
                let initial = read_tree_optional_file(&self.base_dir, &edit.path)?;
                let work = match &edit.edit {
                    FileEdit::Write { bytes, .. } => Some(bytes.as_slice()),
                    FileEdit::Delete { .. } => None,
                };
                let pinned = policy.objective_gates.iter().any(|g| matches!(g,
                    super::ObjectiveGate::FileSha256 {path, ..} if path == &edit.path));
                if !pinned && (work == initial.as_deref()
                    || !preserves_predecessor(initial.as_deref(), edit.base.as_deref(), work))
                {
                    let reason = format!("后继覆盖了前驱修改，缺少最终版本门禁：{}", edit.path);
                    guard.block(Some(reason.clone()));
                    return Err(error("GATE_FAILED", reason));
                }
                guard.required_changes.insert(edit.path.clone());
            }
        }
        let result = self.merge_run(sb, policy, frozen_scope, fence, edits, seal);
        // A rejected branch (including a peer) vetoes publication of the whole turn.
        match &result {
            Ok((_, true)) => {
                guard.staged_runs.push(sb.run_id().to_owned());
            }
            Ok((report, false)) if report.status == WorkspaceStatus::NoChanges => {}
            Ok((report, false)) if report.status == WorkspaceStatus::GateFailed => {
                guard.block(report.reason.clone());
            }
            Ok((report, false)) => {
                guard.blocked.get_or_insert_with(|| report.clone());
            }
            Err(e) => guard.block(Some(e.to_string())),
        }
        result
    }

    fn merge_run(
        &self,
        sb: &ApfsCowSandbox,
        policy: &WorkspacePolicy,
        frozen_scope: Option<&[PreimageEntry]>,
        fence: &RootFence,
        edits: Vec<SandboxChange>,
        mut seal: impl FnMut(&WorkspaceReport, Option<&str>) -> Result<()>,
    ) -> Result<(WorkspaceReport, bool)> {
        if edits.is_empty() {
            let report = WorkspaceReport {
                status: WorkspaceStatus::NoChanges,
                patch_id: None,
                sha256: None,
                changed_paths: Vec::new(),
                conflicting_paths: Vec::new(),
                reason: None,
            };
            seal(&report, None)?;
            return Ok((report, false));
        }

        let mut initial_baselines = Vec::with_capacity(edits.len());
        let mut merged_targets: Vec<(String, Option<Vec<u8>>)> = Vec::with_capacity(edits.len());
        let mut raw_edits_from_initial = Vec::with_capacity(edits.len());
        let mut conflicts = Vec::new();

        let effective_scope = frozen_scope.or(self.frozen_scope.as_deref());
        for edit in edits {
            validate_path(&edit.path)?;
            let init_base = read_tree_optional_file(&self.base_dir, &edit.path)?;
            if let Some(scope) = effective_scope {
                if !scope
                    .iter()
                    .any(|(p, b)| p == &edit.path && b == &init_base)
                {
                    return Err(error("GATE_FAILED", "修改超出冻结范围或基线已变化"));
                }
                if matches!(
                    &edit.edit,
                    FileEdit::Write { bytes, .. }
                        if std::str::from_utf8(bytes).is_ok_and(crate::attachments::may_contain_credentials)
                ) {
                    return Err(error("GATE_FAILED", "产物可能包含凭据"));
                }
            }
            let work_opt = match &edit.edit {
                FileEdit::Write { bytes, .. } => Some(bytes.as_slice()),
                FileEdit::Delete { .. } => None,
            };
            let overlay_live = read_tree_optional_file(&self.overlay_dir, &edit.path)?;
            match super::three_way_bytes(edit.base.as_deref(), work_opt, overlay_live.as_deref()) {
                Some(merged) => {
                    if let Some(ref bytes) = merged {
                        text(bytes)?;
                    }
                    merged_targets.push((edit.path.clone(), merged));
                }
                None => {
                    conflicts.push(edit.path.clone());
                }
            }
            initial_baselines.push((edit.path.clone(), init_base.clone()));
            raw_edits_from_initial.push(SandboxChange {
                path: edit.path,
                base: init_base,
                edit: edit.edit,
            });
        }

        let stage_policy = WorkspacePolicy {
            write_scope_globs: policy.write_scope_globs.clone(),
            forbidden_patterns: policy.forbidden_patterns.clone(),
            objective_gates: Vec::new(),
            max_total_tokens: policy.max_total_tokens,
        };

        let manifest_baselines: &[PreimageEntry] =
            effective_scope.unwrap_or(initial_baselines.as_slice());

        if !conflicts.is_empty() {
            let mut draft = sb.workspace().begin_with_frozen_baselines(
                fence,
                stage_policy,
                PublishMode::PatchOnly,
                manifest_baselines,
                sb.run_id().to_owned(),
            )?;
            draft.account_tokens(sb.tokens)?;
            let mut report =
                SerialMergeQueue::finish_with_permit(draft, raw_edits_from_initial, &mut seal, || {
                    Ok(())
                })?;
            report.status = WorkspaceStatus::Conflict;
            report.conflicting_paths = conflicts;
            report.reason = Some("同轮并行暂存层三路合并冲突".into());
            return Ok((report, false));
        }

        let overlay_changes: Vec<SandboxChange> = initial_baselines
            .iter()
            .zip(&merged_targets)
            .map(|((path, ibase), (_, target))| SandboxChange {
                path: path.clone(),
                base: ibase.clone(),
                edit: match target {
                    Some(bytes) => FileEdit::Write {
                        path: path.clone(),
                        bytes: bytes.clone(),
                    },
                    None => FileEdit::Delete { path: path.clone() },
                },
            })
            .collect();

        let mut draft = sb.workspace().begin_with_frozen_baselines(
            fence,
            stage_policy,
            PublishMode::PatchOnly,
            manifest_baselines,
            sb.run_id().to_owned(),
        )?;
        draft.account_tokens(sb.tokens)?;
        let report =
            SerialMergeQueue::finish_with_permit(draft, overlay_changes, seal, || Ok(()))?;
        // A later stage can undo a prior edit. Its patch against the turn base is
        // empty, but the overlay still has to receive the reversion.
        if !matches!(
            report.status,
            WorkspaceStatus::Skipped | WorkspaceStatus::NoChanges
        ) {
            return Ok((report, false));
        }

        for (path, target) in &merged_targets {
            apply_overlay_file(&self.overlay_dir, path, target.as_deref())?;
        }
        let has_patch = report.status == WorkspaceStatus::Skipped;
        Ok((report, has_patch))
    }

    pub fn commit_to_real_root(
        &self,
        fence: &RootFence,
        policy: WorkspacePolicy,
        frozen_scope: Option<&[PreimageEntry]>,
        permit: impl FnOnce() -> Result<()>,
    ) -> Result<(WorkspaceReport, Vec<String>)> {
        self.commit_metered(fence, policy, frozen_scope, 0, permit)
    }

    pub(crate) fn commit_metered(
        &self,
        fence: &RootFence,
        policy: WorkspacePolicy,
        frozen_scope: Option<&[PreimageEntry]>,
        tokens: u64,
        permit: impl FnOnce() -> Result<()>,
    ) -> Result<(WorkspaceReport, Vec<String>)> {
        let mut guard = self.inner.write().expect("turn staging lock poisoned");
        if guard.closed {
            return Err(error("WORKSPACE_STOPPED", "本轮暂存已结束"));
        }
        guard.closed = true;
        if let Some(report) = &guard.blocked {
            return Ok((report.clone(), guard.staged_runs.clone()));
        }
        if !guard.inputs.is_empty() {
            self.check_inputs()?;
        }
        if guard.staged_runs.is_empty() {
            return Ok((
                WorkspaceReport {
                    status: WorkspaceStatus::NoChanges,
                    patch_id: None,
                    sha256: None,
                    changed_paths: Vec::new(),
                    conflicting_paths: Vec::new(),
                    reason: None,
                },
                Vec::new(),
            ));
        }
        let net_changes = ApfsCowSandbox::compare_trees(&self.base_dir, &self.overlay_dir)?;
        // The ledger requires a surviving contribution from every staged v4 writer.
        // Check this before publishing any sibling, including an unrelated one.
        if guard.required_changes.iter().any(|path| !net_changes.iter().any(|c| &c.path == path)) {
            return Err(error("GATE_FAILED", "必要成员的文件改动已被后继任务撤回"));
        }
        if net_changes.is_empty() {
            return Ok((
                WorkspaceReport {
                    status: WorkspaceStatus::NoChanges,
                    patch_id: None,
                    sha256: None,
                    changed_paths: Vec::new(),
                    conflicting_paths: Vec::new(),
                    reason: None,
                },
                guard.staged_runs.clone(),
            ));
        }
        let effective_scope = frozen_scope.or(self.frozen_scope.as_deref());
        if let Some(scope) = effective_scope {
            for edit in &net_changes {
                if !scope
                    .iter()
                    .any(|(p, b)| p == &edit.path && b == &edit.base)
                {
                    return Err(error("GATE_FAILED", "修改超出冻结范围或基线已变化"));
                }
                if matches!(
                    &edit.edit,
                    FileEdit::Write { bytes, .. }
                        if std::str::from_utf8(bytes).is_ok_and(crate::attachments::may_contain_credentials)
                ) {
                    return Err(error("GATE_FAILED", "产物可能包含凭据"));
                }
            }
        }
        let net_baselines: Vec<PreimageEntry> = if effective_scope.is_none() {
            net_changes
                .iter()
                .map(|c| (c.path.clone(), c.base.clone()))
                .collect()
        } else {
            Vec::new()
        };
        let baselines = effective_scope.unwrap_or(net_baselines.as_slice());
        let mut draft = self.workspace.begin_with_frozen_baselines(
            fence,
            policy,
            PublishMode::Auto,
            baselines,
            crate::new_uuid(),
        )?;
        draft.account_tokens(tokens)?;
        let report = SerialMergeQueue::finish_with_permit(draft, net_changes, |_, _| Ok(()), permit)?;
        Ok((report, guard.staged_runs.clone()))
    }
}

// Compare edit scripts against the same turn base. Additional edits may shift
// line numbers, but must not silently drop a predecessor's insertions or deletions.
fn preserves_predecessor(base: Option<&[u8]>, prior: Option<&[u8]>, next: Option<&[u8]>) -> bool {
    use super::review::{compute_bounded_myers, BoundedDiff, EditLine};
    if base == prior || prior == next {
        return true;
    }
    let (Some(prior), Some(next)) = (prior, next) else {
        return false;
    };
    type Change<'a> = (usize, Option<&'a [u8]>);
    fn changes<'a>(base: Option<&[u8]>, bytes: &'a [u8]) -> Option<Vec<Change<'a>>> {
        let BoundedDiff::Counted { edits, .. } = compute_bounded_myers(base, Some(bytes)) else {
            return None;
        };
        let mut old = 0;
        let mut lines = bytes.split_inclusive(|b| *b == b'\n');
        let mut result = Vec::new();
        for op in edits {
            match op {
                EditLine::Equal => {
                    lines.next()?;
                    old += 1;
                }
                EditLine::Delete => {
                    result.push((old, None));
                    old += 1;
                }
                EditLine::Insert => result.push((old, Some(lines.next()?))),
            }
        }
        Some(result)
    }
    let (Some(required), Some(actual)) = (changes(base, prior), changes(base, next)) else {
        return false;
    };
    let mut remaining = actual.iter();
    required.iter().all(|item| remaining.any(|v| v == item))
}

fn read_tree_optional_file(root: &Path, rel: &str) -> Result<Option<Vec<u8>>> {
    validate_path(rel)?;
    let mut cur = root.to_path_buf();
    let parts: Vec<&str> = rel.split('/').collect();
    for &dir_part in &parts[..parts.len().saturating_sub(1)] {
        cur.push(dir_part);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) => {
                if m.file_type().is_symlink() || !m.is_dir() {
                    return Err(error("UNSAFE_PATH", format!("暂存树父路径异常：{rel}")));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    }
    cur.push(parts[parts.len() - 1]);
    let meta = match std::fs::symlink_metadata(&cur) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(error("UNSAFE_PATH", format!("暂存树目标不是普通文件：{rel}")));
    }
    let node = TreeNode {
        kind: NodeKind::File,
        abs: cur.clone(),
        len: meta.len(),
        nlink: meta.nlink(),
        mode: meta.mode(),
        ino: meta.ino(),
    };
    let bytes = read_checked_file(&cur, &node, rel)?;
    text(&bytes)?;
    Ok(Some(bytes))
}

fn apply_overlay_file(overlay_root: &Path, rel: &str, content: Option<&[u8]>) -> Result<()> {
    use std::io::Write;
    validate_path(rel)?;
    let parts: Vec<&str> = rel.split('/').collect();
    let mut cur = overlay_root.to_path_buf();
    for &dir_part in &parts[..parts.len().saturating_sub(1)] {
        cur.push(dir_part);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) => {
                if m.file_type().is_symlink() || !m.is_dir() {
                    return Err(error("UNSAFE_PATH", format!("暂存目录存在符号链接或非目录：{rel}")));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if content.is_none() {
                    return Ok(());
                }
                std::fs::DirBuilder::new().mode(0o755).create(&cur)?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    let target = cur.join(parts[parts.len() - 1]);
    if let Ok(existing) = std::fs::symlink_metadata(&target) {
        if existing.file_type().is_symlink() || !existing.is_file() {
            return Err(error("UNSAFE_PATH", format!("拒绝覆盖暂存层非普通文件：{rel}")));
        }
    }
    match content {
        Some(bytes) => {
            text(bytes)?;
            let tmp = cur.join(format!(".ovl-tmp-{}", crate::new_uuid()));
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(bytes)?;
            if let Err(e) = std::fs::rename(&tmp, &target) {
                let _ = std::fs::remove_file(&tmp);
                return Err(e.into());
            }
        }
        None => match std::fs::remove_file(&target) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        },
    }
    Ok(())
}

pub fn cleanup_orphan_staging(data_dir: &Path) {
    let staging_dir = data_dir.join("staging");
    let Ok(meta) = std::fs::symlink_metadata(&staging_dir) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } {
        return;
    }
    let _ = std::fs::set_permissions(&staging_dir, std::fs::Permissions::from_mode(0o700));
    let Ok(entries) = std::fs::read_dir(&staging_dir) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().as_bytes().starts_with(b"turn-") {
            continue;
        }
        let p = entry.path();
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if m.is_dir() {
            let _ = std::fs::remove_dir_all(&p);
        }
    }
}

pub(crate) fn apfs_clone_dir(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        if dst.exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "clone target already exists",
            ));
        }
        let c_src = CString::new(src.as_os_str().as_bytes()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "interior NUL in src path")
        })?;
        let c_dst = CString::new(dst.as_os_str().as_bytes()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "interior NUL in dst path")
        })?;
        if unsafe { libc::clonefile(c_src.as_ptr(), c_dst.as_ptr(), 0) } == 0 {
            return Ok(());
        }
        Err(io::Error::last_os_error())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (src, dst);
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

fn strip_git_locks(work_dir: &Path) {
    let git_dir = work_dir.join(".git");
    let Ok(meta) = std::fs::symlink_metadata(&git_dir) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }
    for lock in ["index.lock", "HEAD.lock"] {
        let candidate = git_dir.join(lock);
        if let Ok(m) = std::fs::symlink_metadata(&candidate) {
            if m.is_file() {
                let _ = std::fs::remove_file(candidate);
            }
        }
    }
}

fn should_skip_dir(name: &str) -> bool {
    // Local CodeGraph indexes, sockets, and read-only `.swarm-context` views never publish back to user cwd.
    protected_component(name)
        || name.eq_ignore_ascii_case(".codegraph")
        || name.eq_ignore_ascii_case(".swarm-context")
        || matches!(name, "node_modules" | "target")
}

fn create_dir_0700(path: &Path) -> Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(error("UNSAFE_PATH", "上下文视图目录不能是符号链接"));
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn write_ro_file(dest: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let parent = dest
        .parent()
        .ok_or_else(|| error("UNSAFE_PATH", "缺少上下文文件父目录"))?;
    let tmp = parent.join(format!(".ro-tmp-{}", crate::new_uuid()));
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(bytes)?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o444))?;
    if let Err(e) = std::fs::rename(&tmp, dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

fn ensure_verified_ro_file(cache_path: &Path, expected_bytes: &[u8], expected_sha: Option<&str>) -> Result<()> {
    let reusable = std::fs::symlink_metadata(cache_path).ok().is_some_and(|m| {
        !m.file_type().is_symlink()
            && m.is_file()
            && (m.mode() & 0o777 == 0o444)
            && m.len() == expected_bytes.len() as u64
            && std::fs::read(cache_path).ok().is_some_and(|cur| {
                if let Some(sha) = expected_sha {
                    crate::sha256_hex(&cur) == sha
                } else {
                    cur == expected_bytes
                }
            })
    });
    if reusable {
        return Ok(());
    }
    write_ro_file(cache_path, expected_bytes)
}

fn hard_link_or_copy_ro(ro_src: &Path, dst: &Path) -> Result<()> {
    if let Ok(existing) = std::fs::symlink_metadata(dst) {
        if existing.file_type().is_symlink() || existing.is_file() {
            let _ = std::fs::remove_file(dst);
        }
    }
    match std::fs::hard_link(ro_src, dst) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            let bytes = std::fs::read(ro_src)?;
            write_ro_file(dst, &bytes)
        }
        Err(e) => Err(e.into()),
    }
}

// shortcut: fixed per-tree walk budget (entries and depth); raise or make configurable if real repos hit it.
const TREE_ENTRIES: usize = 200_000;
const TREE_DEPTH: usize = 64;

fn collect_tree(
    root: &Path,
    rel_prefix: &Path,
    out: &mut BTreeMap<String, TreeNode>,
    budget: &mut usize,
) -> Result<()> {
    if rel_prefix.components().count() > TREE_DEPTH {
        return Err(error("FILE_LIMIT", "沙箱目录层级过深"));
    }
    let cur = if rel_prefix.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel_prefix)
    };
    let mut entries: Vec<_> = std::fs::read_dir(&cur)?.collect::<std::result::Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        *budget = budget
            .checked_sub(1)
            .ok_or_else(|| error("FILE_LIMIT", "沙箱文件数量超过扫描上限"))?;
        let name_os = entry.file_name();
        let name_str = name_os
            .to_str()
            .ok_or_else(|| error("UNSAFE_PATH", "沙箱包含非 UTF-8 文件名"))?;
        let rel_path = if rel_prefix.as_os_str().is_empty() {
            PathBuf::from(name_str)
        } else {
            rel_prefix.join(name_str)
        };
        let rel_str = rel_path
            .to_str()
            .ok_or_else(|| error("UNSAFE_PATH", "沙箱包含非 UTF-8 路径"))?
            .to_owned();
        let abs = entry.path();
        let meta = std::fs::symlink_metadata(&abs)?;
        // Check symlink_metadata before skipping build/internal directories so a symlink
        // masquerading as `.build`, `node_modules`, or `target` still triggers UNSAFE_PATH.
        if !meta.file_type().is_symlink()
            && meta.is_dir()
            && (should_skip_dir(name_str)
                || (rel_prefix.as_os_str().is_empty()
                    && matches!(name_str, ".build" | ".swiftpm")))
        {
            continue;
        }
        if meta.file_type().is_symlink() {
            out.insert(
                rel_str,
                TreeNode {
                    kind: NodeKind::Symlink,
                    abs,
                    len: 0,
                    nlink: meta.nlink(),
                    mode: meta.mode(),
                    ino: meta.ino(),
                },
            );
        } else if meta.is_dir() {
            collect_tree(root, &rel_path, out, budget)?;
        } else if meta.is_file() {
            out.insert(
                rel_str,
                TreeNode {
                    kind: NodeKind::File,
                    abs,
                    len: meta.len(),
                    nlink: meta.nlink(),
                    mode: meta.mode(),
                    ino: meta.ino(),
                },
            );
        } else {
            out.insert(
                rel_str,
                TreeNode {
                    kind: NodeKind::Other,
                    abs,
                    len: 0,
                    nlink: meta.nlink(),
                    mode: meta.mode(),
                    ino: meta.ino(),
                },
            );
        }
    }
    Ok(())
}

fn open_regular_nofollow(path: &Path, expected_ino: u64, rel: &str) -> Result<(File, Metadata)> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)?;
    let actual = f.metadata()?;
    if !actual.is_file() || actual.ino() != expected_ino {
        return Err(error(
            "WORKSPACE_CHANGED",
            format!("读取时沙箱文件变化：{rel}"),
        ));
    }
    Ok((f, actual))
}

fn files_equal_streaming(
    base_path: &Path,
    base_node: &TreeNode,
    work_path: &Path,
    work_node: &TreeNode,
) -> Result<bool> {
    let (mut f1, m1) = open_regular_nofollow(base_path, base_node.ino, "base")?;
    let (mut f2, m2) = open_regular_nofollow(work_path, work_node.ino, "work")?;
    if m1.len() != m2.len() {
        return Ok(false);
    }
    let mut buf1 = [0u8; 64 * 1024];
    let mut buf2 = [0u8; 64 * 1024];
    loop {
        let n1 = f1.read(&mut buf1)?;
        let n2 = f2.read(&mut buf2)?;
        if n1 != n2 {
            return Ok(false);
        }
        if n1 == 0 {
            return Ok(true);
        }
        if buf1[..n1] != buf2[..n2] {
            return Ok(false);
        }
    }
}

fn read_checked_file(path: &Path, node: &TreeNode, rel: &str) -> Result<Vec<u8>> {
    if node.nlink != 1 || node.mode & 0o6000 != 0 {
        return Err(error("UNSAFE_PATH", format!("拒绝硬链接或特权文件：{rel}")));
    }
    if node.len > MAX_FILE_BYTES as u64 {
        return Err(error(
            "FILE_LIMIT",
            format!("沙箱文件超过 512 KiB 上限：{rel}"),
        ));
    }
    let (mut f, actual) = open_regular_nofollow(path, node.ino, rel)?;
    if actual.nlink() != 1 || actual.mode() & 0o6000 != 0 {
        return Err(error("UNSAFE_PATH", format!("拒绝硬链接或特权文件：{rel}")));
    }
    let mut bytes = Vec::with_capacity(actual.len() as usize);
    (&mut f)
        .take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(error(
            "FILE_LIMIT",
            format!("沙箱文件超过 512 KiB 上限：{rel}"),
        ));
    }
    Ok(bytes)
}

/// Helper to create a 0700 private subdir for non-macOS test checks or private staging.
#[allow(dead_code)]
fn ensure_private_dir(path: &Path) -> io::Result<File> {
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => (),
    }
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let meta = dir.metadata()?;
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o777 != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unsafe sandbox dir permissions",
        ));
    }
    let _ = (dir.as_raw_fd(), Identity::of(&dir)?);
    Ok(dir)
}

#[test]
fn local_indexes_are_not_publishable_changes() {
    assert!(should_skip_dir(".codegraph"));
    assert!(should_skip_dir(".swarm-context"));
    assert!(validate_path(".swarm-context/INDEX.md").is_err());
    assert!(!should_skip_dir("src"));
    assert!(!should_skip_dir("daemon.sock"));
    assert!(!should_skip_dir("codegraph.db"));
    if let Some(dir) = std::env::var_os("SWARM_EXISTING_COW_PAIR").map(PathBuf::from) {
        let work = std::env::var_os("SWARM_COW_WORK_TREE")
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.join("work"));
        let changes = ApfsCowSandbox::compare_trees(&dir.join("base"), &work).unwrap();
        assert!(changes.iter().all(|edit| !edit.path.split('/').any(should_skip_dir)));
        println!("Compared existing CoW pair, {} publishable changes", changes.len());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn late_sibling_inherits_its_dependency_version_not_the_latest_writer() {
    let root = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("sb-versions-{}", crate::new_uuid()));
    let data = root.join("data");
    let repo = root.join("repo");
    for d in [&root, &data, &repo] {
        create_dir_0700(d).unwrap();
    }
    let path = "contract.rs";
    let first = include_bytes!("../workbench/run/native.rs");
    let second = include_bytes!("../workbench/run/context.rs");
    std::fs::write(repo.join(path), first).unwrap();
    let id = Workspace::open(&repo, &data).unwrap().directory_identity();
    let overlay = TurnStagingOverlay::create(&data, &repo, &id, &crate::new_uuid()).unwrap();
    let one = overlay.versions(&[path.to_owned()], false).unwrap();
    apply_overlay_file(&overlay.overlay_dir, path, Some(second)).unwrap();
    let two = overlay.versions(&[path.to_owned()], false).unwrap();
    assert_ne!(one, two);
    for (version, expected) in [(&one, first.as_slice()), (&two, second.as_slice())] {
        let run = crate::new_uuid();
        overlay.prepare_input(&run, version).unwrap();
        let view = overlay.create_readonly_view(&run).unwrap().unwrap();
        assert_eq!(std::fs::read(view.path().join(path)).unwrap(), expected);
    }
    assert_eq!(std::fs::read(repo.join(path)).unwrap(), first);
    drop(overlay);
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn reverted_v4_predecessor_vetoes_unrelated_sibling_before_publication() {
    let root = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(crate::new_uuid());
    let data = root.join("data");
    let repo = root.join("repo");
    for dir in [&root, &data, &repo] {
        create_dir_0700(dir).unwrap();
    }
    let original = include_bytes!("../workbench/run/native.rs").as_slice();
    let changed = include_bytes!("../workbench/run/context.rs").as_slice();
    std::fs::write(repo.join("native.rs"), original).unwrap();
    let id = Workspace::open(&repo, &data).unwrap().directory_identity();
    let overlay = TurnStagingOverlay::create(&data, &repo, &id, &crate::new_uuid()).unwrap();
    let policy = WorkspacePolicy {
        write_scope_globs: vec!["*.rs".into()],
        ..WorkspacePolicy::default()
    };
    let fence = RootFence::default();
    let mut deps = BTreeMap::new();
    for revert in [false, true] {
        let run = crate::new_uuid();
        overlay.prepare_input(&run, &deps).unwrap();
        let sb = ApfsCowSandbox::create_from_overlay(&data, &repo, &overlay, &id, &run).unwrap();
        if revert {
            assert_eq!(
                std::fs::read(sb.work_dir().join("native.rs")).unwrap(),
                changed
            );
            std::fs::write(sb.work_dir().join("context.rs"), changed).unwrap();
        }
        std::fs::write(
            sb.work_dir().join("native.rs"),
            if revert { original } else { changed },
        )
        .unwrap();
        let edits = sb.collect_changes().unwrap();
        let stage = overlay.stage_run_changes(&sb, &policy, None, &fence, edits, |_, _| Ok(()));
        sb.cleanup();
        if revert {
            assert_eq!(stage.unwrap_err().code, "GATE_FAILED");
            // A third writer cannot mask the lost delivery with a new unrelated change.
            assert!(overlay.prepare_input(&crate::new_uuid(), &deps).is_err());
        } else {
            assert!(stage.unwrap().1);
            deps = overlay.versions(&["native.rs".into()], false).unwrap();
        }
    }
    let (report,_) = overlay.commit_to_real_root(&fence,policy,None,||panic!("unexpected write permit")).unwrap();
    assert_eq!(report.status,WorkspaceStatus::Skipped);
    assert!(report.reason.unwrap().contains("覆盖了前驱修改"));
    assert_eq!(std::fs::read(repo.join("native.rs")).unwrap(), original);
    assert!(!repo.join("context.rs").exists());
    drop(overlay);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_unrelated_edit_on_the_same_path_cannot_hide_a_lost_function() {
    let lines: Vec<_> = include_bytes!("../workbench/run/native.rs")
        .split_inclusive(|b| *b == b'\n')
        .take(12)
        .collect();
    let base = lines[..4].concat();
    let prior = lines[..9].concat();
    let extended = lines.concat();
    let replaced = [base.as_slice(), lines[11]].concat();
    assert!(preserves_predecessor(
        Some(&base),
        Some(&prior),
        Some(&extended)
    ));
    assert!(!preserves_predecessor(
        Some(&base),
        Some(&prior),
        Some(&replaced)
    ));
}

#[test]
fn ignores_real_root_swiftpm_build_dirs_but_rejects_symlinks() {
    let root = std::env::temp_dir().join(format!("swarm-cow-swiftpm-{}", crate::new_uuid()));
    let data = root.join("data");
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join("Sources")).unwrap();
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&data)
        .unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(repo.join("Sources/App.swift"), "let v = 1\n").unwrap();
    let ws = Workspace::open(&repo, &data).unwrap();
    let sb = ApfsCowSandbox::create(&data, &repo, &ws.directory_identity(), &crate::new_uuid())
        .unwrap();

    // Real root .build / .swiftpm directories created by SwiftPM (including .build/debug symlink) are isolated.
    let build_arch = sb.work_dir().join(".build/arm64-apple-macosx/debug");
    std::fs::create_dir_all(&build_arch).unwrap();
    std::os::unix::fs::symlink("arm64-apple-macosx/debug", sb.work_dir().join(".build/debug"))
        .unwrap();
    std::fs::create_dir_all(sb.work_dir().join(".swiftpm/configuration")).unwrap();
    std::os::unix::fs::symlink(
        "configuration",
        sb.work_dir().join(".swiftpm/config-link"),
    )
    .unwrap();
    assert!(sb.collect_changes().unwrap().is_empty());

    // Symlink inside tracked source directory must stay fail-closed.
    let src_link = sb.work_dir().join("Sources/bad_link");
    std::os::unix::fs::symlink("/etc/hosts", &src_link).unwrap();
    assert_eq!(sb.collect_changes().err().unwrap().code, "UNSAFE_PATH");
    std::fs::remove_file(&src_link).unwrap();

    // Replacing root .build itself with a symlink must still fail closed.
    std::fs::remove_dir_all(sb.work_dir().join(".build")).unwrap();
    std::os::unix::fs::symlink("/tmp", sb.work_dir().join(".build")).unwrap();
    assert_eq!(sb.collect_changes().err().unwrap().code, "UNSAFE_PATH");

    let scratch = sb.scratch_dir();
    std::fs::create_dir_all(&scratch).unwrap();
    sb.cleanup();
    assert!(!scratch.exists());
    std::fs::remove_dir_all(root).unwrap();
}
