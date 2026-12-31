#![cfg(target_os = "macos")]

use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};
use swarmbot::{
    new_uuid, os_proc,
    runtime::{self, RuntimeConfig, V2Config},
    sha256_hex,
    storage::Storage,
};

const SECRET: [u8; 32] = [0x5a; 32];

struct Fixture {
    base: PathBuf,
    data: PathBuf,
    project: PathBuf,
    daemon: Option<thread::JoinHandle<swarmbot::storage::ApiResult<()>>>,
}

impl Fixture {
    fn new(worker_body: &str) -> Self {
        let base = Path::new("/tmp")
            .canonicalize()
            .unwrap()
            .join(format!("v5-{}", &new_uuid()[..12]));
        fs::create_dir(&base).unwrap();
        let data = base.join("data");
        let project = base.join("repo");
        for p in [&data, &project] {
            fs::create_dir(p).unwrap();
            fs::set_permissions(p, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let worker = base.join("worker.sh");
        fs::write(&worker, worker_body).unwrap();
        fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
        let mut f = Self {
            base,
            data,
            project,
            daemon: None,
        };
        f.start();
        f
    }

    fn start(&mut self) {
        let data = self.data.clone();
        let worker = self.base.join("worker.sh");
        self.daemon = Some(thread::spawn(move || {
            runtime::run_daemon_v2(
                &data,
                RuntimeConfig::default(),
                V2Config {
                    handshake_secret: SECRET,
                    node: Some("/bin/sh".into()),
                    worker: Some(worker),
                },
            )
        }));
        os_proc::wait_until(
            || self.data.join("runtime.sock").exists() && self.data.join("stop.sock").exists(),
            Duration::from_secs(5),
            "v5 daemon sockets",
        )
        .unwrap();
    }

    fn close(&mut self) {
        if let Some(handle) = self.daemon.take() {
            let _ = os_proc::wait_until(
                || self.call("Shutdown", json!({}))["ok"] == true,
                Duration::from_secs(7),
                "daemon shutdown",
            );
            let _ = handle.join();
        }
    }

    fn call(&self, op: &str, body: Value) -> Value {
        let intent = body
            .get("intentId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| Some(new_uuid()));
        runtime::call_uds_v2(&self.data, &SECRET, op, body, intent).unwrap()
    }

    fn call_on(&self, use_stop: bool, op: &str, body: Value) -> Value {
        runtime::call_uds_v2_on_socket(&self.data, &SECRET, use_stop, op, body, Some(new_uuid()))
            .unwrap()
    }

    fn ok(&self, op: &str, body: Value) -> Value {
        let r = self.call(op, body);
        assert_eq!(r["ok"], true, "{op}: {r}");
        r
    }

    fn code(&self, op: &str, body: Value, code: &str) {
        let r = self.call(op, body);
        assert_eq!(r["code"], code, "{op}: {r}");
    }

    fn db(&self) -> Connection {
        Connection::open(self.data.join("swarm.db")).unwrap()
    }

    fn project_identity(&self) -> String {
        let m = fs::metadata(&self.project).unwrap();
        format!("{}:{}", m.dev(), m.ino())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if self.daemon.is_some() && !thread::panicking() {
            self.close();
        }
        if !thread::panicking() {
            let _ = fs::remove_dir_all(&self.base);
        }
    }
}

#[test]
fn f14_full_cow_comparison_fallback_budget_and_session_persistence() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json
req = json.loads(sys.stdin.read())
prompt = req.get("prompt", "")
bot_id = req["bot"]["id"]
marker = "本会话消息（按时间顺序，最后一条为本次请求）：\n"
end_marker = "\n你的职责："
last_text = prompt
if marker in prompt and end_marker in prompt:
    ctx = prompt.split(marker, 1)[1].split(end_marker, 1)[0]
    msgs = json.loads(ctx)
    if msgs:
        last_text = msgs[-1].get("text", "")

if "over-budget" in last_text:
    print(json.dumps({"ok": True, "text": "spent too many", "usage": {"totalTokens": 900}}))
elif "warn-budget" in last_text:
    print(json.dumps({"ok": True, "text": "warn ok", "usage": {"totalTokens": 60}, "resumeSessionId": "persisted-sid-1"}))
elif "fallback-trigger" in last_text:
    if bot_id == "primary-bot":
        print(json.dumps({"ok": False, "error": "transient transport hiccup"}))
    else:
        print(json.dumps({"ok": True, "text": "recovered by backup ep.2"}))
elif "cmp-task" in last_text:
    with open("out.txt", "w") as f:
        f.write("from-cmp\n")
    print(json.dumps({"ok": True, "text": "cmp branch ok"}))
else:
    with open("out.txt", "w") as f:
        f.write("full-cow-write\n")
    print(json.dumps({"ok": True, "text": "full mode done", "resumeSessionId": "sid-v1"}))
'
"#;
    let f = Fixture::new(worker_script);
    fs::write(f.project.join("out.txt"), "base\n").unwrap();

    // 1. Unlock F-14 full fields + acp + full permissionMode + extraArgs + cliCommand + fallbackBotIds + budgets + sessionPersistence
    f.ok(
        "WorkbenchCreateBot",
        json!({
            "bot": {
                "id": "backup-bot",
                "name": "Backup",
                "agent": "acp",
                "enabled": true,
                "routingPrompt": "Backup worker",
                "permissionMode": "agent",
                "seatbeltProfile": "workspace_write",
                "maxTotalTokens": 500
            }
        }),
    );
    f.ok(
        "WorkbenchCreateBot",
        json!({
            "bot": {
                "id": "primary-bot",
                "name": "Primary",
                "agent": "acp",
                "model": "acp-default",
                "enabled": true,
                "routingPrompt": "Primary worker",
                "permissionMode": "full",
                "seatbeltProfile": "workspace_write",
                "fallbackBotIds": ["backup-bot"],
                "allowedPeerIds": ["backup-bot"],
                "maxTotalTokens": 500,
                "tokenWarningThreshold": 50,
                "sessionPersistence": true,
                "warmPool": false,
                "useAcp": true,
                "cliCommand": "/bin/sh",
                "extraArgs": ["--verbose"],
                "extraModels": [
                    { "agent": "pi", "model": "pi-fast" },
                    { "agent": "codex", "model": "gpt-6.2-sol" }
                ]
            }
        }),
    );

    // 2. Unbound `full` bot MUST fail closed (never naked write)
    let unbound_sess = f.ok(
        "WorkbenchCreateSession",
        json!({ "kind": "bot", "targetId": "primary-bot" }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    f.code(
        "WorkbenchSend",
        json!({ "id": unbound_sess, "text": "write", "intentId": new_uuid() }),
        "ZEROGROKD_REQUIRED",
    );

    // 3. Bound project + group -> verify `full` runs in ApfsCowSandbox and slot keys + recovery_json + leases
    let proj_id = f.ok(
        "WorkbenchAddProject",
        json!({ "workspace": f.project, "workspaceIdentity": f.project_identity() }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let group_id = f.ok(
        "WorkbenchCreateGroup",
        json!({
            "group": {
                "name": "F14 Group",
                "ownerId": "primary-bot",
                "memberIds": ["backup-bot"],
                "projectId": proj_id
            }
        }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let sess_id = f.ok(
        "WorkbenchCreateSession",
        json!({ "kind": "group", "targetId": group_id }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();

    // 3a. Single-bot 2-profile comparison (PatchOnly + independent m:<uuid> branches & patches)
    f.ok(
        "WorkbenchSend",
        json!({
            "id": sess_id,
            "text": "@primary-bot cmp-task",
            "intentId": new_uuid(),
            "comparison": {
                "botId": "primary-bot",
                "profiles": ["acp-default", "pi-fast"]
            }
        }),
    );
    os_proc::wait_until(
        || {
            let snap = f.ok("WorkbenchSnapshot", json!({}));
            snap["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == sess_id)
                .is_some_and(|s| s["status"] == "done")
        },
        Duration::from_secs(7),
        "comparison settled",
    )
    .unwrap();
    // Real workspace must NOT be overwritten by PatchOnly comparison
    assert_eq!(fs::read_to_string(f.project.join("out.txt")).unwrap(), "base\n");

    let db = f.db();
    let branch_keys: Vec<String> = db
        .prepare("SELECT branch_key FROM swarm_slots ORDER BY rowid")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(branch_keys.len() >= 2 && branch_keys.iter().all(|k| k.starts_with("m:")), "{branch_keys:?}");
    let max_epochs: i64 = db
        .query_row(
            "SELECT json_extract(recovery_json,'$.maxEpochs') FROM swarm_slots LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(max_epochs, 4);
    let lease_count: i64 = db
        .query_row("SELECT COUNT(*) FROM swarm_leases", [], |r| r.get(0))
        .unwrap();
    assert_eq!(lease_count, 0, "leases must be deleted after drain");

    // 3b. Token warning & hard budget (`BUDGET_EXCEEDED`)
    f.ok(
        "WorkbenchSend",
        json!({ "id": sess_id, "text": "@primary-bot warn-budget", "intentId": new_uuid() }),
    );
    os_proc::wait_until(
        || {
            f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == sess_id)
                .is_some_and(|s| s["status"] == "done")
        },
        Duration::from_secs(7),
        "warn budget settled",
    )
    .unwrap();
    let warn_events: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM swarm_events WHERE kind='budget_warning'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(warn_events >= 1);

    f.ok(
        "WorkbenchSend",
        json!({ "id": sess_id, "text": "@primary-bot over-budget", "intentId": new_uuid() }),
    );
    os_proc::wait_until(
        || {
            f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == sess_id)
                .is_some_and(|s| s["status"] == "failed")
        },
        Duration::from_secs(7),
        "over budget failed",
    )
    .unwrap();

    // 3c. Automatic ep.2 fallback (`fallbackBotIds`)
    f.ok(
        "WorkbenchSend",
        json!({ "id": sess_id, "text": "@primary-bot fallback-trigger", "intentId": new_uuid() }),
    );
    os_proc::wait_until(
        || {
            f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == sess_id)
                .is_some_and(|s| s["status"] == "done")
        },
        Duration::from_secs(7),
        "fallback settled",
    )
    .unwrap();
    let supersedes: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM swarm_relations WHERE kind='supersedes'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(supersedes >= 1);

    // 4. `artifacts.rs:58` allows `full` mode with explicit `artifacts.scope`
    let turn_id = f.ok(
        "WorkbenchSend",
        json!({
            "id": sess_id,
            "text": "@primary-bot direct-full-patch",
            "intentId": new_uuid(),
            "publishMode": "patch_only",
            "workspacePaths": ["out.txt"]
        }),
    );
    let _ = turn_id;
    os_proc::wait_until(
        || {
            f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == sess_id)
                .is_some_and(|s| s["status"] == "done")
        },
        Duration::from_secs(7),
        "full patch settled",
    )
    .unwrap();
    let full_turn_id: String = db
        .query_row(
            "SELECT id FROM swarm_group_turns ORDER BY started_at_ms DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let changes = f.ok(
        "Changes",
        json!({ "groupId": group_id, "turnId": full_turn_id }),
    );
    assert_eq!(changes["items"][0]["availability"], "available");
    let rev = changes["items"][0]["revision"].as_str().unwrap();
    let run_id = changes["items"][0]["runKey"]["runId"].as_str().unwrap();
    let prep = f.ok(
        "WorkspacePatch",
        json!({
            "action": "prepare",
            "groupId": group_id,
            "turnId": full_turn_id,
            "runId": run_id,
            "revision": rev
        }),
    );
    assert_eq!(prep["canApply"], true);
    let conf = f.ok(
        "WorkspacePatch",
        json!({
            "action": "confirm",
            "groupId": group_id,
            "turnId": full_turn_id,
            "runId": run_id,
            "patchId": prep["patchId"],
            "sha256": prep["sha256"],
            "reviewId": prep["reviewId"],
            "applySeq": prep["applySeq"],
            "confirm": true
        }),
    );
    assert_eq!(conf["publication"], "applied");
    assert_eq!(
        fs::read_to_string(f.project.join("out.txt")).unwrap(),
        "full-cow-write\n"
    );
}

#[test]
fn direct_delegate_stop_sock_selection_and_v5_review_apply() {
    let worker_script = r#"#!/bin/sh
input=$(/bin/cat)
case "$input" in
  *'slow-direct'*)
    /bin/sleep 10
    printf '%s\n' '{"ok":true,"text":"slow done"}'
    exit 0;;
esac
printf 'direct-change\n' > doc.txt
printf '%s\n' '{"ok":true,"text":"direct answer"}'
"#;
    let f = Fixture::new(worker_script);
    fs::write(f.project.join("doc.txt"), "orig\n").unwrap();

    f.ok(
        "WorkbenchCreateBot",
        json!({
            "bot": {
                "id": "direct-full",
                "name": "DirectFull",
                "agent": "codex",
                "enabled": true,
                "routingPrompt": "Do direct",
                "permissionMode": "full",
                "seatbeltProfile": "workspace_write"
            }
        }),
    );
    f.ok(
        "WorkbenchCreateBot",
        json!({
            "bot": {
                "id": "helper-chat",
                "name": "HelperChat",
                "agent": "pi",
                "enabled": true,
                "routingPrompt": "Helper",
                "permissionMode": "chat"
            }
        }),
    );

    // Delegate without hostRef must be rejected
    f.code(
        "EnterCollaboration",
        json!({ "mode": "delegate" }),
        "INVALID_REQUEST",
    );

    let collab = f.ok(
        "EnterCollaboration",
        json!({
            "mode": "direct",
            "workspace": f.project,
            "workspaceIdentity": f.project_identity(),
            "workspaceScope": {
                "paths": ["doc.txt"],
                "policy": {
                    "write_scope_globs": ["doc.txt"],
                    "forbidden_patterns": [],
                    "objective_gates": [],
                    "max_total_tokens": null
                }
            }
        }),
    );
    let grant_ref = collab["rootGrantRef"].as_str().unwrap();
    let grant_epoch = collab["grantEpoch"].as_str().unwrap();

    // DirectSubmit with waitMs
    let direct = f.ok(
        "DirectSubmit",
        json!({
            "botId": "direct-full",
            "task": "edit doc.txt",
            "rootGrantRef": grant_ref,
            "grantEpoch": grant_epoch,
            "waitMs": 5000
        }),
    );
    let direct_turn_id = direct["turn"]["directTurnId"].as_str().unwrap();
    let direct_run_id = direct["runs"][0]["runId"].as_str().unwrap();

    // Direct turn MUST NOT write to swarm_groups / swarm_group_messages
    let db = f.db();
    let grp_msgs: i64 = db
        .query_row("SELECT COUNT(*) FROM swarm_group_messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(grp_msgs, 0);

    // DirectHistory & DirectSnapshot
    let hist = f.ok("DirectHistory", json!({}));
    assert_eq!(hist["items"].as_array().unwrap().len(), 1);
    let snap = f.ok("DirectSnapshot", json!({ "directTurnId": direct_turn_id }));
    assert_eq!(snap["turn"]["status"], "completed");

    // Verify v5 swarm_bots review_apply + Changes + ReadChange + WorkspacePatch + Delivery for directTurnId
    let dchanges = f.ok(
        "Changes",
        json!({ "directTurnId": direct_turn_id, "runIds": [direct_run_id] }),
    );
    assert_eq!(dchanges["items"][0]["availability"], "available");
    let drev = dchanges["items"][0]["revision"].as_str().unwrap();
    let dprep = f.ok(
        "WorkspacePatch",
        json!({ "action": "prepare", "directTurnId": direct_turn_id, "runId": direct_run_id, "revision": drev }),
    );
    let dconf = f.ok(
        "WorkspacePatch",
        json!({
            "action": "confirm",
            "directTurnId": direct_turn_id,
            "runId": direct_run_id,
            "patchId": dprep["patchId"],
            "sha256": dprep["sha256"],
            "reviewId": dprep["reviewId"],
            "applySeq": dprep["applySeq"],
            "confirm": true
        }),
    );
    assert_eq!(dconf["publication"], "applied");
    assert_eq!(
        fs::read_to_string(f.project.join("doc.txt")).unwrap(),
        "direct-change\n"
    );

    // Direct Markdown Delivery
    let md_prev = f.ok(
        "WorkbenchDelivery",
        json!({ "action": "preview", "directTurnId": direct_turn_id }),
    );
    let md_conf = f.ok(
        "WorkbenchDelivery",
        json!({
            "action": "confirm",
            "directTurnId": direct_turn_id,
            "patchId": md_prev["patchId"],
            "sha256": md_prev["sha256"],
            "confirm": true
        }),
    );
    assert!(Path::new(md_conf["path"].as_str().unwrap()).exists());

    // Stop socket isolation: StopDirect / StopSelection / CancelBotRun MUST be rejected on runtime.sock,
    // and non-stop ops MUST be rejected on stop.sock!
    for stop_op in ["StopDirect", "StopSelection", "CancelBotRun"] {
        let on_rt = f.call_on(false, stop_op, json!({}));
        assert_eq!(on_rt["code"], "FORBIDDEN", "{stop_op} on runtime.sock: {on_rt}");
    }
    let non_stop_on_stop = f.call_on(true, "DirectHistory", json!({}));
    assert_eq!(non_stop_on_stop["code"], "FORBIDDEN");

    // Start a slow direct run and test two-step StopSelection + StopDirect on stop.sock
    let slow = f.ok(
        "DirectSubmit",
        json!({ "botId": "helper-chat", "task": "slow-direct", "projectId": "p-stop" }),
    );
    let slow_turn = slow["directTurnId"].as_str().unwrap();

    let preview_stop = f.call_on(
        true,
        "StopSelection",
        json!({ "kind": "project", "ref": "p-stop" }),
    );
    assert_eq!(preview_stop["ok"], true);
    assert_eq!(preview_stop["confirmed"], false);
    let digest = preview_stop["selectionDigest"].as_str().unwrap();

    let confirm_stop = f.call_on(
        true,
        "StopSelection",
        json!({ "kind": "project", "ref": "p-stop", "selectionDigest": digest, "confirm": true }),
    );
    assert_eq!(confirm_stop["ok"], true);
    assert_eq!(confirm_stop["confirmed"], true);
    assert!(!confirm_stop["cancelledRunIds"].as_array().unwrap().is_empty());

    // StopDirect on the stopped turn is idempotent and slow run settles as stopped
    let sd_resp = f.call_on(true, "StopDirect", json!({ "directTurnId": slow_turn }));
    assert_eq!(sd_resp["ok"], true);
    os_proc::wait_until(
        || {
            f.ok("DirectSnapshot", json!({ "directTurnId": slow_turn }))["turn"]["status"]
                == "stopped"
        },
        Duration::from_secs(7),
        "slow direct stopped",
    )
    .unwrap();
}

#[test]
fn peer_mcp_bridge_handoff_depth_truncation_and_namespaces() {
    // Worker script that uses curl/nc or a tiny inline node/python client? Wait: /bin/sh + python3/node or just read `mcpBridge`!
    // Let's write a python3-free or python3 worker that parses stdin JSON, calls the local HTTP mcpBridge!
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json, urllib.request
req = json.loads(sys.stdin.read())
bridge = req.get("mcpBridge")
task = req.get("prompt", "")
bot_id = req["bot"]["id"]

def call_tool(tool, args, req_id=None):
    payload = {"tool": tool, "arguments": args}
    if req_id:
        payload["requestId"] = req_id
    r = urllib.request.Request(
        bridge["url"],
        data=json.dumps(payload).encode("utf-8"),
        headers={"Content-Type": "application/json", "Authorization": "Bearer " + bridge["token"]},
    )
    with urllib.request.urlopen(r, timeout=5) as resp:
        return json.loads(resp.read().decode("utf-8"))

if "coordinator-flow" in task and bot_id == "coord":
    peers = call_tool("peer_list", {})
    assert any(p["id"] == "leaf-bot" for p in peers["data"]["peers"]), peers
    # Dispatch async child (sleep 0.35s so it stays in-flight while we test done gate)
    d = call_tool("peer_dispatch", {"botId": "leaf-bot", "task": "child-slow", "idempotencyKey": "k1"})
    assert d["ok"], d
    # submit_handoff("done") MUST be blocked while direct child is pending
    h_early = call_tool("submit_handoff", {"status": "done", "summary": "too early"})
    assert not h_early["ok"], h_early
    assert "active_children_pending" in (h_early.get("error", "") + h_early.get("code", "")), h_early
    # Calling peer_call with SAME idempotencyKey "k1" must NOT conflict because namespaces are separate!
    c = call_tool("peer_call", {"botId": "leaf-bot", "task": "child-fast", "idempotencyKey": "k1"})
    assert c["ok"], c
    # Test peer_batch concurrent calls
    b = call_tool("peer_batch", {"calls": [{"botId": "leaf-bot", "task": "child-fast"}, {"botId": "leaf-bot", "task": "child-fast"}], "concurrency": 2})
    assert b["ok"] and len(b["data"]["results"]) == 2, b
    # Wait for async child to finish
    w = call_tool("peer_wait", {"mode": "all"})
    assert w["ok"] and w["data"]["settled"], w
    # Test peer_read UTF-16 pagination
    rd = call_tool("peer_read", {"runId": c["data"]["runId"], "offset": 0, "limit": 10})
    assert rd["ok"] and len(rd["data"]["text"]) <= 10, rd
    # Submit done handoff now that all children settled
    h = call_tool("submit_handoff", {"status": "done", "summary": "all children done"})
    assert h["ok"], h
    print(json.dumps({"ok": True, "text": "coord finished"}))
elif "async-fire-and-forget" in task and bot_id == "coord":
    d = call_tool("peer_dispatch", {"botId": "leaf-bot", "task": "child-slow", "idempotencyKey": "ff1"})
    assert d["ok"], d
    print(json.dumps({"ok": True, "text": "parent returned while child runs"}))
elif "child-slow" in task:
    import time
    time.sleep(0.35)
    h = call_tool("submit_handoff", {"status": "done", "summary": "slow child done"})
    assert h["ok"], h
    print(json.dumps({"ok": True, "text": "slow child output"}))
elif "child-fast" in task:
    # Big handoff > 8192 bytes to test truncation in peer_call/peer_wait
    big = "A" * 5000
    h = call_tool("submit_handoff", {"status": "done", "summary": big})
    assert h["ok"], h
    print(json.dumps({"ok": True, "text": "ABCDEFGHIJKLMNOP"}))
else:
    print(json.dumps({"ok": True, "text": "plain ok"}))
'
"#;
    let f = Fixture::new(worker_script);
    f.ok(
        "WorkbenchCreateBot",
        json!({
            "bot": {
                "id": "leaf-bot",
                "name": "Leaf",
                "agent": "pi",
                "enabled": true,
                "routingPrompt": "Leaf",
                "permissionMode": "plan"
            }
        }),
    );
    f.ok(
        "WorkbenchCreateBot",
        json!({
            "bot": {
                "id": "coord",
                "name": "Coord",
                "agent": "pi",
                "enabled": true,
                "routingPrompt": "Coord",
                "permissionMode": "plan",
                "allowedPeerIds": ["leaf-bot"]
            }
        }),
    );

    let res = f.ok(
        "DirectSubmit",
        json!({ "botId": "coord", "task": "coordinator-flow", "waitMs": 10000 }),
    );
    assert_eq!(res["turn"]["status"], "completed", "{res}");

    let db = f.db();
    let read_edges: i64 = db
        .query_row("SELECT COUNT(*) FROM swarm_relations WHERE kind='read'", [], |r| r.get(0))
        .unwrap();
    assert!(read_edges >= 1);

    // Async peer_dispatch finishing AFTER parent exits must settle the direct turn & swarm_trees
    let ff = f.ok(
        "DirectSubmit",
        json!({ "botId": "coord", "task": "async-fire-and-forget" }),
    );
    let ff_turn = ff["directTurnId"].as_str().unwrap();
    os_proc::wait_until(
        || {
            f.ok("DirectSnapshot", json!({ "directTurnId": ff_turn }))["turn"]["status"]
                == "completed"
        },
        Duration::from_secs(7),
        "async peer_dispatch settled direct turn",
    )
    .unwrap();
    let tree_finished: Option<i64> = db
        .query_row(
            "SELECT finished_ms FROM swarm_trees WHERE turn_id=?1",
            [ff_turn],
            |r| r.get(0),
        )
        .unwrap();
    assert!(tree_finished.is_some());

    // The same async child must also hold a group turn open until it drains.
    f.ok(
        "WorkbenchUpdateSettings",
        json!({"dispatchV4":true,"contextV4":true}),
    );
    for (text, expected) in [
        ("@coord async-fire-and-forget", 2),
        ("@coord coordinator-flow", 3),
    ] {
        let group = f.ok(
            "WorkbenchCreateGroup",
            json!({"group":{"ownerId":"","memberIds":["coord","leaf-bot"],"name":"Peer group"}}),
        )["createdId"]
            .clone();
        let session = f.ok(
            "WorkbenchCreateSession",
            json!({"kind":"group","targetId":group}),
        )["createdId"]
            .clone();
        let intent = new_uuid();
        f.ok(
            "WorkbenchSend",
            json!({"id":session,"text":text,"intentId":intent}),
        );
        os_proc::wait_until(
            || {
                db.query_row(
            "SELECT finished_at_ms IS NOT NULL FROM swarm_group_turns WHERE client_message_id=?1",
            [&intent],|r|r.get::<_,bool>(0)).unwrap()
            },
            Duration::from_secs(10),
            "v4 async group child settled",
        )
        .unwrap();
        let (status,n,drained,keys):(String,i64,i64,i64)=db.query_row(
            "SELECT t.status,count(*),sum(json_extract(r.drain_receipt_json,'$.verdict')='tree_exited'
               AND r.last_activity_ms<=t.finished_at_ms),count(DISTINCT s.branch_key)
             FROM swarm_group_turns t JOIN swarm_turn_runs r ON r.turn_id=t.id
             JOIN swarm_slots s ON s.id=r.slot_id WHERE t.client_message_id=?1",
            [&intent],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
        assert_eq!(
            (status, n, drained, keys),
            ("completed".into(), expected, expected, expected)
        );
    }
}

#[test]
fn peer_mcp_bridge_streamable_http_jsonrpc_handshake_and_schemas() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json, urllib.request, urllib.error
req = json.loads(sys.stdin.read())
bridge = req.get("mcpBridge")
if not bridge:
    print(json.dumps({"ok": True, "text": "no bridge"}))
    sys.exit(0)

url = bridge["url"]
auth = {"Authorization": "Bearer " + bridge["token"]}

def http_req(method, body=None, headers=None):
    hdrs = dict(headers or {})
    data = None
    if body is not None:
        data = json.dumps(body).encode("utf-8")
        hdrs["Content-Type"] = "application/json"
    r = urllib.request.Request(url, data=data, headers=hdrs, method=method)
    try:
        with urllib.request.urlopen(r, timeout=5) as resp:
            return resp.status, dict(resp.headers.items()), resp.read().decode("utf-8")
    except urllib.error.HTTPError as e:
        return e.code, dict(e.headers.items()), e.read().decode("utf-8")

# 1. Missing/invalid token rejected with 401 before method/header checks
st_unauth_get, _, _ = http_req("GET")
assert st_unauth_get == 401, st_unauth_get
st_unauth_post, _, _ = http_req("POST", {"jsonrpc": "2.0", "id": 0, "method": "ping"}, {"Authorization": "Bearer wrong"})
assert st_unauth_post == 401, st_unauth_post
import socket, urllib.parse
parsed = urllib.parse.urlparse(url)
def raw_http(req_text):
    with socket.create_connection((parsed.hostname, parsed.port), timeout=5) as s:
        s.sendall(req_text.encode("utf-8"))
        s.shutdown(socket.SHUT_WR)
        out = b""
        while True:
            chunk = s.recv(4096)
            if not chunk:
                break
            out += chunk
    head, _, body = out.decode("utf-8", "replace").partition("\r\n\r\n")
    code = int(head.splitlines()[0].split()[1])
    return code, head, body

tok = bridge["token"]
st_unauth_te, _, _ = raw_http(f"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n")
assert st_unauth_te == 401, st_unauth_te
st_unauth_bare, _, _ = raw_http(f"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 18\r\n\r\n{{\"jsonrpc\":\"2.0\"}}")
assert st_unauth_bare == 401, st_unauth_bare
st_conflict_auth, _, _ = http_req("POST", {"jsonrpc": "2.0"}, {"Authorization": f"Bearer {tok}", "X-ZeroGrok-Token": "wrong"})
assert st_conflict_auth == 401, st_conflict_auth
st_x_auth, _, body_x_auth = http_req("POST", {"jsonrpc": "2.0", "id": 11, "method": "ping"}, {"X-ZeroGrok-Token": tok})
assert st_x_auth == 200 and json.loads(body_x_auth)["result"] == {}, body_x_auth
st_te, _, _ = raw_http(f"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {tok}\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n")
assert st_te == 501, st_te
st_bad_cl, _, _ = raw_http(f"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {tok}\r\nContent-Length: abc\r\n\r\n")
assert st_bad_cl == 400, st_bad_cl
st_plus_cl, _, _ = raw_http(f"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {tok}\r\nContent-Length: +5\r\n\r\n{{}}")
assert st_plus_cl == 400, st_plus_cl
st_dup_cl, _, _ = raw_http(f"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {tok}\r\nContent-Length: 2\r\nContent-Length: 4\r\n\r\n{{}}")
assert st_dup_cl == 400, st_dup_cl
st_same_cl, _, _ = raw_http(f"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {tok}\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{{}}")
assert st_same_cl == 200, st_same_cl
st_too_big, _, _ = raw_http(f"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {tok}\r\nContent-Length: 300000\r\n\r\n")
assert st_too_big == 413, st_too_big
st_short, _, _ = raw_http(f"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {tok}\r\nContent-Length: 50\r\n\r\n{{}}")
assert st_short == 400, st_short
st_bad_json, _, _ = raw_http(f"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {tok}\r\nContent-Length: 3\r\n\r\n{{x}}")
assert st_bad_json == 400, st_bad_json

# 2. initialize -> 200
st_init, _, body_init = http_req("POST", {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "pi", "version": "1.0"}}}, auth)
assert st_init == 200, (st_init, body_init)
init_json = json.loads(body_init)
assert init_json["result"]["serverInfo"]["name"] == "zerogrok", init_json

# 3. notifications/initialized (no id) -> 202 Accepted
st_notif, _, body_notif = http_req("POST", {"jsonrpc": "2.0", "method": "notifications/initialized"}, auth)
assert st_notif == 202 and body_notif == "", (st_notif, body_notif)

# 4. GET /mcp (SSE probe) -> 405 Method Not Allowed with Allow: POST
st_get, hdr_get, _ = http_req("GET", None, auth)
assert st_get == 405, (st_get, hdr_get)
allow_val = {k.lower(): v for k, v in hdr_get.items()}.get("allow", "")
assert "POST" in allow_val, hdr_get

# 5. ping -> 200 empty result
st_ping, _, body_ping = http_req("POST", {"jsonrpc": "2.0", "id": 2, "method": "ping"}, auth)
assert st_ping == 200 and json.loads(body_ping)["result"] == {}, (st_ping, body_ping)

# 6. tools/list -> ordered schemas with properties & required
st_list, _, body_list = http_req("POST", {"jsonrpc": "2.0", "id": 3, "method": "tools/list"}, auth)
assert st_list == 200, (st_list, body_list)
tools = json.loads(body_list)["result"]["tools"]
names = [t["name"] for t in tools]
assert names == ["submit_handoff", "peer_list", "peer_call", "peer_batch", "peer_dispatch", "peer_wait", "peer_read", "peer_hot_swap"], names
by_name = {t["name"]: t for t in tools}
assert set(by_name["peer_call"]["inputSchema"]["required"]) == {"botId", "task"}, by_name["peer_call"]
assert "botId" in by_name["peer_call"]["inputSchema"]["properties"], by_name["peer_call"]
assert set(by_name["submit_handoff"]["inputSchema"]["required"]) == {"status", "summary"}, by_name["submit_handoff"]
assert by_name["peer_call"]["annotations"]["readOnlyHint"] is True, by_name["peer_call"]
hs_props = by_name["peer_hot_swap"]["inputSchema"]["properties"]
assert "expectedEpoch" in hs_props and "expectedRunId" in hs_props, hs_props

# 6b. Invalid JSON-RPC id (null), missing/non-string method, bare jsonrpc -> -32600; unknown method -> -32601
st_null_id, _, body_null_id = http_req("POST", {"jsonrpc": "2.0", "id": None, "method": "ping"}, auth)
assert st_null_id == 200 and json.loads(body_null_id)["error"]["code"] == -32600, body_null_id
st_no_m, _, body_no_m = http_req("POST", {"jsonrpc": "2.0", "id": 7}, auth)
assert st_no_m == 200 and json.loads(body_no_m)["error"]["code"] == -32600, body_no_m
st_int_m, _, body_int_m = http_req("POST", {"jsonrpc": "2.0", "id": 8, "method": 123}, auth)
assert st_int_m == 200 and json.loads(body_int_m)["error"]["code"] == -32600, body_int_m
st_bare, _, body_bare = http_req("POST", {"jsonrpc": "2.0"}, auth)
assert st_bare == 200 and json.loads(body_bare)["error"]["code"] == -32600, body_bare
st_unk_m, _, body_unk_m = http_req("POST", {"jsonrpc": "2.0", "id": 6, "method": "unknown/method"}, auth)
assert st_unk_m == 200 and json.loads(body_unk_m)["error"]["code"] == -32601, body_unk_m

# 7. tools/call peer_list ok (incl. arguments: null) & /cli-tool arguments: null; unknown tool returns isError=True DENIED
st_call, _, body_call = http_req("POST", {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "peer_list", "arguments": {}}}, auth)
assert st_call == 200 and json.loads(body_call)["result"]["isError"] is False, body_call
st_call_null, _, body_call_null = http_req("POST", {"jsonrpc": "2.0", "id": 40, "method": "tools/call", "params": {"name": "peer_list", "arguments": None}}, auth)
assert st_call_null == 200 and json.loads(body_call_null)["result"]["isError"] is False, body_call_null
st_cli_null, _, body_cli_null = http_req("POST", {"tool": "peer_list", "arguments": None}, auth)
assert st_cli_null == 200 and json.loads(body_cli_null)["ok"] is True, body_cli_null
st_deny, _, body_deny = http_req("POST", {"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "forbidden_tool", "arguments": {}}}, auth)
deny_json = json.loads(body_deny)
assert st_deny == 200 and deny_json["result"]["isError"] is True and deny_json["result"]["structuredContent"]["code"] == "DENIED", deny_json

# 8. Repeated JSON-RPC id=99 without arguments.idempotencyKey must NOT collide across calls; explicit key MUST conflict
st_h1, _, body_h1 = http_req("POST", {"jsonrpc": "2.0", "id": 99, "method": "tools/call", "params": {"name": "submit_handoff", "arguments": {"status": "partial", "summary": "step 1"}}}, auth)
h1 = json.loads(body_h1)["result"]
st_h2, _, body_h2 = http_req("POST", {"jsonrpc": "2.0", "id": 99, "method": "tools/call", "params": {"name": "submit_handoff", "arguments": {"status": "partial", "summary": "step 2"}}}, auth)
h2 = json.loads(body_h2)["result"]
assert st_h1 == 200 and st_h2 == 200 and not h1["isError"] and not h2["isError"], (body_h1, body_h2)
assert h1["structuredContent"]["handoffRevision"] == 1 and h2["structuredContent"]["handoffRevision"] == 2, (h1, h2)
st_hk1, _, body_hk1 = http_req("POST", {"jsonrpc": "2.0", "id": 100, "method": "tools/call", "params": {"name": "submit_handoff", "arguments": {"status": "partial", "summary": "k-a", "idempotencyKey": "dup-k"}}}, auth)
st_hk2, _, body_hk2 = http_req("POST", {"jsonrpc": "2.0", "id": 101, "method": "tools/call", "params": {"name": "submit_handoff", "arguments": {"status": "partial", "summary": "k-b", "idempotencyKey": "dup-k"}}}, auth)
assert st_hk1 == 200 and not json.loads(body_hk1)["result"]["isError"], body_hk1
hk2 = json.loads(body_hk2)["result"]
assert st_hk2 == 200 and hk2["isError"] is True and hk2["structuredContent"]["code"] == "IDEMPOTENCY_CONFLICT", body_hk2

print(json.dumps({"ok": True, "text": "streamable-http-ok"}))
'
"#;
    let f = Fixture::new(worker_script);
    f.ok(
        "WorkbenchCreateBot",
        json!({
            "bot": {
                "id": "leaf-http",
                "name": "LeafHTTP",
                "agent": "pi",
                "enabled": true,
                "routingPrompt": "Leaf",
                "permissionMode": "chat"
            }
        }),
    );
    f.ok(
        "WorkbenchCreateBot",
        json!({
            "bot": {
                "id": "lead-http",
                "name": "LeadHTTP",
                "agent": "pi",
                "enabled": true,
                "routingPrompt": "Lead",
                "permissionMode": "plan",
                "allowedPeerIds": ["leaf-http"]
            }
        }),
    );
    let res = f.ok(
        "DirectSubmit",
        json!({ "botId": "lead-http", "task": "check streamable http", "waitMs": 10000 }),
    );
    assert_eq!(res["turn"]["status"], "completed", "{res}");
}

#[test]
fn ops_v2_settings_gc_import_access_web_and_update() {
    let f = Fixture::new("#!/bin/sh\ncat >/dev/null\necho '{\"ok\":true,\"text\":\"web ok\"}'\n");
    f.ok(
        "WorkbenchCreateBot",
        json!({
            "bot": {
                "id": "web-bot",
                "name": "WebBot",
                "agent": "pi",
                "enabled": true,
                "routingPrompt": "Reply",
                "permissionMode": "chat"
            }
        }),
    );
    let gid = f.ok(
        "WorkbenchCreateGroup",
        json!({ "group": { "name": "WebGroup", "ownerId": "web-bot", "memberIds": [] } }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. Settings update & limits
    f.code(
        "WorkbenchUpdateSettings",
        json!({ "maxConcurrentGlobal": 51 }),
        "INVALID_SETTINGS",
    );
    let set_res = f.ok(
        "WorkbenchUpdateSettings",
        json!({ "maxConcurrentGlobal": 25, "maxRunsRetained": 20, "locale": "zh" }),
    );
    assert_eq!(set_res["settings"]["maxConcurrentGlobal"], 25);

    // 2. Health, Options, Onboarding, OpenBotManager, ListBots
    // Fresh daemon automatically seeds the 12 built-in ZeroGrok default bots (+ 1 test bot "web-bot" = 13).
    let health = f.ok("WorkbenchHealth", json!({}));
    assert_eq!(health["health"].as_array().unwrap().len(), 13);
    let opts = f.ok("WorkbenchAgentOptions", json!({}));
    assert_eq!(opts["agents"].as_array().unwrap().len(), 8);
    let ob = f.ok("WorkbenchOnboarding", json!({ "action": "status" }));
    assert_eq!(ob["onboarding"]["firstRunPending"], true);
    let ob_no_probes = f.ok("WorkbenchOnboarding", json!({ "action": "detect", "autoWire": true }));
    let no_probe_tools = ob_no_probes["onboarding"]["tools"].as_array().unwrap();
    assert_eq!(no_probe_tools.len(), 7);
    assert!(no_probe_tools.iter().any(|t| t["tool"] == "dsh" && !t["authenticated"].as_bool().unwrap()));
    assert!(no_probe_tools.iter().all(|t| t["botCreated"] == false));
    // Live probes link existing built-in/user bots by agent, and NEVER auto-create legacy auto-<tool> bots.
    let ob_detect = f.ok(
        "WorkbenchOnboarding",
        json!({
            "action": "detect",
            "autoWire": true,
            "probes": [
                { "agent": "pi", "installed": true, "authenticated": true, "version": "1.11.0", "authDetail": "2 models" },
                { "agent": "claude", "installed": true, "authenticated": true, "authDetail": "signed in" },
                { "agent": "codex", "installed": true, "authenticated": true, "authDetail": "ChatGPT" },
                { "agent": "cursor", "installed": true, "authenticated": true },
                { "agent": "opencode", "installed": true, "authenticated": true },
                { "agent": "antigravity", "installed": true, "authenticated": true, "version": "1.5.0" }
            ]
        }),
    );
    let tools = ob_detect["onboarding"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 7);
    assert!(tools.iter().any(|t| t["tool"] == "dsh" && t["botId"].is_null()));
    assert!(tools.iter().all(|t| t["botCreated"] == false));
    assert!(tools.iter().any(|t| t["tool"] == "antigravity" && t["botId"] == "web"));
    assert!(tools.iter().any(|t| t["tool"] == "pi" && t["botId"] == "bot-680f2e1e" && t["version"] == "1.11.0"));
    assert!(tools.iter().any(|t| t["tool"] == "codex" && t["botId"] == "bot-357868ec"));
    assert!(tools.iter().any(|t| t["tool"] == "claude" && t["botId"].is_null()));
    assert!(tools.iter().any(|t| t["tool"] == "cursor" && t["botId"].is_null()));
    let auto_count: i64 = f
        .db()
        .query_row("SELECT COUNT(*) FROM swarm_bots WHERE id LIKE 'auto-%'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(auto_count, 0, "onboarding detect must never create legacy auto-* bots");
    let mgr = f.ok("OpenBotManager", json!({ "view": "bots" }));
    assert_eq!(mgr["botsCount"], 13);
    let lb = f.ok("ListBots", json!({}));
    assert_eq!(lb["bots"].as_array().unwrap().len(), 13);

    // 2.5 Cross-agent copySession (targetAgent) & mid-session solo switch + resume invalidation (REQ-H1/H2)
    let agy_sess = f.ok(
        "WorkbenchCreateSession",
        json!({ "kind": "solo", "targetId": "antigravity" }),
    );
    let agy_sid = agy_sess["createdId"].as_str().unwrap().to_owned();
    // Copy Antigravity solo session targeting Pi -> targetId becomes "pi", soloProfile cleared, invalid targetAgent rejected.
    let pi_handoff = f.ok(
        "WorkbenchCopySession",
        json!({ "id": agy_sid, "targetAgent": "pi" }),
    );
    let pi_handoff_id = pi_handoff["createdId"].as_str().unwrap().to_owned();
    let pi_handoff_row = pi_handoff["data"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == pi_handoff_id)
        .unwrap();
    assert_eq!(pi_handoff_row["targetId"], "pi");
    assert!(pi_handoff_row["soloProfile"].is_null());
    assert!(pi_handoff_row["native"].is_null());
    let bad_copy = f.call(
        "WorkbenchCopySession",
        json!({ "id": agy_sid, "targetAgent": "acp" }),
    );
    assert_eq!(bad_copy["ok"], false);
    assert!(bad_copy["error"].as_str().unwrap_or("").contains("不支持的目标 Agent"));
    // Insert a simulated prior native resume handle for pi_handoff_id and verify switching to codex invalidates it (A->B->A guard).
    f.db()
        .execute(
            "INSERT INTO swarm_host_sessions(id,owner,host_ref,title,project_id,seq,roster_sha,context_epoch)
             VALUES('resume:old-pi','resume','fp-old-pi',?1,NULL,1,'pi-sid-1',0)",
            [&pi_handoff_id],
        )
        .unwrap();
    // Escalating solo permission to full or invalid agent must still be rejected.
    let bad_perm = f.call(
        "WorkbenchSend",
        json!({ "id": pi_handoff_id, "text": "hi", "intentId": new_uuid(), "profile": { "agent": "codex", "permissionMode": "full" } }),
    );
    assert_eq!(bad_perm["ok"], false);
    assert!(bad_perm["error"].as_str().unwrap_or("").contains("只读、规划和询问"));
    let bad_agent = f.call(
        "WorkbenchSend",
        json!({ "id": pi_handoff_id, "text": "hi", "intentId": new_uuid(), "profile": { "agent": "acp", "permissionMode": "chat" } }),
    );
    assert_eq!(bad_agent["ok"], false);
    assert!(bad_agent["error"].as_str().unwrap_or("").contains("不支持"));
    let switched_send = f.ok(
        "WorkbenchSend",
        json!({ "id": pi_handoff_id, "text": "continue with codex", "intentId": new_uuid(), "profile": { "agent": "codex", "permissionMode": "chat" } }),
    );
    let switched_row = switched_send["data"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == pi_handoff_id)
        .unwrap();
    assert_eq!(switched_row["targetId"], "codex");
    let remaining_resume: i64 = f
        .db()
        .query_row(
            "SELECT COUNT(*) FROM swarm_host_sessions WHERE owner='resume' AND title=?1",
            [&pi_handoff_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(remaining_resume, 0, "stale native resume handles must be invalidated on cross-agent switch");

    // 3. Import preview & apply (read-only on source, zero source writes)
    let src_dir = f.base.join("antigravity-src");
    fs::create_dir(&src_dir).unwrap();
    let src_file = src_dir.join("bots.json");
    let src_content = json!({
        "version": 1,
        "bots": [
            { "id": "web-bot", "name": "Conflict", "agent": "pi", "enabled": true, "routingPrompt": "X", "permissionMode": "chat" },
            { "id": "imported-1", "name": "Imported", "agent": "acp", "enabled": true, "routingPrompt": "Y", "permissionMode": "plan" }
        ]
    });
    fs::write(&src_file, src_content.to_string()).unwrap();
    let mtime_before = fs::metadata(&src_file).unwrap().modified().unwrap();

    // Earlier sends settle asynchronously and bump the settings revision; let them land first.
    os_proc::wait_until(
        || {
            f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["status"] != "running")
        },
        Duration::from_secs(10),
        "prior sends settled before import",
    )
    .unwrap();
    let prev = f.ok("WorkbenchImportPreview", json!({ "sourceRef": src_file }));
    assert_eq!(prev["found"], true);
    assert_eq!(prev["rows"][0]["status"], "skipped_existing");
    assert_eq!(prev["rows"][1]["status"], "ready");

    let app = f.ok(
        "WorkbenchImportApply",
        json!({
            "batchId": prev["batchId"],
            "sourceSha": prev["sourceSha"],
            "localRev": prev["localRev"],
            "confirm": true
        }),
    );
    assert_eq!(app["importedCount"], 1);
    assert_eq!(
        fs::metadata(&src_file).unwrap().modified().unwrap(),
        mtime_before,
        "source file must not be modified"
    );

    // 4. Diagnose + safe GC protecting applicable assets & user files
    let user_file = f.project.join("user-keep.txt");
    fs::write(&user_file, "important user work").unwrap();
    let db = f.db();
    // Insert 21 finished trees + 1 protected tree with a sealed direct_patch asset
    for i in 0..22 {
        let tid = format!("d:gc-{i}");
        let rid = new_uuid();
        let state = if i == 21 { "sealed" } else { "removed" };
        db.execute(
            "INSERT INTO swarm_trees(root_run_id,turn_id,project_id,started_ms,finished_ms,run_count,gc_state) VALUES(?1,?2,'p',?3,?3,1,'live')",
            rusqlite::params![rid, tid, 1000 + i],
        )
        .unwrap();
        if i == 21 {
            db.execute(
                "INSERT INTO swarm_assets(id,run_id,turn_id,kind,relative_key,seal_sha,state,proof_json,updated_ms) VALUES(?1,?1,?2,'direct_patch',?3,'a','sealed','{}',100)",
                rusqlite::params![rid, tid, format!(".swarmbot-workspaces/{rid}")],
            )
            .unwrap();
        }
        let _ = state;
    }
    drop(db);

    let diag = f.ok("WorkbenchDiagnose", json!({ "runGc": false }));
    let token = diag["gcPreview"]["token"].as_str().unwrap();
    assert_eq!(diag["gcPreview"]["protectedTrees"], 1);
    assert!(diag["gcPreview"]["eligibleTrees"].as_i64().unwrap() >= 1);
    let gc_done = f.ok("WorkbenchDiagnose", json!({ "runGc": true, "previewToken": token }));
    assert!(gc_done["gcResult"]["collectedTrees"].as_i64().unwrap() >= 1);
    assert_eq!(fs::read_to_string(&user_file).unwrap(), "important user work");

    // 5. WorkbenchUpdate: UNAVAILABLE when no remote configured; swarm-view-v1 validation & reload
    f.code("WorkbenchUpdate", json!({ "action": "checkUpdate" }), "UNAVAILABLE");
    let invalid_reload = f.ok(
        "WorkbenchUpdate",
        json!({
            "action": "reload",
            "bundle": {
                "format": "swarm-view-v1",
                "uiBuildId": "b2",
                "uiAbi": "v1",
                "totalChunks": 1,
                "utf8Bytes": 10,
                "sha256": "0".repeat(64),
                "signature": "sig",
                "chunks": ["<script>bad</script>"]
            }
        }),
    );
    assert_eq!(invalid_reload["reloaded"], false);
    let empty_chunks = f.ok(
        "WorkbenchUpdate",
        json!({
            "action": "reload",
            "bundle": {
                "format": "swarm-view-v1", "uiBuildId": "b3", "uiAbi": "v1", "totalChunks": 1,
                "utf8Bytes": 0, "sha256": "0".repeat(64), "signature": "sig", "chunks": []
            }
        }),
    );
    assert_eq!(empty_chunks["reloaded"], false);

    let valid_chunk = r#"{"type":"panel","id":"main"}"#;
    let valid_bundle = json!({
        "format": "swarm-view-v1",
        "uiBuildId": "v5.0.1",
        "uiAbi": "v1",
        "totalChunks": 1,
        "utf8Bytes": valid_chunk.len(),
        "sha256": sha256_hex(valid_chunk.as_bytes()),
        "signature": "sig-valid",
        "chunks": [valid_chunk]
    });
    let chunk_res = f.ok(
        "WorkbenchUpdate",
        json!({ "action": "readUiChunk", "chunkIndex": 0, "bundle": valid_bundle }),
    );
    assert_eq!(chunk_res["chunk"], valid_chunk);
    let reload_ok = f.ok(
        "WorkbenchUpdate",
        json!({ "action": "reload", "bundle": valid_bundle }),
    );
    assert_eq!(reload_ok["reloaded"], true);
    assert_eq!(reload_ok["uiBuildId"], "v5.0.1");

    // 6. WorkbenchAccess + WebSubmitTurn routing to workbench-managed group
    let proxy_key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let proxy_path = f.data.join("webui-proxy.json");
    fs::write(
        &proxy_path,
        json!({ "origin": "https://swarm.example.com", "proxyKey": proxy_key }).to_string(),
    )
    .unwrap();
    fs::set_permissions(&proxy_path, fs::Permissions::from_mode(0o600)).unwrap();

    let access_open = f.ok("WorkbenchAccess", json!({ "action": "open" }));
    let login_code = access_open["loginCode"].as_str().unwrap();

    let webui_post = |target: &str, cookie: Option<&str>, body: &str| -> (u16, String, Option<String>) {
        let mut stream = std::os::unix::net::UnixStream::connect(f.data.join("webui.sock")).unwrap();
        let mut req = format!(
            "POST {target} HTTP/1.1\r\nHost: swarm.example.com\r\nOrigin: https://swarm.example.com\r\nX-Swarm-Proxy-Proto: https\r\nX-Swarm-Proxy-Key: {proxy_key}\r\nX-Swarm-UI: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        );
        if let Some(c) = cookie {
            req.push_str(&format!("Cookie: {c}\r\n"));
        }
        req.push_str(&format!("\r\n{body}"));
        stream.write_all(req.as_bytes()).unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).unwrap();
        let (head, resp_body) = resp.split_once("\r\n\r\n").unwrap();
        let status: u16 = head.lines().next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
        let set_cookie = head
            .lines()
            .find_map(|l| l.strip_prefix("Set-Cookie: "))
            .and_then(|v| v.split(';').next())
            .map(str::to_owned);
        (status, resp_body.to_owned(), set_cookie)
    };

    let (st, _, cookie) = webui_post("/api/swarm/login", None, &json!({ "code": login_code }).to_string());
    assert_eq!(st, 200);
    let cookie = cookie.unwrap();

    let msg_id = new_uuid();
    for field in ["attachments", "comparison"] {
        let mut request = json!({"clientMessageId":msg_id,"text":"hello from webui"});
        request[field] = if field == "attachments" { json!([]) } else { json!({}) };
        let (status, _, _) = webui_post(&format!("/api/swarm/groups/{gid}/turns"), Some(&cookie), &request.to_string());
        assert_eq!(status, 400);
        assert_eq!(f.db().query_row(
            "SELECT COUNT(*) FROM swarm_group_turns WHERE group_id=?1 AND client_message_id=?2",
            rusqlite::params![gid, msg_id], |r| r.get::<_,i64>(0),
        ).unwrap(), 0);
    }
    let (turn_st, turn_body, _) = webui_post(
        &format!("/api/swarm/groups/{gid}/turns"),
        Some(&cookie),
        &json!({ "clientMessageId": msg_id, "text": "hello from webui" }).to_string(),
    );
    assert_eq!(turn_st, 202, "WebSubmitTurn on workbench group failed: {turn_body}");
    let parsed_turn: Value = serde_json::from_str(&turn_body).unwrap();
    assert_eq!(parsed_turn["ok"], true);
    let web_turn_id = parsed_turn["turnId"].as_str().unwrap();

    os_proc::wait_until(
        || {
            f.db()
                .query_row(
                    "SELECT status FROM swarm_group_turns WHERE id=?1",
                    [web_turn_id],
                    |r| r.get::<_, String>(0),
                )
                .ok()
                .is_some_and(|s| s == "completed")
        },
        Duration::from_secs(7),
        "webui workbench turn completed",
    )
    .unwrap();

    let _ = f.ok("WorkbenchAccess", json!({ "action": "close" }));
    let _ = Storage::open;
}

#[test]
fn gate2_scope_group_stop_hotswap_delivery_breaker_concurrency_and_recovery() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json, time
req = json.loads(sys.stdin.read())
prompt = req.get("prompt", "")
bot_id = req["bot"]["id"]
resume_sid = req.get("resumeSessionId")

if "slow-group" in prompt or "slow-hotswap" in prompt or "slow-concurrency" in prompt:
    time.sleep(12)
    print(json.dumps({"ok": True, "text": "slow finished"}))
elif "hotswap-write" in prompt:
    with open("hotswap.txt", "w") as f:
        f.write("swapped-ok\n")
    print(json.dumps({"ok": True, "text": "hotswap done"}))
elif "default-scope-write" in prompt:
    with open("default.txt", "w") as f:
        f.write("default-scope-ok\n")
    print(json.dumps({"ok": True, "text": "default scope done"}))
elif "superset-write" in prompt:
    with open("sub_a.txt", "w") as f:
        f.write("subset-a-ok\n")
    print(json.dumps({"ok": True, "text": "superset done"}))
elif "breaker-fail" in prompt:
    print(json.dumps({"ok": False, "error": "identical-fatal-defect"}))
elif "persist-check" in prompt:
    print(json.dumps({
        "ok": True,
        "text": "seen_resume=" + str(resume_sid),
        "resumeSessionId": "persist-abc"
    }))
else:
    print(json.dumps({"ok": True, "text": "ok"}))
'
"#;
    let mut f = Fixture::new(worker_script);
    fs::write(f.project.join("default.txt"), "base\n").unwrap();
    fs::write(f.project.join("sub_a.txt"), "a0\n").unwrap();
    fs::write(f.project.join("sub_b.txt"), "b0\n").unwrap();
    fs::write(f.project.join("hotswap.txt"), "h0\n").unwrap();

    for bot in [
        json!({
            "id": "writer-full",
            "name": "WriterFull",
            "agent": "codex",
            "enabled": true,
            "routingPrompt": "Write",
            "permissionMode": "full",
            "seatbeltProfile": "workspace_write"
        }),
        json!({
            "id": "writer-agent",
            "name": "WriterAgent",
            "agent": "codex",
            "enabled": true,
            "routingPrompt": "Write",
            "permissionMode": "agent",
            "seatbeltProfile": "workspace_write"
        }),
        json!({
            "id": "slow-bot",
            "name": "SlowBot",
            "agent": "pi",
            "enabled": true,
            "routingPrompt": "Wait",
            "permissionMode": "chat"
        }),
        json!({
            "id": "breaker-bot",
            "name": "BreakerBot",
            "agent": "pi",
            "enabled": true,
            "routingPrompt": "Break",
            "permissionMode": "chat"
        }),
        json!({
            "id": "persist-bot",
            "name": "PersistBot",
            "agent": "codex",
            "enabled": true,
            "routingPrompt": "Persist",
            "permissionMode": "agent",
            "seatbeltProfile": "workspace_write",
            "sessionPersistence": true
        }),
    ] {
        f.ok("WorkbenchCreateBot", json!({ "bot": bot }));
    }

    // 1a. Default workspaceScope (empty paths + ["**"] policy) allows write + WorkspacePatch confirm
    let def_collab = f.ok(
        "EnterCollaboration",
        json!({
            "mode": "direct",
            "workspace": f.project,
            "workspaceIdentity": f.project_identity()
        }),
    );
    let def_turn = f.ok(
        "DirectSubmit",
        json!({
            "botId": "writer-full",
            "task": "default-scope-write",
            "rootGrantRef": def_collab["rootGrantRef"],
            "grantEpoch": def_collab["grantEpoch"],
            "waitMs": 5000
        }),
    );
    assert_eq!(def_turn["turn"]["status"], "completed", "{def_turn}");
    let def_tid = def_turn["turn"]["directTurnId"].as_str().unwrap();
    let def_rid = def_turn["runs"][0]["runId"].as_str().unwrap();
    let def_ch = f.ok("Changes", json!({ "directTurnId": def_tid, "runIds": [def_rid] }));
    assert_eq!(def_ch["items"][0]["availability"], "available", "{def_ch}");
    let def_prep = f.ok(
        "WorkspacePatch",
        json!({
            "action": "prepare",
            "directTurnId": def_tid,
            "runId": def_rid,
            "revision": def_ch["items"][0]["revision"]
        }),
    );
    let def_conf = f.ok(
        "WorkspacePatch",
        json!({
            "action": "confirm",
            "directTurnId": def_tid,
            "runId": def_rid,
            "patchId": def_prep["patchId"],
            "sha256": def_prep["sha256"],
            "reviewId": def_prep["reviewId"],
            "applySeq": def_prep["applySeq"],
            "confirm": true
        }),
    );
    assert_eq!(def_conf["publication"], "applied");
    assert_eq!(fs::read_to_string(f.project.join("default.txt")).unwrap(), "default-scope-ok\n");

    // 1b. Non-empty superset workspaceScope.paths allows modifying subset ["sub_a.txt"] without STALE
    let sup_collab = f.ok(
        "EnterCollaboration",
        json!({
            "mode": "direct",
            "workspace": f.project,
            "workspaceIdentity": f.project_identity(),
            "workspaceScope": {
                "paths": ["sub_a.txt", "sub_b.txt"],
                "policy": {
                    "write_scope_globs": ["*.txt"],
                    "forbidden_patterns": [],
                    "objective_gates": [],
                    "max_total_tokens": null
                }
            }
        }),
    );
    let sup_turn = f.ok(
        "DirectSubmit",
        json!({
            "botId": "writer-full",
            "task": "superset-write",
            "rootGrantRef": sup_collab["rootGrantRef"],
            "grantEpoch": sup_collab["grantEpoch"],
            "waitMs": 5000
        }),
    );
    assert_eq!(sup_turn["turn"]["status"], "completed", "{sup_turn}");
    let sup_tid = sup_turn["turn"]["directTurnId"].as_str().unwrap();
    let sup_rid = sup_turn["runs"][0]["runId"].as_str().unwrap();
    let sup_ch = f.ok("Changes", json!({ "directTurnId": sup_tid, "runIds": [sup_rid] }));
    assert_eq!(sup_ch["items"][0]["availability"], "available", "{sup_ch}");
    let sup_prep = f.ok(
        "WorkspacePatch",
        json!({
            "action": "prepare",
            "directTurnId": sup_tid,
            "runId": sup_rid,
            "revision": sup_ch["items"][0]["revision"]
        }),
    );
    let sup_conf = f.ok(
        "WorkspacePatch",
        json!({
            "action": "confirm",
            "directTurnId": sup_tid,
            "runId": sup_rid,
            "patchId": sup_prep["patchId"],
            "sha256": sup_prep["sha256"],
            "reviewId": sup_prep["reviewId"],
            "applySeq": sup_prep["applySeq"],
            "confirm": true
        }),
    );
    assert_eq!(sup_conf["publication"], "applied");
    assert_eq!(fs::read_to_string(f.project.join("sub_a.txt")).unwrap(), "subset-a-ok\n");

    // 4. Direct Markdown delivery failure updates swarm_patch_applies from 'starting' -> 'rejected'
    //    (does not wedge check_root / WORKSPACE_UNKNOWN)
    let md_prev = f.ok(
        "WorkbenchDelivery",
        json!({ "action": "preview", "directTurnId": sup_tid }),
    );
    fs::set_permissions(&f.project, fs::Permissions::from_mode(0o555)).unwrap();
    let md_fail = f.call(
        "WorkbenchDelivery",
        json!({
            "action": "confirm",
            "directTurnId": sup_tid,
            "patchId": md_prev["patchId"],
            "sha256": md_prev["sha256"],
            "confirm": true
        }),
    );
    fs::set_permissions(&f.project, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(md_fail["ok"], false, "{md_fail}");
    let apply_status: String = f
        .db()
        .query_row(
            "SELECT status FROM swarm_patch_applies WHERE turn_id=?1 AND patch_ref=?2 ORDER BY updated_at_ms DESC LIMIT 1",
            rusqlite::params![sup_tid, md_prev["patchId"].as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(apply_status, "rejected");

    // 3. HotSwapSlot on direct turn resolves turn's authorized workspace root (not data_dir),
    //    stops old run, records supersedes relation, and settles direct turn
    let hs_collab = f.ok(
        "EnterCollaboration",
        json!({
            "mode": "direct",
            "workspace": f.project,
            "workspaceIdentity": f.project_identity()
        }),
    );
    let hs_start = f.ok(
        "DirectSubmit",
        json!({
            "botId": "writer-full",
            "task": "slow-hotswap",
            "rootGrantRef": hs_collab["rootGrantRef"],
            "grantEpoch": hs_collab["grantEpoch"]
        }),
    );
    let hs_tid = hs_start["directTurnId"].as_str().unwrap();
    let hs_slot = hs_start["slotId"].as_str().unwrap();
    let hs_old_run = hs_start["runId"].as_str().unwrap();
    let swapped = f.ok(
        "HotSwapSlot",
        json!({
            "slotId": hs_slot,
            "newBotId": "writer-agent",
            "revisedTask": "hotswap-write"
        }),
    );
    let hs_new_run = swapped["newRunId"].as_str().unwrap();
    assert_ne!(hs_new_run, hs_old_run);
    os_proc::wait_until(
        || {
            f.ok("DirectSnapshot", json!({ "directTurnId": hs_tid }))["turn"]["status"]
                == "completed"
        },
        Duration::from_secs(7),
        "hotswapped direct turn settled",
    )
    .unwrap();
    let hs_ch = f.ok("Changes", json!({ "directTurnId": hs_tid, "runIds": [hs_new_run] }));
    assert_eq!(hs_ch["items"][0]["availability"], "available", "{hs_ch}");
    let sup_rel: i64 = f
        .db()
        .query_row(
            "SELECT COUNT(*) FROM swarm_relations WHERE src=?1 AND dst=?2 AND kind='supersedes'",
            [hs_new_run, hs_old_run],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(sup_rel, 1);

    // 2. StopSelection & CancelBotRun(cascade=true) cancel in-flight Workbench Group turns
    let proj_id = f.ok(
        "WorkbenchAddProject",
        json!({ "workspace": f.project, "workspaceIdentity": f.project_identity() }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let grp_id = f.ok(
        "WorkbenchCreateGroup",
        json!({ "group": { "name": "SlowGroup", "ownerId": "slow-bot", "memberIds": [], "projectId": proj_id } }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let sess_id = f.ok(
        "WorkbenchCreateSession",
        json!({ "kind": "group", "targetId": grp_id }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();

    f.ok(
        "WorkbenchSend",
        json!({ "id": sess_id, "text": "slow-group 1", "intentId": new_uuid() }),
    );
    os_proc::wait_until(
        || {
            f.db()
                .query_row(
                    "SELECT COUNT(*) FROM swarm_group_turns WHERE group_id=?1 AND status='running'",
                    [&grp_id],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0)
                == 1
        },
        Duration::from_secs(3),
        "group turn 1 running",
    )
    .unwrap();
    let p_stop = f.call_on(true, "StopSelection", json!({ "kind": "project", "ref": proj_id }));
    assert_eq!(p_stop["ok"], true, "{p_stop}");
    let c_stop = f.call_on(
        true,
        "StopSelection",
        json!({
            "kind": "project",
            "ref": proj_id,
            "selectionDigest": p_stop["selectionDigest"],
            "confirm": true
        }),
    );
    assert_eq!(c_stop["ok"], true, "{c_stop}");
    if let Err(e) = os_proc::wait_until(
        || {
            f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == sess_id)
                .is_some_and(|s| s["status"] == "stopped")
        },
        Duration::from_secs(7),
        "group turn 1 stopped by StopSelection",
    ) {
        let snap = f.ok("WorkbenchSnapshot", json!({}));
        panic!("{e}: c_stop={c_stop} p_stop={p_stop} snap={snap}");
    }

    // CancelBotRun(cascade=true) on a second slow Workbench Group turn
    f.ok(
        "WorkbenchSend",
        json!({ "id": sess_id, "text": "slow-group 2", "intentId": new_uuid() }),
    );
    let mut g2_run_id = String::new();
    os_proc::wait_until(
        || {
            if let Ok(rid) = f.db().query_row(
                "SELECT r.run_id FROM swarm_turn_runs r
                 JOIN swarm_group_turns t ON t.id=r.turn_id
                 WHERE t.group_id=?1 AND t.status='running' ORDER BY r.created_at_ms DESC LIMIT 1",
                [&grp_id],
                |r| r.get::<_, String>(0),
            ) {
                g2_run_id = rid;
                true
            } else {
                false
            }
        },
        Duration::from_secs(3),
        "group turn 2 run created",
    )
    .unwrap();
    let cancel_g2 = f.call_on(
        true,
        "CancelBotRun",
        json!({ "runId": g2_run_id, "cascade": true }),
    );
    assert_eq!(cancel_g2["ok"], true, "{cancel_g2}");
    os_proc::wait_until(
        || {
            f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == sess_id)
                .is_some_and(|s| s["status"] == "stopped")
        },
        Duration::from_secs(7),
        "group turn 2 stopped by CancelBotRun",
    )
    .unwrap();

    // 6a. swarm_settings concurrency limits enforced in Attempt::begin
    f.ok("WorkbenchUpdateSettings", json!({ "maxConcurrentPerBot": 1 }));
    let c1 = f.ok(
        "DirectSubmit",
        json!({ "botId": "slow-bot", "task": "slow-concurrency", "projectId": "p-conc" }),
    );
    let c1_turn = c1["directTurnId"].as_str().unwrap();
    f.code(
        "DirectSubmit",
        json!({ "botId": "slow-bot", "task": "second-blocked", "projectId": "p-conc" }),
        "BUSY",
    );
    f.call_on(true, "StopDirect", json!({ "directTurnId": c1_turn }));
    os_proc::wait_until(
        || {
            f.ok("DirectSnapshot", json!({ "directTurnId": c1_turn }))["turn"]["status"]
                == "stopped"
        },
        Duration::from_secs(7),
        "concurrency slow run stopped",
    )
    .unwrap();
    f.ok("WorkbenchUpdateSettings", json!({ "maxConcurrentPerBot": 5 }));

    // 6b. sessionPersistence delivers resumeSessionId on 2nd turn and invalidates on permission change
    let p_grp = f.ok(
        "WorkbenchCreateGroup",
        json!({ "group": { "name": "PersistGrp", "ownerId": "persist-bot", "memberIds": [], "projectId": proj_id } }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let p_sess = f.ok(
        "WorkbenchCreateSession",
        json!({ "kind": "group", "targetId": p_grp }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    for step in 1..=2 {
        f.ok(
            "WorkbenchSend",
            json!({ "id": p_sess, "text": format!("persist-check-{step}"), "intentId": new_uuid() }),
        );
        os_proc::wait_until(
            || {
                f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|s| s["id"] == p_sess)
                    .is_some_and(|s| s["status"] == "done")
            },
            Duration::from_secs(5),
            "persist step settled",
        )
        .unwrap();
    }
    let msg2: String = f
        .db()
        .query_row(
            "SELECT content_md FROM swarm_group_messages WHERE group_id=?1 AND sender_type='member' ORDER BY seq DESC LIMIT 1",
            [&p_grp],
            |r| r.get(0),
        )
        .unwrap();
    assert!(msg2.contains("seen_resume=persist-abc"), "expected resumeSessionId on turn 2: {msg2}");
    // Change permissionMode -> grant_epoch bumps -> resumeSessionId invalidated on turn 3
    f.ok(
        "WorkbenchUpdateBot",
        json!({
            "bot": {
                "id": "persist-bot",
                "name": "PersistBot",
                "agent": "codex",
                "enabled": true,
                "routingPrompt": "Persist",
                "permissionMode": "plan",
                "sessionPersistence": true
            }
        }),
    );
    f.ok(
        "WorkbenchSend",
        json!({ "id": p_sess, "text": "persist-check-3", "intentId": new_uuid() }),
    );
    os_proc::wait_until(
        || {
            f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == p_sess)
                .is_some_and(|s| s["status"] == "done")
        },
        Duration::from_secs(5),
        "persist step 3 settled",
    )
    .unwrap();
    let msg3: String = f
        .db()
        .query_row(
            "SELECT content_md FROM swarm_group_messages WHERE group_id=?1 AND sender_type='member' ORDER BY seq DESC LIMIT 1",
            [&p_grp],
            |r| r.get(0),
        )
        .unwrap();
    assert!(msg3.contains("seen_resume=None"), "expected invalidated resumeSessionId after permission change: {msg3}");

    // 6c. 3-in-8 blake3 circuit breaker trips & blocks subsequent DirectSubmit and WorkbenchSend
    for i in 0..3 {
        let bt = f.ok(
            "DirectSubmit",
            json!({ "botId": "breaker-bot", "task": format!("breaker-fail-{i}"), "waitMs": 5000 }),
        );
        assert_eq!(bt["turn"]["status"], "failed", "{bt}");
    }
    f.code(
        "DirectSubmit",
        json!({ "botId": "breaker-bot", "task": "should-trip" }),
        "CIRCUIT_BREAKER_OPEN",
    );
    let br_grp = f.ok(
        "WorkbenchCreateGroup",
        json!({ "group": { "name": "BreakerGrp", "ownerId": "breaker-bot", "memberIds": [] } }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let br_sess = f.ok(
        "WorkbenchCreateSession",
        json!({ "kind": "group", "targetId": br_grp }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    f.code(
        "WorkbenchSend",
        json!({ "id": br_sess, "text": "blocked-by-breaker", "intentId": new_uuid() }),
        "CIRCUIT_BREAKER_OPEN",
    );

    // 6d. ledger::recover recovers interrupted direct turns and orphaned swarm_leases on restart
    f.close();
    let orphan_turn = format!("d:{}", new_uuid());
    let orphan_root = new_uuid();
    let orphan_disp = new_uuid();
    let orphan_slot = new_uuid();
    {
        let db = f.db();
        db.execute(
            "INSERT INTO swarm_direct_turns(id,actor_id,operation_id,kind,project_id,input_json,config_json,status,cancel_epoch,revision,started_ms,updated_ms)
             VALUES(?1,'uid:0','op1','direct','p','{}','{}','running',0,1,100,100)",
            [&orphan_turn],
        )
        .unwrap();
        db.execute(
            "INSERT INTO swarm_trees(root_run_id,turn_id,project_id,started_ms,run_count,gc_state) VALUES(?1,?2,'p',100,1,'live')",
            [&orphan_root, &orphan_turn],
        )
        .unwrap();
        db.execute(
            "INSERT INTO swarm_turn_dispatches(id,turn_id,plan_order,phase,root_bot_id,dispatch_state,observed_epoch,receipt_id,updated_at_ms)
             VALUES(?1,?2,0,'member','slow-bot','accepted',0,?3,100)",
            [&orphan_disp, &orphan_turn, &orphan_root],
        )
        .unwrap();
        db.execute(
            "INSERT INTO swarm_slots(id,turn_id,dispatch_id,branch_key,root_run_id,epoch,current_run_id,phase,policy_json,recovery_json,updated_ms)
             VALUES(?1,?2,?3,'m:orphan',?4,1,?4,'active','{}','{\"maxEpochs\":4}',100)",
            [&orphan_slot, &orphan_turn, &orphan_disp, &orphan_root],
        )
        .unwrap();
        db.execute(
            "INSERT INTO swarm_turn_runs(run_id,turn_id,dispatch_id,root_run_id,slot_id,slot_epoch,bot_id,created_at_ms,fusion_v5,handoff_revision,last_activity_ms)
             VALUES(?1,?2,?3,?1,?4,1,'slow-bot',100,1,0,100)",
            [&orphan_root, &orphan_turn, &orphan_disp, &orphan_slot],
        )
        .unwrap();
        db.execute(
            "INSERT INTO swarm_leases(run_id,slot_id,epoch,engine,bot_id,model_key,task_key,phase)
             VALUES(?1,?2,1,'pi','slow-bot','default','tk','reserved')",
            [&orphan_root, &orphan_slot],
        )
        .unwrap();
    }
    f.start();
    let db = f.db();
    let rec_status: String = db
        .query_row("SELECT status FROM swarm_direct_turns WHERE id=?1", [&orphan_turn], |r| r.get(0))
        .unwrap();
    let rec_disp: String = db
        .query_row("SELECT dispatch_state FROM swarm_turn_dispatches WHERE id=?1", [&orphan_disp], |r| r.get(0))
        .unwrap();
    let rec_slot: String = db
        .query_row("SELECT phase FROM swarm_slots WHERE id=?1", [&orphan_slot], |r| r.get(0))
        .unwrap();
    let lease_cnt: i64 = db
        .query_row("SELECT COUNT(*) FROM swarm_leases WHERE run_id=?1", [&orphan_root], |r| r.get(0))
        .unwrap();
    assert_eq!(rec_status, "waiting_user");
    assert_eq!(rec_disp, "unknown");
    assert_eq!(rec_slot, "closing");
    assert_eq!(lease_cnt, 0);
}

#[test]
fn workbench_bot_session_direct_turn_ledger_and_delegate_self_peer_filter() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json
req = json.loads(sys.stdin.read())
prompt = req.get("prompt", "")
bot = req["bot"]
if "fail-direct-bot" in prompt:
    print(json.dumps({"ok": False, "error": "simulated-direct-bot-failure"}))
elif "write-bot-file" in prompt:
    with open("bot_direct_ws.txt", "w") as fp:
        fp.write("bot-direct-patched\n")
    print(json.dumps({"ok": True, "text": "wrote bot_direct_ws.txt"}))
else:
    peers = bot.get("allowedPeerIds")
    print(json.dumps({"ok": True, "text": "peers=" + json.dumps(peers)}))
'
"#;
    let f = Fixture::new(worker_script);
    fs::write(f.project.join("bot_direct_ws.txt"), "orig\n").unwrap();
    for bot in [
        json!({
            "id": "lead-restricted",
            "name": "LeadRestricted",
            "agent": "pi",
            "enabled": true,
            "routingPrompt": "Lead",
            "permissionMode": "plan",
            "allowedPeerIds": ["peer-allowed"]
        }),
        json!({
            "id": "plan-unconfigured",
            "name": "PlanUnconfigured",
            "agent": "pi",
            "enabled": true,
            "routingPrompt": "Plan without peer grant",
            "permissionMode": "plan"
        }),
        json!({
            "id": "bot-ws-writer",
            "name": "BotWsWriter",
            "agent": "codex",
            "enabled": true,
            "routingPrompt": "Write file",
            "permissionMode": "agent",
            "seatbeltProfile": "workspace_write"
        }),
        json!({
            "id": "peer-allowed",
            "name": "PeerAllowed",
            "agent": "pi",
            "enabled": true,
            "routingPrompt": "Allowed peer",
            "permissionMode": "chat"
        }),
        json!({
            "id": "peer-extra",
            "name": "PeerExtra",
            "agent": "pi",
            "enabled": true,
            "routingPrompt": "Unpermitted peer",
            "permissionMode": "chat"
        }),
    ] {
        f.ok("WorkbenchCreateBot", json!({ "bot": bot }));
    }

    // 1. BUG-02: DelegateSubmit with self ID + extra peer in allowedBotIds strips self ID and intersects configured allowedPeerIds.
    f.ok(
        "EnterCollaboration",
        json!({ "active": true, "mode": "delegate", "hostRef": "conv-self-peer-1" }),
    );
    let del_snap = f.ok(
        "DelegateSubmit",
        json!({
            "hostRef": "conv-self-peer-1",
            "controllerRef": "lead-restricted",
            "allowedBotIds": ["lead-restricted", "peer-allowed", "peer-extra"],
            "task": "check-peers",
            "waitMs": 5000
        }),
    );
    assert_eq!(del_snap["turn"]["status"], "completed", "{del_snap}");
    let summary = del_snap["runs"][0]["terminalReceipt"]["summary"]
        .as_str()
        .unwrap();
    assert_eq!(summary, "peers=[\"peer-allowed\"]");

    // 1b. Counterexample: `plan` bot without configured allowedPeerIds must NOT escalate to peer dispatch via DelegateSubmit allowedBotIds.
    let uncfg_snap = f.ok(
        "DelegateSubmit",
        json!({
            "hostRef": "conv-self-peer-1",
            "controllerRef": "plan-unconfigured",
            "allowedBotIds": ["plan-unconfigured", "peer-allowed"],
            "task": "check-unconfigured-plan",
            "waitMs": 5000
        }),
    );
    assert_eq!(uncfg_snap["turn"]["status"], "completed", "{uncfg_snap}");
    assert_eq!(
        uncfg_snap["runs"][0]["terminalReceipt"]["summary"].as_str().unwrap(),
        "peers=[]"
    );

    // 2. BUG-01: Workbench `s.kind == "bot"` session send creates `d:` direct turn, attaches turnId on messages, and serves DirectSnapshot.
    let created = f.ok(
        "WorkbenchCreateSession",
        json!({ "kind": "bot", "targetId": "peer-allowed" }),
    );
    let bot_sid = created["createdId"].as_str().unwrap().to_owned();
    f.ok(
        "WorkbenchSend",
        json!({ "id": bot_sid, "text": "hello workbench bot", "intentId": new_uuid() }),
    );
    os_proc::wait_until(
        || {
            let snap = f.ok("WorkbenchSnapshot", json!({}));
            snap["data"]["sessions"]
                .as_array()
                .and_then(|arr| arr.iter().find(|s| s["id"] == bot_sid))
                .is_some_and(|s| s["status"] == "done")
        },
        Duration::from_secs(5),
        "workbench bot session completed",
    )
    .unwrap();

    let snap = f.ok("WorkbenchSnapshot", json!({}));
    let sess = snap["data"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == bot_sid)
        .unwrap();
    let msgs = sess["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 2, "{sess}");
    let dt_id = msgs[0]["turnId"].as_str().expect("user msg must carry turnId");
    assert!(dt_id.starts_with("d:"), "expected d: turnId, got {dt_id}");
    assert_eq!(msgs[1]["turnId"], dt_id);
    let run_id = msgs[1]["runId"].as_str().expect("assistant msg must carry runId");

    let dsnap = f.ok("DirectSnapshot", json!({ "directTurnId": dt_id }));
    assert_eq!(dsnap["turn"]["status"], "completed");
    assert_eq!(dsnap["runs"][0]["runId"], run_id);

    // Counterexample: failed direct bot send still records turnId on both user and error messages so ReviewDrawer remains accessible.
    f.ok(
        "WorkbenchSend",
        json!({ "id": bot_sid, "text": "fail-direct-bot", "intentId": new_uuid() }),
    );
    os_proc::wait_until(
        || {
            let snap = f.ok("WorkbenchSnapshot", json!({}));
            snap["data"]["sessions"]
                .as_array()
                .and_then(|arr| arr.iter().find(|s| s["id"] == bot_sid))
                .is_some_and(|s| s["status"] == "failed")
        },
        Duration::from_secs(5),
        "workbench bot failed turn settled",
    )
    .unwrap();
    let snap2 = f.ok("WorkbenchSnapshot", json!({}));
    let sess2 = snap2["data"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == bot_sid)
        .unwrap();
    let msgs2 = sess2["messages"].as_array().unwrap();
    assert_eq!(msgs2.len(), 4, "{sess2}");
    let fail_dt_id = msgs2[2]["turnId"].as_str().expect("failed user msg turnId");
    assert!(fail_dt_id.starts_with("d:"));
    assert_eq!(msgs2[3]["turnId"], fail_dt_id);
    let fail_dsnap = f.ok("DirectSnapshot", json!({ "directTurnId": fail_dt_id }));
    assert_eq!(fail_dsnap["turn"]["status"], "failed");
    assert_eq!(fail_dsnap["failureReports"].as_array().unwrap().len(), 1);

    // 3. Workbench `s.kind == "bot"` bound to workspace with PatchOnly seals direct_patch readable & confirmable via Changes + WorkspacePatch.
    let ws_bot_sess = f.ok(
        "WorkbenchCreateSession",
        json!({
            "kind": "bot",
            "targetId": "bot-ws-writer",
            "workspace": f.project,
            "workspaceIdentity": f.project_identity()
        }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    f.ok(
        "WorkbenchSend",
        json!({
            "id": ws_bot_sess,
            "text": "write-bot-file",
            "intentId": new_uuid(),
            "publishMode": "patch_only"
        }),
    );
    os_proc::wait_until(
        || {
            let snap = f.ok("WorkbenchSnapshot", json!({}));
            snap["data"]["sessions"]
                .as_array()
                .and_then(|arr| arr.iter().find(|s| s["id"] == ws_bot_sess))
                .is_some_and(|s| s["status"] == "done")
        },
        Duration::from_secs(5),
        "workspace bot session finished",
    )
    .unwrap();
    let ws_snap = f.ok("WorkbenchSnapshot", json!({}));
    let ws_sess = ws_snap["data"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == ws_bot_sess)
        .unwrap();
    let ws_msgs = ws_sess["messages"].as_array().unwrap();
    let ws_dt_id = ws_msgs[1]["turnId"].as_str().unwrap();
    let ws_run_id = ws_msgs[1]["runId"].as_str().unwrap();
    let events = f.ok("GetBotRuns", json!({"runId":ws_run_id,"botId":"bot-ws-writer"}));
    assert!(events["events"].as_array().unwrap().iter().any(|e|e["kind"]=="finished"));
    for filter in ["rootRunId","projectId","botId"] {
        let mut query = json!({"runId":ws_run_id});
        query[filter] = json!(ws_dt_id);
        let mismatched = f.ok("GetBotRuns",query);
        assert_eq!(mismatched["runs"],json!([]));
        assert_eq!(mismatched["events"],json!([]));
    }
    let ws_changes = f.ok(
        "Changes",
        json!({ "directTurnId": ws_dt_id, "runIds": [ws_run_id] }),
    );
    assert_eq!(ws_changes["items"][0]["availability"], "available", "{ws_changes}");
    let ws_prep = f.ok(
        "WorkspacePatch",
        json!({
            "action": "prepare",
            "directTurnId": ws_dt_id,
            "runId": ws_run_id,
            "revision": ws_changes["items"][0]["revision"]
        }),
    );
    let ws_conf = f.ok(
        "WorkspacePatch",
        json!({
            "action": "confirm",
            "directTurnId": ws_dt_id,
            "runId": ws_run_id,
            "patchId": ws_prep["patchId"],
            "sha256": ws_prep["sha256"],
            "reviewId": ws_prep["reviewId"],
            "applySeq": ws_prep["applySeq"],
            "confirm": true
        }),
    );
    assert_eq!(ws_conf["publication"], "applied");
    assert_eq!(
        fs::read_to_string(f.project.join("bot_direct_ws.txt")).unwrap(),
        "bot-direct-patched\n"
    );
}

#[test]
fn default_zerogrok_bots_seed_upgrade_and_no_resurrection() {
    let worker_script = "#!/bin/sh\necho '{\"ok\":true,\"text\":\"ok\"}'\n";
    let expected_ids = [
        "web",
        "bot-680f2e1e",
        "bot-357868ec",
        "bot-d02da751",
        "product-pm",
        "architect",
        "ui-designer",
        "code-reviewer",
        "ui-reviewer",
        "researcher",
        "adversary-verifier",
        "tech-writer",
    ];

    // 1. Fresh install automatically seeds all 12 built-in ZeroGrok bots in order with full fields.
    let mut f = Fixture::new(worker_script);
    let snap = f.ok("WorkbenchSnapshot", json!({}));
    let bots = snap["data"]["bots"].as_array().unwrap();
    let got_ids: Vec<&str> = bots.iter().map(|b| b["id"].as_str().unwrap()).collect();
    assert_eq!(got_ids, expected_ids);
    let reviewer = bots.iter().find(|b| b["id"] == "code-reviewer").unwrap();
    assert_eq!(reviewer["extraModels"].as_array().unwrap().len(), 3);
    assert_eq!(reviewer["permissionMode"], "plan");
    let qa = bots.iter().find(|b| b["id"] == "bot-d02da751").unwrap();
    assert_eq!(qa["allowedPeerIds"].as_array().unwrap().len(), 11);
    let ops = bots.iter().find(|b| b["id"] == "bot-357868ec").unwrap();
    assert_eq!(ops["contextWindow"], "872000");

    // 2. Delete a default bot & edit another; restart must NOT resurrect deleted or overwrite edits.
    f.ok("WorkbenchDeleteBot", json!({ "id": "bot-d02da751" }));
    let mut edited_web = bots.iter().find(|b| b["id"] == "web").unwrap().clone();
    edited_web.as_object_mut().unwrap().remove("createdAt");
    edited_web.as_object_mut().unwrap().remove("updatedAt");
    edited_web["name"] = json!("自定义前端");
    f.ok("WorkbenchUpdateBot", json!({ "bot": edited_web }));
    f.close();
    f.start();

    let after_restart = f.ok("WorkbenchSnapshot", json!({}));
    let bots_after = after_restart["data"]["bots"].as_array().unwrap();
    assert_eq!(bots_after.len(), 11);
    assert!(!bots_after.iter().any(|b| b["id"] == "bot-d02da751"));
    assert_eq!(
        bots_after.iter().find(|b| b["id"] == "web").unwrap()["name"],
        "自定义前端"
    );
    f.close();

    // 3. Upgrade from legacy DB with auto-* bots (one referenced by an active group) + custom "web" bot:
    //    retires unreferenced auto-* bots, keeps referenced auto-cursor and custom "web", seeds remaining 11.
    let base = Path::new("/tmp")
        .canonicalize()
        .unwrap()
        .join(format!("v5-upg-{}", &new_uuid()[..12]));
    fs::create_dir(&base).unwrap();
    let data = base.join("data");
    fs::create_dir(&data).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    let worker = base.join("worker.sh");
    fs::write(&worker, worker_script).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();

    {
        drop(Storage::open(&data).unwrap());
        let conn = Connection::open(data.join("swarm.db")).unwrap();
        let now = 1_700_000_000_000i64;
        for (idx, (id, tool, label)) in [
            ("auto-pi", "pi", "Pi"),
            ("auto-claude", "claude", "Claude Code"),
            ("auto-codex", "codex", "Codex"),
            ("auto-opencode", "opencode", "OpenCode"),
            ("auto-antigravity", "antigravity", "Antigravity"),
            ("auto-cursor", "cursor", "Cursor"),
        ]
        .into_iter()
        .enumerate()
        {
            let cfg = json!({
                "id": id,
                "name": label,
                "agent": tool,
                "enabled": true,
                "permissionMode": "agent",
                "seatbeltProfile": "workspace_write",
                "routingPrompt": format!("使用 {label}"),
                "createdAt": "2026-12-01T00:00:00.000Z",
                "updatedAt": "2026-12-01T00:00:00.000Z",
            });
            conn.execute(
                "INSERT INTO swarm_bots(id,revision,grant_epoch,config_json,restrictions_json,retired_ms,changed_ms)
                 VALUES(?1,1,0,?2,'{}',NULL,?3)",
                rusqlite::params![id, cfg.to_string(), now + idx as i64],
            )
            .unwrap();
        }
        let custom_web = json!({
            "id": "web",
            "name": "已有自定义Web",
            "agent": "pi",
            "enabled": true,
            "permissionMode": "chat",
            "routingPrompt": "保留用户配置",
            "createdAt": "2026-12-01T00:00:00.000Z",
            "updatedAt": "2026-12-01T00:00:00.000Z",
        });
        conn.execute(
            "INSERT INTO swarm_bots(id,revision,grant_epoch,config_json,restrictions_json,retired_ms,changed_ms)
             VALUES('web',1,0,?1,'{}',NULL,?2)",
            rusqlite::params![custom_web.to_string(), now + 10],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO swarm_groups(id,name,workspace_dir,workspace_identity,coordinator_bot_id,default_multi_model_enabled,im_bound_channel,status,revision,last_read_seq,created_at_ms,updated_at_ms,deleted_at_ms)
             VALUES('g-keep','Keep',NULL,NULL,'auto-cursor',0,NULL,'active',1,0,?1,?1,NULL)",
            [now],
        )
        .unwrap();
        let prefs = json!({"workbench": {"projects": [], "groupProjects": {}, "groupIds": ["g-keep"]}});
        conn.execute(
            "INSERT INTO swarm_settings(id,revision,prefs_json,active_build,updated_ms) VALUES(1,1,?1,'swarmbot-v5',?2)",
            rusqlite::params![prefs.to_string(), now],
        )
        .unwrap();
    }

    let mut upg = Fixture {
        base,
        data,
        project: PathBuf::new(),
        daemon: None,
    };
    upg.start();
    let upg_snap = upg.ok("WorkbenchSnapshot", json!({}));
    let upg_bots = upg_snap["data"]["bots"].as_array().unwrap();
    assert_eq!(upg_bots.len(), 13, "11 seeded + 1 kept custom web + 1 referenced auto-cursor");
    for retired in ["auto-pi", "auto-claude", "auto-codex", "auto-opencode", "auto-antigravity"] {
        assert!(!upg_bots.iter().any(|b| b["id"] == retired), "{retired} must be retired");
    }
    assert!(upg_bots.iter().any(|b| b["id"] == "auto-cursor"), "referenced auto-cursor must remain");
    assert_eq!(
        upg_bots.iter().find(|b| b["id"] == "web").unwrap()["name"],
        "已有自定义Web",
        "existing user bot must not be overwritten"
    );
    for id in expected_ids {
        assert!(upg_bots.iter().any(|b| b["id"] == id), "missing default bot {id}");
    }
    upg.close();
}

#[test]
fn group_without_owner_broadcasts_members_decide_and_partial_failure_settles() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json
req = json.loads(sys.stdin.read())
prompt = req.get("prompt", "")
bot_id = req["bot"]["id"]
if "这是一条群聊消息" in prompt:
    if "all-pass" in prompt or bot_id == "qa":
        print(json.dumps({"ok": True, "text": " `[PASS]` "}))
    elif bot_id == "ops":
        print(json.dumps({"ok": False, "error": "fatal: ops boom"}))
    else:
        print(json.dumps({"ok": True, "text": "dev answer"}))
else:
    print(json.dumps({"ok": True, "text": "direct " + bot_id}))
'
"#;
    let f = Fixture::new(worker_script);
    for (id, name) in [("dev", "Dev"), ("qa", "QA"), ("ops", "Ops")] {
        f.ok(
            "WorkbenchCreateBot",
            json!({"bot": {"id": id, "name": name, "agent": "acp", "enabled": true,
                "routingPrompt": format!("{name} duty"), "permissionMode": "chat"}}),
        );
    }
    // No coordinator is required any more; members alone form a sendable group.
    let gid = f.ok(
        "WorkbenchCreateGroup",
        json!({"group": {"name": "NoOwner", "ownerId": "", "memberIds": ["dev", "qa", "ops"]}}),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let sid = f.ok("WorkbenchCreateSession", json!({"kind": "group", "targetId": gid}))["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let settle = |label: &str| -> Value {
        let mut out = Value::Null;
        os_proc::wait_until(
            || {
                let snap = f.ok("WorkbenchSnapshot", json!({}));
                let s = snap["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == sid).cloned();
                match s {
                    Some(s) if s["status"] != "running" => {
                        out = s;
                        true
                    }
                    _ => false,
                }
            },
            Duration::from_secs(10),
            label,
        )
        .unwrap();
        out
    };
    let since = |s: &Value, from: usize| -> Vec<Value> { s["messages"].as_array().unwrap()[from..].to_vec() };

    // Non-member @ text (npm scope) is plain text, so this is a broadcast turn.
    f.ok("WorkbenchSend", json!({"id": sid, "text": "check @types/node please", "intentId": new_uuid()}));
    let s = settle("broadcast settled");
    let turn = since(&s, 0);
    let by = |name: &str, role: &str| turn.iter().filter(|m| m["name"] == name && m["role"] == role).count();
    assert_eq!(by("Dev", "assistant"), 1, "{turn:?}");
    assert_eq!(by("QA", "assistant"), 0, "PASS must not become a bubble: {turn:?}");
    assert!(turn.iter().any(|m| m["name"] == "QA" && m["status"] == "passed"), "{turn:?}");
    assert_eq!(by("Ops", "error"), 1, "member failure is shown exactly once: {turn:?}");
    assert!(!turn.iter().any(|m| m["settleOnly"] == true || m["text"] == "部分成员执行失败"), "{turn:?}");
    assert!(!turn.iter().any(|m| m["notice"] == true), "{turn:?}");
    let partial: String = f
        .db()
        .query_row("SELECT status FROM swarm_group_turns ORDER BY started_at_ms DESC LIMIT 1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(partial, "partial", "one reply + one failure settles as partial");
    let parented: i64 = f
        .db()
        .query_row("SELECT COUNT(*) FROM swarm_turn_runs WHERE parent_run_id IS NOT NULL", [], |r| r.get(0))
        .unwrap();
    assert_eq!(parented, 0, "sibling broadcast members must not be children of the first member");

    // Everyone passes -> one notice line, nobody forced to answer.
    let from = s["messages"].as_array().unwrap().len();
    f.ok("WorkbenchSend", json!({"id": sid, "text": "all-pass", "intentId": new_uuid()}));
    let s = settle("all pass settled");
    let turn = since(&s, from);
    assert_eq!(turn.iter().filter(|m| m["role"] == "assistant").count(), 0, "{turn:?}");
    assert_eq!(turn.iter().filter(|m| m["notice"] == true).count(), 1, "{turn:?}");
    assert!(turn.iter().any(|m| m["notice"] == true && m["text"] == "没有成员认领，可 @ 指定成员"), "{turn:?}");

    // @ keeps targeting only the mentioned member.
    let from = s["messages"].as_array().unwrap().len();
    f.ok("WorkbenchSend", json!({"id": sid, "text": "@qa hi", "intentId": new_uuid()}));
    let s = settle("mention settled");
    let turn = since(&s, from);
    let replies: Vec<_> = turn.iter().filter(|m| m["role"] == "assistant").map(|m| m["text"].clone()).collect();
    assert_eq!(replies, vec![json!("direct qa")], "{turn:?}");

    // A legacy group keeps its former coordinator as an ordinary member.
    let legacy = f.ok(
        "WorkbenchCreateGroup",
        json!({"group": {"name": "Legacy", "ownerId": "dev", "memberIds": ["qa"]}}),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let lsid = f.ok("WorkbenchCreateSession", json!({"kind": "group", "targetId": legacy}))["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    f.ok("WorkbenchSend", json!({"id": lsid, "text": "legacy question", "intentId": new_uuid()}));
    os_proc::wait_until(
        || {
            f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().any(|s| {
                s["id"] == lsid
                    && s["status"] == "done"
                    && s["messages"].as_array().unwrap().iter().any(|m| m["name"] == "Dev" && m["role"] == "assistant")
            })
        },
        Duration::from_secs(10),
        "legacy owner answers as a member",
    )
    .unwrap();
    // Duplicate membership is still rejected.
    f.code(
        "WorkbenchCreateGroup",
        json!({"group": {"name": "Dup", "ownerId": "", "memberIds": ["dev", "dev"]}}),
        "WORKBENCH_ERROR",
    );
}

#[test]
fn web_submit_structured_mentions_validated_and_routed() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json
req = json.loads(sys.stdin.read())
bot_id = req["bot"]["id"]
print(json.dumps({"ok": True, "text": "reply-from-" + bot_id}))
'
"#;
    let f = Fixture::new(worker_script);
    for (id, name) in [
        ("bot-a", "Alpha"),
        ("bot-b", "Beta"),
        ("bot-off", "Disabled"),
        ("bot-out", "Outsider"),
    ] {
        f.ok(
            "WorkbenchCreateBot",
            json!({
                "bot": {
                    "id": id,
                    "name": name,
                    "agent": "pi",
                    "enabled": true,
                    "routingPrompt": name,
                    "permissionMode": "chat"
                }
            }),
        );
    }
    let gid = f.ok(
        "WorkbenchCreateGroup",
        json!({"group": {"name": "MentionsGrp", "ownerId": "bot-a", "memberIds": ["bot-b", "bot-off"]}}),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    f.ok(
        "WorkbenchUpdateBot",
        json!({
            "bot": {
                "id": "bot-off",
                "name": "Disabled",
                "agent": "pi",
                "enabled": false,
                "routingPrompt": "Disabled",
                "permissionMode": "chat"
            }
        }),
    );

    // Non-member in structured mentions is rejected (not silently dropped).
    f.code(
        "WebSubmitTurn",
        json!({ "groupId": gid, "clientMessageId": new_uuid(), "text": "hi", "mentions": ["bot-out"] }),
        "INVALID_REQUEST",
    );

    // Disabled group member in structured mentions is rejected.
    f.code(
        "WebSubmitTurn",
        json!({ "groupId": gid, "clientMessageId": new_uuid(), "text": "hi", "mentions": ["bot-off"] }),
        "INVALID_REQUEST",
    );

    // Valid structured mention without inline @ routes ONLY to the mentioned member.
    let ok_json = f.ok(
        "WebSubmitTurn",
        json!({ "groupId": gid, "clientMessageId": new_uuid(), "text": "plain question", "mentions": ["bot-a"] }),
    );
    assert_eq!(ok_json["triggerMode"], "mention", "{ok_json}");
    let turn_id = ok_json["turnId"].as_str().unwrap();
    os_proc::wait_until(
        || {
            f.db()
                .query_row("SELECT status FROM swarm_group_turns WHERE id=?1", [turn_id], |r| r.get::<_, String>(0))
                .ok()
                .is_some_and(|s| s == "completed")
        },
        Duration::from_secs(7),
        "structured mention turn completed",
    )
    .unwrap();
    let ran_bots: Vec<String> = {
        let db = f.db();
        let mut stmt = db.prepare("SELECT bot_id FROM swarm_turn_runs WHERE turn_id=?1 ORDER BY bot_id").unwrap();
        stmt.query_map([turn_id], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
    };
    assert_eq!(ran_bots, vec!["bot-a".to_owned()], "only structured-mentioned member must run");

    // Reconciles inline @bot-a with structured ["bot-a", "bot-b"] without duplicating bot-a.
    let both_json = f.ok(
        "WebSubmitTurn",
        json!({ "groupId": gid, "clientMessageId": new_uuid(), "text": "already @bot-a", "mentions": ["bot-a", "bot-b"] }),
    );
    let both_turn_id = both_json["turnId"].as_str().unwrap().to_owned();
    os_proc::wait_until(
        || {
            f.db()
                .query_row("SELECT status FROM swarm_group_turns WHERE id=?1", [&both_turn_id], |r| r.get::<_, String>(0))
                .ok()
                .is_some_and(|s| s == "completed")
        },
        Duration::from_secs(7),
        "reconciled mentions turn completed",
    )
    .unwrap();
    let both_bots: Vec<String> = {
        let db = f.db();
        let mut stmt = db.prepare("SELECT bot_id FROM swarm_turn_runs WHERE turn_id=?1 ORDER BY bot_id").unwrap();
        stmt.query_map([&both_turn_id], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
    };
    assert_eq!(both_bots, vec!["bot-a".to_owned(), "bot-b".to_owned()]);
}

#[test]
fn group_active_hotswap_and_per_branch_isolation() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json, time, os
req = json.loads(sys.stdin.read())
bot_id = req["bot"]["id"]
prompt = req.get("prompt", "")
data_dir = os.environ.get("SWARM_DATA_DIR", "/tmp")

if bot_id == "slow-a":
    time.sleep(4.0)
    with open(os.path.join(data_dir, "slow-a-finished.marker"), "w") as f:
        f.write("ran-to-end")
    print(json.dumps({"ok": True, "text": "slow-a-late"}))
elif bot_id == "sibling-b":
    if "stop-all-branches" in prompt:
        time.sleep(5.0)
    else:
        time.sleep(0.5)
    print(json.dumps({"ok": True, "text": "sibling-b-ok"}))
elif bot_id == "fast-c":
    print(json.dumps({"ok": True, "text": "swapped-c-ok"}))
else:
    print(json.dumps({"ok": True, "text": "ok"}))
'
"#;
    let f = Fixture::new(worker_script);
    for (id, name) in [("slow-a", "SlowA"), ("sibling-b", "SiblingB"), ("fast-c", "FastC")] {
        f.ok(
            "WorkbenchCreateBot",
            json!({
                "bot": {
                    "id": id,
                    "name": name,
                    "agent": "pi",
                    "enabled": true,
                    "routingPrompt": name,
                    "permissionMode": "chat"
                }
            }),
        );
    }
    let gid = f.ok(
        "WorkbenchCreateGroup",
        json!({"group": {"name": "BranchIsoGrp", "ownerId": "slow-a", "memberIds": ["sibling-b"]}}),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let sid = f.ok(
        "WorkbenchCreateSession",
        json!({"kind": "group", "targetId": gid}),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();

    // Turn 1: both slow-a and sibling-b start; hot-swapping active slow-a must stop slow-a
    // WITHOUT cancelling sibling-b, and the group turn must settle to completed.
    f.ok("WorkbenchSend", json!({"id": sid, "text": "parallel branches", "intentId": new_uuid()}));
    let mut slow_slot = String::new();
    let mut slow_run = String::new();
    let mut sib_run = String::new();
    let mut turn1_id = String::new();
    os_proc::wait_until(
        || {
            let db = f.db();
            let row_a: Option<(String, String, String)> = db
                .query_row(
                    "SELECT s.id, r.run_id, r.turn_id FROM swarm_slots s
                     JOIN swarm_turn_runs r ON r.run_id=s.current_run_id
                     WHERE r.bot_id='slow-a' AND s.phase='active' LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .ok();
            let row_b: Option<String> = db
                .query_row(
                    "SELECT r.run_id FROM swarm_slots s
                     JOIN swarm_turn_runs r ON r.run_id=s.current_run_id
                     WHERE r.bot_id='sibling-b' AND s.phase='active' LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .ok();
            if let (Some((sl, ra, tid)), Some(rb)) = (row_a, row_b) {
                slow_slot = sl;
                slow_run = ra;
                turn1_id = tid;
                sib_run = rb;
                true
            } else {
                false
            }
        },
        Duration::from_secs(5),
        "both group member branches active",
    )
    .unwrap();

    let swapped = f.ok(
        "HotSwapSlot",
        json!({
            "slotId": slow_slot,
            "newBotId": "fast-c",
            "revisedTask": "fast replacement"
        }),
    );
    let new_run = swapped["newRunId"].as_str().unwrap().to_owned();
    assert_ne!(new_run, slow_run);

    os_proc::wait_until(
        || {
            f.db()
                .query_row("SELECT status FROM swarm_group_turns WHERE id=?1", [&turn1_id], |r| r.get::<_, String>(0))
                .ok()
                .is_some_and(|s| s == "completed")
        },
        Duration::from_secs(7),
        "hot-swapped group turn completed",
    )
    .unwrap();

    // Old run was stopped and drained (never ran to normal completion).
    assert!(
        !f.data.join("slow-a-finished.marker").exists(),
        "old slow-a run must have been stopped before finishing"
    );
    let (old_term, old_drain): (Option<String>, Option<String>) = f
        .db()
        .query_row(
            "SELECT terminal_receipt_json, drain_receipt_json FROM swarm_turn_runs WHERE run_id=?1",
            [&slow_run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(old_term.is_some() && old_drain.is_some(), "old run must be drained");

    // Sibling branch was NOT cancelled and completed normally.
    let sib_status: String = f
        .db()
        .query_row(
            "SELECT json_extract(terminal_receipt_json, '$.status') FROM swarm_turn_runs WHERE run_id=?1",
            [&sib_run],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(sib_status, "completed", "sibling branch must survive hot-swap of peer branch");

    // Replacement run completed.
    let new_status: String = f
        .db()
        .query_row(
            "SELECT json_extract(terminal_receipt_json, '$.status') FROM swarm_turn_runs WHERE run_id=?1",
            [&new_run],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(new_status, "completed");

    // Turn 2: turn-level WorkbenchStop MUST still cancel ALL branches of the group turn.
    let intent2 = new_uuid();
    f.ok("WorkbenchSend", json!({"id": sid, "text": "stop-all-branches", "intentId": intent2}));
    os_proc::wait_until(
        || {
            f.db()
                .query_row(
                    "SELECT COUNT(*) FROM swarm_slots WHERE phase='active'",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0)
                == 2
        },
        Duration::from_secs(5),
        "turn 2 both branches active",
    )
    .unwrap();
    f.ok("WorkbenchStop", json!({"id": sid, "intentId": intent2}));
    os_proc::wait_until(
        || {
            f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == sid)
                .is_some_and(|s| s["status"] == "stopped")
        },
        Duration::from_secs(7),
        "turn-level stop cancelled all branches",
    )
    .unwrap();
}

#[test]
fn peer_hot_swap_child_does_not_cancel_parent_and_parent_stop_cascades() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json, time, urllib.request
req = json.loads(sys.stdin.read())
bridge = req.get("mcpBridge")
task = req.get("prompt", "")
bot_id = req["bot"]["id"]

def call_tool(tool, args):
    payload = {"tool": tool, "arguments": args}
    r = urllib.request.Request(
        bridge["url"],
        data=json.dumps(payload).encode("utf-8"),
        headers={"Content-Type": "application/json", "Authorization": "Bearer " + bridge["token"]},
    )
    with urllib.request.urlopen(r, timeout=15) as resp:
        return json.loads(resp.read().decode("utf-8"))

if bot_id == "parent-bot" and "hotswap-child-flow" in task:
    d = call_tool("peer_dispatch", {"botId": "slow-child", "task": "child-sleep", "idempotencyKey": "hs1"})
    assert d["ok"], d
    old_child = d["data"]["runId"]
    sw = call_tool("peer_hot_swap", {"runId": old_child, "newBotId": "fast-child", "revisedTask": "child-swapped"})
    assert sw["ok"], sw
    new_child = sw["data"]["newRunId"]
    w = call_tool("peer_wait", {"runIds": [new_child], "mode": "all", "waitMs": 10000})
    assert w["ok"] and w["data"]["settled"], w
    summary = w["data"]["results"][0]["summary"]
    h = call_tool("submit_handoff", {"status": "done", "summary": "parent-survived:" + summary})
    assert h["ok"], h
    print(json.dumps({"ok": True, "text": "parent-survived:" + summary}))
elif bot_id == "parent-bot" and "cascade-parent-cancel" in task:
    d = call_tool("peer_dispatch", {"botId": "slow-child", "task": "child-sleep", "idempotencyKey": "cc1"})
    assert d["ok"], d
    w = call_tool("peer_wait", {"mode": "all", "waitMs": 15000})
    print(json.dumps({"ok": True, "text": json.dumps(w)}))
elif bot_id == "slow-child":
    time.sleep(10.0)
    print(json.dumps({"ok": True, "text": "slow-child-late"}))
elif bot_id == "fast-child":
    h = call_tool("submit_handoff", {"status": "done", "summary": "fast-child-ok"})
    assert h["ok"], h
    print(json.dumps({"ok": True, "text": "fast-child-ok"}))
else:
    print(json.dumps({"ok": True, "text": "ok"}))
'
"#;
    let f = Fixture::new(worker_script);
    for (id, name, peers) in [
        ("slow-child", "SlowChild", json!([])),
        ("fast-child", "FastChild", json!([])),
        ("parent-bot", "ParentBot", json!(["slow-child", "fast-child"])),
    ] {
        f.ok(
            "WorkbenchCreateBot",
            json!({
                "bot": {
                    "id": id,
                    "name": name,
                    "agent": "pi",
                    "enabled": true,
                    "routingPrompt": name,
                    "permissionMode": "plan",
                    "allowedPeerIds": peers
                }
            }),
        );
    }

    // 4a. Bridge-initiated peer_hot_swap stops slow-child without cancelling parent-bot.
    let s1 = f.ok(
        "DirectSubmit",
        json!({ "botId": "parent-bot", "task": "hotswap-child-flow", "projectId": "p-peer-hs" }),
    );
    let tid1 = s1["directTurnId"].as_str().unwrap();
    let parent_run1 = s1["runId"].as_str().unwrap();
    os_proc::wait_until(
        || {
            f.ok("DirectSnapshot", json!({ "directTurnId": tid1 }))["turn"]["status"]
                == "completed"
        },
        Duration::from_secs(10),
        "parent survived peer_hot_swap and completed",
    )
    .unwrap();
    let parent_summary: String = f
        .db()
        .query_row(
            "SELECT json_extract(terminal_receipt_json, '$.summary') FROM swarm_turn_runs WHERE run_id=?1",
            [parent_run1],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        parent_summary.contains("parent-survived:fast-child-ok"),
        "parent must survive child hot-swap: {parent_summary}"
    );
    let sup_count: i64 = f
        .db()
        .query_row(
            "SELECT COUNT(*) FROM swarm_relations WHERE kind='supersedes'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(sup_count, 1, "child hot-swap must record supersedes relation");

    // 4b. Stopping the parent run (cascade=false) MUST still cascade to active peer children.
    let s2 = f.ok(
        "DirectSubmit",
        json!({ "botId": "parent-bot", "task": "cascade-parent-cancel", "projectId": "p-peer-cc" }),
    );
    let tid2 = s2["directTurnId"].as_str().unwrap();
    let parent_run2 = s2["runId"].as_str().unwrap();
    let mut child_run2 = String::new();
    os_proc::wait_until(
        || {
            if let Ok(cid) = f.db().query_row(
                "SELECT r.run_id FROM swarm_turn_runs r
                 JOIN swarm_slots s ON s.id=r.slot_id
                 WHERE r.turn_id=?1 AND r.parent_run_id=?2 AND s.phase='active' LIMIT 1",
                rusqlite::params![tid2, parent_run2],
                |r| r.get::<_, String>(0),
            ) {
                child_run2 = cid;
                true
            } else {
                false
            }
        },
        Duration::from_secs(5),
        "parent dispatched active child",
    )
    .unwrap();

    let cancel_parent = f.call_on(
        true,
        "CancelBotRun",
        json!({ "runId": parent_run2, "cascade": false }),
    );
    assert_eq!(cancel_parent["ok"], true, "{cancel_parent}");
    assert_eq!(cancel_parent["alreadyTerminal"], false, "{cancel_parent}");

    os_proc::wait_until(
        || {
            let db = f.db();
            let active: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM swarm_slots WHERE turn_id=?1 AND phase='active'",
                    [tid2],
                    |r| r.get(0),
                )
                .unwrap_or(1);
            let child_drained: bool = db
                .query_row(
                    "SELECT drain_receipt_json IS NOT NULL FROM swarm_turn_runs WHERE run_id=?1",
                    [&child_run2],
                    |r| r.get(0),
                )
                .unwrap_or(false);
            active == 0 && child_drained
        },
        Duration::from_secs(7),
        "parent cancel cascaded to peer child and both drained",
    )
    .unwrap();
}

#[test]
fn single_branch_group_hotswap_blocks_concurrent_send_and_allows_stop() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json, time
req = json.loads(sys.stdin.read())
bot_id = req["bot"]["id"]
if bot_id in ("slow-1", "slow-2"):
    time.sleep(5.0)
print(json.dumps({"ok": True, "text": bot_id + "-ok"}))
'
"#;
    let f = Fixture::new(worker_script);
    for (id, name) in [("slow-1", "Slow1"), ("slow-2", "Slow2")] {
        f.ok(
            "WorkbenchCreateBot",
            json!({
                "bot": {
                    "id": id,
                    "name": name,
                    "agent": "pi",
                    "enabled": true,
                    "routingPrompt": name,
                    "permissionMode": "chat"
                }
            }),
        );
    }
    let gid = f.ok(
        "WorkbenchCreateGroup",
        json!({"group": {"name": "SingleBranchGrp", "memberIds": ["slow-1"]}}),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let sid = f.ok(
        "WorkbenchCreateSession",
        json!({"kind": "group", "targetId": gid}),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();

    let intent = new_uuid();
    f.ok("WorkbenchSend", json!({"id": sid, "text": "single branch swap", "intentId": intent}));
    let mut slot_id = String::new();
    let mut run_id = String::new();
    let mut turn_id = String::new();
    os_proc::wait_until(
        || {
            if let Ok((sl, rid, tid)) = f.db().query_row(
                "SELECT s.id, r.run_id, r.turn_id FROM swarm_slots s
                 JOIN swarm_turn_runs r ON r.run_id=s.current_run_id
                 WHERE r.bot_id='slow-1' AND s.phase='active' LIMIT 1",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
            ) {
                slot_id = sl;
                run_id = rid;
                turn_id = tid;
                true
            } else {
                false
            }
        },
        Duration::from_secs(5),
        "single-branch group slot active",
    )
    .unwrap();

    // Hot-swap the ONLY active branch in the group to slow-2.
    let swap = f.ok(
        "HotSwapSlot",
        json!({ "slotId": slot_id, "expectedRunId": run_id, "newBotId": "slow-2" }),
    );
    let new_run = swap["newRunId"].as_str().unwrap().to_owned();
    assert_eq!(swap["newEpoch"], 2, "{swap}");

    // Concurrent WorkbenchSend must be rejected while the swapped epoch-2 slot is active.
    let concurrent = f.call(
        "WorkbenchSend",
        json!({"id": sid, "text": "must be blocked", "intentId": new_uuid()}),
    );
    assert_eq!(concurrent["ok"], false, "send during active hot-swapped group turn must fail: {concurrent}");

    // WorkbenchStop must still stop the hot-swapped epoch-2 run and settle the turn to stopped.
    let stopped = f.ok("WorkbenchStop", json!({"id": sid, "intentId": intent}));
    assert_eq!(stopped["ok"], true, "{stopped}");
    os_proc::wait_until(
        || {
            let db = f.db();
            let turn_status: String = db
                .query_row("SELECT status FROM swarm_group_turns WHERE id=?1", [&turn_id], |r| r.get(0))
                .unwrap_or_default();
            let drained: bool = db
                .query_row("SELECT drain_receipt_json IS NOT NULL FROM swarm_turn_runs WHERE run_id=?1", [&new_run], |r| r.get(0))
                .unwrap_or(false);
            turn_status == "stopped" && drained
        },
        Duration::from_secs(7),
        "hot-swapped single-branch group turn stopped cleanly",
    )
    .unwrap();
}


#[test]
fn v5_phase2_acceptance_freezes_before_execution_and_blocks_empty_or_spoofed_edits() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json
req = json.loads(sys.stdin.read())
p = req.get("prompt", "")
path = "Sources/TodoNotchCore/DesktopNavigationRules.swift"
tags = ["MODE_NOOP", "MODE_COMMENT_SPOOF", "MODE_VALID_IMPL"]
mode = max(tags, key=lambda t: p.rfind(t))
if mode == "MODE_NOOP":
    pass
elif mode == "MODE_COMMENT_SPOOF":
    with open(path, "a") as f:
        f.write("\n// public static func codexThreadURL(sessionId: String) -> URL? { nil }\n")
elif mode == "MODE_VALID_IMPL":
    with open(path, "r") as f:
        src = f.read()
    src = src.replace(
        "}\n",
        "    public static func codexThreadURL(sessionId: String) -> URL? {\n        guard UUID(uuidString: sessionId) != nil else { return nil }\n        return URL(string: \"codex://threads/\\(sessionId)\")\n    }\n}\n",
        1,
    )
    with open(path, "w") as f:
        f.write(src)
print(json.dumps({
    "ok": True,
    "text": "已完成处理。\n{\"modifiedFiles\":[\"" + path + "\"]}" if mode != "MODE_NOOP" else "无需改动，已完成。",
    "telemetry": {
        "usage": {"inputTokens": 100, "outputTokens": 20, "totalTokens": 120},
        "steps": {"value": 1, "unit": "turn"},
        "totalToolCalls": 0
    }
}))
'
"#;
    let f = Fixture::new(worker_script);
    fs::create_dir_all(f.project.join("Sources/TodoNotchCore")).unwrap();
    fs::create_dir_all(f.project.join("Tests/TodoNotchTests")).unwrap();
    let pkg = "// swift-tools-version: 6.0\nimport PackageDescription\nlet package = Package(name: \"TodoNotch\", targets: [.target(name: \"TodoNotchCore\"), .testTarget(name: \"TodoNotchTests\", dependencies: [\"TodoNotchCore\"])])\n";
    let base_swift = "import Foundation\npublic enum DesktopNavigationRules {\n    public static func codexURL(nativeId: String) -> URL? { nil }\n}\n";
    let base_test = "import XCTest\nfinal class DesktopNavigationTests: XCTestCase { func testSmoke() {} }\n";
    fs::write(f.project.join("Package.swift"), pkg).unwrap();
    fs::write(
        f.project.join("Sources/TodoNotchCore/DesktopNavigationRules.swift"),
        base_swift,
    )
    .unwrap();
    fs::write(
        f.project.join("Tests/TodoNotchTests/DesktopNavigationTests.swift"),
        base_test,
    )
    .unwrap();

    f.ok(
        "WorkbenchCreateBot",
        json!({
            "bot": {
                "id": "backend",
                "name": "后端",
                "agent": "pi",
                "enabled": true,
                "routingPrompt": "负责后端与导航规则",
                "permissionMode": "agent",
                "seatbeltProfile": "workspace_write"
            }
        }),
    );
    let proj_id = f.ok(
        "WorkbenchAddProject",
        json!({ "workspace": f.project, "workspaceIdentity": f.project_identity() }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let gid = f.ok(
        "WorkbenchCreateGroup",
        json!({ "group": { "name": "V5P2Group", "ownerId": "backend", "memberIds": [], "projectId": proj_id } }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let g_sess = f.ok(
        "WorkbenchCreateSession",
        json!({ "kind": "group", "targetId": gid }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let b_sess = f.ok(
        "WorkbenchCreateSession",
        json!({ "kind": "bot", "targetId": "backend", "projectId": proj_id }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. With executionV5=false, v5 extended verifiers must fail closed with GATE_UNPROVEN.
    f.ok(
        "WorkbenchUpdateSettings",
        json!({ "groupEngineV2": true, "dispatchV4": true, "executionV4": true, "executionV5": false }),
    );
    let v5_off_gate = f.call(
        "WorkbenchSend",
        json!({
            "id": g_sess,
            "text": "后端负责。只修改 Sources/TodoNotchCore/DesktopNavigationRules.swift。MODE_VALID_IMPL",
            "intentId": new_uuid(),
            "workspacePaths": ["Sources/TodoNotchCore/DesktopNavigationRules.swift"],
            "workspacePolicy": {
                "write_scope_globs": ["Sources/TodoNotchCore/DesktopNavigationRules.swift"],
                "forbidden_patterns": [],
                "objective_gates": [{ "CommandExit": { "gate_id": "interface-check", "expected": 0 } }],
                "max_total_tokens": null
            }
        }),
    );
    assert_eq!(v5_off_gate["ok"], false, "{v5_off_gate}");
    assert!(v5_off_gate["error"].as_str().unwrap_or("").contains("GATE_UNPROVEN"), "{v5_off_gate}");

    // 2. Enable executionV5=true: empty edit (MODE_NOOP) must fail both single-agent and group turns.
    f.ok("WorkbenchUpdateSettings", json!({ "executionV5": true }));
    let prompt_base = "后端开发负责。只修改 Sources/TodoNotchCore/DesktopNavigationRules.swift。在 DesktopNavigationRules 中增加 public static func codexThreadURL(sessionId: String) -> URL?，只接受完整 UUID，保留大小写，生成 codex://threads/ 链接。";

    f.ok(
        "WorkbenchSend",
        json!({
            "id": b_sess,
            "text": format!("{prompt_base} MODE_NOOP"),
            "intentId": new_uuid(),
            "workspacePolicy": {
                "write_scope_globs": ["Sources/TodoNotchCore/DesktopNavigationRules.swift"],
                "forbidden_patterns": [],
                "objective_gates": [],
                "max_total_tokens": null
            }
        }),
    );
    os_proc::wait_until(
        || {
            f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == b_sess)
                .is_some_and(|s| s["status"] == "failed")
        },
        Duration::from_secs(7),
        "single-agent empty edit rejected",
    )
    .unwrap();
    let direct_acc: Option<String> = f.db().query_row(
        "SELECT json_extract(config_json,'$.acceptance.requiresMutation') FROM swarm_direct_turns ORDER BY started_ms DESC LIMIT 1",
        [],
        |r| Ok(r.get::<_, Option<i64>>(0)?.map(|v| v.to_string())),
    ).unwrap();
    assert_eq!(direct_acc.as_deref(), Some("1"));

    // Group MODE_NOOP & MODE_COMMENT_SPOOF must both fail closed with zero workspace mutation.
    for tag in ["MODE_NOOP", "MODE_COMMENT_SPOOF"] {
        f.ok(
            "WorkbenchSend",
            json!({
                "id": g_sess,
                "text": format!("{prompt_base} {tag}"),
                "intentId": new_uuid(),
                "workspacePaths": ["Sources/TodoNotchCore/DesktopNavigationRules.swift"],
                "workspacePolicy": {
                    "write_scope_globs": ["Sources/TodoNotchCore/DesktopNavigationRules.swift"],
                    "forbidden_patterns": [],
                    "objective_gates": [{ "CommandExit": { "gate_id": "interface-check", "expected": 0 } }],
                    "max_total_tokens": null
                }
            }),
        );
        os_proc::wait_until(
            || {
                f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|s| s["id"] == g_sess)
                    .is_some_and(|s| s["status"] == "failed")
            },
            Duration::from_secs(7),
            "group invalid edit rejected",
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(f.project.join("Sources/TodoNotchCore/DesktopNavigationRules.swift")).unwrap(),
            base_swift
        );
    }

    // 3. Valid declaration passes interface-check, merges atomically, and records frozen acceptance + receipt.
    f.ok(
        "WorkbenchSend",
        json!({
            "id": g_sess,
            "text": format!("{prompt_base} MODE_VALID_IMPL"),
            "intentId": new_uuid(),
            "workspacePaths": ["Sources/TodoNotchCore/DesktopNavigationRules.swift"],
            "workspacePolicy": {
                "write_scope_globs": ["Sources/TodoNotchCore/DesktopNavigationRules.swift"],
                "forbidden_patterns": [],
                "objective_gates": [{ "CommandExit": { "gate_id": "interface-check", "expected": 0 } }],
                "max_total_tokens": null
            }
        }),
    );
    os_proc::wait_until(
        || {
            f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == g_sess)
                .is_some_and(|s| s["status"] == "done")
        },
        Duration::from_secs(7),
        "group valid implementation merged",
    )
    .unwrap();
    let merged = fs::read_to_string(f.project.join("Sources/TodoNotchCore/DesktopNavigationRules.swift")).unwrap();
    assert!(merged.contains("codexThreadURL(sessionId: String) -> URL?"));
    let (valid_turn_id, turn_status, acc_json): (String, String, String) = f.db().query_row(
        "SELECT id, status, json_extract(config_snapshot_json,'$.acceptance') FROM swarm_group_turns ORDER BY started_at_ms DESC LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).unwrap();
    assert_eq!(turn_status, "completed");
    let parsed_acc: Value = serde_json::from_str(&acc_json).unwrap();
    assert_eq!(parsed_acc["requiresMutation"], true);
    assert_eq!(parsed_acc["swiftBoundary"]["funcName"], "codexThreadURL");

    // 4. Subsequent verification-only turn on the merged file reuses the passing receipt with 0 worker runs.
    let runs_before: i64 = f.db().query_row("SELECT COUNT(*) FROM swarm_turn_runs", [], |r| r.get(0)).unwrap();
    f.ok(
        "WorkbenchSend",
        json!({
            "id": g_sess,
            "text": "验证授权文件",
            "intentId": new_uuid(),
            "workspacePaths": ["Sources/TodoNotchCore/DesktopNavigationRules.swift"],
            "workspacePolicy": {
                "write_scope_globs": ["Sources/TodoNotchCore/DesktopNavigationRules.swift"],
                "forbidden_patterns": [],
                "objective_gates": [{ "CommandExit": { "gate_id": "interface-check", "expected": 0 } }],
                "max_total_tokens": null
            }
        }),
    );
    os_proc::wait_until(
        || {
            f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == g_sess)
                .is_some_and(|s| s["status"] == "done")
        },
        Duration::from_secs(7),
        "verification-only receipt reuse settled",
    )
    .unwrap();
    let runs_after: i64 = f.db().query_row("SELECT COUNT(*) FROM swarm_turn_runs", [], |r| r.get(0)).unwrap();
    assert_eq!(runs_after, runs_before);
    let reused_from: Option<String> = f.db().query_row(
        "SELECT json_extract(telemetry_json,'$.verification.reusedFrom') FROM swarm_group_messages WHERE sender_name='宿主验证' ORDER BY seq DESC LIMIT 1",
        [],
        |r| r.get(0),
    ).unwrap();
    assert_eq!(reused_from.as_deref(), Some(valid_turn_id.as_str()));
}

#[test]
fn v5_phase2_covers_out_of_scope_replace_run_v3_staging_legacy_pass_and_toggle_reuse() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json
req = json.loads(sys.stdin.read())
p = req.get("prompt", "")
bot_id = req["bot"]["id"]
path = "Sources/TodoNotchCore/DesktopNavigationRules.swift"
other = "Sources/TodoNotchCore/Other.swift"
tags = ["MODE_NOOP", "MODE_OUT_OF_SCOPE", "MODE_COMMENT_SPOOF", "MODE_VALID_IMPL", "MODE_LEGACY_PASS"]
mode = max(tags, key=lambda t: p.rfind(t))

if bot_id == "reviewer":
    print(json.dumps({"ok": True, "text": "只读复核完成。\n{\"reviewedFiles\":[\"" + path + "\"]}", "telemetry": {"usage": {"inputTokens": 40, "outputTokens": 10, "totalTokens": 50}, "steps": {"value": 1, "unit": "turn"}, "totalToolCalls": 1}}))
    sys.exit(0)

if mode == "MODE_LEGACY_PASS" and bot_id == "standby-writer":
    print(json.dumps({"ok": True, "text": "[PASS]", "telemetry": {"usage": {"inputTokens": 30, "outputTokens": 5, "totalTokens": 35}, "steps": {"value": 1, "unit": "turn"}, "totalToolCalls": 0}}))
    sys.exit(0)

if mode == "MODE_NOOP":
    txt = "无需修改。"
elif mode == "MODE_OUT_OF_SCOPE":
    with open(other, "w") as f:
        f.write("public enum Other { static let x = 1 }\n")
    txt = "已修改。\n{\"modifiedFiles\":[\"" + other + "\"]}"
elif mode == "MODE_COMMENT_SPOOF":
    with open(path, "a") as f:
        f.write("\n// public static func codexThreadURL(sessionId: String) -> URL? { nil }\n")
    txt = "已完成。\n{\"modifiedFiles\":[\"" + path + "\"]}"
else:
    with open(path, "r") as f:
        src = f.read()
    if "codexThreadURL" not in src:
        src = src.replace(
            "}\n",
            "    public static func codexThreadURL(sessionId: String) -> URL? {\n        guard UUID(uuidString: sessionId) != nil else { return nil }\n        return URL(string: \"codex://threads/\\(sessionId)\")\n    }\n}\n",
            1,
        )
        with open(path, "w") as f:
            f.write(src)
    txt = "已完成。\n{\"modifiedFiles\":[\"" + path + "\"]}"

print(json.dumps({
    "ok": True,
    "text": txt,
    "telemetry": {"usage": {"inputTokens": 80, "outputTokens": 20, "totalTokens": 100}, "steps": {"value": 1, "unit": "turn"}, "totalToolCalls": 1}
}))
'
"#;
    let f = Fixture::new(worker_script);
    fs::create_dir_all(f.project.join("Sources/TodoNotchCore")).unwrap();
    fs::create_dir_all(f.project.join("Tests/TodoNotchTests")).unwrap();
    let pkg = "// swift-tools-version: 6.0\nimport PackageDescription\nlet package = Package(name: \"TodoNotch\", targets: [.target(name: \"TodoNotchCore\"), .testTarget(name: \"TodoNotchTests\", dependencies: [\"TodoNotchCore\"])])\n";
    let base_swift = "import Foundation\npublic enum DesktopNavigationRules {\n    public static func codexURL(nativeId: String) -> URL? { nil }\n}\n";
    let base_other = "public enum Other {}\n";
    let base_test = "import XCTest\nfinal class DesktopNavigationTests: XCTestCase { func testSmoke() {} }\n";
    fs::write(f.project.join("Package.swift"), pkg).unwrap();
    fs::write(f.project.join("Sources/TodoNotchCore/DesktopNavigationRules.swift"), base_swift).unwrap();
    fs::write(f.project.join("Sources/TodoNotchCore/Other.swift"), base_other).unwrap();
    fs::write(f.project.join("Tests/TodoNotchTests/DesktopNavigationTests.swift"), base_test).unwrap();

    for (id, name, mode, prompt) in [
        ("backend", "后端", "agent", "负责后端与导航规则"),
        ("standby-writer", "前端", "agent", "负责前端样式"),
        ("reviewer", "测试", "plan", "只读复核与测试"),
    ] {
        f.ok(
            "WorkbenchCreateBot",
            json!({
                "bot": {
                    "id": id,
                    "name": name,
                    "agent": "pi",
                    "enabled": true,
                    "routingPrompt": prompt,
                    "permissionMode": mode,
                    "seatbeltProfile": if mode == "agent" { "workspace_write" } else { "read_only" }
                }
            }),
        );
    }
    let proj_id = f.ok(
        "WorkbenchAddProject",
        json!({ "workspace": f.project, "workspaceIdentity": f.project_identity() }),
    )["createdId"].as_str().unwrap().to_owned();
    let gid = f.ok(
        "WorkbenchCreateGroup",
        json!({ "group": { "name": "V5P2EdgeGrp", "ownerId": "backend", "memberIds": ["standby-writer", "reviewer"], "projectId": proj_id } }),
    )["createdId"].as_str().unwrap().to_owned();
    let g_sess = f.ok(
        "WorkbenchCreateSession",
        json!({ "kind": "group", "targetId": gid }),
    )["createdId"].as_str().unwrap().to_owned();

    let prompt_base = "修复 Sources/TodoNotchCore/DesktopNavigationRules.swift，在 DesktopNavigationRules 中增加 public static func codexThreadURL(sessionId: String) -> URL?，生成codex://threads/链接。";

    // 1. AC-08 out-of-scope write inside sandbox must fail closed with zero workspace mutation.
    f.ok("WorkbenchUpdateSettings", json!({ "groupEngineV2": true, "dispatchV4": true, "executionV4": true, "executionV5": true }));
    f.ok(
        "WorkbenchSend",
        json!({
            "id": g_sess,
            "text": format!("@backend {prompt_base} MODE_OUT_OF_SCOPE"),
            "intentId": new_uuid(),
            "workspacePaths": ["Sources/TodoNotchCore/DesktopNavigationRules.swift"],
            "workspacePolicy": {
                "write_scope_globs": ["Sources/TodoNotchCore/**"],
                "forbidden_patterns": [],
                "objective_gates": [],
                "max_total_tokens": null
            }
        }),
    );
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "failed"),
        Duration::from_secs(7),
        "AC-08 out-of-scope rejected",
    ).unwrap();
    assert_eq!(fs::read_to_string(f.project.join("Sources/TodoNotchCore/Other.swift")).unwrap(), base_other);
    let (failed_turn_id, prot_count): (String, i64) = f.db().query_row(
        "SELECT id, (SELECT COUNT(*) FROM json_each(config_snapshot_json,'$.acceptance.protectedFiles')) FROM swarm_group_turns ORDER BY started_at_ms DESC LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ).unwrap();
    // Package.swift + 1 test file = 2 (no APFS Tests/tests duplication!)
    assert_eq!(prot_count, 2);

    // 2. replaceRun (PatchOnly) with MODE_COMMENT_SPOOF must ALSO fail acceptance (not bypass via PatchOnly).
    let failed_run_id: String = f.db().query_row(
        "SELECT run_id FROM swarm_turn_runs WHERE turn_id=?1 ORDER BY rowid DESC LIMIT 1",
        [&failed_turn_id],
        |r| r.get(0),
    ).unwrap();
    f.ok(
        "ReplaceRun",
        json!({
            "groupId": gid,
            "turnId": failed_turn_id,
            "runId": failed_run_id,
            "botId": "backend",
            "expectedSlotEpoch": 1,
            "revisedTask": format!("{prompt_base} MODE_COMMENT_SPOOF")
        }),
    );
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "failed"),
        Duration::from_secs(7),
        "replaceRun comment spoof rejected",
    ).unwrap();
    let replaced_status: String = f.db().query_row(
        "SELECT json_extract(terminal_receipt_json,'$.status') FROM swarm_turn_runs WHERE turn_id=?1 ORDER BY slot_epoch DESC LIMIT 1",
        [&failed_turn_id],
        |r| r.get(0),
    ).unwrap();
    assert_eq!(replaced_status, "failed");

    // 3. !executionV4 && executionV5 (v3 multi-member staging overlay) empty edit must settle turn & writer run to 'failed' (never 'partial') and record 宿主验证.
    f.ok("WorkbenchUpdateSettings", json!({ "groupEngineV2": true, "dispatchV4": false, "executionV4": false, "executionV5": true }));
    f.ok(
        "WorkbenchSend",
        json!({
            "id": g_sess,
            "text": format!("@backend @standby-writer {prompt_base} MODE_NOOP"),
            "intentId": new_uuid(),
            "workspacePaths": ["Sources/TodoNotchCore/DesktopNavigationRules.swift"],
            "workspacePolicy": {
                "write_scope_globs": ["Sources/TodoNotchCore/DesktopNavigationRules.swift"],
                "forbidden_patterns": [],
                "objective_gates": [],
                "max_total_tokens": null
            }
        }),
    );
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "failed"),
        Duration::from_secs(7),
        "v3 staging empty edit rejected",
    ).unwrap();
    let (v3_turn_id, v3_turn_status): (String, String) = f.db().query_row(
        "SELECT id, status FROM swarm_group_turns ORDER BY started_at_ms DESC LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ).unwrap();
    assert_eq!(v3_turn_status, "failed");
    let v3_verify_msgs: i64 = f.db().query_row(
        "SELECT COUNT(*) FROM swarm_group_messages WHERE turn_id=?1 AND sender_name='宿主验证' AND msg_kind='error'",
        [&v3_turn_id],
        |r| r.get(0),
    ).unwrap();
    assert_eq!(v3_verify_msgs, 1);

    // 4. Legacy broadcast (groupEngineV2=false, executionV5=true): standby-writer replies [PASS] while backend edits validly -> must succeed!
    f.ok("WorkbenchUpdateSettings", json!({ "groupEngineV2": false, "dispatchV4": false, "executionV4": false, "executionV5": true }));
    f.ok(
        "WorkbenchSend",
        json!({
            "id": g_sess,
            "text": format!("{prompt_base} MODE_LEGACY_PASS"),
            "intentId": new_uuid(),
            "workspacePaths": ["Sources/TodoNotchCore/DesktopNavigationRules.swift"],
            "workspacePolicy": {
                "write_scope_globs": ["Sources/TodoNotchCore/DesktopNavigationRules.swift"],
                "forbidden_patterns": [],
                "objective_gates": [],
                "max_total_tokens": null
            }
        }),
    );
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "done"),
        Duration::from_secs(7),
        "legacy broadcast with [PASS] sibling succeeded",
    ).unwrap();
    let expected_merged = fs::read_to_string(f.project.join("Sources/TodoNotchCore/DesktopNavigationRules.swift")).unwrap();
    assert!(expected_merged.contains("codexThreadURL"));

    // 5. completed_work cross-turn deduplication across executionV5=false -> true toggle (json_remove compatibility).
    fs::write(f.project.join("Sources/TodoNotchCore/DesktopNavigationRules.swift"), base_swift).unwrap();
    let target_sha = sha256_hex(expected_merged.as_bytes());
    f.ok("WorkbenchUpdateSettings", json!({ "groupEngineV2": true, "dispatchV4": true, "executionV4": true, "executionV5": false }));
    let exact_req = json!({
        "id": g_sess,
        "text": format!("{prompt_base} MODE_VALID_IMPL"),
        "workspacePaths": ["Sources/TodoNotchCore/DesktopNavigationRules.swift"],
        "workspacePolicy": {
            "write_scope_globs": ["Sources/TodoNotchCore/DesktopNavigationRules.swift"],
            "forbidden_patterns": [],
            "objective_gates": [{
                "FileSha256": {
                    "path": "Sources/TodoNotchCore/DesktopNavigationRules.swift",
                    "sha256": target_sha
                }
            }],
            "max_total_tokens": null
        }
    });
    let mut first_req = exact_req.clone();
    first_req["intentId"] = json!(new_uuid());
    f.ok("WorkbenchSend", first_req);
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "done"),
        Duration::from_secs(7),
        "v4 exact-sha turn settled",
    ).unwrap();
    let runs_before_reuse: i64 = f.db().query_row("SELECT COUNT(*) FROM swarm_turn_runs", [], |r| r.get(0)).unwrap();
    f.ok("WorkbenchUpdateSettings", json!({ "executionV5": true }));
    let mut second_req = exact_req;
    second_req["intentId"] = json!(new_uuid());
    f.ok("WorkbenchSend", second_req);
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "done"),
        Duration::from_secs(7),
        "v5 completed_work reuse across toggle settled",
    ).unwrap();
    let runs_after_reuse: i64 = f.db().query_row("SELECT COUNT(*) FROM swarm_turn_runs", [], |r| r.get(0)).unwrap();
    assert_eq!(runs_after_reuse, runs_before_reuse, "completed_work must reuse across executionV5 toggle with 0 new worker runs");
}

#[test]
fn v5_phase3_open_structured_edit_and_minimal_repair_and_fallback() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json, os, pathlib
req = json.loads(sys.stdin.read())
p = req.get("prompt", "")
light = req.get("lightRequest")
has_bridge = "mcpBridge" in req

# Track per-cwd call count via SWARM_DATA_DIR/mock-calls.txt so repair turns see attempt 2.
data_dir = os.environ.get("SWARM_DATA_DIR", "/tmp")
log_file = pathlib.Path(data_dir) / "mock-phase3-log.jsonl"
count_file = pathlib.Path(data_dir) / "mock-phase3-count.txt"
prev = int(count_file.read_text()) if count_file.exists() else 0
cur = prev + 1
count_file.write_text(str(cur))

def emit(ok_text, inp, outp, think=0, cache=0):
    tot = inp + outp
    tr = {
        "granularity": "response",
        "elapsedMs": 120,
        "partial": False,
        "hostPromptBytes": len(p.encode("utf-8")),
        "adapterPromptBytes": len(p.encode("utf-8")),
        "promptRepeatBytes": 0,
        "repeatedQueryPrefixBytes": 0,
        "responses": [{
            "atMs": 110,
            "failed": False,
            "usage": {"inputTokens": inp, "cacheReadTokens": cache, "cacheWriteTokens": 0, "outputTokens": outp, "thinkingTokens": think, "totalTokens": tot}
        }],
        "calls": []
    }
    rec = {"seq": cur, "light": light, "hasBridge": has_bridge, "promptBytes": len(p.encode("utf-8")), "hasRepair": "上次候选未通过宿主校验" in p}
    with open(log_file, "a") as lf:
        lf.write(json.dumps(rec, ensure_ascii=False) + "\n")
    print(json.dumps({
        "ok": True,
        "text": ok_text,
        "tokensUsed": tot,
        "telemetry": {
            "sdkSetupMs": 20,
            "providerCallMs": 100,
            "promptBytes": len(p.encode("utf-8")),
            "totalToolCalls": 0,
            "steps": {"value": 1, "unit": "call" if light else "turn"},
            "usage": {"inputTokens": inp, "cacheReadTokens": cache, "cacheWriteTokens": 0, "outputTokens": outp, "thinkingTokens": think, "totalTokens": tot},
            "traceV5": tr
        }
    }))

if light == "proposal":
    assert not has_bridge, "light proposal must not receive mcpBridge"
    if "MODE_REPAIR_OK" in p:
        if "上次候选未通过宿主校验" not in p:
            # First try: missing public modifier (retryable P2 failure).
            emit(json.dumps({"operation":"insert_after","anchorId":"A1","content":"    static func codexThreadURL(sessionId: String) -> URL? { nil }","reason":"初试缺修饰符"}), 600, 120, 20, 100)
        else:
            emit(json.dumps({"operation":"insert_after","anchorId":"A1","content":"    public static func codexThreadURL(sessionId: String) -> URL? {\n        guard UUID(uuidString: sessionId) != nil else { return nil }\n        return URL(string: \"codex://threads/\\(sessionId)\")\n    }","reason":"补齐公开静态签名"}), 700, 150, 30, 200)
    elif "MODE_DOUBLE_FAIL" in p:
        emit(json.dumps({"operation":"insert_after","anchorId":"A1","content":"    // public static func codexThreadURL(sessionId: String) -> URL? { nil }","reason":"仅注释冒充"}), 500, 100, 10, 0)
    else:
        emit(json.dumps({"operation":"insert_after","anchorId":"A1","content":"    public static func codexThreadURL(sessionId: String) -> URL? {\n        guard UUID(uuidString: sessionId) != nil else { return nil }\n        return URL(string: \"codex://threads/\\(sessionId)\")\n    }","reason":"单次结构化新增方法"}), 550, 130, 25, 0)
else:
    emit("原生回退完成。\n{\"modifiedFiles\":[]}", 900, 80, 0, 0)
'
"#;
    let f = Fixture::new(worker_script);
    fs::create_dir_all(f.project.join("Sources/TodoNotchCore")).unwrap();
    fs::create_dir_all(f.project.join("Tests/TodoNotchTests")).unwrap();
    let pkg = "// swift-tools-version: 6.0\nimport PackageDescription\nlet package = Package(name: \"TodoNotch\", targets: [.target(name: \"TodoNotchCore\"), .testTarget(name: \"TodoNotchTests\", dependencies: [\"TodoNotchCore\"])])\n";
    let base_swift = "import Foundation\n\npublic enum DesktopNavigationRules {\n    public static func codexURL(nativeId: String) -> URL? {\n        return URL(string: \"codex://automations/\\(nativeId)\")\n    }\n\n    public static func detailMatches(_ url: URL, nativeId: String) -> Bool {\n        return url.path == \"/sidecars/\\(nativeId)\"\n    }\n}\n";
    let base_test = "import XCTest\nfinal class DesktopNavigationTests: XCTestCase { func testSmoke() {} }\n";
    fs::write(f.project.join("Package.swift"), pkg).unwrap();
    fs::write(f.project.join("Sources/TodoNotchCore/DesktopNavigationRules.swift"), base_swift).unwrap();
    fs::write(f.project.join("Tests/TodoNotchTests/DesktopNavigationTests.swift"), base_test).unwrap();

    f.ok(
        "WorkbenchCreateBot",
        json!({
            "bot": {
                "id": "backend",
                "name": "后端",
                "agent": "pi",
                "model": "deepseek/deepseek-flash",
                "reasoningEffort": "low",
                "enabled": true,
                "routingPrompt": "负责后端与导航规则",
                "permissionMode": "agent",
                "seatbeltProfile": "workspace_write",
                "lightweightV4": true,
                "controlledEditsV4": true
            }
        }),
    );
    let proj_id = f.ok(
        "WorkbenchAddProject",
        json!({ "workspace": f.project, "workspaceIdentity": f.project_identity() }),
    )["createdId"].as_str().unwrap().to_owned();
    let gid = f.ok(
        "WorkbenchCreateGroup",
        json!({ "group": { "name": "V5P3Group", "ownerId": "backend", "memberIds": [], "projectId": proj_id } }),
    )["createdId"].as_str().unwrap().to_owned();
    let g_sess = f.ok(
        "WorkbenchCreateSession",
        json!({ "kind": "group", "targetId": gid }),
    )["createdId"].as_str().unwrap().to_owned();

    let target_rel = "Sources/TodoNotchCore/DesktopNavigationRules.swift";
    let base_prompt = "后端开发负责。只修改 Sources/TodoNotchCore/DesktopNavigationRules.swift。在 DesktopNavigationRules 中增加 public static func codexThreadURL(sessionId: String) -> URL?，只接受完整 UUID，保留大小写，生成 codex://threads/ 链接。";
    let iface_policy = json!({
        "write_scope_globs": [target_rel],
        "forbidden_patterns": [],
        "objective_gates": [{ "CommandExit": { "gate_id": "interface-check", "expected": 0 } }],
        "max_total_tokens": null
    });

    // 1. executionV5=true: 1-shot open structured edit succeeds via lightRequest=proposal (L2 / controlled, 0 tools).
    f.ok("WorkbenchUpdateSettings", json!({ "groupEngineV2": true, "dispatchV4": true, "executionV4": true, "executionV5": true }));
    let send_1_intent = new_uuid();
    f.ok("WorkbenchSend", json!({
        "id": g_sess,
        "text": base_prompt,
        "intentId": send_1_intent,
        "workspacePaths": [target_rel],
        "workspacePolicy": iface_policy
    }));
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "done"),
        Duration::from_secs(7),
        "phase3 1-shot open structured edit settled",
    ).unwrap();
    let merged_1 = fs::read_to_string(f.project.join(target_rel)).unwrap();
    assert!(merged_1.contains("codexThreadURL(sessionId: String) -> URL?"));
    let (strategy, level, total_tok): (String, String, i64) = f.db().query_row(
        "SELECT json_extract(telemetry_json,'$.executionStrategy'), json_extract(telemetry_json,'$.executionLevel'), json_extract(telemetry_json,'$.usage.totalTokens') FROM swarm_group_messages WHERE sender_bot_id='backend' AND msg_kind='progress' ORDER BY seq DESC LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).unwrap();
    assert_eq!(strategy, "controlled");
    assert_eq!(level, "L2");
    assert_eq!(total_tok, 680);

    // Same intentId replay is idempotent (0 new worker runs).
    let runs_after_1: i64 = f.db().query_row("SELECT COUNT(*) FROM swarm_turn_runs", [], |r| r.get(0)).unwrap();
    f.ok("WorkbenchSend", json!({
        "id": g_sess,
        "text": base_prompt,
        "intentId": send_1_intent,
        "workspacePaths": [target_rel],
        "workspacePolicy": iface_policy
    }));
    let runs_after_replay: i64 = f.db().query_row("SELECT COUNT(*) FROM swarm_turn_runs", [], |r| r.get(0)).unwrap();
    assert_eq!(runs_after_replay, runs_after_1);

    // 2. Single minimal error feedback repair succeeds and merges both responses' 6-dim usage + traceV5.
    fs::write(f.project.join(target_rel), base_swift).unwrap();
    f.ok("WorkbenchSend", json!({
        "id": g_sess,
        "text": format!("{base_prompt} MODE_REPAIR_OK"),
        "intentId": new_uuid(),
        "workspacePaths": [target_rel],
        "workspacePolicy": iface_policy
    }));
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "done"),
        Duration::from_secs(7),
        "phase3 single repair edit settled",
    ).unwrap();
    let (rep_tok, rep_steps, rep_cache, rep_think): (i64, i64, i64, i64) = f.db().query_row(
        "SELECT json_extract(telemetry_json,'$.usage.totalTokens'), json_extract(telemetry_json,'$.steps.value'), json_extract(telemetry_json,'$.usage.cacheReadTokens'), json_extract(telemetry_json,'$.usage.thinkingTokens') FROM swarm_group_messages WHERE sender_bot_id='backend' AND msg_kind='progress' ORDER BY seq DESC LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    ).unwrap();
    assert_eq!(rep_tok, 720 + 850);
    assert_eq!(rep_steps, 2);
    assert_eq!(rep_cache, 300);
    assert_eq!(rep_think, 50);
    let rep_trace_count: i64 = f.db().query_row(
        "SELECT json_array_length(payload_json,'$.telemetry.traceV5.responses') FROM swarm_events WHERE kind='finished' ORDER BY id DESC LIMIT 1",
        [],
        |r| r.get(0),
    ).unwrap();
    assert_eq!(rep_trace_count, 2);

    // 3. Double failure caps at 2 lightweight calls, blocks merge (0 bytes written), records full usage & 宿主验证 error.
    fs::write(f.project.join(target_rel), base_swift).unwrap();
    f.ok("WorkbenchSend", json!({
        "id": g_sess,
        "text": format!("{base_prompt} MODE_DOUBLE_FAIL"),
        "intentId": new_uuid(),
        "workspacePaths": [target_rel],
        "workspacePolicy": iface_policy
    }));
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "failed"),
        Duration::from_secs(7),
        "phase3 double fail rejected",
    ).unwrap();
    assert_eq!(fs::read_to_string(f.project.join(target_rel)).unwrap(), base_swift);
    let fail_tok: i64 = f.db().query_row(
        "SELECT json_extract(telemetry_json,'$.usage.totalTokens') FROM swarm_group_messages WHERE sender_bot_id='backend' AND msg_kind='progress' ORDER BY seq DESC LIMIT 1",
        [],
        |r| r.get(0),
    ).unwrap();
    assert_eq!(fail_tok, 1200);
    let fail_verify_cnt: i64 = f.db().query_row(
        "SELECT COUNT(*) FROM swarm_group_messages WHERE sender_name='宿主验证' AND msg_kind='error' AND json_extract(telemetry_json,'$.verification.diagnostic') LIKE '%codexThreadURL%'",
        [],
        |r| r.get(0),
    ).unwrap();
    assert!(fail_verify_cnt >= 1, "double fail must write 宿主验证 error receipt");

    // 4. Missing objective proof (no symbol_rules, no non-interface gate) falls back cleanly to native CLI (0 lightweight calls).
    let log_lines = |p: &Path| fs::read_to_string(p).unwrap_or_default().lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).collect::<Vec<_>>();
    let log_path = f.data.join("mock-phase3-log.jsonl");
    let before_fb = log_lines(&log_path).len();
    f.ok("WorkbenchSend", json!({
        "id": g_sess,
        "text": "后端开发负责。只修改 Sources/TodoNotchCore/DesktopNavigationRules.swift，优化一下注释可读性。",
        "intentId": new_uuid(),
        "workspacePaths": [target_rel],
        "workspacePolicy": {
            "write_scope_globs": [target_rel],
            "forbidden_patterns": [],
            "objective_gates": [],
            "max_total_tokens": null
        }
    }));
    os_proc::wait_until(
        || log_lines(&log_path).len() > before_fb,
        Duration::from_secs(7),
        "phase3 fallback native call invoked",
    ).unwrap();
    assert!(log_lines(&log_path)[before_fb]["light"].is_null());

    // 5. executionV5=false disables open-v5 structured editing and falls back cleanly to native CLI.
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] != "running"),
        Duration::from_secs(7),
        "previous turn settled before toggling executionV5 off",
    ).unwrap();
    f.ok("WorkbenchUpdateSettings", json!({ "executionV5": false }));
    let before_off = log_lines(&log_path).len();
    f.ok("WorkbenchSend", json!({
        "id": g_sess,
        "text": base_prompt,
        "intentId": new_uuid(),
        "workspacePaths": [target_rel],
        "workspacePolicy": {
            "write_scope_globs": [target_rel],
            "forbidden_patterns": [],
            "objective_gates": [],
            "max_total_tokens": null
        }
    }));
    os_proc::wait_until(
        || log_lines(&log_path).len() > before_off,
        Duration::from_secs(7),
        "executionV5=false native fallback invoked",
    ).unwrap();
    assert!(log_lines(&log_path)[before_off]["light"].is_null());
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] != "running"),
        Duration::from_secs(7),
        "executionV5=false fallback turn settled",
    ).unwrap();
}

#[test]
fn v5_phase4_shared_evidence_cache_light_attachment_qa_and_light_review() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json, os, pathlib
req = json.loads(sys.stdin.read())
p = req.get("prompt", "")
light = req.get("lightRequest")
has_bridge = "mcpBridge" in req

data_dir = os.environ.get("SWARM_DATA_DIR", "/tmp")
log_file = pathlib.Path(data_dir) / "mock-phase4-log.jsonl"
cnt_file = pathlib.Path(data_dir) / "mock-phase4-cnt.txt"
prev = int(cnt_file.read_text()) if cnt_file.exists() else 0
cur = prev + 1
cnt_file.write_text(str(cur))

def emit(ok_text, inp, outp, think=0, cache=0):
    tot = inp + outp
    tr = {
        "granularity": "response",
        "elapsedMs": 80,
        "partial": False,
        "hostPromptBytes": len(p.encode("utf-8")),
        "adapterPromptBytes": len(p.encode("utf-8")),
        "promptRepeatBytes": 0,
        "repeatedQueryPrefixBytes": 0,
        "responses": [{
            "atMs": 70,
            "failed": False,
            "usage": {"inputTokens": inp, "cacheReadTokens": cache, "cacheWriteTokens": 0, "outputTokens": outp, "thinkingTokens": think, "totalTokens": tot}
        }],
        "calls": []
    }
    rec = {"seq": cur, "light": light, "hasBridge": has_bridge, "promptBytes": len(p.encode("utf-8")), "hasExtra": "EXTRA FILE" in p, "hasTail": "22:00-08:30" in p}
    with open(log_file, "a") as lf:
        lf.write(json.dumps(rec, ensure_ascii=False) + "\n")
    print(json.dumps({
        "ok": True,
        "text": ok_text,
        "tokensUsed": tot,
        "telemetry": {
            "sdkSetupMs": 15,
            "providerCallMs": 65,
            "promptBytes": len(p.encode("utf-8")),
            "totalToolCalls": 0,
            "steps": {"value": 1, "unit": "call" if light else "turn"},
            "usage": {"inputTokens": inp, "cacheReadTokens": cache, "cacheWriteTokens": 0, "outputTokens": outp, "thinkingTokens": think, "totalTokens": tot},
            "traceV5": tr
        }
    }))

if light == "review":
    assert not has_bridge, "light review must not receive mcpBridge"
    if "MODE_DOUBLE_NEED_READ" in p:
        emit(json.dumps({"needRead": ["Sources/TodoNotchCore/Extra.swift"]}), 400, 30, 5, 0)
    elif "MODE_NEED_READ" in p and "EXTRA FILE" not in p:
        emit(json.dumps({"needRead": ["Sources/TodoNotchCore/Extra.swift"]}), 420, 40, 5, 0)
    elif "EXTRA FILE" in p:
        emit("补读后确认：Extra.swift 存在 helperOk。\n{\"reviewedFiles\":[\"Sources/TodoNotchCore/DesktopNavigationRules.swift\",\"Sources/TodoNotchCore/Extra.swift\"]}", 520, 60, 10, 100)
    else:
        emit("nil；true；5 分钟。\n{\"reviewedFiles\":[\"Sources/TodoNotchCore/DesktopNavigationRules.swift\"]}", 480, 55, 10, 0)
elif light == "answer":
    assert not has_bridge, "light answer must not receive mcpBridge"
    emit("每侧 30 pt；22:00-08:30。", 600, 45, 5, 0)
else:
    emit("原生回退完成。\n{\"modifiedFiles\":[]}", 950, 70, 0, 0)
'
"#;
    let f = Fixture::new(worker_script);
    fs::create_dir_all(f.project.join("Sources/TodoNotchCore")).unwrap();
    let nav_rel = "Sources/TodoNotchCore/DesktopNavigationRules.swift";
    let extra_rel = "Sources/TodoNotchCore/Extra.swift";
    fs::write(f.project.join(nav_rel), "import Foundation\npublic enum DesktopNavigationRules {\n    public static func codexThreadURL(sessionId: String) -> URL? { guard UUID(uuidString: sessionId) != nil else { return nil }; return URL(string: \"codex://threads/\\(sessionId)\") }\n}\n").unwrap();
    fs::write(f.project.join(extra_rel), "public enum Extra { public static let helperOk = true }\n").unwrap();

    // Put a ~6.5 KiB English README with tail facts past byte 2048 to prove <=8 KiB full retention.
    let filler = "Overview paragraph explaining desktop companion features without numbers.\n".repeat(70);
    let readme_text = format!(
        "# TodoNotch\n{filler}\n- Aligns flush with the notch (30pt side wings).\n- Sleep-aware 5-minute wake grace period.\n- Do-Not-Disturb default 22:00-08:30.\n"
    );
    let readme_path = f.project.join("README.md");
    fs::write(&readme_path, &readme_text).unwrap();
    let att = swarmbot::attachments::selected_file(&f.data, &readme_path).unwrap();

    f.ok("WorkbenchCreateBot", json!({
        "bot": {
            "id": "qa",
            "name": "质量",
            "agent": "pi",
            "model": "deepseek/deepseek-flash",
            "reasoningEffort": "low",
            "enabled": true,
            "routingPrompt": "独立只读审查与文档核对",
            "permissionMode": "plan",
            "lightweightV4": true
        }
    }));
    f.ok("WorkbenchCreateBot", json!({
        "bot": {
            "id": "chat-bot",
            "name": "闲聊",
            "agent": "pi",
            "model": "deepseek/deepseek-flash",
            "reasoningEffort": "low",
            "enabled": true,
            "routingPrompt": "纯对话问答",
            "permissionMode": "chat",
            "lightweightV4": true
        }
    }));
    let proj_id = f.ok("WorkbenchAddProject", json!({
        "workspace": f.project,
        "workspaceIdentity": f.project_identity()
    }))["createdId"].as_str().unwrap().to_owned();
    let gid = f.ok("WorkbenchCreateGroup", json!({
        "group": { "name": "V5P4Group", "ownerId": "qa", "memberIds": ["chat-bot"], "projectId": proj_id }
    }))["createdId"].as_str().unwrap().to_owned();
    let g_sess = f.ok("WorkbenchCreateSession", json!({
        "kind": "group", "targetId": gid
    }))["createdId"].as_str().unwrap().to_owned();

    f.ok("WorkbenchUpdateSettings", json!({
        "groupEngineV2": true,
        "nativeSessionV4": true,
        "contextV4": true,
        "dispatchV4": true,
        "executionV4": true,
        "executionV5": true
    }));

    let log_path = f.data.join("mock-phase4-log.jsonl");
    let read_logs = || -> Vec<Value> {
        fs::read_to_string(&log_path)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .collect()
    };

    // 1. Unnamed single-fact attachment query -> L0 host 0-Token reply with source line citation.
    f.ok("WorkbenchSend", json!({
        "id": g_sess,
        "text": "默认勿扰时段是多少？",
        "intentId": new_uuid(),
        "attachments": [att]
    }));
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "done"),
        Duration::from_secs(7),
        "L0 host attachment reply settled",
    ).unwrap();
    assert_eq!(read_logs().len(), 0, "L0 host reply must invoke 0 model calls");
    let l0_msg: String = f.db().query_row(
        "SELECT content_md FROM swarm_group_messages WHERE group_id=?1 AND sender_type='system' AND sender_name='宿主' ORDER BY seq DESC LIMIT 1",
        [&gid],
        |r| r.get(0),
    ).unwrap();
    assert!(l0_msg.contains("22:00-08:30") && l0_msg.contains("来源："), "got: {l0_msg}");

    // 2. Named @qa attachment QA -> L1 light (totalToolCalls=0, full <=8 KiB tail facts kept).
    let att2 = swarmbot::attachments::selected_file(&f.data, &readme_path).unwrap();
    f.ok("WorkbenchSend", json!({
        "id": g_sess,
        "text": "@qa 根据所附 README.md，回答浮窗两侧翼宽度和默认勿扰时段。",
        "intentId": new_uuid(),
        "attachments": [att2]
    }));
    os_proc::wait_until(
        || read_logs().len() == 1 && f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "done"),
        Duration::from_secs(7),
        "L1 light attachment QA settled",
    ).unwrap();
    let logs = read_logs();
    assert_eq!(logs[0]["light"], "answer");
    assert_eq!(logs[0]["hasTail"], true);

    // 3. @qa independent review with named file + needRead expansion -> 2 merged light calls + evidenceV5.
    f.ok("WorkbenchSend", json!({
        "id": g_sess,
        "text": "@qa 请独立只读审查 Sources/TodoNotchCore/DesktopNavigationRules.swift。MODE_NEED_READ",
        "intentId": new_uuid()
    }));
    os_proc::wait_until(
        || read_logs().len() == 3 && f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "done"),
        Duration::from_secs(7),
        "needRead single expansion settled",
    ).unwrap();
    let logs = read_logs();
    assert_eq!(logs[1]["light"], "review");
    assert_eq!(logs[2]["light"], "review");
    assert_eq!(logs[2]["hasExtra"], true);
    let (rev_strat, rev_action, rev_tok, rev_steps): (String, String, i64, i64) = f.db().query_row(
        "SELECT json_extract(telemetry_json,'$.executionStrategy'), json_extract(telemetry_json,'$.action'), json_extract(telemetry_json,'$.usage.totalTokens'), json_extract(telemetry_json,'$.steps.value') FROM swarm_group_messages WHERE sender_bot_id='qa' AND msg_kind='progress' ORDER BY seq DESC LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    ).unwrap();
    assert_eq!(rev_strat, "light");
    assert_eq!(rev_action, "review");
    assert_eq!(rev_tok, 460 + 580);
    assert_eq!(rev_steps, 2);

    // 4. Double needRead caps at 2 calls and fails closed (INCOMPLETE_REVIEW).
    f.ok("WorkbenchSend", json!({
        "id": g_sess,
        "text": "@qa 请独立只读审查 Sources/TodoNotchCore/DesktopNavigationRules.swift。MODE_DOUBLE_NEED_READ",
        "intentId": new_uuid()
    }));
    os_proc::wait_until(
        || read_logs().len() == 5 && f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "failed"),
        Duration::from_secs(7),
        "double needRead failed closed",
    ).unwrap();

    // 5. chat bot requested to review workspace files must NOT enter light review (0 workspace file read).
    f.ok("WorkbenchSend", json!({
        "id": g_sess,
        "text": "@chat-bot 请独立只读审查 Sources/TodoNotchCore/DesktopNavigationRules.swift。",
        "intentId": new_uuid()
    }));
    os_proc::wait_until(
        || read_logs().len() == 6 && f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] != "running"),
        Duration::from_secs(7),
        "chat bot review routed without light review",
    ).unwrap();
    assert!(read_logs()[5]["light"].is_null(), "chat bot must never receive workspace light review");

    // 6. executionV5=false disables L0 host_attachment_reply & lightRequest=review.
    f.ok("WorkbenchUpdateSettings", json!({ "executionV5": false }));
    let before_off = read_logs().len();
    f.ok("WorkbenchSend", json!({
        "id": g_sess,
        "text": "@qa 请独立只读审查 Sources/TodoNotchCore/DesktopNavigationRules.swift。",
        "intentId": new_uuid()
    }));
    os_proc::wait_until(
        || read_logs().len() > before_off && f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] != "running"),
        Duration::from_secs(7),
        "executionV5=false review fell back cleanly",
    ).unwrap();
    assert!(read_logs()[before_off]["light"].is_null());
}

#[test]
fn v5_phase4_mcp_12_concurrent_and_inplace_update_invalidation() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json, urllib.request, concurrent.futures, os
req = json.loads(sys.stdin.read())
bridge = req.get("mcpBridge")
if bridge:
    url = bridge["url"]
    tok = bridge["token"]
    def rpc(method, params, rid):
        body = json.dumps({"jsonrpc":"2.0","id":rid,"method":method,"params":params}).encode()
        r = urllib.request.Request(url, data=body, headers={"Authorization":"Bearer " + tok, "Content-Type":"application/json"})
        with urllib.request.urlopen(r, timeout=5) as resp:
            return json.loads(resp.read().decode())
    p = req.get("prompt", "")
    marker = "AFTER_UPDATE_MARKER_88" if "CHECK_UPDATED" in p else "INITIAL_MSG_MARKER_11"
    s1 = rpc("tools/call", {"name":"group_context_search","arguments":{"query": marker}}, 1)
    assert not s1["result"]["isError"], s1
    # Fire 12 concurrent group_context_read calls (first 6 use budget; check shared cache via parallel calls).
    with concurrent.futures.ThreadPoolExecutor(max_workers=12) as ex:
        futs = [ex.submit(rpc, "tools/call", {"name":"group_context_read","arguments":{"limit":4}}, i + 10) for i in range(12)]
        outs = [f.result() for f in futs]
    ok_cnt = sum(1 for o in outs if not o["result"]["isError"])
    assert ok_cnt == 5, f"expected 5 ok (6 max budget incl. 1 search), got {ok_cnt}"
    ok_text = "".join(o["result"]["content"][0]["text"] for o in outs if not o["result"]["isError"])
    assert marker in ok_text, f"stale cache! expected {marker} in {ok_text[:200]}"
    print(json.dumps({"ok": True, "text": f"MCP_OK:{marker}:ok={ok_cnt}", "tokensUsed": 100}))
else:
    print(json.dumps({"ok": True, "text": "NO_BRIDGE", "tokensUsed": 50}))
'
"#;
    let f = Fixture::new(worker_script);
    f.ok("WorkbenchCreateBot", json!({
        "bot": {
            "id": "qa", "name": "质量", "agent": "pi", "model": "deepseek/deepseek-flash",
            "reasoningEffort": "low", "enabled": true, "routingPrompt": "只读审查",
            "permissionMode": "plan", "seatbeltProfile": "read_only"
        }
    }));
    let gid = f.ok("WorkbenchCreateGroup", json!({
        "group": { "name": "McpCache", "ownerId": "qa", "memberIds": [] }
    }))["createdId"].as_str().unwrap().to_owned();
    let g_sess = f.ok("WorkbenchCreateSession", json!({ "kind": "group", "targetId": gid }))["createdId"].as_str().unwrap().to_owned();
    f.ok("WorkbenchUpdateSettings", json!({
        "groupEngineV2": true, "nativeSessionV4": true, "contextV4": true,
        "dispatchV4": true, "executionV4": true, "executionV5": true
    }));

    // Round 1: seed INITIAL_MSG_MARKER_11 and fire 12 concurrent MCP reads.
    f.ok("WorkbenchSend", json!({ "id": g_sess, "text": "@qa INITIAL_MSG_MARKER_11", "intentId": new_uuid() }));
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "done"),
        Duration::from_secs(7),
        "mcp round 1 settled",
    ).unwrap();

    // Mutate content_md IN PLACE (same max(seq) and count(*))!
    f.db().execute(
        "UPDATE swarm_group_messages SET content_md=replace(content_md,'INITIAL_MSG_MARKER_11','AFTER_UPDATE_MARKER_88') WHERE group_id=?1",
        [&gid],
    ).unwrap();

    // Round 2: must observe AFTER_UPDATE_MARKER_88 immediately (zero stale cache).
    f.ok("WorkbenchSend", json!({ "id": g_sess, "text": "@qa CHECK_UPDATED", "intentId": new_uuid() }));
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "done"),
        Duration::from_secs(7),
        "mcp round 2 settled after in-place UPDATE",
    ).unwrap();
    let last_reply: String = f.db().query_row(
        "SELECT content_md FROM swarm_group_messages WHERE group_id=?1 AND sender_bot_id='qa' ORDER BY seq DESC LIMIT 1",
        [&gid],
        |r| r.get(0),
    ).unwrap();
    assert!(last_reply.contains("MCP_OK:AFTER_UPDATE_MARKER_88"), "got: {last_reply}");
}

#[test]
fn v5_phase5_overlay_read_paths_fails_closed_without_base_fallback() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json, os, glob, time
req = json.loads(sys.stdin.read())
p = req.get("prompt", "")
bot_id = req.get("bot", {}).get("id", "")
light = req.get("lightRequest")
data_dir = os.environ.get("SWARM_DATA_DIR", "")
log_file = os.path.join(data_dir, "mock-p5-ov.jsonl")

def log(tag, extra=None):
    rec = {"bot": bot_id, "light": light, "tag": tag, "hasSecret": "BASE_SECRET_OLD_VALUE" in p, "hasUnsafe": "UNSAFE_PATH" in p}
    if extra: rec.update(extra)
    with open(log_file, "a") as lf:
        lf.write(json.dumps(rec, ensure_ascii=False) + "\n")

def emit(text, inp=300, outp=30):
    tot = inp + outp
    print(json.dumps({
        "ok": True,
        "text": text,
        "tokensUsed": tot,
        "telemetry": {
            "sdkSetupMs": 10, "providerCallMs": 20, "promptBytes": len(p.encode("utf-8")),
            "totalToolCalls": 0, "steps": {"value": 1, "unit": "call" if light else "turn"},
            "usage": {"inputTokens": inp, "cacheReadTokens": 0, "cacheWriteTokens": 0, "outputTokens": outp, "thinkingTokens": 0, "totalTokens": tot},
            "traceV5": {
                "granularity": "response", "elapsedMs": 30, "partial": False,
                "hostPromptBytes": len(p.encode("utf-8")), "adapterPromptBytes": len(p.encode("utf-8")),
                "promptRepeatBytes": 0, "repeatedQueryPrefixBytes": 0,
                "responses": [{"atMs": 25, "failed": False, "usage": {"inputTokens": inp, "cacheReadTokens": 0, "cacheWriteTokens": 0, "outputTokens": outp, "thinkingTokens": 0, "totalTokens": tot}}],
                "calls": []
            }
        }
    }))

if bot_id == "writer-ok":
    os.makedirs("Sources/TodoNotchCore", exist_ok=True)
    with open("Sources/TodoNotchCore/A.swift", "w") as f:
        f.write("public enum A { public static let v = 2 }\n")
    log("writer-ok")
    emit("updated\n{\"modifiedFiles\":[\"Sources/TodoNotchCore/A.swift\"]}")
elif bot_id == "writer-fail":
    log("writer-fail-empty")
    emit("noop\n{\"modifiedFiles\":[]}")
elif bot_id == "qa" and light == "review":
    if "已执行 1 次受控补读" not in p:
        if "STOP_RACE_MODE" in p:
            time.sleep(0.55)
            log("qa-stop-nr1")
            emit(json.dumps({"needRead": ["Sources/TodoNotchCore/Extra.swift"]}))
        else:
            overlays = glob.glob(os.path.join(data_dir, "staging", "turn-*", "overlay", "Sources", "TodoNotchCore"))
            assert overlays, f"expected active staging overlay under {data_dir}"
            evil = os.path.join(overlays[0], "Evil.swift")
            if os.path.exists(evil) or os.path.islink(evil):
                os.unlink(evil)
            os.symlink("/etc/hosts", evil)
            log("qa-unsafe-nr1")
            emit(json.dumps({"needRead": ["Sources/TodoNotchCore/Evil.swift"]}))
    else:
        assert "BASE_SECRET_OLD_VALUE" not in p, "overlay UNSAFE_PATH leaked base cwd file!"
        assert "UNSAFE_PATH" in p, f"expected UNSAFE_PATH in missing_notes, got tail={p[-400:]}"
        log("qa-unsafe-nr2")
        emit("补读受阻：Evil.swift 触发 UNSAFE_PATH。\n{\"reviewedFiles\":[\"Sources/TodoNotchCore/A.swift\"]}")
else:
    log("other")
    emit("ok\n{\"modifiedFiles\":[]}")
'
"#;
    let f = Fixture::new(worker_script);
    fs::create_dir_all(f.project.join("Sources/TodoNotchCore")).unwrap();
    fs::write(f.project.join("Sources/TodoNotchCore/A.swift"), "public enum A { public static let v = 1 }\n").unwrap();
    fs::write(f.project.join("Sources/TodoNotchCore/B.swift"), "public enum B { public static let v = 1 }\n").unwrap();
    fs::write(f.project.join("Sources/TodoNotchCore/Evil.swift"), "let s = \"BASE_SECRET_OLD_VALUE\"\n").unwrap();
    fs::write(f.project.join("Sources/TodoNotchCore/Extra.swift"), "public enum Extra {}\n").unwrap();

    for bot in [
        json!({"id":"writer-ok","name":"写者A","agent":"pi","model":"deepseek/deepseek-flash","enabled":true,"routingPrompt":"后端写代码","permissionMode":"agent","seatbeltProfile":"workspace_write"}),
        json!({"id":"writer-fail","name":"写者B","agent":"pi","model":"deepseek/deepseek-flash","enabled":true,"routingPrompt":"后端写代码","permissionMode":"agent","seatbeltProfile":"workspace_write"}),
        json!({"id":"qa","name":"质量","agent":"pi","model":"deepseek/deepseek-flash","enabled":true,"routingPrompt":"独立只读审查","permissionMode":"plan","lightweightV4":true}),
    ] {
        f.ok("WorkbenchCreateBot", json!({"bot": bot}));
    }
    let proj_id = f.ok("WorkbenchAddProject", json!({
        "workspace": f.project, "workspaceIdentity": f.project_identity()
    }))["createdId"].as_str().unwrap().to_owned();
    let gid = f.ok("WorkbenchCreateGroup", json!({
        "group": {"name":"V5P5Overlay","ownerId":"writer-ok","memberIds":["writer-fail","qa"],"projectId":proj_id}
    }))["createdId"].as_str().unwrap().to_owned();
    let g_sess = f.ok("WorkbenchCreateSession", json!({"kind":"group","targetId":gid}))["createdId"].as_str().unwrap().to_owned();
    f.ok("WorkbenchUpdateSettings", json!({
        "groupEngineV2": true, "nativeSessionV4": true, "contextV4": true,
        "dispatchV4": true, "executionV4": true, "executionV5": true
    }));

    let log_path = f.data.join("mock-p5-ov.jsonl");
    let read_logs = || -> Vec<Value> {
        fs::read_to_string(&log_path)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .collect()
    };

    // Case 1: overlay UNSAFE_PATH symlink must fail closed in missing_notes without reading base Evil.swift.
    let plan1 = json!([
        {"id":"w1","botId":"writer-ok","goal":"修改 A.swift","writePaths":["Sources/TodoNotchCore/A.swift"]},
        {"id":"r1","botId":"qa","goal":"独立只读审查 Sources/TodoNotchCore/A.swift","writePaths":[],"dependsOn":["w1"]}
    ]);
    f.ok("WorkbenchSend", json!({
        "id": g_sess,
        "text": format!("```taskPlan\n{}\n```", serde_json::to_string(&plan1).unwrap()),
        "intentId": new_uuid(),
        "workspacePaths": ["Sources/TodoNotchCore/A.swift"]
    }));
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] != "running"),
        Duration::from_secs(10),
        "overlay UNSAFE_PATH turn settled",
    ).unwrap();
    let logs = read_logs();
    assert_eq!(logs.iter().filter(|l| l["tag"] == "qa-unsafe-nr2").count(), 1, "logs={logs:?}");
    let nr2 = logs.iter().find(|l| l["tag"] == "qa-unsafe-nr2").unwrap();
    assert_eq!(nr2["hasSecret"], false);
    assert_eq!(nr2["hasUnsafe"], true);

