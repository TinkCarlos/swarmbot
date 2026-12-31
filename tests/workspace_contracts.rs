#![cfg(target_os = "macos")]

use std::fs;
use std::os::unix::fs::{symlink, DirBuilderExt};
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use swarmbot::workspace::{
    FileEdit, ForbiddenPattern, ObjectiveGate, PublishMode, RootFence, Workspace, WorkspacePolicy,
    WorkspaceRun, WorkspaceStatus,
};
use swarmbot::{new_uuid, sha256_hex};

const CODE: &[u8] = include_bytes!("../src/lib.rs");
const DOC: &[u8] = include_bytes!("../docs/project-notes.md");
const MANIFEST: &[u8] = include_bytes!("../Cargo.toml");

struct Sample {
    base: PathBuf,
    root: PathBuf,
    data: PathBuf,
}

impl Sample {
    fn create() -> Self {
        let base = std::env::temp_dir().join(format!("swarm-workspace-contract-{}", new_uuid()));
        let root = base.join("workspace");
        let data = base.join("data");
        let private = |p: &PathBuf| fs::DirBuilder::new().mode(0o700).create(p).unwrap();
        private(&base);
        private(&root);
        private(&data);
        private(&root.join("src"));
        fs::write(root.join("src/lib.rs"), CODE).unwrap();
        fs::write(root.join("Cargo.toml"), MANIFEST).unwrap();
        Self { base, root, data }
    }

    fn open(&self) -> Workspace {
        Workspace::open(&self.root, &self.data).unwrap()
    }

    fn read(&self, relative: &str) -> Vec<u8> {
        fs::read(self.root.join(relative)).unwrap()
    }
}

impl Drop for Sample {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.base).expect("只清理本测试刚创建的目录");
    }
}

fn policy(globs: &[&str]) -> WorkspacePolicy {
    WorkspacePolicy {
        write_scope_globs: globs.iter().map(|s| (*s).into()).collect(),
        ..WorkspacePolicy::default()
    }
}

fn run(
    workspace: &Workspace,
    fence: &RootFence,
    policy: WorkspacePolicy,
    mode: PublishMode,
    paths: &[&str],
) -> WorkspaceRun {
    workspace
        .begin(
            fence,
            policy,
            mode,
            &paths.iter().map(|s| (*s).into()).collect::<Vec<_>>(),
        )
        .unwrap()
}

fn write(run: &mut WorkspaceRun, path: &str, bytes: &[u8]) {
    run.edit(FileEdit::Write {
        path: path.into(),
        bytes: bytes.into(),
    })
    .unwrap();
}

#[test]
fn parallel_apfs_branches_merge_disjoint_lines_without_overwrite() {
    let sample = Sample::create();
    let workspace = sample.open();
    let fence = RootFence::default();
    let mut a = run(
        &workspace,
        &fence,
        policy(&["src/**/*.rs"]),
        PublishMode::Auto,
        &["src/lib.rs"],
    );
    let mut b = run(
        &workspace,
        &fence,
        policy(&["src/*.rs"]),
        PublishMode::Auto,
        &["src/lib.rs"],
    );
    let code = std::str::from_utf8(CODE).unwrap();
    let (_, tail) = code.split_once('\n').unwrap();
    let first = std::str::from_utf8(MANIFEST)
        .unwrap()
        .lines()
        .next()
        .unwrap();
    let front = format!("{first}\n{tail}");
    let doc_line = std::str::from_utf8(DOC).unwrap().lines().next().unwrap();
    let back = format!("{code}{doc_line}\n");
    write(&mut a, "src/lib.rs", front.as_bytes());
    write(&mut b, "src/lib.rs", back.as_bytes());
    assert_eq!(sample.read("src/lib.rs"), CODE);

    let barrier = Arc::new(Barrier::new(2));
    let other = barrier.clone();
    let a = std::thread::spawn(move || {
        other.wait();
        a.finish().unwrap()
    });
    barrier.wait();
    let b = b.finish().unwrap();
    let a = a.join().unwrap();
    assert_eq!(a.status, WorkspaceStatus::Merged, "{a:?}");
    assert_eq!(b.status, WorkspaceStatus::Merged, "{b:?}");
    assert_eq!(
        sample.read("src/lib.rs"),
        format!("{front}{doc_line}\n").into_bytes()
    );
}

