use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use swarmbot::desktop::{DesktopClient, DesktopClientConfig};
use swarmbot::protocol::{
    BotEntry, BotStoreFile, CreateGroupReq, ReadSnapshotReq, SelectedTurnView, StopTurnReq,
    SubmitTurnReq,
};
use swarmbot::runtime::call_uds;
use swarmbot::storage::{self, settings, Storage};
use swarmbot::{new_uuid, OFFLINE_STUB_AGENT};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let base = if cfg!(target_os = "macos") {
            PathBuf::from("/private/tmp")
        } else {
            std::env::temp_dir()
        };
        let path = base
            .canonicalize()
            .unwrap()
            .join(format!("sb-settings-{}", new_uuid()));
        fs::create_dir(&path).unwrap();
        let bots = ["lead", "member-a", "member-b"]
            .into_iter()
            .map(|id| BotEntry {
                id: id.to_owned(),
                name: id.to_owned(),
                agent: OFFLINE_STUB_AGENT.into(),
                enabled: true,
                custom_command: None,
            })
            .collect();
        fs::write(
            path.join("bots.json"),
            serde_json::to_vec(&BotStoreFile { bots }).unwrap(),
        )
        .unwrap();
        Self(path)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = call_uds(&self.0, "Shutdown", json!({}));
        if let Err(e) = fs::remove_dir_all(&self.0) {
            eprintln!("failed to remove isolated settings test directory: {e}");
        }
    }
}

fn group() -> CreateGroupReq {
    CreateGroupReq {
        name: "设置契约群".into(),
        coordinator_bot_id: "lead".into(),
        member_bot_ids: vec!["member-a".into(), "member-b".into()],
        workspace_ref: None,
        default_multi_model_enabled: None,
    }
}

fn message(id: &str, bots: &[&str]) -> SubmitTurnReq {
    SubmitTurnReq {
        group_id: id.into(),
        client_message_id: new_uuid(),
        text: "验证本地运行辅助文件保留策略".into(),
        mentions: Some(bots.iter().map(|bot| (*bot).to_owned()).collect()),
        attachments: None,
        comparison: None,
    }
}

fn options(enabled: bool, global: usize, engine: usize, bot: usize, retention: usize) -> Value {
    json!({"action":"save","settings":{"enabled":enabled,"globalLimit":global,"engineLimit":engine,"botLimit":bot,"retention":retention}})
}