    // Case 2: parallel sibling triggers block_publication -> WORKSPACE_STOPPED stops needRead with 0 second model call.
    let before = read_logs().len();
    let plan2 = json!([
        {"id":"wf","botId":"writer-fail","goal":"修改 B.swift 增加方法","writePaths":["Sources/TodoNotchCore/B.swift"]},
        {"id":"qs","botId":"qa","goal":"独立只读审查 Sources/TodoNotchCore/A.swift STOP_RACE_MODE","writePaths":[],"dependsOn":[]}
    ]);
    f.ok("WorkbenchSend", json!({
        "id": g_sess,
        "text": format!("```taskPlan\n{}\n```", serde_json::to_string(&plan2).unwrap()),
        "intentId": new_uuid(),
        "workspacePaths": ["Sources/TodoNotchCore/B.swift", "Sources/TodoNotchCore/A.swift"]
    }));
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "failed"),
        Duration::from_secs(10),
        "overlay WORKSPACE_STOPPED race settled",
    ).unwrap();
    let race_logs = &read_logs()[before..];
    let qa_calls = race_logs.iter().filter(|l| l["bot"] == "qa").count();
    assert_eq!(qa_calls, 1, "WORKSPACE_STOPPED must abort needRead with 0 second model call: {race_logs:?}");
    let qa_err: String = f.db().query_row(
        "SELECT coalesce(json_extract(r.terminal_receipt_json,'$.summary'),'') || ' ' || coalesce(m.content_md,'')
         FROM swarm_group_messages m LEFT JOIN swarm_turn_runs r ON r.run_id=m.run_id
         WHERE m.group_id=?1 AND m.sender_bot_id='qa' AND m.msg_kind='progress' ORDER BY m.seq DESC LIMIT 1",
        [&gid],
        |r| r.get(0),
    ).unwrap();
    assert!(qa_err.contains("WORKSPACE_STOPPED"), "expected WORKSPACE_STOPPED error, got: {qa_err}");
}

