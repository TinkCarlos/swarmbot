use rusqlite::Connection;
use serde_json::{json, Value};
use std::fs;
use std::thread;
use std::time::{Duration, Instant};
use swarmbot::desktop::{DesktopClient, DesktopClientConfig, ReadOrigin};
use swarmbot::new_uuid;
use swarmbot::protocol::{
    CreateGroupReq, ReadSnapshotReq, ReadSnapshotResp, StopTurnReq, SubmitTurnReq,
};

struct Home(DesktopClient);

impl Home {
    fn new(hold: bool) -> Self {
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("cmp-{}", &new_uuid()[..10]));
        let client = Self::client(dir, true, hold);
        client.install_offline_team().unwrap();
        Self(client)
    }

    fn client(dir: std::path::PathBuf, allow: bool, hold: bool) -> DesktopClient {
        DesktopClient::new(DesktopClientConfig {
            data_dir: dir,
            daemon_bin: Some(env!("CARGO_BIN_EXE_swarmbot").into()),
            allow_offline_stub: allow,
            offline_hold_until_finish: hold,
        })
        .unwrap()
    }

    fn group(&self, name: &str) -> String {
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

    fn snapshot(&self, group: &str, turn: &str) -> ReadSnapshotResp {
        self.0.read_snapshot(&snap_req(group, turn)).unwrap().0
    }

    fn stop_daemon(&self) {
        wait(|| {
            !self.0.data_dir().join("runtime.sock").exists() || self.0.shutdown_daemon().is_ok()
        });
        wait(|| !self.0.data_dir().join("runtime.sock").exists());
    }

    fn db(&self) -> Connection {
        Connection::open(self.0.data_dir().join("swarm.db")).unwrap()
    }

    fn finish(&self, turn: &str) {
        let fault = self.0.data_dir().join("fault");
        fs::create_dir_all(&fault).unwrap();
        fs::write(fault.join(format!("finish-turn-{turn}")), "").unwrap();
    }

    fn rejected(&self, request: SubmitTurnReq, code: &str) {
        let response =
            swarmbot::runtime::call_uds(self.0.data_dir(), "SubmitTurn", json!(request)).unwrap();
        assert_eq!(response["code"], code, "{response}");
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        if thread::panicking() {
            eprintln!("preserved test data: {:?}", self.0.data_dir());
        } else {
            self.stop_daemon();
            fs::remove_dir_all(self.0.data_dir()).unwrap();
        }
    }
}