#[test]
fn same_line_conflict_preserves_successful_sibling_and_whole_losing_patch() {
    let sample = Sample::create();
    let workspace = sample.open();
    let fence = RootFence::default();
    let mut first = run(
        &workspace,
        &fence,
        policy(&["**"]),
        PublishMode::Auto,
        &["src/lib.rs"],
    );
    let mut sibling = run(
        &workspace,
        &fence,
        policy(&["**"]),
        PublishMode::Auto,
        &["src/lib.rs", "Cargo.toml"],
    );
    write(&mut first, "src/lib.rs", DOC);
    write(&mut sibling, "src/lib.rs", MANIFEST);
    sibling
        .edit(FileEdit::Delete {
            path: "Cargo.toml".into(),
        })
        .unwrap();
    assert_eq!(first.finish().unwrap().status, WorkspaceStatus::Merged);
    let report = sibling.finish().unwrap();
    assert_eq!(report.status, WorkspaceStatus::Conflict, "{report:?}");
    assert_eq!(report.conflicting_paths, ["src/lib.rs"]);
    assert_eq!(sample.read("src/lib.rs"), DOC);
    assert_eq!(sample.read("Cargo.toml"), MANIFEST);
    let patch = sample
        .open()
        .preview(report.patch_id.as_deref().unwrap())
        .unwrap();
    assert!(!patch.can_apply);
    assert!(
        patch.patch.contains("deleted file mode")
            && patch.patch.contains("diff --git a/src/lib.rs")
    );
}

#[test]
fn patch_requires_current_policy_sha_and_confirmation_and_can_reopen() {
    let sample = Sample::create();
    let workspace = sample.open();
    let path = "SwarmBot-轮次.md";
    let allowed = policy(&[path]);
    let mut task = run(
        &workspace,
        &RootFence::default(),
        allowed.clone(),
        PublishMode::PatchOnly,
        &[path],
    );
    write(&mut task, path, DOC);
    let report = task.finish().unwrap();
    assert_eq!(report.status, WorkspaceStatus::Skipped, "{report:?}");
    assert!(!sample.root.join(path).exists());
    let id = report.patch_id.as_deref().unwrap();
    let sha = report.sha256.as_deref().unwrap();
    let reopened = sample.open();
    assert_eq!(reopened.binding_id(), workspace.binding_id());
    let preview = reopened.preview(id).unwrap();
    assert!(preview.can_apply && preview.patch.contains("new file mode"));
    assert_eq!(sha256_hex(preview.patch.as_bytes()), sha);
    let apply = RootFence::default();
    for (expected, confirm, p, code) in [
        (sha, false, allowed.clone(), "CONFIRMATION_REQUIRED"),
        ("wrong", true, allowed.clone(), "PATCH_CHANGED"),
        (sha, true, WorkspacePolicy::default(), "GATE_FAILED"),
    ] {
        assert_eq!(
            reopened
                .apply(&apply, id, expected, confirm, &p)
                .unwrap_err()
                .code,
            code
        );
        assert!(!sample.root.join(path).exists());
    }
    fs::write(sample.root.join(path), CODE).unwrap();
    assert!(!reopened.preview(id).unwrap().can_apply);
    assert_eq!(
        reopened
            .apply(&apply, id, sha, true, &allowed)
            .unwrap_err()
            .code,
        "PATCH_STALE"
    );
    assert_eq!(sample.read(path), CODE);
    fs::remove_file(sample.root.join(path)).unwrap();
    assert_eq!(
        reopened
            .apply(&apply, id, sha, true, &allowed)
            .unwrap()
            .status,
        WorkspaceStatus::Merged
    );
    assert_eq!(sample.read(path), DOC);
    assert!(!sample.open().preview(id).unwrap().can_apply);
    fs::write(sample.root.join(path), CODE).unwrap();
    assert_eq!(
        sample
            .open()
            .apply(&apply, id, sha, true, &allowed)
            .unwrap()
            .status,
        WorkspaceStatus::Merged
    );
    assert_eq!(sample.read(path), CODE);
}

