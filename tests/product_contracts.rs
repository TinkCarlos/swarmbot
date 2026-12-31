use rusqlite::{params, Connection};
use std::{
    fs,
    os::unix::{fs::PermissionsExt, net::UnixStream},
    thread,
    time::{Duration, Instant},
};
use swarmbot::{
    desktop::*,
    new_uuid,
    protocol::*,
    storage::{history::*, Storage},
};

struct Home(DesktopClient);
impl Home {
    fn new() -> Self {
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("p-{}", &new_uuid()[..10]));
        let client = DesktopClient::new(DesktopClientConfig {
            data_dir: dir,
            daemon_bin: Some(env!("CARGO_BIN_EXE_swarmbot").into()),
            allow_offline_stub: true,
            offline_hold_until_finish: true,
        })
        .unwrap();
        assert!(client.list_groups().unwrap().0.items.is_empty());
        assert!(!client.data_dir().exists());
        let team = client.install_offline_team().unwrap();
        assert_eq!(team.bots.len(), 3);
        assert!(team.bots.iter().all(|b| b.executable_offline_stub));
        assert_eq!(
            client.install_offline_team().unwrap_err().code,
            "STATE_CONFLICT"
        );
        for f in ["bots.json", "stop.sock", "runtime.sock"] {
            assert_eq!(
                fs::metadata(client.data_dir().join(f))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            )
        }
        Self(client)
    }
    fn create(&self, name: &str) -> String {
        self.0
            .create_group(&CreateGroupReq {
                name: name.into(),
                coordinator_bot_id: "lead".into(),
                member_bot_ids: vec!["notes".into(), "review".into()],
                workspace_ref: None,
                default_multi_model_enabled: None,
            })
            .unwrap()
            .group
            .id
    }
    fn stop(&self) {
        wait(|| {
            self.0.shutdown_daemon().is_ok() || !self.0.data_dir().join("runtime.sock").exists()
        });
        wait(|| !self.0.data_dir().join("runtime.sock").exists());
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        if self.0.data_dir().join("runtime.sock").exists() {
            let _ = self.0.shutdown_daemon();
        }
        if !thread::panicking() {
            fs::remove_dir_all(self.0.data_dir()).unwrap()
        } else {
            eprintln!("preserved {:?}", self.0.data_dir())
        }
    }
}
fn wait(mut ok: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ok() {
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "condition timed out"
        );
        thread::sleep(Duration::from_millis(20));
    }
}
#[test]
fn desktop_history_markers_and_load() {
    let h = Home::new();
    let a = h.create("离线历史");
    let b = h.create("其他群");
    h.stop();
    let client = &h.0;
    let path = client.data_dir().join("swarm.db");
    // Capacity probe only: expand the real schema, not a claim of 5,000 executions.
    let mut db = Connection::open(&path).unwrap();
    let t = db.transaction().unwrap();
    t.execute("WITH RECURSIVE n(i) AS(VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<5000)
 INSERT INTO swarm_group_turns(id,group_id,execution_id,actor_id,client_message_id,request_sha256,source,trigger_mode,input_snapshot_json,config_snapshot_json,user_message_seq,status,started_at_ms,finished_at_ms,updated_at_ms)
 SELECT 't'||i,?1,'e'||i,'desktop',i,hex(zeroblob(32)),'desktop','mention','{}','{}',20*i-19,'completed',i,i,i FROM n",[&a]).unwrap();
    let body = "整理群聊记录，复核发布清单。".repeat(110);
    t.execute("WITH RECURSIVE n(i) AS(VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100000)
 INSERT INTO swarm_group_messages(id,group_id,turn_id,sender_type,sender_name,msg_kind,content_md,created_at_ms,run_id)
 SELECT 'm'||i,?1,'t'||((i-1)/20+1),CASE i%20 WHEN 1 THEN 'user' ELSE 'member' END,'记录员',CASE i%20 WHEN 1 THEN 'chat' ELSE 'progress' END,CASE i WHEN 1234 THEN ?2 ELSE '核对消息 #'||i END,i,'r'||i FROM n",params![a,body]).unwrap();
    t.commit().unwrap();
    for (query,idx) in [
 ("SELECT seq FROM swarm_group_messages WHERE group_id=?1 AND seq<1234 ORDER BY seq DESC LIMIT 51","idx_messages_group_seq"),
 ("SELECT id FROM swarm_group_turns WHERE group_id=?1 ORDER BY started_at_ms DESC,id DESC LIMIT 20","idx_turns_group_started"),
 ("SELECT id FROM swarm_group_messages WHERE group_id=?1 AND run_id='r10' ORDER BY seq DESC LIMIT 1","idx_messages_run")
 ]{let explain:String=db.query_row(&format!("EXPLAIN QUERY PLAN {query}"),[&a],|r|r.get(3)).unwrap();println!("{explain}");assert!(explain.contains(idx));}
    let q = Page {
        group_id: a.clone(),
        ..Page::default()
    };
    let start = Instant::now();
    let recent = client.history(&q).unwrap();
    println!(
        "100k messages, 5000 turns: offline page {:?}; WAL {:?} bytes",
        start.elapsed(),
        fs::metadata(client.data_dir().join("swarm.db-wal")).map(|m| m.len())
    );
    assert_eq!(recent.next_cursor.as_deref(), Some("99951"));
    let hist = client
        .history(&Page {
            before_seq: Some("1235".into()),
            ..q.clone()
        })
        .unwrap();
    assert!(hist
        .items
        .last()
        .unwrap()
        .content_md
        .ends_with("[truncated]"));
    assert_eq!(hist.items.first().unwrap().seq, "1185");
    assert_eq!(
        client
            .history(&Page {
                seq: Some("1234".into()),
                ..q.clone()
            })
            .unwrap()
            .items[0]
            .content_md,
        body
    );
    drop(db);
    client.connect_daemon().unwrap();
    let start = Instant::now();
    let snap = client
        .read_snapshot(&ReadSnapshotReq {
            group_id: a.clone(),
            turn_id: Some("t1".into()),
            watch_seqs: Some((2..102).map(|n| n.to_string()).collect()),
            limit: None,
        })
        .unwrap()
        .0;
    println!(
        "online snapshot {:?}; {} watched",
        start.elapsed(),
        snap.watched_messages.len()
    );
    assert_eq!(
        (
            snap.recent_messages.len(),
            snap.watched_messages.len(),
            snap.recent_turns.len()
        ),
        (50, 100, 20)
    );
    assert_eq!(
        client
            .history(&Page {
                run_id: Some("r1234".into()),
                ..q.clone()
            })
            .unwrap()
            .items[0]
            .content_md,
        body
    );
    let after = client
        .history(&Page {
            after_seq: Some("1234".into()),
            limit: Some(2),
            ..q.clone()
        })
        .unwrap();
    assert_eq!(after.next_cursor.as_deref(), Some("1236"));
    assert_eq!(
        client
            .history(&Page {
                seq: Some("1234".into()),
                after_seq: Some("1".into()),
                ..q.clone()
            })
            .unwrap_err()
            .code,
        "INVALID_REQUEST"
    );
    assert_eq!(
        client
            .history(&Page {
                seq: Some("1234".into()),
                group_id: b.clone(),
                ..q.clone()
            })
            .unwrap_err()
            .code,
        "NOT_FOUND"
    );
    let mark = |id: &str, s: &str| {
        client.mark_read(&ReadMarker {
            group_id: id.to_string(),
            through_seq: s.into(),
        })
    };
    assert_eq!(mark(&b, "1234").unwrap_err().code, "NOT_FOUND");
    let m = mark(&a, "1234").unwrap();
    assert_eq!(m["lastReadSeq"], "1234");
    assert_eq!(mark(&a, "1233").unwrap(), m);
    h.stop();
    assert_eq!(client.history(&q).unwrap().revision, m["revision"]);
}

#[test]
fn delivery_wait_dirty_and_no_overwrite() {
    use serde_json::json;
    let h = Home::new();
    let client = &h.0;
    let root = client.data_dir().with_extension("group");
    fs::create_dir(&root).unwrap();
    let call = |op, body| swarmbot::runtime::call_uds(client.data_dir(), op, body).unwrap();
    let created = call(
        "ManageGroup",
        json!({"action":"create","createId":new_uuid(),"form":{"name":"交付","workspaceDir":root,"coordinatorBotId":"lead","memberBotIds":["notes","review"]}}),
    );
    assert_eq!(created["ok"], true, "{created}");
    let id = created["group"]["id"].as_str().unwrap();
    let before = call("WaitDirty", json!({"groupId":id,"revision":""}));
    assert_eq!(before["dirty"], true);
    let msg =
        json!({"groupId":id,"clientMessageId":new_uuid(),"text":"@notes 复核报价。周五发给客户。"});
    assert_eq!(call("WebSubmitTurn", msg.clone())["code"], "FORBIDDEN");
    let resp = call("SubmitTurn", msg);
    let turn = resp["turnId"].as_str().unwrap();
    let changed = call(
        "WaitDirty",
        json!({"groupId":id,"revision":before["revision"]}),
    );
    assert_eq!(changed["dirty"], true);
    let selected =
        || call("ReadSnapshot", json!({"groupId":id,"turnId":turn}))["selectedTurn"].clone();
    wait(|| selected()["turn"]["status"] == "running");
    let preview = || {
        call(
            "Delivery",
            json!({"action":"preview","groupId":id,"turnId":turn}),
        )
    };
    assert_eq!(preview()["code"], "STATE_CONFLICT");
    let run = selected()["runs"][0]["runId"].as_str().unwrap().to_string();
    fs::write(
        client
            .data_dir()
            .join("runs")
            .join(run)
            .join("trigger-finish"),
        "1",
    )
    .unwrap();
    wait(|| selected()["turn"]["status"] == "completed");
    let first = preview();
    assert_eq!(first["ok"], true, "{first}");
    let confirm = |v: &serde_json::Value| {
        call(
            "Delivery",
            json!({"action":"confirm","groupId":id,"turnId":turn,"patchId":v["patchId"],"sha256":v["sha256"],"confirm":true}),
        )
    };
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    let mut original = created["group"].clone();
    for binding in [json!(null), json!(root)] {
        original["form"]["workspaceDir"] = binding;
        let updated = call(
            "ManageGroup",
            json!({"action":"update","groupId":id,
        "expectedConfigRevision":original["configRevision"],"form":original["form"]}),
        );
        assert_eq!(updated["ok"], true, "{updated}");
        original = updated["group"].clone();
    }
    assert_eq!(confirm(&first)["code"], "STALE_PREVIEW");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    let stale = preview();
    let second = preview();
    assert_eq!(confirm(&stale)["code"], "STALE_PREVIEW");
    let db = Connection::open(client.data_dir().join("swarm.db")).unwrap();
    db.execute_batch("CREATE TRIGGER deny_export BEFORE INSERT ON swarm_audit_logs WHEN NEW.action='turn.export' AND NEW.outcome='ok' BEGIN SELECT RAISE(ABORT,'audit interrupted'); END;").unwrap();
    assert_eq!(confirm(&second)["code"], "AUDIT_FAILED");
    h.stop();
    db.execute_batch("DROP TRIGGER deny_export").unwrap();
    client.ensure_daemon_running().unwrap();
    let done = confirm(&second);
    assert_eq!(done["deduplicated"], true, "{done}");
    assert_eq!(confirm(&second)["deduplicated"], true);
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM swarm_audit_logs WHERE action='turn.export' AND outcome='ok'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    let target = root.join(format!(
        "SwarmBot-{}.md",
        resp["userMessageSeq"].as_str().unwrap()
    ));
    assert!(fs::read_to_string(target).unwrap().contains("复核报价"));
    let compare = call(
        "SubmitTurn",
        json!({"groupId":id,"clientMessageId":new_uuid(),"text":"@notes 复核报价 350 元，周五发客户。","comparison":{"mode":"offline","botId":"notes","strategyKeys":["facts","outline"]}}),
    );
    let turn = compare["turnId"].as_str().unwrap();
    fs::create_dir_all(client.data_dir().join("fault")).unwrap();
    fs::write(
        client
            .data_dir()
            .join("fault")
            .join(format!("finish-turn-{turn}")),
        "1",
    )
    .unwrap();
    let read = || call("ReadSnapshot", json!({"groupId":id,"turnId":turn}))["selectedTurn"].clone();
    wait(|| read()["turn"]["status"] == "completed");
    let branches = read();
    let split = |i: usize| {
        call(
            "Delivery",
            json!({"action":"preview","groupId":id,"turnId":turn,"runId":branches["runs"][i]["runId"]}),
        )
    };
    let a = split(0);
    let b = split(1);
    assert_eq!(a["ok"], true, "{a}");
    assert_eq!(b["ok"], true, "{b}");
    assert_ne!(a["path"], b["path"]);
    assert_ne!(a["patchId"], b["patchId"]);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    let save = |i: usize| {
        call(
            "Delivery",
            json!({"action":"confirm","groupId":id,"turnId":turn,"runId":branches["runs"][i]["runId"],"patchId":a["patchId"],"sha256":a["sha256"],"confirm":true}),
        )
    };
    assert_eq!(save(1)["code"], "STALE_PREVIEW");
    assert_eq!(save(0)["ok"], true);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
    fs::remove_dir_all(root).unwrap();
    h.stop();
}

#[test]
fn explicit_member_files_use_isolated_branches_and_respect_stop_and_revocation() {
    use serde_json::{json, Value};
    let h = Home::new();
    let client = &h.0;
    let dir = client.data_dir();
    let root = dir.with_extension("outputs");
    fs::create_dir(&root).unwrap();
    let call = |op, body| swarmbot::runtime::call_uds(dir, op, body).unwrap();
    let group = call(
        "ManageGroup",
        json!({"action":"create","createId":new_uuid(),"form":{
    "name":"成员写回","coordinatorBotId":"lead","workspaceDir":root,"memberBotIds":["notes","review"]}}),
    );
    let group = group["group"]["id"].as_str().unwrap();
    let (revision, path) = client.artifact_target(group).unwrap();
    assert_eq!(root.to_str(), Some(path.as_str()));
    let grant = |id: &str, mode: &str| {
        assert_eq!(
            call(
                "Admin",
                json!({"action":"save_details","id":id,"details":{"permissionMode":mode,"seatbeltProfile":"workspace_write"}})
            )["ok"],
            true
        )
    };
    let req = |comparison: Value| SubmitTurnReq {
        group_id: group.to_string(),
        text: "周五发给客户，金额 3000 元".into(),
        client_message_id: new_uuid(),
        mentions: Some(vec!["notes".into(), "review".into()]),
        attachments: None,
        comparison: Some(comparison),
    };
    let read = |turn: &str| {
        call("ReadSnapshot", json!({"groupId":group,"turnId":turn}))["selectedTurn"].clone()
    };
    let release = |id: &str| {
        fs::create_dir_all(dir.join("fault")).unwrap();
        fs::write(dir.join("fault").join(format!("finish-turn-{id}")), "1").unwrap();
    };
    assert!(client.submit_files(&req(Value::Null), &revision).is_err());
    for id in ["review", "notes"] {
        grant(id, "agent")
    }
    let first = req(Value::Null);
    let turn = client.submit_files(&first, &revision).unwrap().turn_id;
    assert_eq!(
        client.submit_turn(&first).unwrap_err().code,
        "IDEMPOTENCY_CONFLICT"
    );
    wait(|| {
        read(&turn)["dispatches"]
            .as_array()
            .unwrap()
            .iter()
            .all(|d| d["dispatchState"] == "accepted")
    });
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    release(&turn);
    wait(|| read(&turn)["turn"]["status"] == "completed");
    let count = || fs::read_dir(&root).unwrap().count();
    assert_eq!(count(), 2);
    for entry in fs::read_dir(&root).unwrap() {
        assert!(fs::read_to_string(entry.unwrap().path())
            .unwrap()
            .contains("离线"))
    }
    let comparison =
        req(json!({"mode":"offline","botId":"notes","strategyKeys":["facts","risks"]}));
    let turn = client.submit_files(&comparison, &revision).unwrap().turn_id;
    release(&turn);
    wait(|| read(&turn)["turn"]["status"] == "completed");
    assert_eq!(count(), 3);
    let snap = read(&turn);
    for r in snap["runs"].as_array().unwrap() {
        let receipt = &r["terminalReceipt"];
        let patch = receipt["outputRef"].as_str().unwrap();
        assert!(dir
            .join(".swarmbot-workspaces")
            .join(patch)
            .join("changes.patch")
            .is_file());
        if r["botId"] == "notes" {
            assert!(receipt["summary"].as_str().unwrap().contains("未写回"));
            let preview = call(
                "Delivery",
                json!({"action":"preview","groupId":group,"turnId":turn,"runId":r["runId"]}),
            );
            assert_eq!(preview["patchId"], patch);
            if count() == 3 {
                let confirmed = call(
                    "Delivery",
                    json!({"action":"confirm","groupId":group,"turnId":turn,"runId":r["runId"],"patchId":patch,"sha256":preview["sha256"],"confirm":true}),
                );
                assert_eq!(confirmed["ok"], true, "{confirmed}");
                assert_eq!(count(), 4);
            }
        }
    }
    let stopped = client
        .submit_files(&req(Value::Null), &revision)
        .unwrap()
        .turn_id;
    wait(|| read(&stopped)["runs"].as_array().unwrap().len() == 2);
    client
        .stop_turn(&StopTurnReq {
            group_id: group.into(),
            turn_id: stopped.clone(),
        })
        .unwrap();
    wait(|| read(&stopped)["turn"]["status"] == "stopped");
    assert_eq!(count(), 4);

    let mut only = req(Value::Null);
    only.mentions = Some(vec!["notes".into()]);
    let collision = client.submit_files(&only, &revision).unwrap();
    let turn = &collision.turn_id;
    wait(|| read(turn)["dispatches"][0]["dispatchState"] == "accepted");
    let path = root.join(format!(
        "SwarmBot-{}-result-{}.md",
        collision.user_message_seq,
        read(turn)["dispatches"][0]["planOrder"]
    ));
    fs::write(&path, "用户编辑过的内容").unwrap();
    release(turn);
    wait(|| read(turn)["turn"]["status"] == "failed");
    assert_eq!(fs::read_to_string(path).unwrap(), "用户编辑过的内容");
    let revoked = client
        .submit_files(&req(Value::Null), &revision)
        .unwrap()
        .turn_id;
    wait(|| {
        read(&revoked)["dispatches"]
            .as_array()
            .unwrap()
            .iter()
            .all(|d| d["dispatchState"] == "accepted")
    });
    grant("notes", "chat");
    grant("notes", "agent"); // restoring a grant must not revive its predecessor
    grant("review", "chat");
    release(&revoked);
    wait(|| read(&revoked)["turn"]["status"] == "failed");
    assert_eq!(count(), 5);
    grant("notes", "agent");
    only.client_message_id = new_uuid();
    let unbound = client.submit_files(&only, &revision).unwrap().turn_id;
    wait(|| read(&unbound)["dispatches"][0]["dispatchState"] == "accepted");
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
    release(&unbound);
    wait(|| read(&unbound)["turn"]["status"] == "failed");
    assert_eq!(count(), 5);
    h.stop();
    fs::remove_dir_all(root).unwrap()
}

#[test]
fn stage_requires_a_live_grant_for_this_challenge_and_this_payload() {
    use std::os::unix::net::UnixListener;
    use std::process::{Command, Stdio};
    let root = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(&new_uuid()[..12]);
    let run = format!("run-{}", new_uuid());
    let slot = root.join("sandboxes").join(&run);
    fs::create_dir_all(&slot).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let socket = root.join("grant");
    let host = UnixListener::bind(&socket).unwrap();
    host.set_nonblocking(true).unwrap();
    let secret = new_uuid();
    let proposal = include_str!("../Cargo.toml");
    let part = slot.join("part-0");
    for valid in [false, true] {
        fs::copy("Cargo.lock", &part).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_swarmbot"))
            .arg("internal-stage")
            .env_clear()
            .env("ZEROGROK_CHILD_RUN", "1")
            .current_dir(&slot)
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        serde_json::to_writer(
            child.stdin.take().unwrap(),
            &serde_json::json!({"key":secret,"socket":socket}),
        )
        .unwrap();
        let mut conn = None;
        wait(|| {
            conn = host.accept().ok();
            conn.is_some() || child.try_wait().unwrap().is_some()
        });
        let mut stream = conn.unwrap().0;
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let hello = read_frame(&mut stream, 48).unwrap();
        let (nonce, proof) = hello.split_first_chunk::<16>().unwrap();
        assert!(stage_proof(&secret, nonce, &run, &[]) == *proof);
        let payload =
            serde_json::to_vec(&serde_json::json!({"runId":run,"files":[proposal]})).unwrap();
        let other = new_uuid();
        let tag = stage_proof(if valid { &secret } else { &other }, nonce, &run, &payload);
        write_frame(&mut stream, &payload, 1024 * 1024).unwrap();
        write_frame(&mut stream, tag.as_bytes(), 32).unwrap();
        let result = child.wait_with_output().unwrap();
        assert_eq!(result.status.success(), valid);
        if !valid {
            assert!(String::from_utf8_lossy(&result.stderr).contains("invalid grant proof"));
        }
        assert_eq!(
            fs::read_to_string(&part).unwrap(),
            if valid {
                proposal
            } else {
                include_str!("../Cargo.lock")
            }
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn publication_does_not_block_other_stops_and_recovery_requires_a_durable_receipt() {
    use serde_json::json;
    use std::process::{Command, Stdio};
    for (fault, stop_a) in [
        ("before-publish", false),
        ("after-publish", false),
        ("before-publish", true),
        ("after-publish", true),
        ("stopped-manifest", true),
    ] {
        let stopped_manifest = fault == "stopped-manifest";
        let fault = if stopped_manifest {
            "after-publish"
        } else {
            fault
        };
        let h = Home::new();
        let client = &h.0;
        let dir = client.data_dir();
        let root = dir.with_extension("publication");
        fs::create_dir(&root).unwrap();
        let call = |op, body| swarmbot::runtime::call_uds(dir, op, body).unwrap();
        let group = call(
            "ManageGroup",
            json!({"action":"create","createId":new_uuid(),"form":{
            "name":"断点交付","coordinatorBotId":"lead","workspaceDir":root,"memberBotIds":["notes","review"]}}),
        );
        let group = group["group"]["id"].as_str().unwrap();
        let (revision, _) = client.artifact_target(group).unwrap();
        assert_eq!(
            call(
                "Admin",
                json!({"action":"save_details","id":"notes","details":{"permissionMode":"agent","seatbeltProfile":"workspace_write"}})
            )["ok"],
            true
        );
        let req = || SubmitTurnReq {
            group_id: group.to_string(),
            text: "仅新建一份检查清单".into(),
            client_message_id: new_uuid(),
            mentions: Some(vec!["notes".into()]),
            attachments: None,
            comparison: None,
        };
        let read = |id: &str| {
            call("ReadSnapshot", json!({"groupId":group,"turnId":id}))["selectedTurn"].clone()
        };
        h.stop();
        let mut child = Command::new(env!("CARGO_BIN_EXE_swarmbot"))
            .args(["daemon", "--data-dir"])
            .arg(dir)
            .args([
                "--allow-offline-stub",
                "--offline-hold-until-finish",
                "--offline-fault",
                fault,
            ])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        wait(|| swarmbot::runtime::call_uds(dir, "Ping", json!({})).is_ok());
        let first = req();
        let a = client.submit_files(&first, &revision).unwrap().turn_id;
        let b = if stop_a {
            client.submit_files(&req(), &revision).unwrap().turn_id
        } else {
            client.submit_turn(&req()).unwrap().turn_id
        };
        wait(|| read(&b)["dispatches"][0]["dispatchState"] == "accepted");
        fs::create_dir_all(dir.join("fault")).unwrap();
        // Block begin_new after its admission check, then stop before the manifest is written.
        let held = stopped_manifest.then(|| {
            use std::os::unix::fs::{DirBuilderExt, MetadataExt};
            let meta = fs::metadata(&root).unwrap();
            let lock = dir
                .join(".swarmbot-workspaces")
                .join(format!("lock-{}:{}", meta.dev(), meta.ino()));
            fs::DirBuilder::new().recursive(true).mode(0o700).create(&lock).unwrap();
            let lock = fs::File::open(lock).unwrap();
            lock.lock().unwrap();
            lock
        });
        fs::write(dir.join("fault").join(format!("finish-turn-{a}")), "1").unwrap();
        if let Some(held) = held {
            let db = rusqlite::Connection::open_with_flags(
                dir.join("swarm.db"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            wait(|| {
                db.query_row("SELECT COUNT(*) FROM swarm_artifact_intents", [], |r| {
                    r.get::<_, u32>(0)
                })
                .unwrap()
                    == 1
            });
            let ack = client
                .stop_turn(&StopTurnReq {
                    group_id: group.into(),
                    turn_id: a.clone(),
                })
                .unwrap();
            assert_eq!(ack.status, "stopping");
            drop(held);
        }
        wait(|| {
            fs::read_to_string(dir.join("fault/checkpoint")).is_ok_and(|s| s.starts_with(fault))
        });
        if stop_a {
            let view = read(&b);
            let b_run = view["runs"][0]["runId"].as_str().unwrap();
            fs::write(dir.join("fault").join(format!("finish-turn-{b}")), "1").unwrap();
            wait(|| {
                dir.join("runs")
                    .join(b_run)
                    .join("cleanup-witness")
                    .exists()
            });
        }
        let start = Instant::now();
        if stop_a {
            let stop = || {
                client
                    .stop_turn(&StopTurnReq {
                        group_id: group.into(),
                        turn_id: a.clone(),
                    })
                    .unwrap()
            };
            let ack = stop();
            assert_eq!(ack.status, "stopping");
            assert_eq!(stop().stop_id, ack.stop_id);
            assert_eq!(read(&a)["turn"]["status"], "stopping");
        }
        let result = client
            .stop_turn(&StopTurnReq {
                group_id: group.into(),
                turn_id: b.clone(),
            })
            .unwrap();
        assert!(start.elapsed() < Duration::from_secs(3));
        eprintln!(
            "{fault}: unrelated stop {:?}, {}",
            start.elapsed(),
            result.status
        );
        wait(|| read(&b)["turn"]["status"] == "stopped");
        if stop_a && fault == "before-publish" {
            fs::write(dir.join("fault/proceed-publish"), "1").unwrap();
            wait(|| read(&a)["turn"]["status"] == "stopped");
        }
        let before = read(&a);
        let run = before["runs"][0]["runId"].as_str().unwrap().to_owned();
        if stopped_manifest {
            assert_eq!(before["turn"]["status"], "stopping");
            assert!(before["runs"][0]["terminalReceipt"].is_null());
        }
        child.kill().unwrap();
        child.wait().unwrap();
        if stopped_manifest {
            let path = dir
                .join(".swarmbot-workspaces")
                .join(&run)
                .join("manifest.json");
            let proof: serde_json::Value =
                serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            assert_eq!(proof["report"]["status"], "stopped");
        } else if stop_a && fault == "after-publish" {
            let proof = dir
                .join(".swarmbot-workspaces")
                .join(&run)
                .join("published.json");
            let held = proof.with_extension("held");
            fs::rename(&proof, &held).unwrap();
            client.ensure_daemon_running().unwrap();
            let unknown = read(&a);
            assert_eq!(unknown["turn"]["status"], "stopping");
            assert_eq!(unknown["dispatches"][0]["dispatchState"], "unknown");
            assert_eq!(
                client.submit_files(&req(), &revision).unwrap_err().code,
                "WORKSPACE_UNKNOWN"
            );
            h.stop();
            fs::rename(held, proof).unwrap();
        }
        client.ensure_daemon_running().unwrap();
        let snap = read(&a);
        let published = fault == "after-publish" && !stopped_manifest;
        assert_eq!(
            snap["turn"]["status"],
            if stop_a {
                "stopped"
            } else if published {
                "completed"
            } else {
                "waiting_user"
            },
            "{snap}"
        );
        assert_eq!(snap["runs"].as_array().unwrap().len(), 1);
        assert_eq!(snap["runs"][0]["runId"], run);
        if stopped_manifest {
            let stop_id = before["turn"]["stopId"].as_str().unwrap();
            assert_eq!(snap["turn"]["stopId"], stop_id);
            assert_eq!(snap["runs"][0]["drainReceipt"]["stopId"], stop_id);
            assert_eq!(
                snap["runs"][0]["terminalReceipt"]["reasonCode"],
                "MANUAL_STOP"
            );
            assert_eq!(snap["dispatches"][0]["dispatchState"], "cancelled");
            eprintln!("stopped-manifest: {run}, recovered stop {stop_id}");
        }
        if published || stopped_manifest {
            assert_eq!(snap["runs"][0]["terminalReceipt"]["outputRef"], run)
        } else if !stop_a {
            assert_eq!(
                client.submit_files(&req(), &revision).unwrap_err().code,
                "WORKSPACE_UNKNOWN"
            );
        }
        assert_eq!(fs::read_dir(&root).unwrap().count(), usize::from(published));
        assert!(client.submit_files(&first, &revision).unwrap().deduplicated);
        h.stop();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn web_disconnect_does_not_replay_or_stop_a_real_offline_turn() {
    use serde_json::{json, Value};
    use std::io::{Read, Write};
    use std::os::unix::fs::OpenOptionsExt;
    let h = Home::new();
    let group = h.create("远程读回");
    let dir = h.0.data_dir();
    let call = |op, body| swarmbot::runtime::call_uds(dir, op, body).unwrap();
    assert!(!dir.join("webui.sock").exists());
    let key = format!("{}{}", new_uuid(), new_uuid()).replace('-', "");
    let mut config = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dir.join("webui-proxy.json"))
        .unwrap();
    writeln!(
        config,
        "{}",
        json!({"origin":"https://swarm.example.test","proxyKey":key})
    )
    .unwrap();
    drop(config);
    let open = call("Access", json!({"action":"open"}));
    let request = |path: &str, body: Option<Value>, cookie: &str| {
        let mut s = UnixStream::connect(dir.join("webui.sock")).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let (method,payload)=match body{
     Some(v)=>("POST",format!("Origin: https://swarm.example.test\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{v}",v.to_string().len())),
     None=>("GET","\r\n".into())
   };
        write!(s,"{method} /api/swarm/{path} HTTP/1.1\r\nHost: swarm.example.test\r\nX-Swarm-Proxy-Proto: https\r\nX-Swarm-Proxy-Key: {key}\r\nX-Swarm-UI: 1\r\n{cookie}{payload}").unwrap();
        let mut result = String::new();
        s.read_to_string(&mut result).unwrap();
        assert!(
            result.starts_with("HTTP/1.1 2"),
            "{}",
            result.lines().next().unwrap()
        );
        let (header, data) = result.split_once("\r\n\r\n").unwrap();
        (
            header.to_owned(),
            serde_json::from_str::<Value>(data).unwrap(),
        )
    };
    let (header, _) = request("login", Some(json!({"code":open["loginCode"]})), "");
    let session = header
        .lines()
        .find_map(|l| l.strip_prefix("Set-Cookie: "))
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let cookie = format!("Cookie: {session}\r\n");
    let id = new_uuid();
    let submit = || {
        request(
            &format!("groups/{group}/turns"),
            Some(json!({"clientMessageId":id,"text":"复核报价。周五发给客户。"})),
            &cookie,
        )
        .1
    };
    let first = submit();
    let turn = first["turnId"].as_str().unwrap();
    let snapshot = || call("ReadSnapshot", json!({"groupId":group,"turnId":turn}));
    fs::create_dir_all(dir.join("fault")).unwrap();
    fs::write(dir.join("fault").join(format!("finish-turn-{turn}")), "1").unwrap();
    wait(|| snapshot()["selectedTurn"]["turn"]["status"] == "completed");
    let desktop = snapshot();
    assert_eq!(desktop["selectedTurn"]["runs"].as_array().unwrap().len(), 4);
    assert_eq!(
        desktop["recentMessages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["msgKind"],
        "summary"
    );
    let web = request(
        &format!("groups/{group}/snapshot?turnId={turn}"),
        None,
        &cookie,
    )
    .1;
    assert_eq!(desktop["recentMessages"], web["recentMessages"]);
    let again = submit();
    assert_eq!(again["turnId"], turn);
    assert_eq!(again["deduplicated"], true);
    assert_eq!(snapshot()["selectedTurn"], desktop["selectedTurn"]);
    assert_eq!(call("Access", json!({"action":"close"}))["enabled"], false);
    assert!(!dir.join("webui.sock").exists());
    h.stop()
}

#[test]
fn stop_under_connection_pressure_and_busy_database() {
    for busy in [false, true] {
        let h = Home::new();
        let client = &h.0;
        let group = h.create("停止优先");
        let start = Instant::now();
        let turn = client
            .submit_turn(&SubmitTurnReq {
                group_id: group.clone(),
                client_message_id: new_uuid(),
                text: "@notes 复核本轮停止".into(),
                mentions: None,
                attachments: None,
                comparison: None,
            })
            .unwrap();
        let read = || {
            client
                .read_snapshot(&ReadSnapshotReq {
                    group_id: group.clone(),
                    turn_id: Some(turn.turn_id.clone()),
                    watch_seqs: None,
                    limit: None,
                })
                .unwrap()
                .0
                .selected_turn
                .unwrap()
        };
        wait(|| {
            read()
                .dispatches
                .iter()
                .any(|d| d.dispatch_state == "accepted")
        });
        println!("submit to accepted {:?}", start.elapsed());
        let db = Connection::open(client.data_dir().join("swarm.db")).unwrap();
        let mut sockets = Vec::new();
        if busy {
            db.execute_batch("BEGIN IMMEDIATE").unwrap();
        } else {
            for _ in 0..64 {
                sockets.push(UnixStream::connect(client.data_dir().join("runtime.sock")).unwrap());
            }
            wait(|| matches!(client.list_groups(),Err(e) if e.code=="BUSY"));
        }
        let stop = Instant::now();
        let result = client.stop_turn(&StopTurnReq {
            group_id: group.clone(),
            turn_id: turn.turn_id.clone(),
        });
        println!("stop busy={busy}, elapsed {:?}: {result:?}", stop.elapsed());
        drop(sockets);
        if busy {
            db.execute_batch("ROLLBACK").unwrap();
            assert_eq!(result.unwrap_err().code, "STOP_OUTCOME_UNKNOWN");
        } else {
            assert!(matches!(
                result.unwrap().status.as_str(),
                "stopping" | "stopped"
            ));
        }
        drop(db);
        wait(|| {
            matches!(
                read().turn.status.as_str(),
                "waiting_user" | "stopped" | "failed"
            )
        });
        let final_turn = read();
        assert_ne!(final_turn.turn.status, "completed");
        if !busy {
            assert_eq!(final_turn.turn.status, "stopped");
            assert_eq!(
                final_turn.runs[0].drain_receipt.as_ref().unwrap().verdict,
                "tree_exited"
            );
        }
        println!("final {}", final_turn.turn.status);
        h.stop();
        let reopened = Storage::open(client.data_dir()).unwrap();
        drop(reopened);
    }
}