#[test]
fn settings_validation_persistence_admission_and_diagnostics() {
    let sandbox = Sandbox::new();
    let dir = &sandbox.0;
    let mut storage = Mutex::new(Storage::open(dir).unwrap());
    let bots = storage::load_bots(dir).unwrap();
    let group_id = storage
        .get_mut()
        .unwrap()
        .create_group(&new_uuid(), "owner", &group(), &bots)
        .unwrap()
        .group
        .id;
    let settings =
        |storage: &Mutex<Storage>, body| settings::handle(storage, dir, "owner", &new_uuid(), body);
    let default = settings(&storage, json!({"action":"get"})).unwrap();
    assert_eq!(
        default["settings"],
        options(true, 10, 6, 5, 500)["settings"]
    );
    assert!(!dir.join("settings.json").exists());
    for invalid in [
        options(true, 51, 6, 5, 500),
        options(true, 10, 0, 5, 500),
        options(true, 10, 6, 6, 500),
        options(true, 10, 6, 5, 19),
        options(true, 10, 6, 5, 5001),
    ] {
        assert_eq!(
            settings(&storage, invalid).unwrap_err().code,
            "INVALID_SETTINGS"
        );
    }
    assert!(!dir.join("settings.json").exists());
    let save = |storage: &Mutex<Storage>, enabled, global, engine, bot| {
        settings(storage, options(enabled, global, engine, bot, 5000)).unwrap();
    };
    save(&storage, true, 50, 30, 1);
    let first = message(&group_id, &["member-a"]);
    storage
        .get_mut()
        .unwrap()
        .submit_turn(&new_uuid(), "owner", &first, &bots, true)
        .unwrap();
    let rejected = storage
        .get_mut()
        .unwrap()
        .submit_turn(
            &new_uuid(),
            "owner",
            &message(&group_id, &["member-a"]),
            &bots,
            true,
        )
        .unwrap_err();
    assert_eq!(rejected.code, "BUSY");
    assert!(rejected.message.contains("单 Bot"));
    assert!(rejected.message.contains("设置契约群"));
    save(&storage, true, 50, 1, 5);
    assert!(storage
        .get_mut()
        .unwrap()
        .submit_turn(
            &new_uuid(),
            "owner",
            &message(&group_id, &["member-b"]),
            &bots,
            true
        )
        .unwrap_err()
        .message
        .contains("引擎"));
    save(&storage, true, 1, 30, 5);
    assert!(storage
        .get_mut()
        .unwrap()
        .submit_turn(
            &new_uuid(),
            "owner",
            &message(&group_id, &["member-b"]),
            &bots,
            true
        )
        .unwrap_err()
        .message
        .contains("全局"));
    save(&storage, false, 50, 30, 5);
    assert_eq!(
        storage
            .get_mut()
            .unwrap()
            .submit_turn(
                &new_uuid(),
                "owner",
                &message(&group_id, &["member-b"]),
                &bots,
                true
            )
            .unwrap_err()
            .code,
        "EXECUTION_DISABLED"
    );
    assert!(
        storage
            .get_mut()
            .unwrap()
            .submit_turn(&new_uuid(), "owner", &first, &bots, true)
            .unwrap()
            .response
            .deduplicated
    );
    let snapshot = storage
        .get_mut()
        .unwrap()
        .read_snapshot(&ReadSnapshotReq {
            group_id,
            turn_id: None,
            watch_seqs: None,
            limit: None,
        })
        .unwrap();
    assert_eq!(snapshot.recent_messages.len(), 1);
    let diagnostic = settings(&storage, json!({"action":"diagnose"})).unwrap();
    assert_eq!(diagnostic["diagnostics"]["journalMode"], "wal");
    assert_eq!(diagnostic["diagnostics"]["activeDispatches"], 1);
    assert_eq!(diagnostic["diagnostics"]["foreignKeys"], false);
    if cfg!(target_os = "macos") {
        assert!(diagnostic["diagnostics"]["apfs"].is_boolean());
    }
    let file = dir.join("settings.json");
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    drop(storage);
    let storage = Mutex::new(Storage::open(dir).unwrap());
    assert_eq!(
        settings(&storage, json!({"action":"get"})).unwrap()["settings"],
        options(false, 50, 30, 5, 5000)["settings"]
    );
    let canary = dir.join("unrelated.json");
    fs::rename(&file, &canary).unwrap();
    let original = fs::read(&canary).unwrap();
    symlink(&canary, &file).unwrap();
    assert!(settings::check_submit(dir).is_err());
    assert!(settings(&storage, options(true, 10, 6, 5, 500)).is_err());
    assert_eq!(fs::read(&canary).unwrap(), original);
}

fn uds(dir: &Path, body: Value) -> Value {
    call_uds(dir, "Settings", body).expect("Settings UDS")
}

fn selected(client: &DesktopClient, group: &str, turn: &str) -> SelectedTurnView {
    client
        .read_snapshot(&ReadSnapshotReq {
            group_id: group.into(),
            turn_id: Some(turn.into()),
            watch_seqs: None,
            limit: None,
        })
        .unwrap()
        .0
        .selected_turn
        .unwrap()
}