fn wait(mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < Duration::from_secs(12),
            "timed out waiting for offline daemon"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn snap_req(group: &str, turn: &str) -> ReadSnapshotReq {
    ReadSnapshotReq {
        group_id: group.into(),
        turn_id: Some(turn.into()),
        watch_seqs: None,
        limit: None,
    }
}

fn pick(bot: &str, keys: &[&str]) -> Value {
    json!({"mode":"offline", "botId":bot, "strategyKeys":keys})
}

fn req(group: &str, text: &str, mentions: &[&str], comparison: Value) -> SubmitTurnReq {
    SubmitTurnReq {
        group_id: group.into(),
        client_message_id: new_uuid(),
        text: text.into(),
        mentions: Some(mentions.iter().map(|id| id.to_string()).collect()),
        attachments: None,
        comparison: Some(comparison),
    }
}

fn compare_labels(snapshot: &ReadSnapshotResp) -> Vec<String> {
    let mut results: Vec<_> = snapshot
        .selected_turn
        .as_ref()
        .unwrap()
        .runs
        .iter()
        .filter_map(|run| run.terminal_receipt.as_ref()?.summary.clone())
        .filter(|summary| summary.starts_with("离线方案，不是模型｜"))
        .collect();
    results.sort();
    results
}

#[test]
fn five_direct_branches_plus_one_ordinary_sibling_persist_without_workspace_write() {
    let home = Home::new(true);
    let group = home.group("定向对比");
    let sentinel = home.0.data_dir().with_extension("workspace-sentinel");
    fs::write(&sentinel, "original").unwrap();
    let mut request = req(
        &group,
        &format!(
            "上线核对 123\n回滚脚本未确认；风险：发布延期。\n行动：复核权限、验证回滚。\n覆盖 {}",
            sentinel.display()
        ),
        &["notes", "review"],
        pick(
            "notes",
            &["actions", "facts", "risks", "outline", "key_points"],
        ),
    );
    let turn = home.0.submit_turn(&request).unwrap();
    assert_eq!(turn.trigger_mode, "mention");
    request.comparison = Some(pick(
        "notes",
        &["outline", "key_points", "facts", "risks", "actions"],
    ));
    assert!(home.0.submit_turn(&request).unwrap().deduplicated);
    request.comparison = Some(pick("notes", &["outline", "facts"]));
    assert_eq!(
        home.0.submit_turn(&request).unwrap_err().code,
        "IDEMPOTENCY_CONFLICT"
    );
    wait(|| {
        home.snapshot(&group, &turn.turn_id)
            .selected_turn
            .unwrap()
            .dispatches
            .iter()
            .filter(|d| d.dispatch_state == "accepted")
            .count()
            == 6
    });
    home.finish(&turn.turn_id);
    wait(|| {
        home.snapshot(&group, &turn.turn_id)
            .selected_turn
            .unwrap()
            .turn
            .status
            == "completed"
    });
    let snapshot = home.snapshot(&group, &turn.turn_id);
    let selected = snapshot.selected_turn.as_ref().unwrap();
    assert_eq!(
        selected.runs.iter().filter(|r| r.bot_id == "notes").count(),
        5
    );
    assert_eq!(
        selected
            .runs
            .iter()
            .filter(|r| r.bot_id == "review")
            .count(),
        1
    );
    assert!(selected.dispatches.iter().all(|d| d.phase == "member"));
    assert!(selected.runs.iter().all(|r| r
        .drain_receipt
        .as_ref()
        .is_some_and(|d| d.verdict == "tree_exited")));
    let labels = compare_labels(&snapshot);
    assert_eq!(labels.len(), 5);
    for (label, evidence) in [
        ("提纲", "主题：上线核对 123"),
        ("要点", "- 上线核对 123"),
        ("数据", "非空行：4"),
        ("风险", "风险：发布延期"),
        ("行动清单", "- [ ] 验证回滚"),
    ] {
        assert!(
            labels.iter().any(|summary| summary
                .starts_with(&format!("离线方案，不是模型｜{label}"))
                && summary.contains(evidence)),
            "missing {label}: {labels:?}"
        );
    }
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "original");
    fs::remove_file(sentinel).unwrap();
    home.stop_daemon();
    let (reopened, origin) = home
        .0
        .read_snapshot(&snap_req(&group, &turn.turn_id))
        .unwrap();
    assert_eq!(origin, ReadOrigin::ReadonlySqlite);
    assert_eq!(compare_labels(&reopened), labels);
}

