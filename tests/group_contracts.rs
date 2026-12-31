#[path = "support/desktop.rs"]
mod desktop;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Barrier;
use std::thread;
use std::time::{Duration, Instant};
use swarmbot::{new_uuid, runtime};

struct Fixture {
    root: PathBuf,
    data: PathBuf,
    child: Child,
    hold: bool,
}

impl Fixture {
    fn new(hold: bool) -> Self {
        let root = PathBuf::from("/private/tmp").join(format!("swarm-groups-{}", new_uuid()));
        let data = root.join("d");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("bots.json"), json!({"bots":[
            {"id":"lead","name":"群主","agent":"offline_stub","enabled":true},
            {"id":"one","name":"成员一","agent":"offline_stub","enabled":true},
            {"id":"two","name":"成员二","agent":"offline_stub","enabled":true},
            {"id":"three","name":"成员三","agent":"offline_stub","enabled":true},
            {"id":"off","name":"已停用","agent":"offline_stub","enabled":false},
            {"id":"external","name":"不可执行","agent":"codex","enabled":true,"customCommand":"not-an-executable"}
        ]}).to_string()).unwrap();
        let child = Self::spawn(&data, hold);
        let fixture = Self {
            root,
            data,
            child,
            hold,
        };
        fixture.ready();
        fixture
    }

    fn spawn(data: &std::path::Path, hold: bool) -> Child {
        let mut command = Command::new(env!("CARGO_BIN_EXE_swarmbot"));
        command
            .args(["daemon", "--data-dir"])
            .arg(data)
            .arg("--allow-offline-stub");
        if hold {
            command.arg("--offline-hold-until-finish");
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn ready(&self) {
        until("daemon accepting UDS requests", || {
            runtime::call_uds(&self.data, "ListGroups", json!({}))
                .ok()
                .is_some_and(|v| v["ok"] == true)
        });
    }

    fn call(&self, op: &str, body: Value) -> Value {
        runtime::call_uds(&self.data, op, body).unwrap()
    }

    fn manage(&self, body: Value) -> Value {
        self.call("ManageGroup", body)
    }

    fn create(&self, fields: Value) -> Value {
        ok(self.manage(json!({"action":"create","createId":new_uuid(),"form":fields})))["group"]
            .clone()
    }

    fn status(&self, action: &str, group: &Value) -> Value {
        let mut query = json!({"action":action,"groupId":group["id"],"expectedConfigRevision":group["configRevision"]});
        if action == "delete" {
            query["confirm"] = true.into();
        }
        self.manage(query)
    }

    fn stop(&mut self) {
        until("daemon shutdown request", || {
            match runtime::call_uds(&self.data, "Shutdown", json!({})) {
                Ok(v) => v["ok"] == true,
                Err(e) if e.code == "DAEMON_UNAVAILABLE" => true,
                Err(e) => panic!("daemon shutdown: {e}"),
            }
        });
        until("daemon exited", || self.child.try_wait().unwrap().is_some());
    }

    fn restart(&mut self) {
        self.stop();
        self.child = Self::spawn(&self.data, self.hold);
        self.ready();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = runtime::call_uds(&self.data, "Shutdown", json!({}));
            let deadline = Instant::now() + Duration::from_secs(1);
            while self.child.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(20));
            }
            if self.child.try_wait().ok().flatten().is_none() {
                let _ = self.child.kill();
            }
            let _ = self.child.wait();
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn until(label: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out: {label}");
}

fn ok(value: Value) -> Value {
    assert_eq!(value["ok"], true, "{value}");
    value
}

fn denied(value: Value, code: &str) {
    assert_eq!(value["ok"], false, "{value}");
    assert_eq!(value["code"], code, "{value}");
}

fn form(workspace: Option<&str>) -> Value {
    json!({"name":"  本地协作  ","workspaceDir":workspace,"coordinatorBotId":"lead","memberBotIds":["one","two"]})
}

#[test]
fn validates_required_values_roles_and_workspace_without_touching_user_files() {
    let fixture = Fixture::new(false);
    let workspace = fixture.root.join("APFS group workspace");
    fs::create_dir(&workspace).unwrap();
    let sentinel = workspace.join("source.txt");
    fs::write(&sentinel, "user original").unwrap();
    let alias = fixture.root.join("alias");
    symlink(&workspace, &alias).unwrap();
    let fields = form(Some(alias.to_str().unwrap()));
    let check = |field: &str, value, code| {
        let mut invalid = fields.clone();
        invalid[field] = value;
        denied(
            fixture.manage(json!({"action":"create","createId":new_uuid(),"form":invalid})),
            code,
        );
    };
    check("name", json!("　 "), "INVALID_GROUP_NAME");
    check("coordinatorBotId", json!(""), "INVALID_COORDINATOR");
    check("coordinatorBotId", json!("off"), "INVALID_COORDINATOR");
    check("memberBotIds", json!([]), "INVALID_MEMBERS");
    check("memberBotIds", json!(["lead"]), "INVALID_MEMBERS");
    check("memberBotIds", json!(["one", "one"]), "INVALID_MEMBERS");
    check("memberBotIds", json!(["unknown"]), "INVALID_MEMBERS");
    check("workspaceDir", json!("relative"), "INVALID_WORKSPACE");
    check(
        "workspaceDir",
        json!(workspace.join("does-not-exist")),
        "INVALID_WORKSPACE",
    );
    check("workspaceDir", json!(sentinel), "INVALID_WORKSPACE");
    check("allowWrite", true.into(), "INVALID_REQUEST");
    assert_eq!(
        ok(fixture.call("ListGroups", json!({})))["items"],
        json!([])
    );

    let create_id = new_uuid();
    let request = json!({"action":"create","createId":create_id,"form":fields});
    let group = ok(fixture.manage(request.clone()))["group"].clone();
    assert_eq!(group["id"], create_id);
    assert_eq!(
        group["form"]["workspaceDir"],
        json!(workspace.canonicalize().unwrap())
    );
    assert_eq!(group["workspaceLabel"], "APFS group workspace");
    assert_eq!(group["form"]["name"], "本地协作");
    assert_eq!(ok(fixture.manage(request.clone()))["group"], group);
    let mut changed_request = request;
    changed_request["form"]["name"] = "changed".into();
    denied(fixture.manage(changed_request), "IDEMPOTENCY_CONFLICT");

    // Configuring an enabled CLI role and a workspace still does not permit it to execute.
    let mut guarded = fields;
    guarded["memberBotIds"] = json!(["external"]);
    let guarded = fixture.create(guarded);
    denied(fixture.call("SubmitTurn", json!({"groupId":guarded["id"],"clientMessageId":new_uuid(),"text":"offline only","mentions":["external"]})), "EXECUTION_GUARD_UNAVAILABLE");
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "user original");
    assert_eq!(fs::read_dir(&workspace).unwrap().count(), 1);
}