#[test]
fn cleanup_collects_confirmed_member_artifacts_without_touching_user_files() {
    let sandbox = Sandbox::new();
    let output = Sandbox::new();
    let dir = &sandbox.0;
    let root = &output.0;
    let client = DesktopClient::new(DesktopClientConfig {
        data_dir: dir.clone(),
        daemon_bin: Some(PathBuf::from(env!("CARGO_BIN_EXE_swarmbot"))),
        allow_offline_stub: true,
        offline_hold_until_finish: false,
    })
    .unwrap();
    client.connect_daemon().unwrap();
    let call = |op, body| call_uds(dir, op, body).unwrap();
    let group = call(
        "ManageGroup",
        json!({"action":"create","createId":new_uuid(),"form":{
            "name":"成员工件清理","coordinatorBotId":"lead","workspaceDir":root,
            "memberBotIds":["member-a","member-b"]}}),
    );
    let group = group["group"]["id"].as_str().unwrap();
    let (revision, _) = client.artifact_target(group).unwrap();
    assert_eq!(
        call(
            "Admin",
            json!({"action":"save_details","id":"member-a","details":{
            "permissionMode":"agent","seatbeltProfile":"workspace_write"}})
        )["ok"],
        true
    );
    assert_eq!(uds(dir, options(true, 10, 6, 5, 20))["ok"], true);
    let complete = |turn: &str| {
        swarmbot::os_proc::wait_until(
            || selected(&client, group, turn).turn.status == "completed",
            Duration::from_secs(8),
            "real offline run completed",
        )
        .unwrap();
        selected(&client, group, turn)
    };
    let submit = |compare: bool| {
        let mut request = message(group, &["member-a"]);
        if compare {
            request.comparison = Some(json!({"mode":"offline","botId":"member-a",
                "strategyKeys":["facts","risks"]}));
        }
        let turn = client.submit_files(&request, &revision).unwrap().turn_id;
        complete(&turn)
    };
    let state = dir.join(".swarmbot-workspaces");
    let artifact = |run: &swarmbot::protocol::RunView| {
        state.join(
            run.terminal_receipt
                .as_ref()
                .unwrap()
                .output_ref
                .as_ref()
                .unwrap(),
        )
    };
    let old = submit(false);
    let export = || {
        call(
            "Delivery",
            json!({"action":"preview","groupId":group,"turnId":old.turn.id}),
        )
    };
    let obsolete = export();
    let manual = export();
    assert_ne!(obsolete["patchId"], manual["patchId"]);
    let done = call(
        "Delivery",
        json!({"action":"confirm","groupId":group,"turnId":old.turn.id,
        "patchId":manual["patchId"],"sha256":manual["sha256"],"confirm":true}),
    );
    assert_eq!(done["ok"], true, "{done}");
    let applied = submit(true);
    for run in &applied.runs {
        let preview = call(
            "Delivery",
            json!({"action":"preview","groupId":group,
            "turnId":applied.turn.id,"runId":run.run_id}),
        );
        assert_eq!(preview["ok"], true, "{preview}");
        let done = call(
            "Delivery",
            json!({"action":"confirm","groupId":group,
            "turnId":applied.turn.id,"runId":run.run_id,"patchId":preview["patchId"],
            "sha256":preview["sha256"],"confirm":true}),
        );
        assert_eq!(done["ok"], true, "{done}");
    }
    let unapplied = submit(true);
    let protected = submit(false);
    let protected_dir = artifact(&protected.runs[0]);
    fs::write(protected_dir.join("user-data"), b"not an artifact").unwrap();
    let linked = submit(false);
    let linked_dir = artifact(&linked.runs[0]);
    let linked_work = linked_dir.join("work-0");
    let canary = root.join("manual.txt");
    fs::rename(&linked_work, &canary).unwrap();
    symlink(&canary, &linked_work).unwrap();
    let mismatched = submit(false);
    let mismatched_dir = artifact(&mismatched.runs[0]);
    fs::write(mismatched_dir.join("work-0"), b"different content").unwrap();
    for batch in [5, 5, 5, 4] {
        let turns: Vec<_> = (0..batch)
            .map(|_| {
                client
                    .submit_turn(&message(group, &["member-a"]))
                    .unwrap()
                    .turn_id
            })
            .collect();
        for turn in turns {
            complete(&turn);
        }
    }
    let recent = submit(false);
    let expired = call(
        "Delivery",
        json!({"action":"preview","groupId":group,"turnId":applied.turn.id}),
    );
    assert_eq!(expired["ok"], true, "{expired}");
    for path in [Value::Null, json!(root)] {
        let mut current =
            call("ManageGroup", json!({"action":"get","groupId":group}))["group"].clone();
        current["form"]["workspaceDir"] = path;
        let update = call(
            "ManageGroup",
            json!({"action":"update","groupId":group,"expectedConfigRevision":current["configRevision"],"form":current["form"]}),
        );
        assert_eq!(update["ok"], true, "{update}");
    }
    let stale = call(
        "Delivery",
        json!({"action":"confirm","groupId":group,"turnId":applied.turn.id,
        "patchId":expired["patchId"],"sha256":expired["sha256"],"confirm":true}),
    );
    assert_eq!(stale["code"], "STALE_PREVIEW", "{stale}");
    let old_dir = artifact(&old.runs[0]);
    let outputs = || {
        fs::read_dir(root)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name(), fs::read(entry.path()).unwrap())
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let before = outputs();
    let preview = || uds(dir, json!({"action":"previewCleanup"}));
    let confirm = |v: &Value| uds(dir, json!({"action":"confirmCleanup","token":v["token"]}));
    for name in ["commit.pending", "commit-1:2.pending"] {
        let pending = state.join(name);
        let first = preview();
        fs::write(&pending, b"unreconciled").unwrap();
        assert_eq!(confirm(&first)["code"], "STALE_PREVIEW");
        assert!(old_dir.exists());
        fs::remove_file(pending).unwrap();
    }
    let second = preview();
    fs::write(old_dir.join("user-data"), b"added after preview").unwrap();
    assert_eq!(confirm(&second)["code"], "STALE_PREVIEW");
    assert!(old_dir.join("work-0").exists());
    fs::remove_file(old_dir.join("user-data")).unwrap();
    let plan = preview();
    assert_eq!(plan["preview"]["trees"], 2, "{plan}");
    assert_eq!(plan["preview"]["skippedTrees"], 4, "{plan}");
    let done = confirm(&plan);
    assert_eq!(done["ok"], true, "{done}");
    assert_eq!(done["removed"], plan["preview"]);
    assert!(!old_dir.exists());
    let replay = call(
        "Delivery",
        json!({"action":"confirm","groupId":group,"turnId":old.turn.id,
        "patchId":manual["patchId"],"sha256":manual["sha256"],"confirm":true}),
    );
    assert_eq!(replay["deduplicated"], true, "{replay}");
    for draft in [obsolete, manual, expired] {
        assert!(
            !state.join(draft["patchId"].as_str().unwrap()).exists(),
            "manual artifact leaked"
        );
    }
    assert!(applied.runs.iter().all(|run| !artifact(run).exists()));
    assert!(unapplied
        .runs
        .iter()
        .all(|run| artifact(run).join("changes.patch").exists()));
    assert!(artifact(&recent.runs[0]).join("published.json").exists());
    assert!(protected_dir.join("user-data").exists());
    assert!(fs::symlink_metadata(linked_work).unwrap().is_symlink());
    assert_eq!(
        fs::read(mismatched_dir.join("work-0")).unwrap(),
        b"different content"
    );
    assert_eq!(outputs(), before);
    let history = selected(&client, group, &old.turn.id);
    assert_eq!(
        history.runs[0].terminal_receipt,
        old.runs[0].terminal_receipt
    );
    assert_eq!(preview()["token"], Value::Null);
    swarmbot::os_proc::wait_until(
        || client.shutdown_daemon().is_ok(),
        Duration::from_secs(5),
        "idle daemon accepts shutdown",
    )
    .unwrap();
}