#[test]
fn receipt_cannot_substitute_another_authorized_path() {
    let sample = Sample::create();
    let ws = sample.open();
    let paths = ["Cargo.toml", "src/lib.rs"];
    let fence = RootFence::default();
    let mut draft = run(&ws, &fence, policy(&paths), PublishMode::PatchOnly, &paths);
    write(&mut draft, paths[0], DOC);
    let report = draft.finish().unwrap();
    let id = report.patch_id.unwrap();
    let sha = report.sha256.unwrap();
    let manifest = sample
        .data
        .join(".swarmbot-workspaces")
        .join(&id)
        .join("manifest.json");
    let original = fs::read(&manifest).unwrap();
    let mut broken: serde_json::Value = serde_json::from_slice(&original).unwrap();
    broken["report"]["status"] = "merged".into();
    fs::write(&manifest, serde_json::to_vec(&broken).unwrap()).unwrap();
    assert_eq!(
        sample.open().preview(&id).unwrap_err().code,
        "ARTIFACT_INVALID"
    );
    assert_eq!(sample.read(paths[0]), MANIFEST);
    fs::write(&manifest, original).unwrap();
    let mut published = ws.apply(&fence, &id, &sha, true, &policy(&paths)).unwrap();
    fs::write(sample.root.join(paths[0]), CODE).unwrap();
    let receipt = sample
        .data
        .join(".swarmbot-workspaces")
        .join(&id)
        .join("published.json");
    published.changed_paths = vec![paths[1].into()];
    fs::write(receipt, serde_json::to_vec(&published).unwrap()).unwrap();
    assert_eq!(
        sample.open().preview(&id).unwrap_err().code,
        "ARTIFACT_INVALID"
    );
    assert_eq!(
        sample
            .open()
            .apply(&fence, &id, &sha, true, &policy(&paths))
            .unwrap_err()
            .code,
        "ARTIFACT_INVALID"
    );
    assert_eq!(sample.read(paths[0]), CODE);
}