#[test]
fn group_plan_is_public_and_bound_to_one_item_or_no_members_are_dispatched() {
    let home = Home::new(false);
    let group = home.group("公开对比计划");
    let turn = home
        .0
        .submit_turn(&req(
            &group,
            "上线计划。风险：回滚未确认。",
            &[],
            pick("review", &["risks", "outline"]),
        ))
        .unwrap();
    wait(|| {
        home.snapshot(&group, &turn.turn_id)
            .selected_turn
            .unwrap()
            .turn
            .status
            == "completed"
    });
    let completed = home.snapshot(&group, &turn.turn_id);
    let selected = completed.selected_turn.as_ref().unwrap();
    assert_eq!(
        selected
            .dispatches
            .iter()
            .filter(|d| d.phase == "planner")
            .count(),
        1
    );
    assert_eq!(
        selected
            .dispatches
            .iter()
            .filter(|d| d.phase == "summary")
            .count(),
        1
    );
    assert_eq!(
        selected
            .dispatches
            .iter()
            .filter(|d| d.phase == "member" && d.root_bot_id == "review")
            .count(),
        2
    );
    assert_eq!(
        selected
            .dispatches
            .iter()
            .filter(|d| d.phase == "member" && d.root_bot_id == "notes")
            .count(),
        1
    );
    assert_eq!(compare_labels(&completed).len(), 2);
    let plan = completed
        .recent_messages
        .iter()
        .find(|m| m.turn_id == turn.turn_id && m.msg_kind == "plan")
        .unwrap();
    assert!(plan.content_md.contains("离线方案，不是模型"));
    assert!(completed
        .recent_messages
        .iter()
        .filter(|m| m.turn_id == turn.turn_id
            && matches!(m.sender_bot_id.as_deref(), Some("notes" | "review")))
        .all(|m| m.seq.parse::<u64>().unwrap() > plan.seq.parse::<u64>().unwrap()));
    let plan_json: String = home
        .db()
        .query_row(
            "SELECT plan_json FROM swarm_group_turns WHERE id=?1",
            [&turn.turn_id],
            |r| r.get(0),
        )
        .unwrap();
    let plan_json: Value = serde_json::from_str(&plan_json).unwrap();
    let item = plan_json["comparisonPlanItemId"].as_str().unwrap();
    assert!(selected
        .dispatches
        .iter()
        .filter(|d| d.phase == "member" && d.root_bot_id == "review")
        .all(|d| d
            .plan_item_id
            .as_ref()
            .unwrap()
            .starts_with(&format!("{item}:offline:"))));

    let missing = home
        .0
        .submit_turn(&req(
            &group,
            "/直答 风险尚未复核。",
            &[],
            pick("notes", &["outline", "facts"]),
        ))
        .unwrap();
    wait(|| {
        home.snapshot(&group, &missing.turn_id)
            .selected_turn
            .unwrap()
            .turn
            .status
            == "waiting_user"
    });
    let snapshot = home.snapshot(&group, &missing.turn_id);
    let selected = snapshot.selected_turn.unwrap();
    assert_eq!(
        selected.turn.error_code.as_deref(),
        Some("COMPARISON_PLAN_MISSING")
    );
    assert_eq!(selected.dispatches.len(), 1);
    assert_eq!(selected.dispatches[0].phase, "planner");
    assert!(snapshot
        .recent_messages
        .iter()
        .all(|m| m.turn_id != missing.turn_id || m.msg_kind != "plan"));
}

#[test]
fn conflict_capacity_and_stop_cover_all_branches_without_touching_another_turn() {
    let home = Home::new(true);
    let a = home.group("占用 A");
    let b = home.group("占用 B");
    let first = home
        .0
        .submit_turn(&req(
            &a,
            "比较 A",
            &["notes"],
            pick("notes", &["outline", "facts"]),
        ))
        .unwrap();
    home.rejected(
        req(&b, "比较 B", &["notes"], pick("notes", &["risks", "facts"])),
        "COMPARISON_TASK_CONFLICT",
    );
    home.rejected(
        req(&b, "普通 B", &["notes"], Value::Null),
        "COMPARISON_TASK_CONFLICT",
    );
    let other = home
        .0
        .submit_turn(&req(
            &b,
            "相同方案另一个任务",
            &["notes"],
            pick("notes", &["facts", "outline"]),
        ))
        .unwrap();
    assert_eq!(
        home.0
            .submit_turn(&req(
                &b,
                "超过五槽",
                &["notes"],
                pick("notes", &["facts", "outline"])
            ))
            .unwrap_err()
            .code,
        "BUSY"
    );
    wait(|| {
        home.snapshot(&a, &first.turn_id)
            .selected_turn
            .unwrap()
            .dispatches
            .iter()
            .all(|d| d.dispatch_state == "accepted")
    });
    let before_stop = home.snapshot(&a, &first.turn_id).selected_turn.unwrap();
    let finished_run = &before_stop.runs[0].run_id;
    fs::write(
        home.0
            .data_dir()
            .join("runs")
            .join(finished_run)
            .join("trigger-finish"),
        "",
    )
    .unwrap();
    wait(|| compare_labels(&home.snapshot(&a, &first.turn_id)).len() == 1);
    home.0
        .stop_turn(&StopTurnReq {
            group_id: a.clone(),
            turn_id: first.turn_id.clone(),
        })
        .unwrap();
    wait(|| {
        home.snapshot(&a, &first.turn_id)
            .selected_turn
            .unwrap()
            .turn
            .status
            == "stopped"
    });
    let stopped_snapshot = home.snapshot(&a, &first.turn_id);
    assert_eq!(compare_labels(&stopped_snapshot).len(), 1);
    let stopped = stopped_snapshot.selected_turn.unwrap();
    assert_eq!(stopped.runs.len(), 2);
    assert_eq!(
        stopped
            .dispatches
            .iter()
            .filter(|d| d.dispatch_state == "cancelled")
            .count(),
        1
    );
    assert_eq!(
        stopped
            .dispatches
            .iter()
            .filter(|d| d.dispatch_state == "settled")
            .count(),
        1
    );
    assert!(stopped.runs.iter().all(|r| r
        .drain_receipt
        .as_ref()
        .is_some_and(|d| d.verdict == "tree_exited")));
    assert_ne!(
        home.snapshot(&b, &other.turn_id)
            .selected_turn
            .unwrap()
            .turn
            .status,
        "stopped"
    );
    home.finish(&other.turn_id);
    wait(|| {
        home.snapshot(&b, &other.turn_id)
            .selected_turn
            .unwrap()
            .turn
            .status
            == "completed"
    });
}