#[test]
fn v5_phase5_dynamic_budget_telemetry_and_exhausted_turn_prestop() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json, os
req = json.loads(sys.stdin.read())
p = req.get("prompt", "")
bot_id = req.get("bot", {}).get("id", "")
light = req.get("lightRequest")
data_dir = os.environ.get("SWARM_DATA_DIR", "")
log_file = os.path.join(data_dir, "mock-p5-budget.jsonl")
rec = {"bot": bot_id, "light": light, "promptBytes": len(p.encode("utf-8")), "hasAllClear": "allClear(" in p}
with open(log_file, "a") as lf:
    lf.write(json.dumps(rec, ensure_ascii=False) + "\n")

def emit(text, inp=550, outp=50):
    tot = inp + outp
    print(json.dumps({
        "ok": True, "text": text, "tokensUsed": tot,
        "telemetry": {
            "sdkSetupMs": 10, "providerCallMs": 20, "promptBytes": len(p.encode("utf-8")),
            "totalToolCalls": 0, "steps": {"value": 1, "unit": "call" if light else "turn"},
            "usage": {"inputTokens": inp, "cacheReadTokens": 0, "cacheWriteTokens": 0, "outputTokens": outp, "thinkingTokens": 0, "totalTokens": tot},
            "traceV5": {
                "granularity": "response", "elapsedMs": 30, "partial": False,
                "hostPromptBytes": len(p.encode("utf-8")), "adapterPromptBytes": len(p.encode("utf-8")),
                "promptRepeatBytes": 0, "repeatedQueryPrefixBytes": 0,
                "responses": [{"atMs": 25, "failed": False, "usage": {"inputTokens": inp, "cacheReadTokens": 0, "cacheWriteTokens": 0, "outputTokens": outp, "thinkingTokens": 0, "totalTokens": tot}}],
                "calls": []
            }
        }
    }))