#[test]
fn gates_and_budgets_fail_closed_and_keep_staged_work() {
    let sample = Sample::create();
    let workspace = sample.open();
    let fence = RootFence::default();
    let path = "src/lib.rs";
    let mut gated = policy(&[path]);
    gated.objective_gates = vec![ObjectiveGate::CommandExit {
        gate_id: "configured-but-unavailable".into(),
        expected: 0,
    }];
    let mut task = run(&workspace, &fence, gated, PublishMode::Auto, &[path]);
    write(&mut task, path, DOC);
    let report = task.finish().unwrap();
    assert_eq!(report.status, WorkspaceStatus::GateFailed);
    assert!(report.reason.as_deref().unwrap().contains("GATE_UNPROVEN"));
    let id = report.patch_id.as_deref().unwrap();
    assert!(!workspace.preview(id).unwrap().can_apply);
    assert_eq!(
        workspace
            .apply(
                &fence,
                id,
                report.sha256.as_deref().unwrap(),
                true,
                &policy(&[path])
            )
            .unwrap_err()
            .code,
        "PATCH_NOT_APPLICABLE"
    );
    assert_eq!(sample.read(path), CODE);

    let mut gated = policy(&[path]);
    gated.max_total_tokens = Some(2);
    gated
        .forbidden_patterns
        .push(ForbiddenPattern::ContentLiteral("[package]".into()));
    let mut task = run(
        &workspace,
        &fence,
        gated.clone(),
        PublishMode::Auto,
        &[path, "Cargo.toml"],
    );
    write(&mut task, path, DOC);
    assert_eq!(
        task.edit(FileEdit::Delete {
            path: "Cargo.toml".into()
        })
        .unwrap_err()
        .code,
        "GATE_FAILED"
    );
    assert_eq!(task.finish().unwrap().status, WorkspaceStatus::GateFailed);
    let mut task = run(
        &workspace,
        &fence,
        gated.clone(),
        PublishMode::Auto,
        &[path],
    );
    assert_eq!(
        task.edit(FileEdit::Write {
            path: path.into(),
            bytes: MANIFEST.to_vec()
        })
        .unwrap_err()
        .code,
        "GATE_FAILED"
    );
    let mut task = run(
        &workspace,
        &fence,
        gated.clone(),
        PublishMode::Auto,
        &[path],
    );
    write(&mut task, path, DOC);
    task.account_tokens(2).unwrap();
    assert_eq!(
        task.account_tokens(1).unwrap_err().code,
        "TOKEN_BUDGET_EXCEEDED"
    );
    assert_eq!(task.finish().unwrap().status, WorkspaceStatus::GateFailed);

    let mut task = run(&workspace, &fence, gated, PublishMode::Auto, &[path]);
    write(&mut task, path, DOC);
    task.record_tool_failure(b"read:access-denied").unwrap();
    for i in 0..7_u8 {
        task.record_tool_failure(&[i]).unwrap();
    }
    task.record_tool_failure(b"read:access-denied").unwrap();
    task.record_tool_failure(b"read:access-denied").unwrap();
    assert_eq!(
        task.record_tool_failure(b"read:access-denied")
            .unwrap_err()
            .code,
        "REPEATED_TOOL_FAILURE"
    );
    assert_eq!(task.finish().unwrap().status, WorkspaceStatus::GateFailed);
    assert_eq!(sample.read(path), CODE);
    assert_eq!(sample.read("Cargo.toml"), MANIFEST);

    let mut verified = policy(&[path]);
    verified.objective_gates.push(ObjectiveGate::FileSha256 {
        path: path.into(),
        sha256: sha256_hex(DOC),
    });
    let mut task = run(&workspace, &fence, verified, PublishMode::Auto, &[path]);
    write(&mut task, path, DOC);
    assert_eq!(task.finish().unwrap().status, WorkspaceStatus::Merged);
    assert_eq!(sample.read(path), DOC);
}

#[test]
fn root_stop_and_symlink_or_hardlink_never_write_past_the_authorized_root() {
    let sample = Sample::create();
    let workspace = sample.open();
    let stopped = RootFence::default();
    let sibling = RootFence::default();
    let path = "src/lib.rs";
    let mut task = run(
        &workspace,
        &stopped,
        policy(&[path]),
        PublishMode::Auto,
        &[path],
    );
    write(&mut task, path, DOC);
    stopped.clone().stop();
    assert!(stopped.is_stopped() && stopped.is_drained());
    assert_eq!(task.finish().unwrap().status, WorkspaceStatus::Stopped);
    assert_eq!(sample.read(path), CODE);
    assert!(workspace
        .begin(&stopped, policy(&[path]), PublishMode::Auto, &[path.into()])
        .is_err());

    let outside = sample.base.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("lib.rs"), CODE).unwrap();
    symlink(outside.join("lib.rs"), sample.root.join("linked.rs")).unwrap();
    fs::hard_link(outside.join("lib.rs"), sample.root.join("hard.rs")).unwrap();
    for invalid in [
        "../outside/lib.rs",
        "linked.rs",
        "hard.rs",
        "src/./lib.rs",
        "/src/lib.rs",
        ".GiT/config",
        ".GEMINI/config",
    ] {
        assert!(
            workspace
                .begin(
                    &sibling,
                    policy(&["**"]),
                    PublishMode::Auto,
                    &[invalid.into()]
                )
                .is_err(),
            "{invalid}"
        );
    }
    let mut task = run(
        &workspace,
        &sibling,
        policy(&[path]),
        PublishMode::Auto,
        &[path],
    );
    write(&mut task, path, DOC);
    fs::rename(sample.root.join("src"), sample.base.join("moved-src")).unwrap();
    symlink(&outside, sample.root.join("src")).unwrap();
    let report = task.finish().unwrap();
    assert_eq!(report.status, WorkspaceStatus::Conflict, "{report:?}");
    assert_eq!(fs::read(outside.join("lib.rs")).unwrap(), CODE);
    assert_eq!(
        fs::read(sample.base.join("moved-src/lib.rs")).unwrap(),
        CODE
    );
    let mut unaffected = run(
        &workspace,
        &sibling,
        policy(&["Cargo.toml"]),
        PublishMode::Auto,
        &["Cargo.toml"],
    );
    unaffected
        .edit(FileEdit::Delete {
            path: "Cargo.toml".into(),
        })
        .unwrap();
    assert_eq!(unaffected.finish().unwrap().status, WorkspaceStatus::Merged);
    assert!(!sample.root.join("Cargo.toml").exists());
}