#[test]
fn renaming_group_must_not_reauthorize_a_replaced_directory() {
    let f = Fixture::new(false);
    let root = f.root.join("reports");
    fs::create_dir(&root).unwrap();
    let mut fields = form(root.to_str());
    let group = f.create(fields.clone());
    fs::rename(&root, f.root.join("original")).unwrap();
    fs::create_dir(&root).unwrap();
    fields["name"] = json!("改名");
    denied(
        f.manage(json!({"action":"update","groupId":group["id"],
        "expectedConfigRevision":group["configRevision"],"form":fields})),
        "INVALID_WORKSPACE",
    );
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    fs::rename(&root, f.root.join("redirect")).unwrap();
    symlink(f.root.join("redirect"), &root).unwrap();
    denied(
        f.manage(json!({"action":"update","groupId":group["id"],
        "expectedConfigRevision":group["configRevision"],"form":fields})),
        "INVALID_WORKSPACE",
    );
}

#[test]
fn update_is_atomic_and_does_not_rewrite_a_running_turns_frozen_target() {
    let fixture = Fixture::new(true);
    let group = fixture.create(form(None));
    let group_id = group["id"].as_str().unwrap();
    let turn = ok(fixture.call("SubmitTurn", json!({"groupId":group_id,"clientMessageId":new_uuid(),"text":"测试旧成员","mentions":["one"]})));
    let turn_id = turn["turnId"].as_str().unwrap();
    let snapshot =
        || ok(fixture.call("ReadSnapshot", json!({"groupId":group_id,"turnId":turn_id})));
    until("offline member started", || {
        snapshot()["selectedTurn"]["turn"]["status"] == "running"
    });
    denied(fixture.status("delete", &group), "GROUP_HAS_OPEN_TURNS");
    denied(fixture.status("archive", &group), "GROUP_HAS_OPEN_TURNS");

    let updates = ["编辑器甲", "编辑器乙"].map(|name| json!({"action":"update","groupId":group_id,
        "expectedConfigRevision":group["configRevision"],"form":{"name":name,"coordinatorBotId":"lead","memberBotIds":["two","three"],"workspaceDir":null}}));
    let barrier = Barrier::new(2);
    let results = thread::scope(|scope| {
        let calls = updates.map(|request| {
            let fixture = &fixture;
            let barrier = &barrier;
            scope.spawn(move || {
                barrier.wait();
                fixture.manage(request)
            })
        });
        calls.map(|call| call.join().unwrap())
    });
    let [first, second] = results;
    let (saved, conflict) = if first["ok"] == true {
        (first, second)
    } else {
        (second, first)
    };
    let saved = ok(saved);
    denied(conflict, "GROUP_CONFIG_CONFLICT");
    let before_finish = snapshot();
    assert_eq!(
        before_finish["group"]["memberBotIds"],
        json!(["two", "three"])
    );
    assert_eq!(
        before_finish["group"]["name"],
        saved["group"]["form"]["name"]
    );
    assert_eq!(before_finish["selectedTurn"]["turn"]["status"], "running");
    assert_eq!(before_finish["selectedTurn"]["runs"][0]["botId"], "one");
    denied(fixture.call("SubmitTurn", json!({"groupId":group_id,"clientMessageId":new_uuid(),"text":"旧成员不可再点名","mentions":["one"]})), "INVALID_MENTION");
    fs::create_dir_all(fixture.data.join("fault")).unwrap();
    fs::write(
        fixture
            .data
            .join("fault")
            .join(format!("finish-turn-{turn_id}")),
        "finish",
    )
    .unwrap();
    until("old turn finished normally on original member", || {
        snapshot()["selectedTurn"]["turn"]["status"] == "completed"
    });

    let new_turn = ok(fixture.call("SubmitTurn", json!({"groupId":group_id,"clientMessageId":new_uuid(),"text":"测试新成员","mentions":["three"]})));
    let new_id = new_turn["turnId"].as_str().unwrap();
    fs::write(
        fixture
            .data
            .join("fault")
            .join(format!("finish-turn-{new_id}")),
        "finish",
    )
    .unwrap();
    until("new turn finished on new member", || {
        let turn = ok(fixture.call("ReadSnapshot", json!({"groupId":group_id,"turnId":new_id})))
            ["selectedTurn"]
            .clone();
        turn["turn"]["status"] == "completed" && turn["runs"][0]["botId"] == "three"
    });
    let archived = ok(fixture.status("archive", &saved["group"]))["group"].clone();
    assert_eq!(archived["status"], "archived");
    let restored = ok(fixture.status("restore", &archived));
    assert_eq!(restored["group"]["id"], group_id);
    assert_eq!(snapshot()["selectedTurn"]["turn"]["status"], "completed");
}