#[test]
fn cleanup_uses_real_offline_receipts_keeps_entire_unsafe_trees_and_preserves_history() {
    let sandbox = Sandbox::new();
    let dir = &sandbox.0;
    let client = DesktopClient::new(DesktopClientConfig {
        data_dir: dir.clone(),
        daemon_bin: Some(PathBuf::from(env!("CARGO_BIN_EXE_swarmbot"))),
        allow_offline_stub: true,
        offline_hold_until_finish: false,
    })
    .unwrap();
    let group = client.create_group(&group()).unwrap().group.id;
    assert_eq!(uds(dir, options(true, 10, 6, 5, 20))["ok"], true);
    let mut turns = Vec::new();
    for i in 0..25 {
        let targets: &[&str] = if i == 0 {
            &["member-a", "member-b"]
        } else {
            &["member-a"]
        };
        let turn = client
            .submit_turn(&message(&group, targets))
            .unwrap()
            .turn_id;
        let snapshot = swarmbot::os_proc::wait_until(
            || selected(&client, &group, &turn).turn.status == "completed",
            Duration::from_secs(8),
            "offline run actually completed",
        );
        snapshot.unwrap();
        let view = selected(&client, &group, &turn);
        assert_eq!(view.runs.len(), targets.len());
        assert!(view.runs.iter().all(|run| run
            .drain_receipt
            .as_ref()
            .is_some_and(|drain| drain.verdict == "tree_exited")));
        turns.push((
            turn,
            view.runs
                .into_iter()
                .map(|run| dir.join("runs").join(run.run_id))
                .collect::<Vec<_>>(),
        ));
    }
    swarmbot::os_proc::wait_until(
        || client.shutdown_daemon().is_ok(),
        Duration::from_secs(5),
        "idle daemon accepts shutdown",
    )
    .unwrap();
    swarmbot::os_proc::wait_until(
        || !dir.join("runtime.sock").exists(),
        Duration::from_secs(5),
        "old daemon stops",
    )
    .unwrap();
    let client = DesktopClient::new(DesktopClientConfig {
        data_dir: dir.clone(),
        daemon_bin: Some(PathBuf::from(env!("CARGO_BIN_EXE_swarmbot"))),
        allow_offline_stub: true,
        offline_hold_until_finish: true,
    })
    .unwrap();
    let live = client
        .submit_turn(&message(&group, &["member-a"]))
        .unwrap()
        .turn_id;
    swarmbot::os_proc::wait_until(
        || selected(&client, &group, &live).turn.status == "running",
        Duration::from_secs(8),
        "live run accepted",
    )
    .unwrap();
    let live_run = dir
        .join("runs")
        .join(&selected(&client, &group, &live).runs[0].run_id);

    let marker = dir.join("test-canary");
    fs::write(&marker, b"never delete").unwrap();
    let run = |turn: usize| &turns[turn].1[0];
    symlink(&marker, run(0).join("trigger-finish")).unwrap();
    fs::write(run(1).join("user-data"), b"preserve unrecognized").unwrap();
    fs::hard_link(&marker, run(2).join("trigger-finish")).unwrap();
    let unrelated = dir.join("runs").join(new_uuid());
    fs::create_dir(&unrelated).unwrap();
    fs::write(unrelated.join("fixture-output"), b"no ledger row").unwrap();

    let preview = uds(dir, json!({"action":"previewCleanup"}));
    assert_eq!(preview["ok"], true, "{preview}");
    assert_eq!(preview["preview"]["trees"], 2, "{preview}");
    assert_eq!(preview["preview"]["skippedTrees"], 3, "{preview}");
    // The integrated worker consumes fixture-output; a durable drain witness must remain until confirmation.
    assert!(fs::read_to_string(run(3).join("cleanup-witness"))
        .unwrap()
        .starts_with("tree_exited normal_exit "));
    assert!(selected(&client, &group, &turns[3].0).runs[0]
        .terminal_receipt
        .as_ref()
        .unwrap()
        .summary
        .as_ref()
        .unwrap()
        .contains("验证本地运行辅助文件保留策略"));
    let token = preview["token"].as_str().unwrap();
    let injection = uds(
        dir,
        json!({"action":"confirmCleanup","token":token,"path":marker}),
    );
    assert_eq!(injection["code"], "INVALID_REQUEST");
    fs::write(run(4).join("changed-since-preview"), b"don't remove").unwrap();
    let stale = uds(dir, json!({"action":"confirmCleanup","token":token}));
    assert_eq!(stale["code"], "STALE_PREVIEW", "{stale}");
    assert!(run(3).exists());
    fs::remove_file(run(4).join("changed-since-preview")).unwrap();
    let preview = uds(dir, json!({"action":"previewCleanup"}));
    let token = preview["token"].as_str().unwrap();
    let confirmed = uds(dir, json!({"action":"confirmCleanup","token":token}));
    assert_eq!(confirmed["ok"], true, "{confirmed}");
    assert_eq!(confirmed["removed"], preview["preview"]);
    assert_eq!(
        uds(dir, json!({"action":"confirmCleanup","token":token}))["code"],
        "STALE_PREVIEW"
    );
    assert!(!run(3).exists() && !run(4).exists());
    assert!(
        turns[0].1[1].exists(),
        "sibling of symlinked run must survive"
    );
    assert!(run(1).join("user-data").exists() && run(2).join("trigger-finish").exists());
    assert!((5..25).all(|i| run(i).exists()));
    assert!(unrelated.join("fixture-output").exists());
    assert!(live_run.join("guard.id").exists());
    assert_eq!(selected(&client, &group, &live).turn.status, "running");
    assert_eq!(fs::read(&marker).unwrap(), b"never delete");
    let old_view = selected(&client, &group, &turns[3].0);
    assert_eq!(old_view.turn.status, "completed");
    assert!(old_view.runs[0].terminal_receipt.is_some());
    assert!(old_view.runs[0].drain_receipt.is_some());
    assert_eq!(
        uds(dir, json!({"action":"previewCleanup"}))["token"],
        Value::Null
    );
    client
        .stop_turn(&StopTurnReq {
            group_id: group.clone(),
            turn_id: live.clone(),
        })
        .unwrap();
    swarmbot::os_proc::wait_until(
        || selected(&client, &group, &live).turn.status == "stopped",
        Duration::from_secs(8),
        "live run stops normally",
    )
    .unwrap();
    swarmbot::os_proc::wait_until(
        || client.shutdown_daemon().is_ok(),
        Duration::from_secs(5),
        "idle daemon accepts shutdown",
    )
    .unwrap();
}