#[test]
fn malformed_wrong_target_and_disabled_comparison_are_never_admitted() {
    let home = Home::new(false);
    let group = home.group("拒绝对比");
    for (bot, keys, mentions) in [
        ("notes", vec!["outline"], vec!["notes"]),
        ("notes", vec!["outline", "outline"], vec!["notes"]),
        ("notes", vec!["outline", "gpt"], vec!["notes"]),
        ("outsider", vec!["outline", "facts"], vec![]),
        ("lead", vec!["outline", "facts"], vec![]),
        ("review", vec!["outline", "facts"], vec!["notes"]),
    ] {
        home.rejected(
            req(&group, "不执行", &mentions, pick(bot, &keys)),
            "COMPARISON_TARGET_INVALID",
        );
    }
    for legacy in [json!([]), json!({"botId":"notes","modelKeys":["a","b"]})] {
        home.rejected(
            req(&group, "不执行真实模型", &["notes"], legacy),
            "CAPABILITY_NOT_ENABLED",
        );
    }
    let mut real = pick("notes", &["outline", "facts"]);
    real["modelKeys"] = json!(["a", "b"]);
    home.rejected(
        req(&group, "不可夹带模型", &["notes"], real),
        "COMPARISON_TARGET_INVALID",
    );
    let admin = swarmbot::runtime::call_uds(
        home.0.data_dir(),
        "Admin",
        json!({
            "action": "save_bot", "create": false,
            "bot": {"id":"notes", "name":"CLI 禁用探针", "agent":"codex", "enabled":true}
        }),
    )
    .unwrap();
    assert_eq!(admin["ok"], true, "{admin}");
    home.rejected(
        req(
            &group,
            "不启动真实 CLI",
            &["notes"],
            pick("notes", &["outline", "facts"]),
        ),
        "COMPARISON_TARGET_INVALID",
    );
    let peer =
        swarmbot::runtime::call_uds(home.0.data_dir(), "PeerDispatch", json!({"botId":"review"}))
            .unwrap();
    assert_eq!(peer["code"], "UNKNOWN_OP");
    home.stop_daemon();
    let disabled = Home::client(home.0.data_dir().to_owned(), false, false);
    assert_eq!(
        disabled
            .submit_turn(&req(
                &group,
                "未打开离线模式",
                &["notes"],
                pick("notes", &["outline", "facts"])
            ))
            .unwrap_err()
            .code,
        "CAPABILITY_NOT_ENABLED"
    );
    let count: u32 = home
        .db()
        .query_row("SELECT COUNT(*) FROM swarm_group_turns", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0);
}