#[test]
fn archived_groups_restore_after_restart_but_confirmed_deletion_is_not_reversible() {
    let mut fixture = Fixture::new(false);
    let workspace = fixture.root.join("workspace");
    let old_workspace = fixture.root.join("workspace-moved");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("source.txt"), "user original").unwrap();
    let group = fixture.create(form(workspace.to_str()));
    let id = group["id"].as_str().unwrap();
    let legacy = ok(fixture.call("CreateGroup", json!({"name":"旧群","coordinatorBotId":"lead","memberBotIds":["one"],"defaultMultiModelEnabled":true})))["group"].clone();
    let legacy_before = ok(fixture.manage(json!({"action":"get","groupId":legacy["id"]})));
    denied(fixture.manage(json!({"action":"delete","groupId":id,"expectedConfigRevision":group["configRevision"],"confirm":false})), "GROUP_DELETE_CONFIRMATION_REQUIRED");
    let archived = ok(fixture.status("archive", &group))["group"].clone();
    denied(fixture.status("delete", &group), "GROUP_CONFIG_CONFLICT");
    assert_eq!(
        ok(fixture.call("ListGroups", json!({})))["items"],
        json!([legacy])
    );
    denied(
        fixture.call("ReadSnapshot", json!({"groupId":id})),
        "NOT_FOUND",
    );
    fixture.restart();
    assert_eq!(
        ok(fixture.manage(json!({"action":"listArchived"})))["items"],
        json!([{"id":id,"name":"本地协作"}])
    );
    assert_eq!(
        ok(fixture.manage(json!({"action":"get","groupId":id})))["group"],
        archived
    );
    fs::rename(&workspace, &old_workspace).unwrap();
    fs::create_dir(&workspace).unwrap();
    denied(fixture.status("restore", &archived), "INVALID_WORKSPACE");
    fs::remove_dir(&workspace).unwrap();
    fs::rename(old_workspace, &workspace).unwrap();
    let restored = ok(fixture.status("restore", &archived))["group"].clone();
    denied(fixture.status("delete", &archived), "GROUP_CONFIG_CONFLICT");
    assert_eq!(restored["form"], group["form"]);
    assert_eq!(restored["status"], "active");

    let archived_again = ok(fixture.status("archive", &restored))["group"].clone();
    assert_eq!(ok(fixture.status("delete", &archived_again))["groupId"], id);
    assert_eq!(
        ok(fixture.manage(json!({"action":"listArchived"})))["items"],
        json!([])
    );
    denied(
        fixture.manage(json!({"action":"get","groupId":id})),
        "NOT_FOUND",
    );
    denied(fixture.status("restore", &archived_again), "NOT_FOUND");
    assert_eq!(
        ok(fixture.manage(json!({"action":"get","groupId":legacy["id"]}))),
        legacy_before
    );
    assert_eq!(
        fs::read_to_string(workspace.join("source.txt")).unwrap(),
        "user original"
    );
    assert_eq!(fs::read_dir(&workspace).unwrap().count(), 1);

    let conn = Connection::open_with_flags(
        fixture.data.join("swarm.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let persisted: (String, Option<String>, Option<String>) = conn
        .query_row(
            "SELECT status,workspace_dir,workspace_identity FROM swarm_groups WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(persisted, ("deleted".into(), None, None));
    let count: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 23);
    let foreign_keys: i64 = conn.query_row("SELECT count(*) FROM sqlite_schema s, pragma_foreign_key_list(s.name) WHERE s.type='table'", [], |r| r.get(0)).unwrap();
    assert_eq!(foreign_keys, 0);
}

#[test]
fn workbench_group_roster_strips_messages_and_migrates_legacy_with_backup() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use swarmbot::runtime::{RuntimeConfig, V2Config};

    let root = PathBuf::from("/private/tmp").join(format!("swarm-wb-group-{}", new_uuid()));
    let data = root.join("data");
    fs::create_dir_all(&data).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    let worker = root.join("worker.sh");
    fs::write(
        &worker,
        r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json
req = json.loads(sys.stdin.read())
prompt = req.get("prompt", "")
bot_id = req["bot"]["id"]
if "boom-error" in prompt:
    print(json.dumps({"ok": False, "error": "fatal: member crashed"}))
elif "all-pass" in prompt:
    print(json.dumps({"ok": True, "text": "[PASS]"}))
elif bot_id == "qa" and "这是一条群聊消息" in prompt:
    print(json.dumps({"ok": True, "text": "[PASS]"}))
else:
    print(json.dumps({"ok": True, "text": "reply-" + bot_id}))
'
"#,
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();

    let spawn_v2 = |data_dir: PathBuf, worker_path: PathBuf| {
        let handle = thread::spawn(move || {
            runtime::run_daemon_v2(
                &data_dir,
                RuntimeConfig::default(),
                V2Config {
                    handshake_secret: [0x42; 32],
                    node: Some("/bin/sh".into()),
                    worker: Some(worker_path),
                },
            )
        });
        until("v2 daemon sockets ready", || {
            root.join("data/runtime.sock").exists() && root.join("data/stop.sock").exists()
        });
        handle
    };
    let stop_v2 = |data_dir: &std::path::Path, handle: thread::JoinHandle<_>| {
        let _ = runtime::call_uds(data_dir, "Shutdown", json!({}));
        let _ = handle.join();
    };

    let daemon = spawn_v2(data.clone(), worker.clone());
    for (id, name) in [("dev", "研发"), ("qa", "测试")] {
        ok(runtime::call_uds(
            &data,
            "WorkbenchCreateBot",
            json!({"bot": {"id": id, "name": name, "agent": "acp", "enabled": true, "routingPrompt": name, "permissionMode": "chat"}}),
        )
        .unwrap());
    }
    let gid = ok(runtime::call_uds(
        &data,
        "WorkbenchCreateGroup",
        json!({"group": {"name": "剥离验证群", "ownerId": "", "memberIds": ["dev", "qa"]}}),
    )
    .unwrap())["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let sid = ok(runtime::call_uds(
        &data,
        "WorkbenchCreateSession",
        json!({"kind": "group", "targetId": gid}),
    )
    .unwrap())["createdId"]
        .as_str()
        .unwrap()
        .to_owned();

    ok(runtime::call_uds(
        &data,
        "WorkbenchSend",
        json!({"id": sid, "text": "请检查模块状态", "intentId": new_uuid()}),
    )
    .unwrap());
    until("first group turn settled", || {
        let snap = ok(runtime::call_uds(&data, "WorkbenchSnapshot", json!({})).unwrap());
        snap["data"]["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == sid)
            .is_some_and(|s| s["status"] == "done")
    });

    ok(runtime::call_uds(
        &data,
        "WorkbenchSend",
        json!({"id": sid, "text": "all-pass", "intentId": new_uuid()}),
    )
    .unwrap());
    until("all-pass group turn settled", || {
        let snap = ok(runtime::call_uds(&data, "WorkbenchSnapshot", json!({})).unwrap());
        snap["data"]["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == sid)
            .is_some_and(|s| {
                s["status"] == "done"
                    && s["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|m| m["notice"] == true)
            })
    });

    // Inspect SQLite roster_sha directly: `messages` must NOT exist in roster_sha for group sessions.
    {
        let conn =
            Connection::open_with_flags(data.join("swarm.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        let raw_roster: String = conn
            .query_row(
                "SELECT roster_sha FROM swarm_host_sessions WHERE owner='workbench' AND host_ref=?1",
                [&sid],
                |r| r.get(0),
            )
            .unwrap();
        let parsed: Value = serde_json::from_str(&raw_roster).unwrap();
        assert!(
            parsed.get("messages").is_none(),
            "group roster_sha must strip messages[]: {raw_roster}"
        );
        assert!(parsed["latestSeq"].as_i64().unwrap_or(0) > 0, "{parsed}");
        assert!(parsed["lastPreview"].is_object(), "{parsed}");
    }

    // Duplicate `WorkbenchCreateSession` for the same group reuses the existing group session;
    // `WorkbenchCopySession(through)` forks an isolated cloned group ledger without losing truncation.
    let reused_sid = ok(runtime::call_uds(
        &data,
        "WorkbenchCreateSession",
        json!({"kind": "group", "targetId": gid}),
    )
    .unwrap())["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(reused_sid, sid, "group session must stay 1:1 with group ledger");

    let forked_sid = ok(runtime::call_uds(
        &data,
        "WorkbenchCopySession",
        json!({"id": sid, "through": 2}),
    )
    .unwrap())["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(forked_sid, sid);
    let snap_after_fork = ok(runtime::call_uds(&data, "WorkbenchSnapshot", json!({})).unwrap());
    let forked_sess = snap_after_fork["data"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == forked_sid)
        .unwrap();
    assert_ne!(forked_sess["targetId"], json!(gid));
    assert!(
        !forked_sess["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["text"] == "all-pass" || m["notice"] == true),
        "forked session must preserve `through` truncation across save/load: {forked_sess}"
    );

    // Failed member turn must persist `lastPreview.role == "error"` in roster_sha matching projection.
    ok(runtime::call_uds(
        &data,
        "WorkbenchSend",
        json!({"id": sid, "text": "@dev boom-error", "intentId": new_uuid()}),
    )
    .unwrap());
    until("failed group turn settled", || {
        let snap = ok(runtime::call_uds(&data, "WorkbenchSnapshot", json!({})).unwrap());
        snap["data"]["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == sid)
            .is_some_and(|s| s["status"] == "failed")
    });
    {
        let conn =
            Connection::open_with_flags(data.join("swarm.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        let raw_roster: String = conn
            .query_row(
                "SELECT roster_sha FROM swarm_host_sessions WHERE owner='workbench' AND host_ref=?1",
                [&sid],
                |r| r.get(0),
            )
            .unwrap();
        let parsed: Value = serde_json::from_str(&raw_roster).unwrap();
        assert_eq!(parsed["lastPreview"]["role"], json!("error"), "{parsed}");
    }

    stop_v2(&data, daemon);

    // Simulate an unmigrated pre-v3 database by injecting legacy `messages[]` into roster_sha.
    let existing_run_id: String = {
        let conn = Connection::open(data.join("swarm.db")).unwrap();
        let rid: String = conn
            .query_row(
                "SELECT run_id FROM swarm_group_messages WHERE group_id=?1 AND run_id IS NOT NULL ORDER BY seq ASC LIMIT 1",
                [&gid],
                |r| r.get(0),
            )
            .unwrap();
        let raw_roster: String = conn
            .query_row(
                "SELECT roster_sha FROM swarm_host_sessions WHERE owner='workbench' AND host_ref=?1",
                [&sid],
                |r| r.get(0),
            )
            .unwrap();
        let mut legacy_session: Value = serde_json::from_str(&raw_roster).unwrap();
        legacy_session["messages"] = json!([
            {"role": "user", "name": "我", "text": "旧版历史提问（未入账本）", "at": 1700000001000i64},
            {"role": "system", "name": "研发", "text": "正在执行", "runId": "legacy-unrecorded-run", "status": "completed", "activity": {"totalToolCalls": 7}, "at": 1700000001500i64},
            {"role": "assistant", "name": "研发", "text": "旧版历史回答（未入账本）", "runId": "legacy-unrecorded-run", "at": 1700000002000i64},
            {"role": "system", "name": "研发", "text": "正在执行", "runId": rid, "status": "completed", "activity": {"totalToolCalls": 3}, "at": 1700000003000i64}
        ]);
        conn.execute(
            "UPDATE swarm_host_sessions SET roster_sha=?2 WHERE owner='workbench' AND host_ref=?1",
            rusqlite::params![sid, legacy_session.to_string()],
        )
        .unwrap();
        rid
    };

    // First restart triggers backup + idempotent reconciliation + stripping.
    let daemon = spawn_v2(data.clone(), worker.clone());
    let snap = ok(runtime::call_uds(&data, "WorkbenchSnapshot", json!({})).unwrap());
    let group_sess = snap["data"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == sid)
        .unwrap();
    let msgs = group_sess["messages"].as_array().unwrap();
    let texts: Vec<&str> = msgs.iter().filter_map(|m| m["text"].as_str()).collect();
    let history = ok(runtime::call_uds(&data, "ReadHistory", json!({
        "groupId":group_sess["targetId"],"view":"workbench","limit":50
    })).unwrap());
    let page_texts: Vec<_> = history["items"].as_array().unwrap().iter().map(|m| m["text"].as_str().unwrap()).collect();
    assert_eq!(page_texts, texts);
    let older = ok(runtime::call_uds(&data, "ReadHistory", json!({
        "groupId":group_sess["targetId"],"view":"workbench","beforeSeq":history["items"][1]["seq"]
    })).unwrap());
    assert_eq!(older["items"], json!([history["items"][0]]));
    // Chronological order: 2023 migrated messages MUST appear BEFORE 2026 ledger turns, and latest preview stays the newest error.
    let pos_old_q = texts.iter().position(|t| *t == "旧版历史提问（未入账本）").unwrap();
    let pos_old_a = texts.iter().position(|t| *t == "旧版历史回答（未入账本）").unwrap();
    let pos_live = texts.iter().position(|t| *t == "请检查模块状态").unwrap();
    assert!(pos_old_q < pos_old_a && pos_old_a < pos_live, "chronological order broken: {texts:?}");
    let migrated_reply = msgs.iter().find(|m| m["text"] == "旧版历史回答（未入账本）").unwrap();
    assert_eq!(migrated_reply["activity"]["totalToolCalls"], json!(7), "{migrated_reply}");
    assert_eq!(group_sess["lastPreview"]["role"], json!("error"), "{group_sess}");

    let backups_dir = data.join("backups");
    assert_eq!(fs::symlink_metadata(&backups_dir).unwrap().mode() & 0o777, 0o700);
    let backup_files: Vec<PathBuf> = fs::read_dir(&backups_dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(backup_files.len(), 1, "expected exactly 1 backup db");
    assert_eq!(
        fs::symlink_metadata(&backup_files[0]).unwrap().mode() & 0o777,
        0o600
    );

    let msg_count_after_first: i64 = {
        let conn =
            Connection::open_with_flags(data.join("swarm.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        let mut stmt = conn.prepare("EXPLAIN QUERY PLAN
            SELECT m.seq,m.content_md,r.terminal_receipt_json,t.status FROM swarm_group_messages m
            LEFT JOIN swarm_turn_runs r ON r.turn_id=m.turn_id AND r.run_id=m.run_id
            LEFT JOIN swarm_group_turns t ON t.id=m.turn_id
            WHERE m.group_id=?1 AND (?2=0 OR (m.created_at_ms,m.seq) <
            (SELECT created_at_ms,seq FROM swarm_group_messages WHERE group_id=?1 AND seq=?2))
            ORDER BY m.created_at_ms DESC,m.seq DESC LIMIT ?3").unwrap();
        let plan = stmt.query_map(rusqlite::params![gid, history["items"][1]["seq"].as_str().unwrap(), 51], |r| r.get::<_, String>(3))
            .unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
        assert!(plan.iter().any(|p| p.contains("idx_messages_group_time_seq")), "{plan:?}");
        assert!(!plan.iter().any(|p| p.contains("TEMP B-TREE")), "{plan:?}");
        eprintln!("Phase 4 imported history plan: {plan:?}");
        let dup_runs: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM swarm_group_messages WHERE group_id=?1 AND run_id=?2",
                rusqlite::params![gid, existing_run_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(dup_runs, 1, "existing runId must not be duplicated during migration");
        let raw_roster: String = conn
            .query_row(
                "SELECT roster_sha FROM swarm_host_sessions WHERE owner='workbench' AND host_ref=?1",
                [&sid],
                |r| r.get(0),
            )
            .unwrap();
        let parsed: Value = serde_json::from_str(&raw_roster).unwrap();
        assert!(parsed.get("messages").is_none());
        conn.query_row(
            "SELECT COUNT(*) FROM swarm_group_messages WHERE group_id=?1",
            [&gid],
            |r| r.get(0),
        )
        .unwrap()
    };
    stop_v2(&data, daemon);

    // Second restart must be strictly idempotent: zero new rows, zero extra backup files.
    let daemon = spawn_v2(data.clone(), worker);
    {
        let conn =
            Connection::open_with_flags(data.join("swarm.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        let msg_count_after_second: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM swarm_group_messages WHERE group_id=?1",
                [&gid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(msg_count_after_second, msg_count_after_first);
        let tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 23);
        let fks: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_schema s, pragma_foreign_key_list(s.name) WHERE s.type='table'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fks, 0);
    }
    assert_eq!(fs::read_dir(&backups_dir).unwrap().count(), 1);
    stop_v2(&data, daemon);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn phase3_social_rollcall_fast_path_max_stalls_and_group_engine_v2_rollback() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::net::UnixStream;
    use swarmbot::runtime::{RuntimeConfig, V2Config};

    let root = PathBuf::from("/private/tmp").join(format!("sb-grp-p3-{}", &new_uuid()[..8]));
    let data = root.join("data");
    let project = root.join("proj");
    let capture = root.join("cap");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(project.join("src")).unwrap();
    fs::create_dir_all(&capture).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(project.join("src/lib.rs"), "pub fn init() {}\n").unwrap();

    let worker = root.join("worker.sh");
    fs::write(
        &worker,
        format!(
            r#"#!/bin/sh
export CAP_DIR="{}"
/usr/bin/python3 -c '
import sys, os, json
req = json.loads(sys.stdin.read())
bot = req["bot"]
bot_id = bot["id"]
full_prompt = req.get("prompt", "")
prompt = full_prompt.split("本会话消息（按时间顺序，最后一条为本次请求）：")[-1]
cap_dir = os.environ["CAP_DIR"]

if "群聊寒暄/点名消息" in full_prompt:
    with open(os.path.join(cap_dir, "social_" + req["sessionId"] + "_" + bot_id + ".json"), "w") as f:
        json.dump({{
            "permissionMode": bot.get("permissionMode"),
            "hasMcp": req.get("mcpBridge") is not None,
            "hasResume": req.get("resumeSessionId") is not None,
            "cwd": os.getcwd(),
        }}, f)
    print(json.dumps({{"ok": True, "text": "嗨，我是 " + bot["name"], "sessionId": "social-sid-" + bot_id}}))
elif "stall-circuit-probe" in prompt:
    print(json.dumps({{"ok": True, "text": "[PASS]"}}))
elif "err-circuit-probe" in prompt:
    print(json.dumps({{"ok": False, "error": "fatal: stage crashed"}}))
elif "resume-seed-probe" in prompt:
    print(json.dumps({{"ok": True, "text": "seeded-resume", "sessionId": "coding-sid-keep"}}))
else:
    print(json.dumps({{"ok": True, "text": "handled-by-" + bot_id}}))
'
"#,
            capture.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();

    let secret = [0x53; 32];
    let data_bg = data.clone();
    let worker_bg = worker.clone();
    let daemon = thread::spawn(move || {
        runtime::run_daemon_v2(
            &data_bg,
            RuntimeConfig::default(),
            V2Config {
                handshake_secret: secret,
                node: Some("/bin/sh".into()),
                worker: Some(worker_bg),
            },
        )
    });
    until("phase3 v2 daemon ready", || {
        UnixStream::connect(data.join("runtime.sock")).is_ok()
    });

    let bots = [
        ("backend", "后端专家", "full", "负责 Rust 后端接口、SQLite 数据库存储与死锁排障", true),
        ("frontend", "前端专家", "full", "负责 Web 前端 React 页面组件、样式与渲染交互", false),
        ("qa", "测试专家", "plan", "负责编写测试用例与回归验收，只读不改源码", false),
        ("docs", "文档专家", "agent", "负责 README 技术文档与更新说明撰稿", false),
        ("arch", "架构专家", "plan", "负责跨模块架构设计与状态机方案评审，只读不改代码", false),
        ("research", "调研专家", "plan", "负责竞品技术调研与官方文档事实核查，只读不改码", false),
    ];
    for (id, name, mode, duty, persist) in bots {
        assert_eq!(
            runtime::call_uds_v2(
                &data,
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
                        "sessionPersistence": persist
                    }
                }),
                None,
            )
            .unwrap()["ok"],
            true
        );
    }

    // 1. Unbound 6-member group with `full`/`agent` bots:
    //    - "大家好" must succeed with 0 sandboxes, chat downgrade, 4 active replies + 2 standby notice!
    //    - Engineering write request must STILL fail closed with ZEROGROKD_REQUIRED!
    let unbound_gid = runtime::call_uds_v2(
        &data,
        &secret,
        "WorkbenchCreateGroup",
        json!({
            "group": {
                "name": "UnboundSocial",
                "ownerId": "",
                "memberIds": ["backend", "frontend", "qa", "docs", "arch", "research"]
            }
        }),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let unbound_sid = runtime::call_uds_v2(
        &data,
        &secret,
        "WorkbenchCreateSession",
        json!({"kind": "group", "targetId": unbound_gid}),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();

    let blocked_write = runtime::call_uds_v2(
        &data,
        &secret,
        "WorkbenchSend",
        json!({"id": unbound_sid, "text": "请修改后端 SQLite 存储代码", "intentId": new_uuid()}),
        None,
    )
    .unwrap();
    assert_eq!(blocked_write["ok"], false);
    assert_eq!(blocked_write["code"], "ZEROGROKD_REQUIRED");

    // Greeting prefix + colloquial edit task MUST NOT bypass unbound CoW check as social_rollcall!
    let blocked_prefixed = runtime::call_uds_v2(
        &data,
        &secret,
        "WorkbenchSend",
        json!({"id": unbound_sid, "text": "大家好，改一下前端按钮样式", "intentId": new_uuid()}),
        None,
    )
    .unwrap();
    assert_eq!(blocked_prefixed["ok"], false, "{blocked_prefixed}");
    assert_eq!(blocked_prefixed["code"], "ZEROGROKD_REQUIRED");

    let wait_done = |sid: &str, label: &str| -> Value {
        let mut settled = Value::Null;
        until(label, || {
            let snap = runtime::call_uds_v2(&data, &secret, "WorkbenchSnapshot", json!({}), None)
                .unwrap();
            if let Some(s) = snap["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == sid)
            {
                if s["status"] == "done" {
                    settled = s.clone();
                    return true;
                }
            }
            false
        });
        settled
    };

    assert_eq!(
        runtime::call_uds_v2(
            &data,
            &secret,
            "WorkbenchSend",
            json!({"id": unbound_sid, "text": "大家好！", "intentId": new_uuid()}),
            None,
        )
        .unwrap()["ok"],
        true
    );
    let social_unbound = wait_done(&unbound_sid, "unbound social_rollcall settled");
    let msgs = social_unbound["messages"].as_array().unwrap();
    assert_eq!(
        msgs.iter().filter(|m| m["role"] == "assistant").count(),
        4,
        "6-member social_rollcall must cap active replies at 4: {msgs:?}"
    );
    let standby_notice = msgs
        .iter()
        .find(|m| m["notice"] == true && m["routeMode"] == "social_rollcall")
        .expect("must emit social_rollcall standby notice");
    assert_eq!(standby_notice["standbyBotIds"], json!(["arch", "research"]));
    assert_eq!(
        standby_notice["standbyBotNames"],
        json!(["架构专家", "调研专家"])
    );
    assert!(
        !data.join("sandboxes").exists()
            || fs::read_dir(data.join("sandboxes")).unwrap().count() == 0
    );

    // 2. Bound project group: verify `social_rollcall` keeps 0 sandboxes and does NOT pollute coding resumeSessionId.
    let p_meta = fs::symlink_metadata(&project).unwrap();
    let p_id = format!("{}:{}", p_meta.dev(), p_meta.ino());
    let proj_id = runtime::call_uds_v2(
        &data,
        &secret,
        "WorkbenchAddProject",
        json!({"workspace": project, "workspaceIdentity": p_id}),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let gid = runtime::call_uds_v2(
        &data,
        &secret,
        "WorkbenchCreateGroup",
        json!({
            "group": {
                "name": "BoundV3",
                "ownerId": "",
                "memberIds": ["backend", "frontend", "qa", "docs", "arch", "research"],
                "projectId": proj_id
            }
        }),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let sid = runtime::call_uds_v2(
        &data,
        &secret,
        "WorkbenchCreateSession",
        json!({"kind": "group", "targetId": gid}),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();

    // Seed coding resumeSessionId on `@backend`.
    assert_eq!(
        runtime::call_uds_v2(
            &data,
            &secret,
            "WorkbenchSend",
            json!({"id": sid, "text": "@backend resume-seed-probe", "intentId": new_uuid()}),
            None,
        )
        .unwrap()["ok"],
        true
    );
    wait_done(&sid, "resume seed done");

    // Send "大家好" on bound group -> must downgrade to chat, 0 sandboxes, no MCP, no resumeSessionId overwrite.
    assert_eq!(
        runtime::call_uds_v2(
            &data,
            &secret,
            "WorkbenchSend",
            json!({"id": sid, "text": "大家好", "intentId": new_uuid()}),
            None,
        )
        .unwrap()["ok"],
        true
    );
    let bound = wait_done(&sid, "bound social_rollcall done");
    let last = bound["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last["standbyBotIds"], json!(["arch", "research"]));
    for id in ["backend", "frontend", "qa", "docs"] {
        let social: Value = serde_json::from_slice(
            &fs::read(capture.join(format!("social_{sid}_{id}.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(social["permissionMode"], "chat");
        assert_eq!(social["hasMcp"], false);
        assert_eq!(social["hasResume"], false);
        assert!(
            !social["cwd"].as_str().unwrap().contains("/sandboxes/"),
            "{social}"
        );
    }
    {
        let conn =
            Connection::open_with_flags(data.join("swarm.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        let saved_sids: Vec<String> = conn
            .prepare("SELECT roster_sha FROM swarm_host_sessions WHERE owner='resume' AND title=?1")
            .unwrap()
            .query_map([&sid], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(saved_sids, ["coding-sid-keep"]);
    }

    let engine_enabled = || {
        let snapshot =
            runtime::call_uds_v2(&data, &secret, "WorkbenchSnapshot", json!({}), None).unwrap();
        snapshot["data"]["settings"]["groupEngineV2"]
            .as_bool()
            .unwrap()
    };
    assert!(engine_enabled());
    let run_backend_query = || {
        let sent = runtime::call_uds_v2(
            &data,
            &secret,
            "WorkbenchSend",
            json!({"id": sid, "text": "帮我排查后端 SQLite 数据库存储死锁故障", "intentId": new_uuid()}),
            None,
        ).unwrap();
        assert_eq!(sent["ok"], true, "{sent}");
        wait_done(&sid, "backend query settled");
        let conn =
            Connection::open_with_flags(data.join("swarm.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        let mut stmt = conn.prepare(
            "SELECT bot_id FROM swarm_turn_runs WHERE turn_id=(
               SELECT id FROM swarm_group_turns WHERE group_id=?1 ORDER BY started_at_ms DESC LIMIT 1
             ) ORDER BY bot_id"
        ).unwrap();
        stmt.query_map([&gid], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    assert_eq!(run_backend_query(), ["backend"]);

    let compact = runtime::call_uds_v2(
        &data, &secret, "WorkbenchSnapshot", json!({"pagedGroups":true}), None,
    ).unwrap();
    let bytes = compact.to_string().len();
    assert!(bytes < 32 * 1024, "snapshot: {bytes} bytes");
    eprintln!("Phase 4 compact snapshot: {bytes} bytes");
    let compact_session = compact["data"]["sessions"].as_array().unwrap()
        .iter().find(|s| s["id"] == sid).unwrap();
    assert_eq!(compact_session["messages"], json!([]));
    assert_eq!(compact_session["pagedHistory"], true);
    assert!(compact_session["latestSeq"].is_string());
    assert!(compact_session["lastPreview"]["text"].is_string());

    let page = |q| runtime::call_uds_v2(&data, &secret, "ReadHistory", q, None).unwrap();
    for (target, text) in [("removed", "@removed 请补充"), ("arch", "@arch @qa 请补充")] {
        let rejected = runtime::call_uds_v2(&data, &secret, "WorkbenchSend", json!({
            "id":sid, "intentId":new_uuid(), "text":text, "supplementBotId":target
        }), None).unwrap();
        assert_eq!(rejected["ok"], false);
        assert!(rejected["error"].as_str().unwrap().contains("点名成员"));
    }
    let tail = page(json!({"groupId":gid,"view":"workbench","limit":1}));
    let replies = tail["items"].as_array().unwrap();
    assert_eq!(replies.len(), 2, "{tail}");
    assert_eq!(replies[0]["role"], "system");
    assert_eq!(replies[1]["role"], "assistant");
    assert_eq!(replies[1]["botId"], "backend");
    assert_eq!(replies[1]["routeMode"], "focused_task");
    assert_eq!(tail["nextCursor"], replies[1]["seq"]);
    assert_eq!(replies[0]["seq"], replies[1]["seq"]);
    let older = page(json!({"groupId":gid,"view":"workbench","limit":50,"beforeSeq":tail["nextCursor"]}));
    assert_eq!(older["items"].as_array().unwrap().last().unwrap()["role"], "user");
    let standby = older["items"].as_array().unwrap().iter()
        .find(|m| m["routeMode"] == "social_rollcall").unwrap();
    assert_eq!(standby["standbyBotIds"], json!(["arch","research"]));
    assert_eq!(older["truncated"], false);
    let after = page(json!({"groupId":gid,"view":"workbench","afterSeq":standby["seq"]}));
    assert_eq!(after["items"].as_array().unwrap().len(), 3);
    assert_eq!(page(json!({"groupId":unbound_gid,"view":"workbench","seq":tail["nextCursor"]}))["code"], "NOT_FOUND");
    assert_eq!(page(json!({"groupId":gid,"view":"workbench","beforeSeq":"0"}))["code"], "INVALID_REQUEST");
    let public = page(json!({"groupId":gid,"limit":1}));
    assert!(public["items"][0].get("role").is_none());
    assert_eq!(public["items"][0]["seq"], tail["nextCursor"]);

    // 4. `max_stalls = 2` Circuit Breaker: 3-stage sequential query where Stage 1 & Stage 2 both `[PASS]`
    //    must immediately halt before dispatching Stage 3 (`qa`) and emit `stalledCircuitBroken: true`!
    let prev_len = runtime::call_uds_v2(&data, &secret, "WorkbenchSnapshot", json!({}), None)
        .unwrap()["data"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == sid)
        .unwrap()["messages"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(
        runtime::call_uds_v2(
            &data,
            &secret,
            "WorkbenchSend",
            json!({
                "id": sid,
                "text": "stall-circuit-probe 先修改后端 SQLite 接口，再更新前端 React 页面组件，最后让测试专家写回归用例",
                "intentId": new_uuid()
            }),
            None,
        )
        .unwrap()["ok"],
        true
    );
    let stalled_sess = wait_done(&sid, "max_stalls=2 circuit breaker settled");
    let stalled_msgs = &stalled_sess["messages"].as_array().unwrap()[prev_len..];
    assert!(
        stalled_msgs
            .iter()
            .any(|m| m["notice"] == true && m["stalledCircuitBroken"] == true),
        "must emit stalledCircuitBroken notice: {stalled_msgs:?}"
    );
    {
        let conn =
            Connection::open_with_flags(data.join("swarm.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        let latest_tid: String = conn
            .query_row(
                "SELECT id FROM swarm_group_turns WHERE group_id=?1 ORDER BY started_at_ms DESC LIMIT 1",
                [&gid],
                |r| r.get(0),
            )
            .unwrap();
        let ran_bots: Vec<String> = conn
            .prepare("SELECT bot_id FROM swarm_turn_runs WHERE turn_id=?1 ORDER BY created_at_ms ASC")
            .unwrap()
            .query_map([&latest_tid], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(
            ran_bots,
            vec!["backend".to_owned(), "frontend".to_owned()],
            "Stage 3 (`qa`) must NOT run after 2 consecutive stalled stages"
        );
    }

    // 4b. 2 consecutive worker-error stages (`ok: False`) in a 3-stage DAG must ALSO persist `stalledCircuitBroken: true` notice!
    let prev_err_len = runtime::call_uds_v2(&data, &secret, "WorkbenchSnapshot", json!({}), None)
        .unwrap()["data"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == sid)
        .unwrap()["messages"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(
        runtime::call_uds_v2(
            &data,
            &secret,
            "WorkbenchSend",
            json!({
                "id": sid,
                "text": "err-circuit-probe 先修改后端 SQLite 接口，再更新前端 React 页面组件，最后让测试专家写回归用例",
                "intentId": new_uuid()
            }),
            None,
        )
        .unwrap()["ok"],
        true
    );
    let mut err_stalled_sess = Value::Null;
    until("max_stalls=2 error circuit breaker settled", || {
        let snap = runtime::call_uds_v2(&data, &secret, "WorkbenchSnapshot", json!({}), None).unwrap();
        if let Some(s) = snap["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == sid) {
            if s["status"] == "failed" {
                err_stalled_sess = s.clone();
                return true;
            }
        }
        false
    });
    let err_stalled_msgs = &err_stalled_sess["messages"].as_array().unwrap()[prev_err_len..];
    assert!(
        err_stalled_msgs
            .iter()
            .any(|m| m["notice"] == true && m["stalledCircuitBroken"] == true),
        "2 consecutive failed stages must persist stalledCircuitBroken notice: {err_stalled_msgs:?}"
    );

    // 5. `prefs_json.groupEngineV2 = false` rollback switch via `WorkbenchUpdateSettings`:
    //    Reverts to full legacy broadcast (all 6 enabled bots run), then switching back to `true` restores Single-Owner Fast Path!
    let upd_off = runtime::call_uds_v2(
        &data,
        &secret,
        "WorkbenchUpdateSettings",
        json!({"groupEngineV2": false}),
        None,
    )
    .unwrap();
    assert_eq!(upd_off["ok"], true, "{upd_off}");
    assert_eq!(upd_off["settings"]["groupEngineV2"], false);
    assert!(!engine_enabled());

    assert_eq!(
        run_backend_query(),
        ["arch", "backend", "docs", "frontend", "qa", "research"],
    );

    let upd_on = runtime::call_uds_v2(
        &data,
        &secret,
        "WorkbenchUpdateSettings",
        json!({"groupEngineV2": true}),
        None,
    )
    .unwrap();
    assert_eq!(upd_on["settings"]["groupEngineV2"], true);
    assert!(engine_enabled());

    assert_eq!(run_backend_query(), ["backend"]);

    // Two stalls also count when the last scheduled stage hits the threshold.
    let sent = runtime::call_uds_v2(
        &data,
        &secret,
        "WorkbenchSend",
        json!({"id": sid, "text": "stall-circuit-probe 先修改后端 SQLite 接口，再更新前端 React 页面组件", "intentId": new_uuid()}),
        None,
    ).unwrap();
    assert_eq!(sent["ok"], true, "{sent}");
    let last = wait_done(&sid, "two-stage circuit settled");
    let messages = last["messages"].as_array().unwrap();
    let latest: Vec<_> = messages
        .iter()
        .rev()
        .take_while(|m| m["role"] != "user")
        .collect();
    assert_eq!(latest.iter().filter(|m| m["status"] == "passed").count(), 2);
    assert!(
        latest.iter().any(|m| m["stalledCircuitBroken"] == true),
        "{latest:?}"
    );

    let _ = runtime::call_uds_v2(&data, &secret, "Shutdown", json!({}), None);
    daemon.join().unwrap().unwrap();
    desktop::verify(&data, "BoundV3");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn phase3_tier1_provider_router_and_timeout_degradation_to_tier2() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use swarmbot::runtime::{RuntimeConfig, V2Config};

    // Isolate SWARM_PROVIDER_PORT in a dedicated child process so sibling parallel tests never see env mutation.
    if std::env::var("SWARM_P3_TIER1_CHILD").as_deref() != Ok("1") {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut s = stream;
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let body = r#"{"data":[{"id":"mock-prov","enabled":true,"api_key":"sk-local-test","models":["gemini-flash-lite"]}]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "phase3_tier1_provider_router_and_timeout_degradation_to_tier2",
                "--nocapture",
            ])
            .env("SWARM_P3_TIER1_CHILD", "1")
            .env("SWARM_PROVIDER_PORT", port.to_string())
            .status()
            .unwrap();
        drop(srv);
        assert!(status.success(), "child Tier 1 test process failed");
        return;
    }

    let root = PathBuf::from("/private/tmp").join(format!("sb-t1-{}", &new_uuid()[..8]));
    let data = root.join("data");
    fs::create_dir_all(&data).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    let mode_flag = root.join("router_mode.txt");
    fs::write(&mode_flag, "ok_docs").unwrap();

    let worker = root.join("worker.sh");
    fs::write(
        &worker,
        format!(
            r#"#!/bin/sh
export MODE_FILE="{}"
/usr/bin/python3 -c '
import sys, os, json, time
req = json.loads(sys.stdin.read())
bot_id = req["bot"]["id"]
if bot_id == "tier1-router":
    mode = open(os.environ["MODE_FILE"]).read().strip()
    if mode == "ok_docs":
        print(json.dumps({{"ok": True, "text": json.dumps({{"mode": "focused_task", "primary": "docs", "reviewers": []}})}}))
    elif mode == "slow_timeout":
        time.sleep(3.0)
        print(json.dumps({{"ok": True, "text": json.dumps({{"mode": "focused_task", "primary": "docs"}})}}))
    else:
        print(json.dumps({{"ok": True, "text": "invalid-json-garbage"}}))
else:
    print(json.dumps({{"ok": True, "text": "reply-" + bot_id}}))
'
"#,
            mode_flag.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();

    let secret = [0x61; 32];
    let data_bg = data.clone();
    let worker_bg = worker.clone();
    let daemon = thread::spawn(move || {
        runtime::run_daemon_v2(
            &data_bg,
            RuntimeConfig::default(),
            V2Config {
                handshake_secret: secret,
                node: Some("/bin/sh".into()),
                worker: Some(worker_bg),
            },
        )
    });
    until("tier1 v2 daemon ready", || {
        UnixStream::connect(data.join("runtime.sock")).is_ok()
    });

    for (id, name, duty) in [
        ("backend", "后端开发", "负责 Rust 后端 SQLite 存储与接口开发"),
        ("docs", "文档写作", "负责 README 与技术文档润色"),
    ] {
        assert_eq!(
            runtime::call_uds_v2(
                &data,
                &secret,
                "WorkbenchCreateBot",
                json!({"bot": {"id": id, "name": name, "agent": "pi", "enabled": true, "routingPrompt": duty, "permissionMode": "plan"}}),
                None,
            )
            .unwrap()["ok"],
            true
        );
    }
    let gid = runtime::call_uds_v2(
        &data,
        &secret,
        "WorkbenchCreateGroup",
        json!({"group": {"name": "Tier1Grp", "ownerId": "", "memberIds": ["backend", "docs"]}}),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let sid = runtime::call_uds_v2(
        &data,
        &secret,
        "WorkbenchCreateSession",
        json!({"kind": "group", "targetId": gid}),
        None,
    )
    .unwrap()["createdId"]
        .as_str()
        .unwrap()
        .to_owned();

    // Sub-case A: Tier 1 returns valid JSON picking `docs` even though lexical keywords say "SQLite" -> proves Tier 1 took priority!
    assert_eq!(
        runtime::call_uds_v2(
            &data,
            &secret,
            "WorkbenchSend",
            json!({"id": sid, "text": "帮我检查后端 SQLite 存储说明", "intentId": new_uuid()}),
            None,
        )
        .unwrap()["ok"],
        true
    );
    until("tier1 routed turn settled", || {
        runtime::call_uds_v2(&data, &secret, "WorkbenchSnapshot", json!({}), None).unwrap()["data"]
            ["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == sid)
            .is_some_and(|s| s["status"] == "done")
    });
    {
        let conn =
            Connection::open_with_flags(data.join("swarm.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        let tid: String = conn
            .query_row(
                "SELECT id FROM swarm_group_turns WHERE group_id=?1 ORDER BY started_at_ms DESC LIMIT 1",
                [&gid],
                |r| r.get(0),
            )
            .unwrap();
        let bot_ran: String = conn
            .query_row("SELECT bot_id FROM swarm_turn_runs WHERE turn_id=?1", [&tid], |r| r.get(0))
            .unwrap();
        assert_eq!(bot_ran, "docs", "Tier 1 JSON decision must select `docs`");
    }

    for mode in ["slow_timeout", "invalid_json"] {
        fs::write(&mode_flag, mode).unwrap();
        let t_start = Instant::now();
        let sent = runtime::call_uds_v2(
            &data,
            &secret,
            "WorkbenchSend",
            json!({"id": sid, "text": "帮我排查后端 SQLite 存储接口", "intentId": new_uuid()}),
            None,
        )
        .unwrap();
        assert_eq!(sent["ok"], true, "{sent}");
        until("tier1 fallback turn settled", || {
            runtime::call_uds_v2(&data, &secret, "WorkbenchSnapshot", json!({}), None).unwrap()
                ["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == sid)
                .is_some_and(|s| s["status"] == "done")
        });
        assert!(
            t_start.elapsed() < Duration::from_millis(2800),
            "Tier 1 {mode} must be bounded, took {:?}",
            t_start.elapsed()
        );
        let conn =
            Connection::open_with_flags(data.join("swarm.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        let ran: String = conn.query_row(
            "SELECT group_concat(bot_id) FROM swarm_turn_runs WHERE turn_id=(
                SELECT id FROM swarm_group_turns WHERE group_id=?1 ORDER BY started_at_ms DESC LIMIT 1
            )",
            [&gid],
            |r| r.get(0),
        ).unwrap();
        let delay: i64 = conn
            .query_row(
                "SELECT r.created_at_ms-t.started_at_ms
             FROM swarm_turn_runs r JOIN swarm_group_turns t ON t.id=r.turn_id
             WHERE t.group_id=?1 ORDER BY t.started_at_ms DESC LIMIT 1",
                [&gid],
                |r| r.get(0),
            )
            .unwrap();
        assert!(delay <= 1500, "{mode} delayed dispatch by {delay}ms");
        assert_eq!(
            ran, "backend",
            "Tier 1 {mode} must degrade to lexical routing"
        );
    }

    let _ = runtime::call_uds_v2(&data, &secret, "Shutdown", json!({}), None);
    let _ = daemon.join();
    let _ = fs::remove_dir_all(&root);
}
