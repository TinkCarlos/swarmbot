use rusqlite::Connection;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};
use swarmbot::runtime::call_uds;
use swarmbot::{new_uuid, OFFLINE_STUB_AGENT};

struct Fleet {
    dir: PathBuf,
    child: Option<Child>,
    group: String,
}

impl Fleet {
    fn new(faults: Option<&str>) -> Self {
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("rec-{}", &new_uuid()[..8]));
        let mut f = Self {
            dir,
            child: None,
            group: String::new(),
        };
        f.start(faults);
        for id in ["lead", "root", "sibling", "spare", "backup", "elevated"] {
            f.save_bot(id, true, true);
        }
        f.ok(
            "Admin",
            json!({"action":"save_details","id":"root","details":{
                "fallbackBotIds":["elevated","backup","spare"]
            }}),
        );
        f.ok(
            "Admin",
            json!({"action":"save_details","id":"backup","details":{
                "fallbackBotIds":["spare"]
            }}),
        );
        f.ok(
            "Admin",
            json!({"action":"save_details","id":"elevated","details":{
                "permissionMode":"plan"
            }}),
        );
        f.group = f.ok(
            "CreateGroup",
            json!({"name":"离线成员恢复", "coordinatorBotId":"lead",
            "memberBotIds":["root","sibling","spare","backup","elevated"]}),
        )["group"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        f
    }