if light == "proposal":
    emit(json.dumps({
        "path": "Sources/TodoNotchCore/Localization.swift",
        "version": "0" * 64,
        "old": "    public static func allClear(",
        "new": "    public static func markAllRead() -> String { \"ok\" }\n    public static func allClear(",
        "reason": "添加文案"
    }), 300, 40)
else:
    emit("完成。\n{\"modifiedFiles\":[]}", 550, 50)
'
"#;
    let f = Fixture::new(worker_script);
    fs::create_dir_all(f.project.join("Sources/TodoNotchCore")).unwrap();
    let filler = "    public static func fillerLine(_ lang: AppLanguage) -> String { \"x\" }\n".repeat(140);
    let tail = "    public static func tailLine(_ lang: AppLanguage) -> String { \"y\" }\n".repeat(200);
    let loc_text = format!(
        "public enum L10n {{\n{filler}    public static func allClear(_ lang: AppLanguage) -> String {{ \"ok\" }}\n{tail}}}\n"
    );
    assert!(loc_text.len() > 20_000);
    let loc_path = f.project.join("Sources/TodoNotchCore/Localization.swift");
    fs::write(&loc_path, &loc_text).unwrap();
    let target_text = loc_text.replace(
        "    public static func allClear(",
        "    public static func markAllRead() -> String { \"ok\" }\n    public static func allClear(",
    );
    let target_sha = sha256_hex(target_text.as_bytes());

    let big_unmatched = "unrelated filler paragraph about cooking and astronomy.\n".repeat(220);
    let big_path = f.project.join("Unrelated.md");
    fs::write(&big_path, &big_unmatched).unwrap();
    let big_att = swarmbot::attachments::selected_file(&f.data, &big_path).unwrap();

    for bot in [
        json!({"id":"fe","name":"前端","agent":"pi","model":"deepseek/deepseek-flash","reasoningEffort":"low","enabled":true,"routingPrompt":"前端文案","permissionMode":"agent","seatbeltProfile":"workspace_write","lightweightV4":true,"controlledEditsV4":true}),
        json!({"id":"qa","name":"质量","agent":"pi","model":"deepseek/deepseek-flash","reasoningEffort":"low","enabled":true,"routingPrompt":"只读审查","permissionMode":"plan","lightweightV4":true}),
    ] {
        f.ok("WorkbenchCreateBot", json!({"bot": bot}));
    }
    let proj_id = f.ok("WorkbenchAddProject", json!({
        "workspace": f.project, "workspaceIdentity": f.project_identity()
    }))["createdId"].as_str().unwrap().to_owned();
    let gid = f.ok("WorkbenchCreateGroup", json!({
        "group": {"name":"V5P5Budget","ownerId":"fe","memberIds":["qa"],"projectId":proj_id}
    }))["createdId"].as_str().unwrap().to_owned();
    let g_sess = f.ok("WorkbenchCreateSession", json!({"kind":"group","targetId":gid}))["createdId"].as_str().unwrap().to_owned();
    f.ok("WorkbenchUpdateSettings", json!({
        "groupEngineV2": true, "nativeSessionV4": true, "contextV4": true,
        "dispatchV4": true, "executionV4": true, "executionV5": true
    }));

    let log_path = f.data.join("mock-p5-budget.jsonl");
    let read_logs = || -> Vec<Value> {
        fs::read_to_string(&log_path)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .collect()
    };

    // 1. executionV5=true: ExactSha uses focused ~1,100B fragment + emits 8-field budgetV5 telemetry.
    let edit_goal = "只修改 Sources/TodoNotchCore/Localization.swift，在以四个空格及 public static func allClear( 开头的行的行首之前插入文本，插入文本为 \"    public static func markAllRead() -> String { \\\"ok\\\" }\\n\"";
    f.ok("WorkbenchSend", json!({
        "id": g_sess, "text": edit_goal, "intentId": new_uuid(),
        "workspacePaths": ["Sources/TodoNotchCore/Localization.swift"],
        "workspacePolicy": {
            "write_scope_globs": ["Sources/TodoNotchCore/Localization.swift"],
            "forbidden_patterns": [],
            "objective_gates": [{"FileSha256": {"path": "Sources/TodoNotchCore/Localization.swift", "sha256": target_sha}}],
            "max_total_tokens": null
        }
    }));
    os_proc::wait_until(
        || read_logs().len() == 1 && f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] != "running"),
        Duration::from_secs(8),
        "v5 focused exact_sha settled",
    ).unwrap();
    let v5_entry = &read_logs()[0];
    assert_eq!(v5_entry["light"], "proposal");
    assert_eq!(v5_entry["hasAllClear"], true);
    let v5_bytes = v5_entry["promptBytes"].as_u64().unwrap();
    assert!(v5_bytes < 2_200, "expected focused ExactSha prompt < 2200B, got {v5_bytes}");
    let bv_json: String = f.db().query_row(
        "SELECT json_extract(payload_json,'$.telemetry.budgetV5') FROM swarm_events WHERE kind='finished' ORDER BY id DESC LIMIT 1",
        [],
        |r| r.get(0),
    ).unwrap();
    let bv: Value = serde_json::from_str(&bv_json).unwrap();
    assert_eq!(bv.as_object().unwrap().len(), 8, "bv={bv}");
    assert_eq!(bv["chosenStrategy"], "controlled");

    // 2. >8 KiB zero-hit attachment falls back 0-Token to L3 native CLI (light: null).
    f.ok("WorkbenchSend", json!({
        "id": g_sess, "text": "@qa 浮窗两侧翼宽度是多少？", "intentId": new_uuid(), "attachments": [big_att]
    }));
    os_proc::wait_until(
        || read_logs().len() == 2 && f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] != "running"),
        Duration::from_secs(8),
        "large zero-hit attachment fallback settled",
    ).unwrap();
    assert!(read_logs()[1]["light"].is_null(), "large zero-hit must fall back to native CLI");

    // 3. Exhausted turn budget stops t2 with 0 worker calls after t1 consumes 600 > 500.
    let plan = json!([
        {"id":"t1","botId":"qa","goal":"先读检查","writePaths":[]},
        {"id":"t2","botId":"qa","goal":"继续检查","writePaths":[],"dependsOn":["t1"]}
    ]);
    f.ok("WorkbenchSend", json!({
        "id": g_sess,
        "text": format!("```taskPlan\n{}\n```", serde_json::to_string(&plan).unwrap()),
        "intentId": new_uuid(),
        "workspacePaths": ["Sources/TodoNotchCore/Localization.swift"],
        "workspacePolicy": {
            "write_scope_globs": ["Sources/TodoNotchCore/Localization.swift"],
            "forbidden_patterns": [],
            "objective_gates": [],
            "max_total_tokens": 500
        }
    }));
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "failed"),
        Duration::from_secs(8),
        "budget exhausted turn stopped",
    ).unwrap();
    assert_eq!(read_logs().len(), 3, "t2 must NOT invoke worker once t1 exhausted max_total_tokens");

    // 4. executionV5=false keeps 4,096B ExactSha window and emits NO budgetV5.
    f.ok("WorkbenchUpdateSettings", json!({"executionV5": false}));
    f.ok("WorkbenchSend", json!({
        "id": g_sess, "text": edit_goal, "intentId": new_uuid(),
        "workspacePaths": ["Sources/TodoNotchCore/Localization.swift"],
        "workspacePolicy": {
            "write_scope_globs": ["Sources/TodoNotchCore/Localization.swift"],
            "forbidden_patterns": [],
            "objective_gates": [{"FileSha256": {"path": "Sources/TodoNotchCore/Localization.swift", "sha256": target_sha}}],
            "max_total_tokens": null
        }
    }));
    os_proc::wait_until(
        || read_logs().len() == 4 && f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] != "running"),
        Duration::from_secs(8),
        "v4 exact_sha 4096B compat settled",
    ).unwrap();
    let v4_bytes = read_logs()[3]["promptBytes"].as_u64().unwrap();
    assert!(v4_bytes > 3_500, "expected v4 4096B ExactSha window, got {v4_bytes}");
    let bv_off: Option<String> = f.db().query_row(
        "SELECT json_extract(payload_json,'$.telemetry.budgetV5') FROM swarm_events WHERE kind='finished' ORDER BY id DESC LIMIT 1",
        [],
        |r| r.get(0),
    ).unwrap();
    assert!(bv_off.is_none(), "executionV5=false must not emit budgetV5");
}

