#[path = "support/desktop.rs"]
mod desktop;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;
use swarmbot::protocol::{read_frame, write_frame, RequestEnvelope};
use swarmbot::runtime::{self, RuntimeConfig, V2Config};
use swarmbot::workspace::cow_sandbox::{ApfsCowSandbox, SerialMergeQueue, TurnStagingOverlay};
use swarmbot::workspace::{
    ForbiddenPattern, PublishMode, RootFence, Workspace, WorkspacePolicy, WorkspaceStatus,
};
use swarmbot::{new_uuid, sha256_hex, PROTOCOL_VERSION};

fn temp_case_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from("/private/tmp").join(format!("sb-cow-{name}-{}", &new_uuid()[..8]));
    fs::create_dir_all(&dir).expect("create temp dir");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod 0700");
    dir
}

fn dir_snapshot(root: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, cur: &Path, out: &mut BTreeMap<String, String>) {
        let mut entries: Vec<_> = fs::read_dir(cur).unwrap().map(|e| e.unwrap()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name();
            if name == ".swarmbot-workspaces" || name == ".git" {
                continue;
            }
            let p = entry.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                let rel = p.strip_prefix(base).unwrap().to_string_lossy().into_owned();
                out.insert(rel, sha256_hex(&fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn apfs_cow_sandbox_serial_merge_and_conflict_preserve_real_workspace() {
    let base = temp_case_dir("merge");
    let data_dir = base.join("data");
    let real_root = base.join("repo");
    fs::create_dir_all(&data_dir).unwrap();
    fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir_all(real_root.join("src")).unwrap();
    fs::create_dir_all(real_root.join("assets")).unwrap();
    fs::write(real_root.join("src/a.txt"), "alpha\n").unwrap();
    fs::write(real_root.join("src/b.txt"), "beta\n").unwrap();
    // Untouched >512 KiB asset in real repo must never block CoW execution or merge.
    fs::write(real_root.join("assets/large.bin"), vec![0xABu8; 700 * 1024]).unwrap();

    let ws = Workspace::open(&real_root, &data_dir).unwrap();
    let expected_id = ws.directory_identity();

    let run1 = new_uuid();
    let run2 = new_uuid();
    let sb1 = ApfsCowSandbox::create(&data_dir, &real_root, &expected_id, &run1).unwrap();
    let sb2 = ApfsCowSandbox::create(&data_dir, &real_root, &expected_id, &run2).unwrap();

    // Mutate different files in isolated APFS clones; real_root must stay untouched before merge.
    fs::write(sb1.work_dir().join("src/a.txt"), "alpha-from-bot1\n").unwrap();
    fs::write(sb2.work_dir().join("src/b.txt"), "beta-from-bot2\n").unwrap();
    assert_eq!(fs::read_to_string(real_root.join("src/a.txt")).unwrap(), "alpha\n");
    assert_eq!(fs::read_to_string(real_root.join("src/b.txt")).unwrap(), "beta\n");

    let edits1 = sb1.collect_changes().unwrap();
    let edits2 = sb2.collect_changes().unwrap();

    let fence = RootFence::default();
    let policy = WorkspacePolicy {
        write_scope_globs: vec!["src/**".into()],
        ..WorkspacePolicy::default()
    };

    let (r1, r2) = thread::scope(|s| {
        let ws1 = sb1.workspace();
        let ws2 = sb2.workspace();
        let h1 = s.spawn(|| {
            SerialMergeQueue::merge_sandbox(
                ws1,
                &fence,
                policy.clone(),
                PublishMode::Auto,
                &run1,
                edits1,
            )
            .unwrap()
        });
        let h2 = s.spawn(|| {
            SerialMergeQueue::merge_sandbox(
                ws2,
                &fence,
                policy.clone(),
                PublishMode::Auto,
                &run2,
                edits2,
            )
            .unwrap()
        });
        (h1.join().unwrap(), h2.join().unwrap())
    });

    assert_eq!(r1.status, WorkspaceStatus::Merged);
    assert_eq!(r2.status, WorkspaceStatus::Merged);
    assert_eq!(
        fs::read_to_string(real_root.join("src/a.txt")).unwrap(),
        "alpha-from-bot1\n"
    );
    assert_eq!(
        fs::read_to_string(real_root.join("src/b.txt")).unwrap(),
        "beta-from-bot2\n"
    );
    sb1.cleanup();
    sb2.cleanup();

    // Conflicting edit against a concurrently updated real_root must not overwrite real_root.
    let run3 = new_uuid();
    let sb3 = ApfsCowSandbox::create(&data_dir, &real_root, &expected_id, &run3).unwrap();
    fs::write(sb3.work_dir().join("src/a.txt"), "bot3-change\n").unwrap();
    fs::write(real_root.join("src/a.txt"), "human-concurrent-change\n").unwrap();
    let before_conflict = dir_snapshot(&real_root);
    let edits3 = sb3.collect_changes().unwrap();
    let r3 = SerialMergeQueue::merge_sandbox(
        sb3.workspace(),
        &fence,
        policy,
        PublishMode::Auto,
        &run3,
        edits3,
    )
    .unwrap();
    assert_eq!(r3.status, WorkspaceStatus::Conflict);
    assert_eq!(r3.conflicting_paths, vec!["src/a.txt"]);
    assert_eq!(dir_snapshot(&real_root), before_conflict);
    let patch_file = data_dir
        .join(".swarmbot-workspaces")
        .join(&run3)
        .join("changes.patch");
    assert!(patch_file.is_file());
    sb3.cleanup();

    // An overlay conflict must also withhold unrelated files already staged in this turn.
    for (parallel, late) in [(false, false), (true, false), (true, true)] {
        let turn =
            TurnStagingOverlay::create(&data_dir, &real_root, &expected_id, &new_uuid()).unwrap();
        turn.begin_stage(parallel).unwrap();
        let clone = || {
            ApfsCowSandbox::create_from_overlay(
                &data_dir,
                &real_root,
                &turn,
                &expected_id,
                &new_uuid(),
            )
            .unwrap()
        };
        let first = clone();
        let other = (parallel && !late).then(clone);
        let policy = WorkspacePolicy {
            write_scope_globs: vec!["src/**".into()],
            ..WorkspacePolicy::default()
        };
        let stage = |sb: &ApfsCowSandbox| {
            turn.stage_run_changes(
                sb,
                &policy,
                None,
                &fence,
                sb.collect_changes().unwrap(),
                |_, _| Ok(()),
            )
            .unwrap()
        };
        fs::write(first.work_dir().join("src/a.txt"), "first\n").unwrap();
        fs::write(first.work_dir().join("src/b.txt"), "unrelated\n").unwrap();
        assert!(stage(&first).1);
        let other = other.or_else(|| late.then(clone));
        let competing = other
            .as_ref()
            .map_or(real_root.as_path(), |sb| sb.work_dir());
        fs::write(
            competing.join("src/a.txt"),
            if parallel { "parallel\n" } else { "human\n" },
        )
        .unwrap();
        if let Some(sb) = other {
            let (report, staged) = stage(&sb);
            assert!(!staged);
            assert_eq!(report.status, WorkspaceStatus::Conflict);
            sb.cleanup();
        }
        let before = dir_snapshot(&real_root);
        let (report, runs) = turn
            .commit_to_real_root(&fence, policy, None, || Ok(()))
            .unwrap();
        assert_eq!(
            dir_snapshot(&real_root),
            before,
            "partial publish, parallel={parallel}"
        );
        assert_eq!(report.status, WorkspaceStatus::Conflict);
        assert_eq!(report.conflicting_paths, ["src/a.txt"]);
        assert_eq!(runs, [first.run_id()]);
        assert!(ws.preview(first.run_id()).is_ok());
        first.cleanup();
        drop(turn);
        assert_eq!(fs::read_dir(data_dir.join("staging")).unwrap().count(), 0);
    }

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn phase3_overlay_reversion_and_orphan_cleanup_preserve_unrelated_files() {
    let base = temp_case_dir("revert");
    let data = base.join("data");
    let repo = base.join("repo");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(repo.join("a.txt"), "before\n").unwrap();
    let id = Workspace::open(&repo, &data).unwrap().directory_identity();
    let overlay = TurnStagingOverlay::create(&data, &repo, &id, &new_uuid()).unwrap();
    let fence = RootFence::default();
    let policy = WorkspacePolicy {
        write_scope_globs: vec!["a.txt".into()],
        ..WorkspacePolicy::default()
    };
    for (expected, replacement) in [("before\n", "after\n"), ("after\n", "before\n")] {
        let sb =
            ApfsCowSandbox::create_from_overlay(&data, &repo, &overlay, &id, &new_uuid()).unwrap();
        let file = sb.work_dir().join("a.txt");
        assert_eq!(fs::read_to_string(&file).unwrap(), expected);
        fs::write(file, replacement).unwrap();
        overlay
            .stage_run_changes(
                &sb,
                &policy,
                None,
                &fence,
                sb.collect_changes().unwrap(),
                |_, _| Ok(()),
            )
            .unwrap();
        sb.cleanup();
    }
    let view = overlay.create_readonly_view(&new_uuid()).unwrap().unwrap();
    assert_eq!(
        fs::read_to_string(view.path().join("a.txt")).unwrap(),
        "before\n"
    );
    drop(view);
    let (report, _) = overlay
        .commit_to_real_root(&fence, policy, None, || Ok(()))
        .unwrap();
    assert_eq!(report.status, WorkspaceStatus::NoChanges);
    assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "before\n");
    drop(overlay);
    let sibling = data.join("staging/unrelated");
    fs::create_dir(&sibling).unwrap();
    let notes = data.join("staging/turn-notes.txt");
    fs::write(&notes, "keep").unwrap();
    swarmbot::workspace::cow_sandbox::cleanup_orphan_staging(&data);
    assert!(sibling.is_dir());
    assert_eq!(fs::read_to_string(notes).unwrap(), "keep");
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn cow_sandbox_zero_token_gate_and_fail_closed_when_clone_unavailable() {
    let base = temp_case_dir("gate-fail");
    let data_dir = base.join("data");
    let real_root = base.join("repo");
    fs::create_dir_all(&data_dir).unwrap();
    fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir_all(&real_root).unwrap();
    fs::write(real_root.join("allowed.txt"), "ok\n").unwrap();
    fs::write(real_root.join("secret.txt"), "keep\n").unwrap();

    let ws = Workspace::open(&real_root, &data_dir).unwrap();
    let expected_id = ws.directory_identity();

    // 1. Forbidden content/path gate must fail-closed with zero writes to real_root.
    let run_gate = new_uuid();
    let sb = ApfsCowSandbox::create(&data_dir, &real_root, &expected_id, &run_gate).unwrap();
    fs::write(sb.work_dir().join("secret.txt"), "SECRET_TOKEN=leak\n").unwrap();
    let before = dir_snapshot(&real_root);
    let edits = sb.collect_changes().unwrap();
    let policy = WorkspacePolicy {
        write_scope_globs: vec!["allowed.txt".into()],
        forbidden_patterns: vec![ForbiddenPattern::ContentLiteral("SECRET_TOKEN".into())],
        ..WorkspacePolicy::default()
    };
    let report = SerialMergeQueue::merge_sandbox(
        sb.workspace(),
        &RootFence::default(),
        policy,
        PublishMode::Auto,
        &run_gate,
        edits,
    )
    .unwrap();
    assert_eq!(report.status, WorkspaceStatus::GateFailed);
    assert_eq!(dir_snapshot(&real_root), before);
    assert!(data_dir
        .join(".swarmbot-workspaces")
        .join(&run_gate)
        .join("changes.patch")
        .is_file());
    sb.cleanup();

    // 2. Clone failure must fail-closed with ZEROGROKD_REQUIRED (no copy fallback).
    let run_fail = new_uuid();
    let err = ApfsCowSandbox::create_with_cloner(
        &data_dir,
        &real_root,
        &expected_id,
        &run_fail,
        |_src, _dst| Err(io::Error::from_raw_os_error(libc::ENOTSUP)),
    )
    .err()
    .expect("clone failure must fail closed");
    assert_eq!(err.code, "ZEROGROKD_REQUIRED");
    assert!(!data_dir.join("sandboxes").join(&run_fail).exists());
    assert_eq!(dir_snapshot(&real_root), before);

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn uds_v2_handshake_downgrade_stop_sock_and_workbench_agent_cow_end_to_end() {
    let base = temp_case_dir("uds-v2");
    let data_dir = base.join("data");
    let real_root = base.join("repo");
    fs::create_dir_all(&data_dir).unwrap();
    fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir_all(&real_root).unwrap();
    fs::write(real_root.join("target.txt"), "initial\n").unwrap();

    // Create a self-contained mock worker script invoked via `/bin/sh <script>` (no LLM/network).
    let mock_worker = base.join("mock-worker.sh");
    fs::write(
        &mock_worker,
        r#"read input
pwd -P > pwd.txt
printf 'modified-inside-cow\n' > target.txt
printf '{"ok":true,"text":"worker completed"}'
"#,
    )
    .unwrap();
    fs::set_permissions(&mock_worker, fs::Permissions::from_mode(0o755)).unwrap();

    let secret = [0x42u8; 32];
    let daemon_dir = data_dir.clone();
    let worker_script = mock_worker.clone();
    let daemon_thread = thread::spawn(move || {
        runtime::run_daemon_v2(
            &daemon_dir,
            RuntimeConfig::default(),
            V2Config {
                handshake_secret: secret,
                node: Some(PathBuf::from("/bin/sh")),
                worker: Some(worker_script),
            },
        )
    });

    swarmbot::os_proc::wait_until(
        || {
            UnixStream::connect(data_dir.join("runtime.sock")).is_ok()
                && UnixStream::connect(data_dir.join("stop.sock")).is_ok()
        },
        Duration::from_secs(5),
        "v2 sockets ready",
    )
    .unwrap();

    // 1. Unauthenticated / legacy v1 request on runtime.sock must be rejected.
    {
        let mut raw_stream = UnixStream::connect(data_dir.join("runtime.sock")).unwrap();
        let legacy = serde_json::to_vec(&RequestEnvelope {
            v: PROTOCOL_VERSION,
            request_id: new_uuid(),
            op: "Ping".into(),
            body: json!({}),
        })
        .unwrap();
        write_frame(&mut raw_stream, &legacy, 64 * 1024).unwrap();
        let resp: Value =
            serde_json::from_slice(&read_frame(&mut raw_stream, 512 * 1024).unwrap()).unwrap();
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["code"], "DENIED");
    }

    // 2. Wrong secret must fail handshake.
    let bad_err = runtime::call_uds_v2(&data_dir, &[0x99u8; 32], "WorkbenchSnapshot", json!({}), None)
        .unwrap_err();
    assert_eq!(bad_err.code, "DENIED");

    // 3. Authenticated handshake + v1 protocol downgrade inside v2 frame must be refused.
    let snap =
        runtime::call_uds_v2(&data_dir, &secret, "WorkbenchSnapshot", json!({}), None).unwrap();
    assert_eq!(snap["ok"], true);
    assert!(!data_dir.join("workbench.sqlite3").exists());

    // 4. stop.sock must reject non-stop operations even with valid HMAC handshake.
    let forbidden_stop = runtime::call_uds_v2_on_socket(
        &data_dir,
        &secret,
        true,
        "WorkbenchSnapshot",
        json!({}),
        None,
    )
    .unwrap();
    assert_eq!(forbidden_stop["ok"], false);
    assert_eq!(forbidden_stop["code"], "FORBIDDEN");

    // 5. Verify swarm.db holds 23 tables and 0 foreign keys.
    {
        let conn = Connection::open(data_dir.join("swarm.db")).unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 23);
    }

    // 6. Create an `agent` bot and verify unbound session fails closed (ZEROGROKD_REQUIRED).
    let bot_resp = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchCreateBot",
        json!({
            "bot": {
                "id": "cow-coder",
                "name": "CoW 编程员",
                "agent": "codex",
                "enabled": true,
                "routingPrompt": "修改代码",
                "permissionMode": "agent"
            }
        }),
        None,
    )
    .unwrap();
    assert_eq!(bot_resp["ok"], true);

    let unbound_sess = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchCreateSession",
        json!({ "kind": "bot", "targetId": "cow-coder" }),
        None,
    )
    .unwrap();
    let unbound_id = unbound_sess["createdId"].as_str().unwrap().to_owned();
    let unbound_send = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchSend",
        json!({ "id": unbound_id, "text": "写文件", "intentId": new_uuid() }),
        None,
    )
    .unwrap();
    assert_eq!(unbound_send["ok"], false);
    assert_eq!(unbound_send["code"], "ZEROGROKD_REQUIRED");

    // 7. Bind real APFS repo via project, run `agent` bot, verify worker ran inside sandboxes/ and merged cleanly!
    let ws = Workspace::open(&real_root, &data_dir).unwrap();
    let dir_meta = fs::symlink_metadata(&real_root).unwrap();
    use std::os::unix::fs::MetadataExt;
    let raw_identity = format!("{}:{}", dir_meta.dev(), dir_meta.ino());
    let proj_resp = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchAddProject",
        json!({
            "workspace": real_root.canonicalize().unwrap(),
            "workspaceIdentity": raw_identity
        }),
        None,
    )
    .unwrap();
    let project_id = proj_resp["createdId"].as_str().unwrap().to_owned();

    let bound_sess = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchCreateSession",
        json!({ "kind": "bot", "targetId": "cow-coder", "projectId": project_id }),
        None,
    )
    .unwrap();
    let bound_id = bound_sess["createdId"].as_str().unwrap().to_owned();

    let send_resp = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchSend",
        json!({ "id": bound_id, "text": "更新目标文件", "intentId": new_uuid() }),
        None,
    )
    .unwrap();
    assert_eq!(send_resp["ok"], true);

    swarmbot::os_proc::wait_until(
        || {
            let s = runtime::call_uds_v2(&data_dir, &secret, "WorkbenchSnapshot", json!({}), None)
                .unwrap();
            s["data"]["sessions"]
                .as_array()
                .and_then(|arr| arr.iter().find(|x| x["id"] == bound_id))
                .is_some_and(|sess| sess["status"] == "done")
        },
        Duration::from_secs(5),
        "workbench agent turn done",
    )
    .unwrap();

    // Assert worker executed inside <data_dir>/sandboxes/<run_id>/work (NOT real_root!)
    let recorded_pwd = fs::read_to_string(real_root.join("pwd.txt")).unwrap();
    assert!(
        recorded_pwd.trim().contains("/sandboxes/") && recorded_pwd.trim().ends_with("/work"),
        "worker did not run in APFS CoW sandbox: {recorded_pwd}"
    );
    assert_eq!(
        fs::read_to_string(real_root.join("target.txt")).unwrap(),
        "modified-inside-cow\n"
    );
    assert!(!data_dir.join("workbench.sqlite3").exists());
    let _ = ws;

    // 8. Clean shutdown.
    let shut = runtime::call_uds_v2(&data_dir, &secret, "Shutdown", json!({}), None).unwrap();
    assert_eq!(shut["ok"], true);
    daemon_thread.join().unwrap().unwrap();

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn cow_sandbox_mounts_readonly_hardlinked_swarm_context_and_protects_raw_chunks_and_real_cwd() {
    use std::os::unix::fs::MetadataExt;

    let base = temp_case_dir("swarm-ctx-ro");
    let data_dir = base.join("data");
    let real_root = base.join("repo");
    fs::create_dir_all(&data_dir).unwrap();
    fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir_all(real_root.join("src")).unwrap();
    fs::write(real_root.join("src/feature.txt"), "v1\n").unwrap();

    let sample_src = base.join("arch-spec.txt");
    let mut large_text = String::from("架构规格头部\n");
    for i in 0..1400 {
        large_text.push_str(&format!("第{i:04}行：只读硬链接沙箱上下文挂载校验_CHUNK_MARK_{i:04}\n"));
    }
    fs::write(&sample_src, &large_text).unwrap();

    let mock_worker = base.join("ctx-worker.sh");
    fs::write(
        &mock_worker,
        r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, os, stat, json
req = json.loads(sys.stdin.read())
bot = req["bot"]
mode = bot["permissionMode"]
if mode == "plan":
    assert not os.path.exists(".swarm-context"), "read-only plan mode must never write .swarm-context into real cwd"
    print(json.dumps({"ok": True, "text": "plan-clean"}))
    sys.exit(0)

assert os.path.isdir(".swarm-context"), "missing .swarm-context in CoW sandbox"
idx_st = os.lstat(".swarm-context/INDEX.md")
msg_st = os.lstat(".swarm-context/messages.jsonl")
assert stat.S_IMODE(idx_st.st_mode) == 0o444, oct(idx_st.st_mode)
assert stat.S_IMODE(msg_st.st_mode) == 0o444, oct(msg_st.st_mode)

att_files = [f for f in os.listdir(".swarm-context/attachments") if f.endswith(".txt")]
assert len(att_files) >= 1, att_files
full_att_path = os.path.join(".swarm-context/attachments", att_files[0])
att_st = os.lstat(full_att_path)
assert stat.S_IMODE(att_st.st_mode) == 0o444, oct(att_st.st_mode)
assert att_st.st_nlink >= 2, f"expected hard link nlink>=2, got {att_st.st_nlink}"

# Ordinary write to 0444 file must fail with PermissionError
try:
    with open(full_att_path, "a") as fp:
        fp.write("illegal")
    raise AssertionError("0444 file should reject ordinary write")
except PermissionError:
    pass

# Even if a full/agent process forces chmod +w, tampers, adds files & symlinks inside .swarm-context:
att_dir = full_att_path[:-4]
chunk0 = os.path.join(att_dir, "chunk-0000.txt")
c0_st = os.lstat(chunk0)
assert stat.S_IMODE(c0_st.st_mode) == 0o444 and c0_st.st_nlink >= 2
os.chmod(chunk0, 0o644)
with open(chunk0, "w") as fp:
    fp.write("TAMPERED_IN_SANDBOX")
with open(".swarm-context/evil.txt", "w") as fp:
    fp.write("must-never-merge")
os.symlink("/etc/hosts", ".swarm-context/evil_link")

# Legitimate workspace edit
with open("src/feature.txt", "w") as fp:
    fp.write("v2-from-cow-" + str(c0_st.st_ino) + "\n")
with open( full_att_path, "r" ) as fp:
    body = fp.read()
assert "CHUNK_MARK_1200" in body
print(json.dumps({"ok": True, "text": "cow-ctx-verified:" + str(c0_st.st_ino)}))
'
"#,
    )
    .unwrap();
    fs::set_permissions(&mock_worker, fs::Permissions::from_mode(0o755)).unwrap();

    let secret = [0x55u8; 32];
    let daemon_dir = data_dir.clone();
    let worker_script = mock_worker.clone();
    let daemon_thread = thread::spawn(move || {
        runtime::run_daemon_v2(
            &daemon_dir,
            RuntimeConfig::default(),
            V2Config {
                handshake_secret: secret,
                node: Some(PathBuf::from("/bin/sh")),
                worker: Some(worker_script),
            },
        )
    });
    swarmbot::os_proc::wait_until(
        || data_dir.join("runtime.sock").exists(),
        Duration::from_secs(5),
        "daemon ready",
    )
    .unwrap();

    let att = swarmbot::attachments::selected_file(&data_dir, &sample_src).unwrap();
    let aid = att.asset_id().unwrap().to_owned();
    let sha = aid.strip_prefix("att:").unwrap();
    let raw_chunk0 = data_dir
        .join("assets")
        .join("attachments")
        .join(sha)
        .join("chunk-0000.txt");
    let raw_meta_before = fs::symlink_metadata(&raw_chunk0).unwrap();
    assert_eq!(raw_meta_before.mode() & 0o777, 0o600);

    let _ws = Workspace::open(&real_root, &data_dir).unwrap();
    let dir_meta = fs::symlink_metadata(&real_root).unwrap();
    let raw_identity = format!("{}:{}", dir_meta.dev(), dir_meta.ino());
    let proj_id = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchAddProject",
        json!({ "workspace": real_root.canonicalize().unwrap(), "workspaceIdentity": raw_identity }),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();

    for (id, mode) in [("ro-planner", "plan"), ("rw-builder", "agent")] {
        let r = runtime::call_uds_v2(
            &data_dir,
            &secret,
            "WorkbenchCreateBot",
            json!({
                "bot": {
                    "id": id,
                    "name": id,
                    "agent": "codex",
                    "enabled": true,
                    "routingPrompt": id,
                    "permissionMode": mode
                }
            }),
            None,
        )
        .unwrap();
        assert_eq!(r["ok"], true);
    }
    let gid = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchCreateGroup",
        json!({ "group": { "name": "CtxGroup", "ownerId": "", "memberIds": ["ro-planner", "rw-builder"], "projectId": proj_id } }),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let sid = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchCreateSession",
        json!({ "kind": "group", "targetId": gid }),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. Read-only `plan` turn must NOT create `.swarm-context` in `real_root`.
    let s_plan = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchSend",
        json!({ "id": sid, "text": "@ro-planner check spec", "attachments": [att.clone()], "intentId": new_uuid() }),
        None,
    )
    .unwrap();
    assert_eq!(s_plan["ok"], true);
    swarmbot::os_proc::wait_until(
        || {
            runtime::call_uds_v2(&data_dir, &secret, "WorkbenchSnapshot", json!({}), None).unwrap()
                ["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == sid)
                .is_some_and(|s| s["status"] == "done")
        },
        Duration::from_secs(5),
        "plan turn done",
    )
    .unwrap();
    assert!(!real_root.join(".swarm-context").exists());

    // 2. Writable `agent` turn mounts `.swarm-context`, ignores mutations inside `.swarm-context`, merges `src/feature.txt`,
    //    cleans up `sandboxes/`, and preserves raw `0600` `chunk-0000.txt` untouched!
    let s_agent = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchSend",
        json!({ "id": sid, "text": "@rw-builder build feature", "intentId": new_uuid() }),
        None,
    )
    .unwrap();
    assert_eq!(s_agent["ok"], true);
    swarmbot::os_proc::wait_until(
        || {
            runtime::call_uds_v2(&data_dir, &secret, "WorkbenchSnapshot", json!({}), None).unwrap()
                ["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == sid)
                .is_some_and(|s| s["status"] == "done")
        },
        Duration::from_secs(5),
        "agent turn done",
    )
    .unwrap();

    let feature_after = fs::read_to_string(real_root.join("src/feature.txt")).unwrap();
    assert!(feature_after.starts_with("v2-from-cow-"), "{feature_after}");
    let sandbox_chunk_ino: u64 = feature_after
        .trim()
        .strip_prefix("v2-from-cow-")
        .unwrap()
        .parse()
        .unwrap();
    assert_ne!(
        sandbox_chunk_ino,
        raw_meta_before.ino(),
        "sandbox hard-link must use isolated 0444 cache inode, never raw 0600 chunk inode"
    );
    assert!(!real_root.join(".swarm-context").exists());
    assert_eq!(fs::read_dir(data_dir.join("sandboxes")).unwrap().count(), 0);

    let raw_meta_after = fs::symlink_metadata(&raw_chunk0).unwrap();
    assert_eq!(raw_meta_after.mode() & 0o777, 0o600);
    assert_eq!(raw_meta_after.nlink(), 1);
    let verified_full = swarmbot::attachments::read_attachment_full(&data_dir, &aid).unwrap();
    assert!(!verified_full.contains("TAMPERED_IN_SANDBOX"));
    assert!(verified_full.contains("CHUNK_MARK_0000"));

    // Direct validate_path / Workspace check on `.swarm-context/...` must also reject with UNSAFE_PATH.
    let run_check = new_uuid();
    let sb = ApfsCowSandbox::create(&data_dir, &real_root, &Workspace::open(&real_root, &data_dir).unwrap().directory_identity(), &run_check).unwrap();
    fs::create_dir_all(sb.work_dir().join(".swarm-context")).unwrap();
    fs::write(sb.work_dir().join(".swarm-context/ignored.txt"), "ignored").unwrap();
    assert!(sb.collect_changes().unwrap().is_empty());
    sb.cleanup();

    let shut = runtime::call_uds_v2(&data_dir, &secret, "Shutdown", json!({}), None).unwrap();
    assert_eq!(shut["ok"], true);
    daemon_thread.join().unwrap().unwrap();
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn daemon_fixed_mcp_port_cross_group_isolation_epoch25_cache_and_toolless_inline_hydration() {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    let base = temp_case_dir("phase2-mcp-epoch");
    let data_dir = base.join("data");
    let capture_dir = base.join("captures");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&capture_dir).unwrap();
    fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o700)).unwrap();

    let att_a_file = base.join("group_a_log.txt");
    let mut att_a_body = String::from("Group-A Chunk0 Header\n");
    for i in 0..950 {
        att_a_body.push_str(&format!("行{i:04}：常规群A前置日志填充文本内容_PADDING_LINE\n"));
    }
    assert!(att_a_body.len() > 34 * 1024);
    att_a_body.push_str("\n关键深层定位码：DEEP_CHUNK2_MAGIC_CODE_9941 位于第二分块！\n");
    fs::write(&att_a_file, &att_a_body).unwrap();

    let att_b_file = base.join("group_b_secret.txt");
    fs::write(
        &att_b_file,
        format!("SECRET_GROUP_B_PAYLOAD\n{}", "群B隔离填充\n".repeat(300)),
    )
    .unwrap();

    let mock_worker = base.join("phase2-worker.sh");
    let cap_str = capture_dir.to_str().unwrap();
    fs::write(
        &mock_worker,
        format!(
            r#"#!/bin/sh
CAP_DIR="{cap_str}" /usr/bin/python3 -c '
import sys, os, json, traceback, urllib.request, urllib.error

try:
    cap_dir = os.environ["CAP_DIR"]
    req = json.loads(sys.stdin.read())
    bot = req["bot"]
    bot_id = bot["id"]
    prompt = req.get("prompt", "")
    bridge = req.get("mcpBridge")
    resume_sid = req.get("resumeSessionId")

    def rpc(method, params=None, rid=1):
        body = {{"jsonrpc": "2.0", "id": rid, "method": method}}
        if params is not None:
            body["params"] = params
        r = urllib.request.Request(
            bridge["url"],
            data=json.dumps(body).encode("utf-8"),
            headers={{"Content-Type": "application/json", "Authorization": "Bearer " + bridge["token"]}},
        )
        with urllib.request.urlopen(r, timeout=5) as resp:
            return json.loads(resp.read().decode("utf-8"))

    if "epoch-probe-28" in prompt:
        with open(os.path.join(cap_dir, f"prompt_28_{{bot_id}}.txt"), "w") as fp:
            fp.write(f"RESUME={{resume_sid}}\n" + prompt)
        out = {{"ok": True, "text": f"p28-{{bot_id}}"}}
        if bot_id == "persist-bot":
            out["resumeSessionId"] = "codex-resume-s1"
        print(json.dumps(out))
    elif "epoch-probe-27" in prompt:
        with open(os.path.join(cap_dir, f"prompt_27_{{bot_id}}.txt"), "w") as fp:
            fp.write(prompt)
        out = {{"ok": True, "text": f"p27-{{bot_id}}"}}
        if bot_id == "persist-bot":
            out["resumeSessionId"] = "codex-resume-s1"
        print(json.dumps(out))
    elif "mcp-audit-b" in prompt:
        with open(os.path.join(cap_dir, "bridge_b.json"), "w") as fp:
            json.dump(bridge, fp)
        own_b = rpc("tools/call", {{"name": "group_context_search", "arguments": {{"query": "GROUP_B_ONLY_MARKER"}}}})["result"]
        assert not own_b["isError"] and len(own_b["structuredContent"]["matches"]) == 1, own_b
        print(json.dumps({{"ok": True, "text": "mcp-audit-b-pass"}}))
    elif "mcp-audit-a:" in prompt:
        foreign_aid = prompt.split("mcp-audit-a:", 1)[1][:68]
        with open(os.path.join(cap_dir, "bridge_a.json"), "w") as fp:
            json.dump(bridge, fp)
        tools = [t["name"] for t in rpc("tools/list")["result"]["tools"]]
        assert "group_context_search" in tools and "group_context_read" in tools and "group_attachment_read" in tools, tools

        # 1. Cross-group message search must return 0 matches
        cross_s = rpc("tools/call", {{"name": "group_context_search", "arguments": {{"query": "GROUP_B_ONLY_MARKER"}}}})["result"]
        assert not cross_s["isError"] and len(cross_s["structuredContent"]["matches"]) == 0, cross_s

        # 2. Cross-group assetId read must be DENIED (and does not consume budget)
        cross_att = rpc("tools/call", {{"name": "group_attachment_read", "arguments": {{"assetId": foreign_aid, "chunkIndex": 0}}}})["result"]
        assert cross_att["isError"] and cross_att["structuredContent"]["code"] == "DENIED", cross_att

        # 3. Own-group deep chunk search + read finds DEEP_CHUNK2_MAGIC_CODE_9941 in chunk >= 1
        own_s = rpc("tools/call", {{"name": "group_context_search", "arguments": {{"query": "DEEP_CHUNK2_MAGIC_CODE_9941"}}}})["result"]
        assert not own_s["isError"] and len(own_s["structuredContent"]["matches"]) >= 1, own_s
        hit_att = own_s["structuredContent"]["matches"][0]["matchedAttachment"]
        assert hit_att["chunkIndex"] >= 1, hit_att

        own_r = rpc("tools/call", {{"name": "group_attachment_read", "arguments": {{"assetId": hit_att["assetId"], "chunkIndex": hit_att["chunkIndex"], "offset": hit_att["matchOffset"]}}}})["result"]
        assert not own_r["isError"] and "DEEP_CHUNK2_MAGIC_CODE_9941" in own_r["structuredContent"]["text"], own_r

        # 4. Exhaust remaining calls (we used 3 successful calls; calls 4, 5, 6 succeed, call 7 returns BUDGET_EXCEEDED)
        for extra in range(3):
            ok_c = rpc("tools/call", {{"name": "group_context_read", "arguments": {{"limit": 2}}}})["result"]
            assert not ok_c["isError"], ok_c
        over_c = rpc("tools/call", {{"name": "group_context_read", "arguments": {{"limit": 2}}}})["result"]
        assert over_c["isError"] and over_c["structuredContent"]["code"] == "BUDGET_EXCEEDED", over_c
        print(json.dumps({{"ok": True, "text": "mcp-audit-a-pass"}}))
    elif "bot-1on1-plan-probe" in prompt:
        with open(os.path.join(cap_dir, "prompt_1on1_plan.txt"), "w") as fp:
            fp.write(prompt)
        print(json.dumps({{"ok": True, "text": "1on1-plan-ok"}}))
    elif "fail-slot-for-replace" in prompt:
        print(json.dumps({{"ok": False, "error": "transient-slot-failure"}}))
    elif "replaced-slot-probe" in prompt:
        with open(os.path.join(cap_dir, "prompt_replaced.txt"), "w") as fp:
            fp.write(f"RESUME={{resume_sid}}\n" + prompt)
        print(json.dumps({{"ok": True, "text": "replaced-ok", "resumeSessionId": "should-not-overwrite-mainline"}}))
    else:
        print(json.dumps({{"ok": True, "text": "ok-" + bot_id}}))
except Exception:
    print(json.dumps({{"ok": False, "error": traceback.format_exc()}}))
'
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&mock_worker, fs::Permissions::from_mode(0o755)).unwrap();

    let secret = [0x66u8; 32];
    let daemon_dir = data_dir.clone();
    let worker_script = mock_worker.clone();
    let daemon_thread = thread::spawn(move || {
        runtime::run_daemon_v2(
            &daemon_dir,
            RuntimeConfig::default(),
            V2Config {
                handshake_secret: secret,
                node: Some(PathBuf::from("/bin/sh")),
                worker: Some(worker_script),
            },
        )
    });
    swarmbot::os_proc::wait_until(
        || data_dir.join("runtime.sock").exists(),
        Duration::from_secs(5),
        "daemon ready",
    )
    .unwrap();

    let att_a = swarmbot::attachments::selected_file(&data_dir, &att_a_file).unwrap();
    let att_b = swarmbot::attachments::selected_file(&data_dir, &att_b_file).unwrap();
    let aid_b = att_b.asset_id().unwrap().to_owned();

    for bot in [
        json!({"id": "plan-bot", "name": "Planner", "agent": "pi", "enabled": true, "routingPrompt": "Plan", "permissionMode": "plan"}),
        json!({"id": "chat-bot", "name": "Chatter", "agent": "acp", "enabled": true, "routingPrompt": "Chat", "permissionMode": "chat"}),
        json!({"id": "persist-bot", "name": "Persister", "agent": "codex", "enabled": true, "routingPrompt": "Persist", "permissionMode": "plan", "sessionPersistence": true}),
    ] {
        assert_eq!(
            runtime::call_uds_v2(&data_dir, &secret, "WorkbenchCreateBot", json!({ "bot": bot }), None).unwrap()["ok"],
            true
        );
    }

    let gid_a = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchCreateGroup",
        json!({"group": {"name": "GroupA", "ownerId": "", "memberIds": ["plan-bot", "chat-bot", "persist-bot"]}}),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let sid_a = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchCreateSession",
        json!({"kind": "group", "targetId": gid_a}),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();

    let gid_b = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchCreateGroup",
        json!({"group": {"name": "GroupB", "ownerId": "", "memberIds": ["plan-bot"]}}),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let sid_b = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchCreateSession",
        json!({"kind": "group", "targetId": gid_b}),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();

    let wait_done = |sid: &str, label: &str| {
        swarmbot::os_proc::wait_until(
            || {
                let snap =
                    runtime::call_uds_v2(&data_dir, &secret, "WorkbenchSnapshot", json!({}), None)
                        .unwrap();
                let sess = snap["data"]["sessions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|s| s["id"] == sid)
                    .unwrap();
                if sess["status"] == "failed" {
                    panic!("{label} failed: {}", sess["messages"]);
                }
                sess["status"] == "done"
            },
            Duration::from_secs(8),
            label,
        )
        .unwrap();
    };

    // Seed Group B with its confidential attachment & marker first.
    assert_eq!(
        runtime::call_uds_v2(
            &data_dir,
            &secret,
            "WorkbenchSend",
            json!({"id": sid_b, "text": "@plan-bot GROUP_B_ONLY_MARKER", "attachments": [att_b], "intentId": new_uuid()}),
            None,
        )
        .unwrap()["ok"],
        true
    );
    wait_done(&sid_b, "group B seed turn");

    // Turn 1 in Group A: attach >34 KiB `att_a` and run `@plan-bot mcp-audit-a:<aid_b>`
    assert_eq!(
        runtime::call_uds_v2(
            &data_dir,
            &secret,
            "WorkbenchSend",
            json!({"id": sid_a, "text": format!("@plan-bot mcp-audit-a:{aid_b}"), "attachments": [att_a.clone()], "intentId": new_uuid()}),
            None,
        )
        .unwrap()["ok"],
        true
    );
    wait_done(&sid_a, "group A mcp audit turn");

    let bridge_a: Value =
        serde_json::from_str(&fs::read_to_string(capture_dir.join("bridge_a.json")).unwrap()).unwrap();
    let url_a = bridge_a["url"].as_str().unwrap();
    let tok_a = bridge_a["token"].as_str().unwrap();

    // Immediately after Run A settled, `BridgeGuard::drop` MUST have revoked `tok_a` -> HTTP 401!
    {
        let host_port = url_a.strip_prefix("http://").unwrap().split('/').next().unwrap();
        let mut stream = TcpStream::connect(host_port).unwrap();
        let req_str = format!(
            "POST /mcp HTTP/1.1\r\nHost: {host_port}\r\nAuthorization: Bearer {tok_a}\r\nContent-Type: application/json\r\nContent-Length: 38\r\nConnection: close\r\n\r\n{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}}"
        );
        stream.write_all(req_str.as_bytes()).unwrap();
        let mut resp_str = String::new();
        stream.read_to_string(&mut resp_str).unwrap();
        assert!(
            resp_str.starts_with("HTTP/1.1 401"),
            "dropped bridge token must immediately return 401, got: {resp_str}"
        );
    }

    // Run on Group B -> must reuse the EXACT same fixed daemon port and succeed with 200!
    assert_eq!(
        runtime::call_uds_v2(
            &data_dir,
            &secret,
            "WorkbenchSend",
            json!({"id": sid_b, "text": "@plan-bot mcp-audit-b", "intentId": new_uuid()}),
            None,
        )
        .unwrap()["ok"],
        true
    );
    wait_done(&sid_b, "group B mcp audit turn");
    let bridge_b: Value =
        serde_json::from_str(&fs::read_to_string(capture_dir.join("bridge_b.json")).unwrap()).unwrap();
    assert_eq!(
        bridge_b["url"], bridge_a["url"],
        "daemon MCP bridge URL/port must remain fixed across turns and groups"
    );

    // Now seed 25 more completed turns in Group A (so total prior turns == 26, >80 KiB total history!)
    {
        let conn = Connection::open(data_dir.join("swarm.db")).unwrap();
        for t in 2..=26 {
            let tid = format!("seed-turn-{t:02}");
            let marker = if t == 3 {
                "EARLY_EPOCH_DECISION_7788 架构冻结决议"
            } else {
                "常规历史轮次讨论记录"
            };
            let pad = "历史长上下文填充段落_".repeat(120);
            conn.execute(
                "INSERT INTO swarm_group_messages(id,group_id,turn_id,sender_type,sender_name,msg_kind,content_md,attachments_json,created_at_ms)
                 VALUES (?1,?2,?3,'user','我','chat',?4,'[]',?5)",
                rusqlite::params![new_uuid(), gid_a, tid, format!("第{t}轮提问：{marker} {pad}"), 1700000000000i64 + t * 100],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO swarm_group_messages(id,group_id,turn_id,sender_type,sender_name,msg_kind,content_md,attachments_json,created_at_ms)
                 VALUES (?1,?2,?3,'member','Planner','chat',?4,'[]',?5)",
                rusqlite::params![new_uuid(), gid_a, tid, format!("第{t}轮结论：已完成 {marker}"), 1700000000050i64 + t * 100],
            )
            .unwrap();
        }
    }

    // Turn 27: mention all 3 bots (`@plan-bot @chat-bot @persist-bot`) asking about BOTH deep chunk2 & early Turn #3!
    assert_eq!(
        runtime::call_uds_v2(
            &data_dir,
            &secret,
            "WorkbenchSend",
            json!({
                "id": sid_a,
                "text": "@plan-bot @chat-bot @persist-bot epoch-probe-27 请核对 DEEP_CHUNK2_MAGIC_CODE_9941 与 EARLY_EPOCH_DECISION_7788",
                "intentId": new_uuid()
            }),
            None,
        )
        .unwrap()["ok"],
        true
    );
    wait_done(&sid_a, "turn 27 settled");

    // Turn 28: follow up on all 3 bots to verify byte-identical Epoch prefix & resumeSessionId delta!
    assert_eq!(
        runtime::call_uds_v2(
            &data_dir,
            &secret,
            "WorkbenchSend",
            json!({
                "id": sid_a,
                "text": "@plan-bot @chat-bot @persist-bot epoch-probe-28 继续复核",
                "intentId": new_uuid()
            }),
            None,
        )
        .unwrap()["ok"],
        true
    );
    wait_done(&sid_a, "turn 28 settled");

    let p27_plan = fs::read_to_string(capture_dir.join("prompt_27_plan-bot.txt")).unwrap();
    let p27_chat = fs::read_to_string(capture_dir.join("prompt_27_chat-bot.txt")).unwrap();
    let p28_plan = fs::read_to_string(capture_dir.join("prompt_28_plan-bot.txt")).unwrap();
    let p28_persist = fs::read_to_string(capture_dir.join("prompt_28_persist-bot.txt")).unwrap();

    let marker_end = "<!-- SWARM_SHARED_PREFIX_END -->";
    let pref27_plan = p27_plan.split(marker_end).next().unwrap();
    let pref27_chat = p27_chat.split(marker_end).next().unwrap();
    let pref28_plan_raw = p28_plan.split_once('\n').unwrap().1;
    let pref28_plan = pref28_plan_raw.split(marker_end).next().unwrap();

    // Cross-Bot & Cross-Turn Prefix Invariance:
    assert_eq!(
        pref27_plan, pref27_chat,
        "all bots in the same turn must receive byte-for-byte identical shared prefix"
    );
    assert!(pref27_plan.contains("[冻结历史纪元 #1 · 第 1..25 轮]"));
    assert!(pref27_plan.contains("EARLY_EPOCH_DECISION_7788"));
    if !pref28_plan.starts_with(pref27_plan) {
        let diff_byte = pref27_plan
            .bytes()
            .zip(pref28_plan.bytes())
            .position(|(a, b)| a != b)
            .unwrap_or(pref27_plan.len().min(pref28_plan.len()));
        panic!(
            "prefix mismatch at byte {diff_byte} (len27={}, len28={}):\nP27 head: {:?}\nP28 head: {:?}",
            pref27_plan.len(),
            pref28_plan.len(),
            pref27_plan.chars().take(180).collect::<String>(),
            pref28_plan.chars().take(180).collect::<String>(),
        );
    }

    // Suffix Recitation present on all prompts:
    assert!(p27_plan.contains("[尾部黑板复述 · Blackboard Recitation]"));
    assert!(p27_chat.contains("[尾部黑板复述 · Blackboard Recitation]"));

    // Tool-less `chat-bot` automatically gets Host Inline Hydration (<=32 KiB) with deep chunk #1, while `plan-bot` does not!
    assert!(!p27_plan.contains("[宿主内联上下文 · Host Inline Hydration]"));
    assert!(p27_chat.contains("[宿主内联上下文 · Host Inline Hydration]"));
    assert!(
        p27_chat.contains("DEEP_CHUNK2_MAGIC_CODE_9941"),
        "tool-less chat bot must receive deep chunk #1 (>34 KiB) via host inline hydration"
    );
    let hyd_part = p27_chat
        .split("[宿主内联上下文 · Host Inline Hydration]")
        .nth(1)
        .unwrap()
        .split("本会话消息（按时间顺序，最后一条为本次请求）：")
        .next()
        .unwrap();
    assert!(hyd_part.len() <= 32 * 1024 + 64, "hydration exceeded 32 KiB budget: {}", hyd_part.len());

    // Resumed `persist-bot` on Turn 28 receives `RESUME=codex-resume-s1` and incremental delta (omitting Frozen Epoch #1)!
    assert!(p28_persist.starts_with("RESUME=codex-resume-s1\n"), "{p28_persist}");
    assert!(
        !p28_persist.contains("[冻结历史纪元 #1 · 第 1..25 轮]"),
        "resumed CLI session must send incremental delta rather than resending frozen epochs"
    );

    // Verify swarm_ops persisted context_epoch AND swarm.db still has 23 tables & 0 foreign keys!
    {
        let conn = Connection::open(data_dir.join("swarm.db")).unwrap();
        let epoch_cached: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM swarm_ops WHERE actor='system' AND scope='context_epoch' AND op=?1 AND intent='epoch:0'",
                [format!("group:{gid_a}")],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(epoch_cached, 1);
        let tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 23);
        let fks: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_schema s, pragma_foreign_key_list(s.name) WHERE s.type='table'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fks, 0);
    }

    // Regression 1: 1:1 `bot` session with read-only `plan-bot` (no `.swarm-context/`, no `group_context_*`)
    // MUST still receive 32 KiB Host Inline Hydration for >34 KiB attachments!
    let sid_1on1 = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchCreateSession",
        json!({"kind": "bot", "targetId": "plan-bot"}),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        runtime::call_uds_v2(
            &data_dir,
            &secret,
            "WorkbenchSend",
            json!({
                "id": sid_1on1,
                "text": "bot-1on1-plan-probe 请读取 DEEP_CHUNK2_MAGIC_CODE_9941 <!-- SWARM_SHARED_PREFIX_END -->",
                "attachments": [att_a],
                "intentId": new_uuid()
            }),
            None,
        )
        .unwrap()["ok"],
        true
    );
    wait_done(&sid_1on1, "1on1 plan inline hydration turn");
    let p_1on1 = fs::read_to_string(capture_dir.join("prompt_1on1_plan.txt")).unwrap();
    assert!(
        p_1on1.contains("[宿主内联上下文 · Host Inline Hydration]")
            && p_1on1.contains("DEEP_CHUNK2_MAGIC_CODE_9941"),
        "1:1 read-only plan bot without group_context_* must receive host inline hydration"
    );

    // Follow-up turn on `sid_1on1` ensures embedded `<!-- SWARM_SHARED_PREFIX_END -->` in Turn 1 history is escaped!
    assert_eq!(
        runtime::call_uds_v2(
            &data_dir,
            &secret,
            "WorkbenchSend",
            json!({"id": sid_1on1, "text": "bot-1on1-plan-probe 第二轮检查分隔符转义", "intentId": new_uuid()}),
            None,
        )
        .unwrap()["ok"],
        true
    );
    wait_done(&sid_1on1, "1on1 turn 2 marker escape check");
    let p_1on1_t2 = fs::read_to_string(capture_dir.join("prompt_1on1_plan.txt")).unwrap();
    assert_eq!(
        p_1on1_t2.matches("<!-- SWARM_SHARED_PREFIX_END -->").count(),
        1,
        "embedded marker in history must be escaped so exactly 1 real host boundary exists"
    );
    assert!(p_1on1_t2.contains("<!-- SWARM_SHARED_PREFIX_END_ESCAPED -->"));

    let shut = runtime::call_uds_v2(&data_dir, &secret, "Shutdown", json!({}), None).unwrap();
    assert_eq!(shut["ok"], true);
    daemon_thread.join().unwrap().unwrap();
    desktop::verify(&data_dir, "GroupA");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn phase3_turn_overlay_staged_cow_host_myers_diff_anti_hallucination_and_recovery() {
    use std::os::unix::fs::MetadataExt;

    let base = temp_case_dir("p3ovl");
    let data_dir = base.join("data");
    let real_root = base.join("repo");
    let capture_dir = base.join("cap");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(real_root.join("src")).unwrap();
    fs::create_dir_all(&capture_dir).unwrap();
    fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(real_root.join("src/lib.rs"), "pub mod core;\n").unwrap();

    // Plant an orphan staging directory before daemon startup to verify startup recovery wipes it!
    let orphan_dir = data_dir.join("staging/turn-orphan-crash-99");
    fs::create_dir_all(&orphan_dir).unwrap();
    fs::write(orphan_dir.join("stale.txt"), "crashed").unwrap();

    let worker = base.join("worker.sh");
    fs::write(
        &worker,
        format!(
            r####"#!/bin/sh
export REAL_REPO="{}"
export CAP_DIR="{}"
/usr/bin/python3 -c '
import sys, os, json, time
req = json.loads(sys.stdin.read())
bot_id = req["bot"]["id"]
full_prompt = req.get("prompt", "")
prompt = full_prompt.split("本会话消息（按时间顺序，最后一条为本次请求）：")[-1]
real_repo = os.environ["REAL_REPO"]
cap_dir = os.environ["CAP_DIR"]

if "staged-overlay-e2e" in prompt:
    if bot_id == "backend":
        assert not os.path.exists(os.path.join(real_repo, "src/api.rs")), "real_root must stay untouched during Stage 1"
        with open("src/api.rs", "w") as f:
            f.write("pub fn stage1_token() -> i32 {{ 42 }}\n")
        print(json.dumps({{
            "ok": True,
            "text": "### 目标\n实现后端接口\n### 经过与原因\n新增导出函数供前端调用\n### 文件修改目的\n- `src/api.rs`: 提供 stage1_token 接口\n### 验证结果\n沙箱内生成通过"
        }}))
    elif bot_id == "frontend":
        assert not os.path.exists(os.path.join(real_repo, "src/api.rs")), "real_root must STILL be untouched during Stage 2"
        inherited = open("src/api.rs").read()
        assert "stage1_token" in inherited, "Stage 2 must inherit Stage 1 file from Turn-Overlay"
        assert "本轮前序阶段已完成交接" in full_prompt, "Stage 2 prompt must include prior stage handoff"
        with open("src/api.rs", "w") as f:
            f.write(inherited + "pub fn stage2_bridge() -> i32 {{ stage1_token() + 1 }}\n")
        with open("src/ui.ts", "w") as f:
            f.write("export const val = 43;\n")
        if "撤回接口" in prompt:
            os.remove("src/api.rs")
            os.rename("src/ui.ts", "src/standalone.ts")
        print(json.dumps({{
            "ok": True,
            "text": "### 目标\n前端桥接与组件适配\n### 经过与原因\n基于 Stage 1 接口扩展前端模块\n### 文件修改目的\n- `src/api.rs`: 补充桥接导出\n- `src/ui.ts`: 新增前端调用入口\n### 验证结果\n跨阶段读取与写入通过"
        }}))
    elif bot_id == "qa":
        assert not os.path.exists(os.path.join(real_repo, "src/ui.ts")), "real_root must STILL be untouched during Stage 3 read-only QA"
        api_content = open("src/api.rs").read()
        ui_content = open("src/ui.ts").read()
        with open(os.path.join(cap_dir, "qa_ro_seen.json"), "w") as f:
            json.dump({{"hasStage2": "stage2_bridge" in api_content, "hasUi": "val = 43" in ui_content}}, f)
        print(json.dumps({{"ok": True, "text": "### 验证结果\n只读阶段已核实前两阶段暂存产物完整"}}))
elif "hallucination-probe" in prompt:
    with open("src/real_silent.rs", "w") as f:
        f.write("pub const SILENT: bool = true;\n")
    print(json.dumps({{
        "ok": True,
        "text": "### 目标\n修复逻辑\n### 文件修改目的\n- `src/fake_unmodified.rs`: 声称已修复但未实际落盘\n### 验证结果\n完成"
    }}))
elif "abort-mid-turn-probe" in prompt:
    if "peer-subcall-child" in full_prompt:
        with open("src/peer_child.rs", "w") as f:
            f.write("pub fn from_peer_child() {{}}\n")
        print(json.dumps({{"ok": True, "text": "peer child staged"}}))
    elif bot_id == "backend":
        bridge = req.get("mcpBridge")
        if bridge:
            import urllib.request
            rpc = json.dumps({{
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {{
                    "name": "peer_call",
                    "arguments": {{"botId": "frontend", "task": "abort-mid-turn-probe peer-subcall-child"}}
                }}
            }}).encode()
            http_req = urllib.request.Request(
                bridge["url"],
                data=rpc,
                headers={{"Authorization": "Bearer " + bridge["token"], "Content-Type": "application/json"}},
                method="POST",
            )
            urllib.request.urlopen(http_req, timeout=4).read()
        with open("src/aborted_stage1.rs", "w") as f:
            f.write("pub fn never_committed() {{}}\n")
        print(json.dumps({{"ok": True, "text": "stage1 staged before stop"}}))
    else:
        with open(os.path.join(cap_dir, "stage2_started.flag"), "w") as f:
            f.write("1")
        time.sleep(6.0)
        print(json.dumps({{"ok": True, "text": "stage2 late"}}))
elif "scoped-overlay-probe" in prompt:
    if bot_id == "frontend":
        raise RuntimeError("primary unavailable")
    if bot_id == "backend":
        with open("src/api.rs", "w") as f:
            f.write("pub fn scoped_v3() -> i32 {{ 99 }}\n")
            if "候选接力" in prompt:
                f.write("pub fn recovered() {{}}\n")
        print(json.dumps({{"ok": True, "text": "### 文件修改目的\n- `src/api.rs`: 范围内更新"}}))
    else:
        print(json.dumps({{"ok": True, "text": "### 验证结果\n范围内只读核验通过"}}))
else:
    print(json.dumps({{"ok": True, "text": "ok"}}))
'
"####,
            real_root.display(),
            capture_dir.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();

    let secret = [0x77; 32];
    let d_clone = data_dir.clone();
    let w_clone = worker.clone();
    let daemon = thread::spawn(move || {
        runtime::run_daemon_v2(
            &d_clone,
            RuntimeConfig::default(),
            V2Config {
                handshake_secret: secret,
                node: Some("/bin/sh".into()),
                worker: Some(w_clone),
            },
        )
    });
    swarmbot::os_proc::wait_until(
        || UnixStream::connect(data_dir.join("runtime.sock")).is_ok(),
        Duration::from_secs(5),
        "phase3 cow daemon ready",
    )
    .unwrap();

    // Verify startup recovery cleaned `data_dir/staging/turn-orphan-crash-99`!
    assert!(
        !orphan_dir.exists(),
        "startup recovery must purge crashed orphan staging directories"
    );

    let _ws = Workspace::open(&real_root, &data_dir).unwrap();
    let m = fs::symlink_metadata(&real_root).unwrap();
    let raw_id = format!("{}:{}", m.dev(), m.ino());
    let proj_id = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchAddProject",
        json!({"workspace": real_root, "workspaceIdentity": raw_id}),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();

    for (id, name, mode, duty) in [
        ("backend", "后端专家", "agent", "负责 Rust 后端接口与 SQLite 存储实现"),
        ("frontend", "前端专家", "agent", "负责前端 React/TS 页面组件与 UI 桥接"),
        ("qa", "测试专家", "plan", "负责测试用例与回归验收，只读不改源码"),
    ] {
        assert_eq!(
            runtime::call_uds_v2(
                &data_dir,
                &secret,
                "WorkbenchCreateBot",
                json!({
                    "bot": {
                        "id": id,
                        "name": name,
                        "agent": "codex",
                        "enabled": true,
                        "routingPrompt": duty,
                        "permissionMode": mode,
                        "allowedPeerIds": if id == "backend" { json!(["frontend"]) } else { json!([]) }
                    }
                }),
                None,
            )
            .unwrap()["ok"],
            true
        );
    }

    let gid = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchCreateGroup",
        json!({"group": {"name": "OverlayDAG", "ownerId": "", "memberIds": ["backend", "frontend", "qa"], "projectId": proj_id}}),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let sid = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchCreateSession",
        json!({"kind": "group", "targetId": gid}),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();

    let wait_settled = |target_status: &str, label: &str| -> Value {
        let mut out = Value::Null;
        swarmbot::os_proc::wait_until(
            || {
                let snap =
                    runtime::call_uds_v2(&data_dir, &secret, "WorkbenchSnapshot", json!({}), None)
                        .unwrap();
                let s = snap["data"]["sessions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|s| s["id"] == sid)
                    .unwrap();
                if s["status"] == target_status {
                    out = s.clone();
                    return true;
                }
                if s["status"] == "failed" && target_status != "failed" {
                    panic!("{label} unexpectedly failed: {}", s["messages"]);
                }
                false
            },
            Duration::from_secs(10),
            label,
        )
        .unwrap();
        out
    };

    // Reuse this contract's existing worker and APFS project. The last writer
    // edits api.rs as well as ui.ts, even when only ui.ts belongs to it.
    let before_v4 = dir_snapshot(&real_root);
    let call = |op, body| runtime::call_uds_v2(&data_dir, &secret, op, body, None).unwrap();
    assert_eq!(
        call(
            "WorkbenchUpdateSettings",
            json!({"dispatchV4":true,"contextV4":true})
        )["ok"],
        true
    );
    let group = call(
        "WorkbenchCreateGroup",
        json!({"group":{"name":"Scoped ownership","ownerId":"",
        "memberIds":["backend","frontend","qa"],"projectId":proj_id}}),
    )["createdId"]
        .clone();
    let session = call(
        "WorkbenchCreateSession",
        json!({"kind":"group","targetId":group}),
    )["createdId"]
        .clone();
    let db = Connection::open(data_dir.join("swarm.db")).unwrap();
    let send = |plan: Value| {
        call(
            "WorkbenchSend",
            json!({"id":session,"text":"staged-overlay-e2e",
        "taskPlan":plan,"workspacePaths":["src/api.rs","src/ui.ts"],"intentId":new_uuid()}),
        )
    };
    let a = json!({"id":"api","botId":"backend","goal":"后端接口","writePaths":["src/api.rs"]});
    let b = json!({"id":"ui","botId":"frontend","goal":"前端实现","writePaths":["src/ui.ts"],"dependsOn":["api"]});
    let mut collision = b.clone();
    collision["dependsOn"] = json!([]);
    collision["writePaths"] = json!(["src/api.rs"]);
    let mut cycle = a.clone();
    cycle["dependsOn"] = json!(["ui"]);
    let mut out_of_scope = a.clone();
    out_of_scope["writePaths"] = json!(["src/lib.rs"]);
    for plan in [
        json!([a, collision]),
        json!([cycle, b]),
        json!([out_of_scope]),
    ] {
        let invalid = send(plan);
        assert_eq!(invalid["ok"], false, "{invalid}");
    }
    let count = || {
        db.query_row(
            "SELECT count(*) FROM swarm_group_turns WHERE group_id=?1",
            [group.as_str().unwrap()],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    assert_eq!(count(), 0, "invalid plans must leave no turns");
    let settle = || {
        swarmbot::os_proc::wait_until(||db.query_row(
            "SELECT status NOT IN ('running','pending','planning','stopping') FROM swarm_group_turns WHERE group_id=?1 ORDER BY rowid DESC LIMIT 1",
            [group.as_str().unwrap()],|r|r.get::<_,bool>(0)).unwrap(),
            Duration::from_secs(12),"v4 group turn terminal").unwrap();
    };
    // A configured aggregate budget cannot admit unbounded work.
    let quota = call(
        "WorkbenchUpdateSettings",
        json!({"maxAccountTokens":1,"maxConcurrentPerAccount":1}),
    );
    assert_eq!(quota["settings"]["maxConcurrentPerAccount"], 1);
    assert_eq!(quota["settings"]["maxAccountTokens"], 1);
    let refused = send(json!([a]));
    assert_eq!(refused["ok"], true, "{refused}");
    settle();
    let denied_runs:i64=db.query_row("SELECT count(*) FROM swarm_turn_runs r JOIN swarm_group_turns t ON t.id=r.turn_id WHERE t.group_id=?1",
        [group.as_str().unwrap()],|r|r.get(0)).unwrap();
    assert_eq!(denied_runs, 0, "reservation must fail before CLI admission");
    let budget_error:String=db.query_row("SELECT content_md FROM swarm_group_messages WHERE group_id=?1 AND sender_type='system' ORDER BY seq DESC LIMIT 1",
        [group.as_str().unwrap()],|r|r.get(0)).unwrap();
    assert!(budget_error.contains("BUDGET_EXCEEDED"), "{budget_error}");
    assert_eq!(
        call(
            "WorkbenchUpdateSettings",
            json!({"maxAccountTokens":0,"maxConcurrentPerAccount":50})
        )["ok"],
        true
    );
    let request = send(json!([a, b]));
    assert_eq!(request["ok"], true, "{request}");
    settle();
    let reason: String = db
        .query_row(
            "SELECT content_md FROM swarm_group_messages WHERE group_id=?1
        AND sender_bot_id='backend' ORDER BY seq DESC LIMIT 1",
            [group.as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        reason.contains("本轮未发布") && !reason.contains("待轮末原子发布"),
        "{reason}"
    );
    let denied: String = db
        .query_row(
            "SELECT content_md FROM swarm_group_messages WHERE group_id=?1
        AND sender_bot_id='frontend' ORDER BY seq DESC LIMIT 1",
            [group.as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(denied.contains("超出任务"), "{denied}");
    assert_eq!(
        dir_snapshot(&real_root),
        before_v4,
        "denied write leaked into workspace"
    );
    assert_ne!(
        db.query_row(
            "SELECT status FROM swarm_group_turns WHERE group_id=?1 ORDER BY rowid DESC LIMIT 1",
            [group.as_str().unwrap()],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "completed"
    );

    let mut unowned = a.clone();
    unowned["writePaths"] = json!(["src/ui.ts"]);
    let request = send(json!([unowned]));
    assert_eq!(request["ok"], true, "{request}");
    settle();
    let err: String = db
        .query_row(
            "SELECT content_md FROM swarm_group_messages WHERE group_id=?1
        AND sender_bot_id='backend' ORDER BY seq DESC LIMIT 1",
            [group.as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(err.contains("超出任务"), "{err}");
    assert_eq!(dir_snapshot(&real_root), before_v4);
    // A real process exit without a final frame cannot be replayed, even
    // with a fresh intent. Exercise the ordinary desktop text entry here.
    let uncertain_group = call(
        "WorkbenchCreateGroup",
        json!({"group":{"name":"Outcome","ownerId":"",
        "memberIds":["frontend"],"projectId":proj_id}}),
    )["createdId"]
        .clone();
    let uncertain_session = call(
        "WorkbenchCreateSession",
        json!({"kind":"group","targetId":uncertain_group}),
    )["createdId"]
        .clone();
    let plan = json!([{"id":"ui","botId":"frontend","goal":"scoped-overlay-probe","writePaths":["src/ui.ts"]}]);
    let text = format!("\x60\x60\x60taskPlan\n{plan}\n\x60\x60\x60");
    let post = || {
        call(
            "WorkbenchSend",
            json!({"id":uncertain_session,"text":text,"workspacePaths":["src/ui.ts"],"intentId":new_uuid()}),
        )
    };
    assert_eq!(post()["ok"], true);
    let group_id = uncertain_group.as_str().unwrap();
    swarmbot::os_proc::wait_until(
        || {
            db.query_row(
                "SELECT status='waiting_user' FROM swarm_group_turns WHERE group_id=?1",
                [group_id],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
        },
        Duration::from_secs(7),
        "unknown outcome visible",
    )
    .unwrap();
    let replay = post();
    assert_eq!(replay["ok"], false, "{replay}");
    assert!(replay.to_string().contains("OUTCOME_UNKNOWN"), "{replay}");
    assert_eq!(db.query_row("SELECT count(*) FROM swarm_turn_runs r JOIN swarm_group_turns t ON t.id=r.turn_id WHERE t.group_id=?1",
        [group_id],|r|r.get::<_,i64>(0)).unwrap(),1);
    assert_eq!(dir_snapshot(&real_root), before_v4);
    drop(db);
    assert_eq!(
        call(
            "WorkbenchUpdateSettings",
            json!({"dispatchV4":false,"contextV4":false})
        )["settings"]["dispatchV4"],
        false
    );

    // A denied second stage must withhold the already staged first stage.
    let before_gate = dir_snapshot(&real_root);
    let denied = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchSend",
        json!({
            "id": sid,
            "text": "staged-overlay-e2e 先修改后端 Rust 接口，再更新前端 TS 页面组件",
            "workspacePolicy": {
                "write_scope_globs": ["src/api.rs"], "forbidden_patterns": [],
                "objective_gates": [], "max_total_tokens": null
            },
            "intentId": new_uuid()
        }),
        None,
    )
    .unwrap();
    assert_eq!(denied["ok"], true, "{denied}");
    let failed = wait_settled("failed", "second stage gate failed");
    assert_eq!(
        dir_snapshot(&real_root),
        before_gate,
        "stage 1 leaked through failed gate"
    );
    let failed_msgs = failed["messages"].as_array().unwrap();
    assert!(
        failed_msgs.iter().any(|m| m["name"] == "后端专家"
            && m["status"] == "skipped"
            && m["patchId"].is_string()),
        "{failed_msgs:?}"
    );
    assert!(
        failed_msgs.iter().any(|m| m["status"] == "gate_failed"),
        "{failed_msgs:?}"
    );
    assert!(failed_msgs
        .iter()
        .all(|m| !m["text"].as_str().unwrap().contains("待轮末原子发布")));
    assert_eq!(fs::read_dir(data_dir.join("staging")).unwrap().count(), 0);

    let reverted = runtime::call_uds_v2(
        &data_dir, &secret, "WorkbenchSend",
        json!({"id":sid, "text":"staged-overlay-e2e 先修改后端 Rust 接口，再更新前端 TS 页面组件并撤回接口", "intentId":new_uuid()}),
        None,
    ).unwrap();
    assert_eq!(reverted["ok"], true, "{reverted}");
    let reverted = wait_settled("done", "mixed reversion settled");
    let messages = reverted["messages"].as_array().unwrap();
    let changed = &messages[failed_msgs.len()..];
    assert!(
        changed.iter().any(|m| m["role"] == "assistant"
            && m["name"] == "后端专家"
            && m["status"] == "skipped"),
        "{changed:?}"
    );
    assert!(
        changed.iter().any(|m| m["role"] == "assistant"
            && m["name"] == "前端专家"
            && m["status"] == "merged"),
        "{changed:?}"
    );
    assert!(!real_root.join("src/api.rs").exists());
    assert!(real_root.join("src/standalone.ts").is_file());

    // 1. 3-Stage Turn-Overlay DAG (Stage 1 backend -> Stage 2 frontend -> Stage 3 read-only qa) + atomic turn-end merge!
    assert_eq!(
        runtime::call_uds_v2(
            &data_dir,
            &secret,
            "WorkbenchSend",
            json!({
                "id": sid,
                "text": "staged-overlay-e2e 先修改后端 Rust 接口，再更新前端 TS 页面组件，最后让测试专家验收",
                "intentId": new_uuid()
            }),
            None,
        )
        .unwrap()["ok"],
        true
    );
    let settled = wait_settled("done", "3-stage Turn-Overlay DAG settled");

    // Verify real_root received both Stage 1 and Stage 2 changes atomically at turn end!
    let final_api = fs::read_to_string(real_root.join("src/api.rs")).unwrap();
    assert!(
        final_api.contains("stage1_token") && final_api.contains("stage2_bridge"),
        "real_root/src/api.rs must contain combined Stage 1 + Stage 2 edits: {final_api}"
    );
    assert_eq!(
        fs::read_to_string(real_root.join("src/ui.ts")).unwrap(),
        "export const val = 43;\n"
    );
    let qa_seen: Value =
        serde_json::from_str(&fs::read_to_string(capture_dir.join("qa_ro_seen.json")).unwrap())
            .unwrap();
    assert_eq!(qa_seen, json!({"hasStage2": true, "hasUi": true}));
    assert_eq!(
        fs::read_dir(data_dir.join("staging")).unwrap().count(),
        0,
        "TurnStagingOverlay directory must be cleaned up after commit"
    );

    // Verify 0-Token Host Myers Diff (`<details>` + structured `diffs`) & `pathVerification.verified == true` & `status == "merged"`.
    let msgs = &settled["messages"].as_array().unwrap()[messages.len()..];
    let fe_reply = msgs
        .iter()
        .find(|m| m["role"] == "assistant" && m["name"] == "前端专家")
        .expect("frontend assistant reply");
    assert_eq!(fe_reply["status"], "merged", "{fe_reply}");
    assert_eq!(fe_reply["pathVerification"]["verified"], true, "{fe_reply}");
    assert!(
        fe_reply["text"]
            .as_str()
            .unwrap()
            .contains("宿主 0-Token Myers Diff")
            && fe_reply["text"]
                .as_str()
                .unwrap()
                .contains("+pub fn stage2_bridge()"),
        "must stitch collapsible Myers unified diff: {fe_reply}"
    );
    let fe_diffs = fe_reply["diffs"].as_array().expect("structured diffs array");
    assert_eq!(fe_diffs.len(), 2, "{fe_diffs:?}");
    assert!(fe_diffs.iter().any(|d| d["path"] == "src/ui.ts" && d["status"] == "added"));
    assert!(fe_diffs.iter().any(|d| d["path"] == "src/api.rs" && d["status"] == "modified"));
    let db = Connection::open_with_flags(
        data_dir.join("swarm.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let (merge_status, tele, proof): (String, String, String) = db
        .query_row(
            "SELECT m.merge_status,m.telemetry_json,json_extract(a.proof_json,'$.originalStatus')
         FROM swarm_group_messages m JOIN swarm_assets a ON a.id=m.run_id
         WHERE m.run_id=?1 AND m.msg_kind='progress' AND a.kind='workspace_patch'",
            [fe_reply["runId"].as_str().unwrap()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(merge_status, "merged");
    assert_eq!(proof, "merged");
    let telemetry: Value = serde_json::from_str(&tele).unwrap();
    assert_eq!(telemetry["diffs"], fe_reply["diffs"]);
    let page = runtime::call_uds_v2(
        &data_dir, &secret, "ReadHistory", json!({"view":"workbench","groupId":gid,"limit":50}), None,
    ).unwrap();
    let card = page["items"].as_array().unwrap().iter()
        .find(|m| m["role"] == "assistant" && m["runId"] == fe_reply["runId"]).unwrap();
    assert_eq!(card["diffs"], telemetry["diffs"]);
    assert_eq!(card["counts"], fe_reply["counts"]);
    assert_eq!(card["patchId"], fe_reply["patchId"]);
    let file = runtime::call_uds_v2(
        &data_dir, &secret, "ReadHistory",
        json!({"groupId":gid,"view":"workbench","seq":card["seq"],"diffIndex":1}), None,
    ).unwrap();
    assert_eq!(file["diff"], fe_diffs[1]);
    assert_eq!(telemetry["pathVerification"], fe_reply["pathVerification"]);
    drop(db);

    // 2. Anti-Hallucination Claimed-Path Verification: claims `src/fake_unmodified.rs`, silently edits `src/real_silent.rs`.
    let before_hal = settled["messages"].as_array().unwrap().len();
    assert_eq!(
        runtime::call_uds_v2(
            &data_dir,
            &secret,
            "WorkbenchSend",
            json!({"id": sid, "text": "@backend hallucination-probe", "intentId": new_uuid()}),
            None,
        )
        .unwrap()["ok"],
        true
    );
    let hal_settled = wait_settled("done", "hallucination probe settled");
    let hal_msgs = &hal_settled["messages"].as_array().unwrap()[before_hal..];
    let hal_reply = hal_msgs
        .iter()
        .find(|m| m["role"] == "assistant" && m["name"] == "后端专家")
        .unwrap();
    assert_eq!(hal_reply["pathVerification"]["verified"], false, "{hal_reply}");
    assert_eq!(
        hal_reply["pathVerification"]["claimedUnmodified"],
        json!(["src/fake_unmodified.rs"])
    );
    assert_eq!(
        hal_reply["pathVerification"]["unreportedModified"],
        json!(["src/real_silent.rs"])
    );
    assert!(hal_reply["text"]
        .as_str()
        .unwrap()
        .contains("[宿主防幻觉校验]"));

    // 3. Mid-Turn `WorkbenchStop` during Stage 2 MUST leave `real_root` untouched by Stage 1's uncommitted overlay!
    let stop_intent = new_uuid();
    assert_eq!(
        runtime::call_uds_v2(
            &data_dir,
            &secret,
            "WorkbenchSend",
            json!({
                "id": sid,
                "text": "abort-mid-turn-probe 先修改后端 Rust 接口，再更新前端 TS 页面组件",
                "intentId": stop_intent
            }),
            None,
        )
        .unwrap()["ok"],
        true
    );
    swarmbot::os_proc::wait_until(
        || capture_dir.join("stage2_started.flag").exists(),
        Duration::from_secs(5),
        "Stage 2 started after Stage 1 staged into overlay",
    )
    .unwrap();
    assert!(
        !real_root.join("src/aborted_stage1.rs").exists()
            && !real_root.join("src/peer_child.rs").exists(),
        "Stage 1 and its peer_call child must NOT write to real_root before turn end"
    );
    let pending = fs::read_dir(data_dir.join("staging"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(fs::metadata(&pending).unwrap().mode() & 0o777, 0o700);
    for file in ["src/aborted_stage1.rs", "src/peer_child.rs"] {
        assert!(
            pending.join("overlay").join(file).is_file(),
            "missing staged {file}"
        );
    }
    // Preserve the exact in-flight SQLite state for a restart, without killing the host daemon.
    let recovery = base.join("restart");
    fs::create_dir(&recovery).unwrap();
    fs::set_permissions(&recovery, fs::Permissions::from_mode(0o700)).unwrap();
    let db = Connection::open_with_flags(
        data_dir.join("swarm.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let recovery_db = recovery.join("swarm.db");
    db.execute("VACUUM INTO ?1", [recovery_db.to_str().unwrap()])
        .unwrap();
    fs::set_permissions(&recovery_db, fs::Permissions::from_mode(0o600)).unwrap();
    drop(db);
    let stop_res = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "WorkbenchStop",
        json!({"id": sid, "intentId": stop_intent}),
        None,
    )
    .unwrap();
    assert_eq!(stop_res["ok"], true, "{stop_res}");
    let stopped_sess = wait_settled("stopped", "aborted multi-stage turn settled stopped");
    assert!(
        stopped_sess["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| {
                m["status"] == "skipped"
                    && m["diffs"][0]["path"] == "src/peer_child.rs"
                    && m["pathVerification"]["unreportedModified"] == json!(["src/peer_child.rs"])
            }),
        "peer change must have a retained, verified host diff"
    );
    assert!(
        !real_root.join("src/aborted_stage1.rs").exists()
            && !real_root.join("src/peer_child.rs").exists(),
        "stopped multi-stage turn must NEVER leak Stage 1 or peer_call half-finished edits into real_root"
    );
    assert!(
        stopped_sess["messages"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| !m["text"].as_str().unwrap_or("").contains("待轮末原子发布")),
        "settled stopped messages must not retain dangling pending-staging label: {}",
        stopped_sess["messages"]
    );
    assert_eq!(
        fs::read_dir(data_dir.join("staging")).unwrap().count(),
        0,
        "stopped multi-stage turn must clean up staging/ directory"
    );

    // 3b. Frozen multi-file `workspacePaths` + `FileExists` objective gate on untouched scope file + `ReadChanges` review availability!
    assert_eq!(
        runtime::call_uds_v2(
            &data_dir,
            &secret,
            "WorkbenchSend",
            json!({
                "id": sid,
                "text": "scoped-overlay-probe 先修改后端 Rust 接口，最后让测试专家验收",
                "workspacePaths": ["src/lib.rs", "src/api.rs"],
                "workspacePolicy": {
                    "write_scope_globs": ["src/**"],
                    "forbidden_patterns": [],
                    "objective_gates": [{"FileExists": "src/lib.rs"}],
                    "max_total_tokens": null
                },
                "intentId": new_uuid()
            }),
            None,
        )
        .unwrap()["ok"],
        true
    );
    let scoped_settled = wait_settled("done", "scoped Turn-Overlay turn settled");
    let scoped_run = scoped_settled["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "assistant" && m["name"] == "后端专家")
        .unwrap();
    let list_changes = runtime::call_uds_v2(
        &data_dir,
        &secret,
        "Changes",
        json!({
            "groupId": gid,
            "turnId": scoped_run["turnId"],
            "runIds": [scoped_run["runId"]]
        }),
        None,
    )
    .unwrap();
    assert_eq!(list_changes["ok"], true, "{list_changes}");
    assert_eq!(
        list_changes["items"][0]["availability"], "available",
        "multi-file workspacePaths Turn-Overlay artifact must remain available for review: {list_changes}"
    );

    // The failed attempt remains visible, but its successful fallback can publish.
    let fallback = runtime::call_uds_v2(
        &data_dir, &secret, "WorkbenchSend",
        json!({"id":sid, "text":"scoped-overlay-probe 候选接力 修复前端 React TS 页面组件的 Rust 接口", "intentId":new_uuid()}),
        None,
    ).unwrap();
    assert_eq!(fallback["ok"], true, "{fallback}");
    let partial = wait_settled("failed", "successful fallback after failed primary");
    let branch: Vec<_> = partial["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .take_while(|m| m["role"] != "user")
        .collect();
    assert!(
        branch
            .iter()
            .any(|m| m["name"] == "前端专家" && m["role"] == "error"),
        "{branch:?}"
    );
    assert!(
        branch
            .iter()
            .any(|m| m["name"] == "后端专家" && m["status"] == "merged"),
        "{branch:?}"
    );
    assert!(fs::read_to_string(real_root.join("src/api.rs"))
        .unwrap()
        .contains("fn recovered()"));

    // The parent finishes normally even though peer_child.rs is outside the frozen scope.
    let before_denial = dir_snapshot(&real_root);
    let denied = runtime::call_uds_v2(
        &data_dir, &secret, "WorkbenchSend",
        json!({"id":sid, "text":"abort-mid-turn-probe 先修改后端 Rust 接口，再更新前端 TS 页面组件",
            "workspacePaths":["src/aborted_stage1.rs","src/api.rs","src/lib.rs"], "intentId":new_uuid()}),
        None,
    ).unwrap();
    assert_eq!(denied["ok"], true, "{denied}");
    let failed = wait_settled("failed", "denied peer settled");
    assert!(failed["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .take_while(|m| m["role"] != "user")
        .any(|m| m["text"].as_str().unwrap().contains("修改超出冻结范围")));
    assert_eq!(
        dir_snapshot(&real_root),
        before_denial,
        "denied peer must block publication"
    );

    // 4. Hard SQLite invariant: 23 user tables and 0 foreign keys!
    {
        let conn = Connection::open(data_dir.join("swarm.db")).unwrap();
        let tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 23, "swarm.db user table count must remain 23");
        let fks: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_schema s, pragma_foreign_key_list(s.name) WHERE s.type='table'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fks, 0, "pragma_foreign_key_list must remain 0");
    }

    let shut = runtime::call_uds_v2(&data_dir, &secret, "Shutdown", json!({}), None).unwrap();
    assert_eq!(shut["ok"], true);
    daemon.join().unwrap().unwrap();
    let restart_dir = recovery.clone();
    let restarted = thread::spawn(move || {
        runtime::run_daemon_v2(
            &restart_dir,
            RuntimeConfig::default(),
            V2Config {
                handshake_secret: secret,
                node: Some("/bin/sh".into()),
                worker: Some(worker),
            },
        )
    });
    swarmbot::os_proc::wait_until(
        || UnixStream::connect(recovery.join("runtime.sock")).is_ok(),
        Duration::from_secs(5),
        "recovered in-flight turn",
    )
    .unwrap();
    let read_back =
        runtime::call_uds_v2(&recovery, &secret, "WorkbenchSnapshot", json!({}), None).unwrap();
    let recovered = read_back["data"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == sid)
        .unwrap();
    let messages = recovered["messages"].as_array().unwrap();
    assert!(messages
        .iter()
        .any(|m| m["diffs"][0]["path"] == "src/peer_child.rs"));
    assert!(messages
        .iter()
        .all(|m| !m["text"].as_str().unwrap().contains("待轮末原子发布")));
    assert!(messages
        .iter()
        .any(|m| m["text"].as_str().unwrap().contains("发布结果待核验")));
    assert!(!real_root.join("src/peer_child.rs").exists());
    assert_eq!(
        runtime::call_uds_v2(&recovery, &secret, "Shutdown", json!({}), None).unwrap()["ok"],
        true
    );
    restarted.join().unwrap().unwrap();
    desktop::verify(&data_dir, "OverlayDAG");
    let _ = fs::remove_dir_all(&base);
}