    fn start(&mut self, faults: Option<&str>) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_swarmbot"));
        cmd.args(["daemon", "--data-dir"])
            .arg(&self.dir)
            .args(["--allow-offline-stub", "--offline-hold-until-finish"]);
        if let Some(ids) = faults {
            cmd.args(["--offline-fault", &format!("recoverable-member:{ids}")]);
        }
        self.child = Some(cmd.spawn().unwrap());
        wait(|| {
            call_uds(&self.dir, "Ping", json!({}))
                .ok()
                .filter(|v| v["ok"] == true)
        })
        .unwrap();
    }

    fn shutdown(&mut self) {
        wait(|| {
            call_uds(&self.dir, "Shutdown", json!({}))
                .ok()
                .filter(|v| v["ok"] == true)
        })
        .unwrap();
        assert!(self.child.take().unwrap().wait().unwrap().success());
    }

    fn call(&self, op: &str, body: Value) -> Value {
        call_uds(&self.dir, op, body).unwrap()
    }

    fn ok(&self, op: &str, body: Value) -> Value {
        let out = self.call(op, body);
        assert_eq!(out["ok"], true, "{op}: {out}");
        out
    }

    fn save_bot(&self, id: &str, create: bool, enabled: bool) {
        self.ok(
            "Admin",
            json!({"action":"save_bot","create":create,
            "bot":{"id":id,"name":id,"agent":OFFLINE_STUB_AGENT,"enabled":enabled}}),
        );
    }

    fn submit(&self, mentions: &[&str], text: &str) -> String {
        self.ok(
            "SubmitTurn",
            json!({"groupId":self.group,"clientMessageId":new_uuid(),
            "text":text,"mentions":mentions}),
        )["turnId"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn selected(&self, turn: &str) -> Value {
        self.ok("ReadSnapshot", json!({"groupId":self.group,"turnId":turn}))["selectedTurn"].clone()
    }

    fn accepted(&self, turn: &str, bot: &str) -> String {
        wait(|| {
            self.selected(turn)["runs"]
                .as_array()
                .unwrap()
                .iter()
                .find_map(|r| {
                    (r["botId"] == bot
                        && r["processStage"] == "accepted"
                        && r["terminalReceipt"].is_null())
                    .then(|| r["runId"].as_str().unwrap().to_owned())
                })
        })
        .unwrap_or_else(|| panic!("{bot} not accepted: {}", self.selected(turn)))
    }

    fn finish(&self, run: &str) {
        fs::write(self.dir.join("runs").join(run).join("trigger-finish"), "").unwrap();
    }

    fn status(&self, turn: &str, status: &str) -> Value {
        wait(|| {
            let selected = self.selected(turn);
            (selected["turn"]["status"] == status).then_some(selected)
        })
        .unwrap_or_else(|| panic!("{status} not reached: {}", self.selected(turn)))
    }

    fn reports(&self, turn: &str) -> Vec<Value> {
        self.ok(
            "ReadFailureReports",
            json!({"groupId":self.group,"turnId":turn}),
        )["reports"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn replace(&self, turn: &str, run: &str, bot: &str) -> Value {
        self.call(
            "ReplaceRun",
            json!({"groupId":self.group,"turnId":turn,"runId":run,"botId":bot}),
        )
    }
}

impl Drop for Fleet {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            if !call_uds(&self.dir, "Shutdown", json!({})).is_ok_and(|v| v["ok"] == true) {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
        if thread::panicking() {
            eprintln!("offline runtime evidence retained: {:?}", self.dir);
        } else {
            fs::remove_dir_all(&self.dir).unwrap();
        }
    }
}

fn wait<T>(mut read: impl FnMut() -> Option<T>) -> Option<T> {
    let until = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(result) = read() {
            return Some(result);
        }
        if Instant::now() >= until {
            return None;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn ordered_backup_after_siblings_then_manual_same_slot_after_restart() {
    let mut fleet = Fleet::new(Some("root,backup"));
    let turn = fleet.submit(&["root", "sibling"], "整理本次会议信息。核对归档清单。");
    let root = fleet.accepted(&turn, "root");
    let sibling = fleet.accepted(&turn, "sibling");
    fleet.finish(&root);
    wait(|| (fleet.reports(&turn).len() == 1).then_some(())).unwrap();
    let read = fleet.selected(&turn);
    assert_eq!(read["runs"].as_array().unwrap().len(), 2);
    assert_eq!(read["turn"]["status"], "running");
    assert_eq!(
        fleet.replace(&turn, &root, "spare")["code"],
        "STATE_CONFLICT"
    );
    fleet.finish(&sibling);

    let backup = fleet.accepted(&turn, "backup");
    fleet.finish(&backup);
    let read = fleet.status(&turn, "waiting_user");
    assert_eq!(read["turn"]["errorCode"], "MEMBER_RECOVERY_REQUIRED");
    assert_eq!(
        read["runs"].as_array().unwrap().len(),
        3,
        "no backup chain and no sibling restart"
    );
    let reports = fleet.reports(&turn);
    let dispatch = reports[0]["dispatchId"].as_str().unwrap();
    assert_eq!(reports[0]["runId"], root);
    assert_eq!(reports[0]["slotEpoch"], 1);
    assert_eq!(reports[0]["replacementCandidates"], json!([]));
    assert_eq!(reports[1]["runId"], backup);
    assert_eq!(reports[1]["dispatchId"], dispatch);
    assert_eq!(reports[1]["slotId"], dispatch);
    assert_eq!(reports[1]["slotEpoch"], 2);
    assert_eq!(reports[1]["classification"], "recoverable");
    assert_eq!(reports[1]["completedSteps"], 0);
    assert_eq!(reports[1]["touchedFiles"], json!([]));
    assert!(reports[1]["reason"]
        .as_str()
        .unwrap()
        .contains("进程树已退出"));
    assert!(!reports[1]["suggestedAction"].as_str().unwrap().is_empty());
    assert_eq!(
        fleet.replace(&turn, &backup, "elevated")["code"],
        "POLICY_REVOKED"
    );
    let wrong = fleet.call(
        "ReplaceRun",
        json!({"groupId":"other","turnId":turn,"runId":backup,"botId":"spare"}),
    );
    assert_eq!(wrong["code"], "NOT_FOUND");

    fleet.shutdown();
    fleet.start(None);
    assert_eq!(fleet.reports(&turn), reports);
    fleet.save_bot("spare", false, false);
    assert_eq!(
        fleet.replace(&turn, &backup, "spare")["code"],
        "POLICY_REVOKED"
    );
    fleet.save_bot("spare", false, true);
    assert_eq!(
        fleet.replace(&turn, &root, "spare")["code"],
        "STATE_CONFLICT"
    );
    let replacement = fleet.replace(&turn, &backup, "spare");
    assert_eq!(
        replacement,
        json!({"ok":true,"turnId":turn,"dispatchId":dispatch,"slotEpoch":3})
    );
    assert_eq!(
        fleet.replace(&turn, &backup, "spare")["code"],
        "STATE_CONFLICT"
    );
    let resumed = fleet.accepted(&turn, "spare");
    fleet.finish(&resumed);
    let completed = fleet.status(&turn, "completed");
    let runs = completed["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 4);
    assert_eq!(completed["dispatches"].as_array().unwrap().len(), 2);
    for (id, status, root_id) in [
        (&root, "failed", &root),
        (&backup, "failed", &root),
        (&resumed, "completed", &root),
        (&sibling, "completed", &sibling),
    ] {
        let row = runs.iter().find(|r| r["runId"] == id.as_str()).unwrap();
        assert_eq!(row["rootRunId"], root_id.as_str());
        assert_eq!(row["terminalReceipt"]["status"], status);
        assert_eq!(row["drainReceipt"]["verdict"], "tree_exited");
    }
    let conn = Connection::open(fleet.dir.join("swarm.db")).unwrap();
    let stored: String = conn
        .query_row(
            "SELECT failure_report_json FROM swarm_group_messages WHERE run_id=?1",
            [&backup],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&stored).unwrap()["slotEpoch"],
        2
    );
}

#[test]
fn revoked_primary_is_not_rerouted_and_stop_fences_failed_slot() {
    let fleet = Fleet::new(Some("root"));
    let turn = fleet.submit(&["root"], "整理待复核项目");
    let root = fleet.accepted(&turn, "root");
    fleet.save_bot("root", false, false);
    fleet.finish(&root);
    let waiting = fleet.status(&turn, "waiting_user");
    assert_eq!(waiting["runs"].as_array().unwrap().len(), 1);
    let report = &fleet.reports(&turn)[0];
    assert_eq!(
        report["replacementCandidates"],
        json!(["sibling", "spare", "backup"])
    );
    fleet.ok("StopTurn", json!({"groupId":fleet.group,"turnId":turn}));
    fleet.status(&turn, "stopped");
    assert_eq!(
        fleet.replace(&turn, &root, "spare")["code"],
        "STATE_CONFLICT"
    );
    assert_eq!(fleet.reports(&turn)[0]["replacementCandidates"], json!([]));
}

#[test]
fn ordinary_text_does_not_trigger_the_offline_failure() {
    let fleet = Fleet::new(None);
    let turn = fleet.submit(
        &["root"],
        "recoverable-member:root OFFLINE_RECOVERABLE_FAILURE",
    );
    let root = fleet.accepted(&turn, "root");
    fleet.finish(&root);
    let completed = fleet.status(&turn, "completed");
    assert_eq!(completed["runs"].as_array().unwrap().len(), 1);
    assert!(fleet.reports(&turn).is_empty());
}

#[test]
fn allow_stub_false_blocks_offline_stub_replacement_and_permit_fence() {
    use swarmbot::os_proc::{boot_id, own_identity};
    use swarmbot::protocol::ProcessIdentityRecord;
    use swarmbot::storage::recovery::{ReadFailureReportsReq, ReplaceRunReq};
    use swarmbot::storage::Storage;

    let mut fleet = Fleet::new(Some("root,backup"));
    let turn = fleet.submit(&["root"], "整理待复核项目");
    let root = fleet.accepted(&turn, "root");
    fleet.finish(&root);
    let backup = fleet.accepted(&turn, "backup");
    fleet.finish(&backup);
    fleet.status(&turn, "waiting_user");
    let dispatch = fleet.reports(&turn)[1]["dispatchId"]
        .as_str()
        .unwrap()
        .to_owned();
    fleet.shutdown();

    let mut st = Storage::open(&fleet.dir).unwrap();
    let req = ReadFailureReportsReq {
        group_id: fleet.group.clone(),
        turn_id: turn.clone(),
    };
    let denied_reports = st.read_failure_reports(&req, false).unwrap();
    assert!(denied_reports[1].replacement_candidates.is_empty());
    let allowed_reports = st.read_failure_reports(&req, true).unwrap();
    assert!(allowed_reports[1]
        .replacement_candidates
        .iter()
        .any(|id| id == "spare"));

    let replace_req = ReplaceRunReq {
        group_id: fleet.group.clone(),
        turn_id: turn.clone(),
        run_id: backup.clone(),
        bot_id: "spare".into(),
    };
    let err = st
        .replace_run(&new_uuid(), "owner", &replace_req, false)
        .unwrap_err();
    assert!(
        matches!(err.code, "EXECUTION_GUARD_UNAVAILABLE" | "POLICY_REVOKED"),
        "unexpected error code: {}",
        err.code
    );

    st.replace_run(&new_uuid(), "owner", &replace_req, true)
        .unwrap();
    let claimed = st.claim_dispatch(&dispatch).unwrap().unwrap();
    let guard = own_identity().unwrap();
    let boot = boot_id().unwrap();
    st.register_supervisor(
        &claimed,
        &ProcessIdentityRecord {
            v: swarmbot::PROTOCOL_VERSION,
            stage: "registered".into(),
            owner_boot_id: boot.clone(),
            guard: guard.clone(),
            job: None,
            leaf: None,
        },
    )
    .unwrap();
    assert!(!st.check_permit_fence(&claimed, &guard, &boot, false).unwrap());
    assert!(st.check_permit_fence(&claimed, &guard, &boot, true).unwrap());
}