#[test]
fn v5_desktop_fixes_goal_fallback_trim_lower_and_open_reuse() {
    let worker_script = r#"#!/bin/sh
/usr/bin/python3 -c '
import sys, json, os, pathlib
req = json.loads(sys.stdin.read())
p = req.get("prompt", "")
light = req.get("lightRequest")
data_dir = os.environ.get("SWARM_DATA_DIR", "/tmp")
log_file = pathlib.Path(data_dir) / "mock-desktop-fixes.jsonl"
with open(log_file, "a") as lf:
    lf.write(json.dumps({"light": light, "hasSymbol": "codexThreadURL" in p, "hasPlaceholder": "按本轮用户原文交付" in p}, ensure_ascii=False) + "\n")
if light == "proposal":
    body = "    public static func codexThreadURL(threadID: String) -> URL? {\n        let trimmed = threadID.trimmingCharacters(in: .whitespacesAndNewlines)\n        guard UUID(uuidString: trimmed) != nil else { return nil }\n        return URL(string: \"codex://threads/\\(trimmed.lowercased())\")\n    }"
    text = json.dumps({"operation":"insert_after","anchorId":"A1","content":body,"reason":"新增线程深链方法"})
    tot = 420
else:
    text = "fallback\n{\"modifiedFiles\":[]}"
    tot = 900
print(json.dumps({
    "ok": True,
    "text": text,
    "tokensUsed": tot,
    "telemetry": {
        "totalToolCalls": 0,
        "steps": {"value": 1, "unit": "call" if light else "turn"},
        "usage": {"inputTokens": tot - 100, "outputTokens": 100, "totalTokens": tot},
        "traceV5": {
            "granularity": "response",
            "elapsedMs": 80,
            "partial": False,
            "hostPromptBytes": len(p.encode("utf-8")),
            "adapterPromptBytes": len(p.encode("utf-8")),
            "promptRepeatBytes": 0,
            "repeatedQueryPrefixBytes": 0,
            "responses": [{"atMs": 70, "failed": False, "usage": {"inputTokens": tot - 100, "outputTokens": 100, "totalTokens": tot}}],
            "calls": []
        }
    }
}))
'
"#;
    let f = Fixture::new(worker_script);
    fs::create_dir_all(f.project.join("Sources/TodoNotchCore")).unwrap();
    fs::create_dir_all(f.project.join("Tests/TodoNotchTests")).unwrap();
    let pkg = "// swift-tools-version: 6.0\nimport PackageDescription\nlet package = Package(name: \"TodoNotch\", targets: [.target(name: \"TodoNotchCore\"), .testTarget(name: \"TodoNotchTests\", dependencies: [\"TodoNotchCore\"])])\n";
    let base_swift = "import Foundation\n\npublic enum DesktopNavigationRules {\n    public static func codexURL(nativeId: String) -> URL? { nil }\n}\n";
    let base_test = "import XCTest\nfinal class DesktopNavigationTests: XCTestCase { func testSmoke() {} }\n";
    let target_rel = "Sources/TodoNotchCore/DesktopNavigationRules.swift";
    fs::write(f.project.join("Package.swift"), pkg).unwrap();
    fs::write(f.project.join(target_rel), base_swift).unwrap();
    fs::write(f.project.join("Tests/TodoNotchTests/DesktopNavigationTests.swift"), base_test).unwrap();

    f.ok("WorkbenchCreateBot", json!({
        "bot": {
            "id": "dev", "name": "后端开发", "agent": "pi", "model": "deepseek/deepseek-flash",
            "reasoningEffort": "low", "enabled": true, "routingPrompt": "负责 Swift 实现",
            "permissionMode": "agent", "seatbeltProfile": "workspace_write",
            "lightweightV4": true, "controlledEditsV4": true
        }
    }));
    let proj_id = f.ok("WorkbenchAddProject", json!({ "workspace": f.project, "workspaceIdentity": f.project_identity() }))["createdId"].as_str().unwrap().to_owned();
    let gid = f.ok("WorkbenchCreateGroup", json!({ "group": { "name": "DesktopFixesGrp", "ownerId": "dev", "memberIds": [], "projectId": proj_id } }))["createdId"].as_str().unwrap().to_owned();
    let g_sess = f.ok("WorkbenchCreateSession", json!({ "kind": "group", "targetId": gid }))["createdId"].as_str().unwrap().to_owned();
    f.ok("WorkbenchUpdateSettings", json!({ "groupEngineV2": true, "dispatchV4": true, "executionV4": true, "executionV5": true }));

    let tc3_prompt = "@dev 请在 Sources/TodoNotchCore/DesktopNavigationRules.swift 新增 public static func codexThreadURL(threadID: String) -> URL?：仅接受去首尾空白后满足 8-4-4-4-12 十六进制格式的完整 UUID（输出统一小写 codex://threads/<lowercased-uuid>），其余空串、短串、非十六进制字符或路径注入一律返回 nil；不要改测试文件。";
    let iface_policy = json!({
        "write_scope_globs": [target_rel],
        "forbidden_patterns": [],
        "objective_gates": [{ "CommandExit": { "gate_id": "interface-check", "expected": 0 } }],
        "max_total_tokens": null
    });

    // 1. Single-clause inferred turn with exclusion clause routes to L2 OpenV5 with real query (not placeholder).
    f.ok("WorkbenchSend", json!({ "id": g_sess, "text": tc3_prompt, "intentId": new_uuid(), "workspacePaths": [target_rel], "workspacePolicy": iface_policy }));
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] == "done"),
        Duration::from_secs(7),
        "tc3 open-v5 edit settled",
    ).unwrap();
    let log_lines: Vec<Value> = fs::read_to_string(f.data.join("mock-desktop-fixes.jsonl")).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(log_lines.len(), 1);
    assert_eq!(log_lines[0]["light"], "proposal");
    assert_eq!(log_lines[0]["hasSymbol"], true);
    assert_eq!(log_lines[0]["hasPlaceholder"], false);
    let (acc_json, first_turn_id): (String, String) = f.db().query_row(
        "SELECT json_extract(config_snapshot_json,'$.acceptance'), id FROM swarm_group_turns ORDER BY started_at_ms DESC LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ).unwrap();
    let acc: Value = serde_json::from_str(&acc_json).unwrap();
    assert_eq!(acc["swiftBoundary"]["trimWhitespace"], true);
    assert_eq!(acc["swiftBoundary"]["lowercaseOutput"], true);

    // 2. Identical re-send reuses completed_work + 宿主验证 receipt with 0 new worker calls.
    f.ok("WorkbenchSend", json!({ "id": g_sess, "text": tc3_prompt, "intentId": new_uuid(), "workspacePaths": [target_rel], "workspacePolicy": iface_policy }));
    os_proc::wait_until(
        || {
            let cnt: i64 = f.db().query_row("SELECT COUNT(*) FROM swarm_group_turns WHERE status='completed'", [], |r| r.get(0)).unwrap();
            cnt == 2
        },
        Duration::from_secs(7),
        "open-v5 reuse settled",
    ).unwrap();
    let log_after_reuse = fs::read_to_string(f.data.join("mock-desktop-fixes.jsonl")).unwrap().lines().count();
    assert_eq!(log_after_reuse, 1, "open-v5 repeat must reuse with 0 new worker calls");
    let reused_from: Option<String> = f.db().query_row(
        "SELECT json_extract(telemetry_json,'$.verification.reusedFrom') FROM swarm_group_messages WHERE sender_name='宿主验证' ORDER BY seq DESC LIMIT 1",
        [],
        |r| r.get(0),
    ).unwrap();
    assert_eq!(reused_from.as_deref(), Some(first_turn_id.as_str()));

    // 3. Modifying a protected test file invalidates reuse even when target source matches.
    let test_path = f.project.join("Tests/TodoNotchTests/DesktopNavigationTests.swift");
    fs::write(&test_path, format!("{base_test}// added test\n")).unwrap();
    f.ok("WorkbenchSend", json!({ "id": g_sess, "text": tc3_prompt, "intentId": new_uuid(), "workspacePaths": [target_rel], "workspacePolicy": iface_policy }));
    os_proc::wait_until(
        || fs::read_to_string(f.data.join("mock-desktop-fixes.jsonl")).unwrap().lines().count() == 2,
        Duration::from_secs(7),
        "protected test change bypasses reuse",
    ).unwrap();
    os_proc::wait_until(
        || f.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"].as_array().unwrap().iter().find(|s| s["id"] == g_sess).is_some_and(|s| s["status"] != "running"),
        Duration::from_secs(7),
        "protected change turn settled",
    ).unwrap();

    // 4. Mutating the target file also invalidates reuse and invokes worker again.
    let current = fs::read_to_string(f.project.join(target_rel)).unwrap();
    fs::write(f.project.join(target_rel), format!("{current}// drift\n")).unwrap();
    f.ok("WorkbenchSend", json!({ "id": g_sess, "text": tc3_prompt, "intentId": new_uuid(), "workspacePaths": [target_rel], "workspacePolicy": iface_policy }));
    os_proc::wait_until(
        || fs::read_to_string(f.data.join("mock-desktop-fixes.jsonl")).unwrap().lines().count() == 3,
        Duration::from_secs(7),
        "drifted file bypasses reuse",
    ).unwrap();
}