#[test]
fn incomplete_publication_only_blocks_its_own_root() {
    use std::os::unix::fs::MetadataExt;
    let sample = Sample::create();
    let first = sample.open();
    let other = sample.base.join("second");
    fs::create_dir(&other).unwrap();
    let second = Workspace::open(&other, &sample.data).unwrap();
    let state = sample.data.join(".swarmbot-workspaces");
    let meta = fs::metadata(&sample.root).unwrap();
    let pending = state.join(format!("commit-{}:{}.pending", meta.dev(), meta.ino()));
    fs::write(&pending, b"{").unwrap();
    let begin = |ws: &Workspace| {
        ws.begin(
            &RootFence::default(),
            policy(&["proof.md"]),
            PublishMode::Auto,
            &["proof.md".into()],
        )
    };
    assert_eq!(begin(&first).err().unwrap().code, "WORKSPACE_UNKNOWN");
    let mut draft = begin(&second).unwrap();
    write(&mut draft, "proof.md", DOC);
    assert_eq!(draft.finish().unwrap().status, WorkspaceStatus::Merged);
    assert_eq!(fs::read(other.join("proof.md")).unwrap(), DOC);
    assert_eq!(fs::read(&pending).unwrap(), b"{");
    fs::rename(pending, state.join("commit.pending")).unwrap();
    assert_eq!(begin(&second).err().unwrap().code, "WORKSPACE_UNKNOWN");
}

#[test]
fn rebinding_a_path_does_not_redirect_old_artifacts_or_runs() {
    let sample = Sample::create();
    let old = sample.open();
    let fence = RootFence::default();
    let path = "Cargo.toml";
    let policy = policy(&[path]);
    let task = run(&old, &fence, policy.clone(), PublishMode::Auto, &[path]);
    assert_eq!(task.finish().unwrap().status, WorkspaceStatus::NoChanges);

    let mut task = run(
        &old,
        &fence,
        policy.clone(),
        PublishMode::PatchOnly,
        &[path],
    );
    write(&mut task, path, DOC);
    let report = task.finish().unwrap();
    let id = report.patch_id.as_deref().unwrap();
    let sha = report.sha256.as_deref().unwrap();
    fs::rename(&sample.root, sample.base.join("old-workspace")).unwrap();
    fs::create_dir(&sample.root).unwrap();
    fs::write(sample.root.join(path), MANIFEST).unwrap();
    let fresh = sample.open();
    assert_ne!(fresh.binding_id(), old.binding_id());
    assert_eq!(
        old.apply(&fence, id, sha, true, &policy).unwrap_err().code,
        "WORKSPACE_CHANGED"
    );
    assert_eq!(
        fresh
            .apply(&fence, id, sha, true, &policy)
            .unwrap_err()
            .code,
        "ARTIFACT_INVALID"
    );
    assert_eq!(sample.read(path), MANIFEST);
    assert_eq!(
        fs::read(sample.base.join("old-workspace").join(path)).unwrap(),
        MANIFEST
    );
}
