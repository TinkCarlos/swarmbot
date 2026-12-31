use rusqlite::{Connection, OpenFlags};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};
use swarmbot::desktop::{
    run_status_label, turn_status_label, ConnectionMode, DesktopClient, DesktopClientConfig,
    DesktopState, ReadOrigin, SnapshotApplyOutcome, SubmitOperation,
};
use swarmbot::protocol::{
    BotEntry, BotStoreFile, BotSummaryView, CreateGroupReq, DrainReceipt, GroupView, ListGroupsReq,
    MessageView, ReadSnapshotReq, ReadSnapshotResp, RunReceipt, RunView, StopTurnReq, StopTurnResp,
    SubmitTurnReq, SubmitTurnResp, TurnSummaryView,
};
use swarmbot::runtime;
use swarmbot::storage::{self, ApiError, Storage};
use swarmbot::{new_uuid, now_ms, MAX_ACTIVE_GROUPS, MAX_WATCH_SEQS, OFFLINE_STUB_AGENT};

struct TempGuard {
    dir: PathBuf,
}

impl TempGuard {
    fn new(label: &str) -> Self {
        let dir =
            PathBuf::from("/private/tmp").join(format!("swarmbot-ui-test-{label}-{}", new_uuid()));
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self { dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        if let Ok(client) = DesktopClient::new(DesktopClientConfig {
            data_dir: self.dir.clone(),
            daemon_bin: None,
            allow_offline_stub: false,
            offline_hold_until_finish: false,
        }) {
            let _ = client.shutdown_daemon();
        }
        let needle = self.dir.to_string_lossy().to_string();
        let _ = Command::new("pkill").args(["-f", &needle]).status();
        thread::sleep(Duration::from_millis(80));
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn write_bots(dir: &Path, bots: Vec<BotEntry>) {
    let file = BotStoreFile { bots };
    fs::write(
        dir.join("bots.json"),
        serde_json::to_string_pretty(&file).unwrap(),
    )
    .unwrap();
}

fn default_stub_bots() -> Vec<BotEntry> {
    vec![
        BotEntry {
            id: "lead".into(),
            name: "群主".into(),
            agent: OFFLINE_STUB_AGENT.into(),
            enabled: true,
            custom_command: None,
        },
        BotEntry {
            id: "member-1".into(),
            name: "成员一".into(),
            agent: OFFLINE_STUB_AGENT.into(),
            enabled: true,
            custom_command: None,
        },
        BotEntry {
            id: "member-2".into(),
            name: "成员二".into(),
            agent: OFFLINE_STUB_AGENT.into(),
            enabled: true,
            custom_command: None,
        },
    ]
}

fn dummy_group(id: &str, rev: &str) -> GroupView {
    GroupView {
        id: id.into(),
        name: "测试群".into(),
        coordinator_bot_id: "lead".into(),
        member_bot_ids: vec!["member-1".into(), "member-2".into()],
        default_multi_model_enabled: false,
        status: "active".into(),
        last_read_seq: "0".into(),
        revision: rev.into(),
    }
}

fn dummy_turn(id: &str, group_id: &str, seq: &str, status: &str) -> TurnSummaryView {
    TurnSummaryView {
        id: id.into(),
        group_id: group_id.into(),
        execution_id: format!("exec-{id}"),
        status: status.into(),
        trigger_mode: "mention".into(),
        cancel_epoch: 0,
        stop_id: None,
        error_code: None,
        error_message: None,
        summary_text: None,
        user_message_seq: seq.into(),
    }
}

fn dummy_msg(seq: i64, turn_id: &str, kind: &str, body: &str) -> MessageView {
    MessageView {
        seq: seq.to_string(),
        id: format!("msg-{seq}"),
        turn_id: turn_id.into(),
        sender_type: "member".into(),
        sender_bot_id: Some("member-1".into()),
        sender_name: "成员一".into(),
        sender_model: None,
        msg_kind: kind.into(),
        content_md: body.into(),
        attachments: Vec::new(),
        run_id: None,
    }
}

#[test]
fn list_groups_empty_no_db_bots_boundary_and_explain_plans() {
    let guard = TempGuard::new("list-groups");
    let dir = guard.path();

    // 1. Empty directory: missing bots.json and missing swarm.db must return empty list without creating DB.
    let empty_resp = storage::open_readonly_group_list(dir).expect("empty dir list_groups");
    assert!(empty_resp.ok);
    assert!(empty_resp.items.is_empty());
    assert!(empty_resp.bots.is_empty());
    assert!(!dir.join("swarm.db").exists());
    assert!(!dir.join("swarm.db-wal").exists());

    // 2. Malformed bots.json must error rather than being swallowed.
    fs::write(dir.join("bots.json"), "{invalid json").unwrap();
    let bad_err = storage::open_readonly_group_list(dir).unwrap_err();
    assert_eq!(bad_err.code, "BOTS_CONFIG_INVALID");
    fs::remove_file(dir.join("bots.json")).unwrap();

    // 3. Symlinked bots.json / swarm.db / swarm.db-wal must be rejected.
    let target = dir.join("real-target.txt");
    fs::write(&target, "{\"bots\":[]}").unwrap();
    symlink(&target, dir.join("bots.json")).unwrap();
    assert_eq!(
        storage::open_readonly_group_list(dir).unwrap_err().code,
        "FORBIDDEN_SYMLINK"
    );
    fs::remove_file(dir.join("bots.json")).unwrap();

    symlink(&target, dir.join("swarm.db")).unwrap();
    assert_eq!(
        storage::open_readonly_group_list(dir).unwrap_err().code,
        "FORBIDDEN_SYMLINK"
    );
    fs::remove_file(dir.join("swarm.db")).unwrap();

    symlink(&target, dir.join("swarm.db-wal")).unwrap();
    assert_eq!(
        storage::open_readonly_group_list(dir).unwrap_err().code,
        "FORBIDDEN_SYMLINK"
    );
    fs::remove_file(dir.join("swarm.db-wal")).unwrap();

    // 4. BotSummaryView must hide customCommand and reject unknown fields.
    write_bots(
        dir,
        vec![
            BotEntry {
                id: "lead".into(),
                name: "群主".into(),
                agent: OFFLINE_STUB_AGENT.into(),
                enabled: true,
                custom_command: None,
            },
            BotEntry {
                id: "member-1".into(),
                name: "成员一".into(),
                agent: OFFLINE_STUB_AGENT.into(),
                enabled: true,
                custom_command: None,
            },
            BotEntry {
                id: "member-2".into(),
                name: "成员二".into(),
                agent: OFFLINE_STUB_AGENT.into(),
                enabled: false,
                custom_command: None,
            },
            BotEntry {
                id: "real-codex".into(),
                name: "Codex".into(),
                agent: "codex".into(),
                enabled: true,
                custom_command: None,
            },
            BotEntry {
                id: "custom-stub".into(),
                name: "自定义".into(),
                agent: OFFLINE_STUB_AGENT.into(),
                enabled: true,
                custom_command: Some("/usr/bin/secret --token xyz".into()),
            },
        ],
    );

    let summary_only = storage::open_readonly_group_list(dir).expect("bots without db");
    assert!(!dir.join("swarm.db").exists());
    assert_eq!(summary_only.bots.len(), 5);
    assert!(summary_only.bots[0].executable_offline_stub);
    assert!(summary_only.bots[1].executable_offline_stub);
    assert!(!summary_only.bots[2].executable_offline_stub);
    assert!(!summary_only.bots[3].executable_offline_stub);
    assert!(!summary_only.bots[4].executable_offline_stub);

    let serialized = serde_json::to_string(&summary_only).unwrap();
    assert!(!serialized.contains("customCommand"));
    assert!(!serialized.contains("/usr/bin/secret"));
    assert!(!serialized.contains("xyz"));

    assert!(serde_json::from_str::<ListGroupsReq>(r#"{"extra":1}"#).is_err());
    assert!(serde_json::from_str::<BotSummaryView>(
        r#"{"id":"b","name":"n","agent":"offline_stub","enabled":true,"executableOfflineStub":true,"customCommand":"echo"}"#
    )
    .is_err());

    // 5. Real SQLite ordering, member order, and EXPLAIN QUERY PLAN verification (zero N+1).
    let bots_map = storage::load_bots(dir).unwrap();
    let mut st = Storage::open(dir).unwrap();
    let g1 = st
        .create_group(
            &new_uuid(),
            "owner",
            &CreateGroupReq {
                name: "先建群".into(),
                coordinator_bot_id: "lead".into(),
                member_bot_ids: vec!["real-codex".into(), "member-1".into()],
                workspace_ref: None,
                default_multi_model_enabled: None,
            },
            &bots_map,
        )
        .unwrap()
        .group;
    thread::sleep(Duration::from_millis(5));
    let g2 = st
        .create_group(
            &new_uuid(),
            "owner",
            &CreateGroupReq {
                name: "后建群".into(),
                coordinator_bot_id: "lead".into(),
                member_bot_ids: vec!["member-1".into(), "real-codex".into()],
                workspace_ref: None,
                default_multi_model_enabled: None,
            },
            &bots_map,
        )
        .unwrap()
        .group;
    drop(st);

    let listed = storage::open_readonly_group_list(dir).expect("list with two groups");
    assert_eq!(listed.items.len(), 2);
    assert_eq!(listed.items[0].id, g2.id);
    assert_eq!(
        listed.items[0].member_bot_ids,
        vec!["member-1", "real-codex"]
    );
    assert_eq!(listed.items[1].id, g1.id);
    assert_eq!(
        listed.items[1].member_bot_ids,
        vec!["real-codex", "member-1"]
    );

    let raw = Connection::open_with_flags(
        dir.join("swarm.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .unwrap();
    let list_plan: Vec<String> = raw
        .prepare(&format!("EXPLAIN QUERY PLAN {}", storage::LIST_GROUPS_SQL))
        .unwrap()
        .query_map([MAX_ACTIVE_GROUPS], |r| r.get(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        list_plan
            .iter()
            .any(|l| l.contains("idx_groups_status_updated"))
            && !list_plan.iter().any(|l| l.contains("TEMP B-TREE")),
        "unexpected LIST_GROUPS_SQL plan: {list_plan:?}"
    );

    let members_sql = storage::list_group_members_sql(2);
    let members_plan: Vec<String> = raw
        .prepare(&format!("EXPLAIN QUERY PLAN {members_sql}"))
        .unwrap()
        .query_map([&g1.id, &g2.id], |r| r.get(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        members_plan
            .iter()
            .any(|l| l.contains("SEARCH swarm_group_members USING PRIMARY KEY")),
        "unexpected members batch plan: {members_plan:?}"
    );
}

#[test]
fn desktop_state_watches_latest_progress_before_filling_with_recent_messages() {
    let mut state = DesktopState::new();
    for seq in 100..220 {
        state
            .messages_by_seq
            .insert(seq, dummy_msg(seq, "t1", "progress", "p"));
    }
    assert_eq!(state.watch_seqs_for_request().len(), MAX_WATCH_SEQS);

    let latest: Vec<_> = (120..220).map(|seq| seq.to_string()).collect();
    assert_eq!(state.watch_seqs_for_request(), latest);

    // Only the oldest card is progress; it must survive the newer chat messages.
    for (_, msg) in state.messages_by_seq.range_mut(101..) {
        msg.msg_kind = "chat".into();
    }
    let mut expected = latest;
    expected[0] = "100".into();
    assert_eq!(state.watch_seqs_for_request(), expected);
}

#[test]
fn desktop_state_in_flight_submits_are_scoped_to_their_group() {
    let mut state = DesktopState::new();
    state.select_group(Some("g1".into()));
    let first = state.prepare_submit("第一条").unwrap();
    state.select_group(Some("g2".into()));
    assert!(state.can_submit("第一条"));
    state.prepare_submit("第一条").unwrap();
    for group in ["g1", "g2"] {
        state.select_group(Some(group.into()));
        assert!(!state.can_submit("第一条"));
        assert!(state.prepare_submit("第一条").is_err());
    }

    state.select_turn(Some("t-g2".into()));
    state.status_banner = Some("g2".into());
    let error = ApiError::new("STORAGE_BUSY", "busy");
    state.on_submit_error("g1", &error);
    state.on_stop_error("t-g1", &error);
    assert_eq!(state.status_banner.as_deref(), Some("g2"));
    assert_eq!(state.selected_turn_id.as_deref(), Some("t-g2"));
    assert!(!state.can_submit("第一条"));
    state.select_group(Some("g1".into()));
    assert!(state.can_submit("第一条"));
    let retry = state.prepare_submit("第一条").unwrap();
    assert_ne!(retry.client_message_id, first.client_message_id);
    state.on_submit_error("g2", &ApiError::new("IDEMPOTENCY_CONFLICT", "conflict"));
    assert!(state.status_banner.is_none());
    assert!(state.prepare_submit("第一条").is_err());
    state.on_submit_error("g1", &error);
    assert_eq!(
        state.prepare_submit("第一条").unwrap().client_message_id,
        retry.client_message_id
    );
}

#[test]
fn desktop_unknown_delivery_retries_same_turn_after_group_switch() {
    use serde_json::json;
    let temp = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("r-{}", &new_uuid()[..10]));
    fs::create_dir(&temp).unwrap();
    let guard = TempGuard { dir: temp };
    let root = guard.path().join("out");
    fs::create_dir(&root).unwrap();
    let client = DesktopClient::new(DesktopClientConfig {
        data_dir: guard.path().join("db"),
        daemon_bin: Some(env!("CARGO_BIN_EXE_swarmbot").into()),
        allow_offline_stub: true,
        offline_hold_until_finish: true,
    })
    .unwrap();
    client.install_offline_team().unwrap();
    let call = |op, body| runtime::call_uds(client.data_dir(), op, body).unwrap();
    let created = call(
        "ManageGroup",
        json!({"action":"create","createId":new_uuid(),"form":{"name":"交付重试","workspaceDir":root,"coordinatorBotId":"lead","memberBotIds":["notes","review"]}}),
    );
    assert_eq!(created["ok"], true, "{created}");
    let id = created["group"]["id"].as_str().unwrap();
    let (config_revision, workspace_dir) = client.artifact_target(id).unwrap();
    let allowed = call(
        "Admin",
        json!({"action":"save_details","id":"notes","details":{"permissionMode":"agent","seatbeltProfile":"workspace_write"}}),
    );
    assert_eq!(allowed["ok"], true, "{allowed}");
    let mut state = DesktopState::new();
    state.select_group(Some(id.into()));
    state
        .add_attachment(swarmbot::attachments::Attachment::File {
            name: "范围.txt".into(),
            preview: Some("复核报价".into()),
            truncated: false,
            asset_id: None,
        })
        .unwrap();
    let draft = "@notes 复核报价。";
    let comparison =
        Some(json!({"mode":"offline","botId":"notes","strategyKeys":["facts","outline"]}));
    let first = state
        .prepare_submission(
            draft,
            comparison,
            SubmitOperation::Files {
                config_revision,
                workspace_dir,
            },
        )
        .unwrap();
    let accepted = client.submit_envelope(&first).unwrap();
    // The actual offline daemon accepted it; simulate losing only the UI's receipt.
    state.select_group(Some("other".into()));
    state.on_submit_error(id, &ApiError::new("SUBMIT_OUTCOME_UNKNOWN", "reply lost"));
    assert!(state.unresolved_submission().is_none());
    assert!(state.draft_attachments().is_empty());
    assert!(!state.confirm_new_submission());
    state.select_group(Some(id.into()));
    assert!(
        state.prepare_submit(draft).is_err(),
        "plain API must not downgrade a delivery"
    );
    state.discard_submit_key();
    state.remove_attachment(0);
    assert_eq!(state.draft_attachments().len(), 1);
    state.on_draft_changed("改稿");
    let retry = |state: &mut DesktopState| {
        // The visible delivery and comparison editors were reset by the group switch.
        let retry = state
            .prepare_submission("改稿", None, SubmitOperation::Chat)
            .unwrap();
        assert_eq!(retry.operation, first.operation);
        assert_eq!(
            serde_json::to_value(&retry.request).unwrap(),
            serde_json::to_value(&first.request).unwrap()
        );
        retry
    };
    retry(&mut state);
    state.on_submit_error(id, &ApiError::new("IDEMPOTENCY_CONFLICT", "conflict"));
    let reply = client.submit_envelope(&retry(&mut state)).unwrap();
    assert!(reply.deduplicated);
    assert_eq!(reply.turn_id, accepted.turn_id);
    assert_eq!(reply.user_message_seq, accepted.user_message_seq);
    state.on_submit_success(id, state.view_epoch, &reply);
    assert!(state.unresolved_submission().is_none());
    assert!(state.draft_attachments().is_empty());
    let db = Connection::open_with_flags(
        client.data_dir().join("swarm.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let turns: u64 = db
        .query_row(
            "SELECT count(*) FROM swarm_group_turns WHERE group_id=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(turns, 1);
    let faults = client.data_dir().join("fault");
    fs::create_dir_all(&faults).unwrap();
    fs::write(faults.join(format!("finish-turn-{}", reply.turn_id)), "1").unwrap();
    wait_until(
        "delivery retries finish the original turn",
        Duration::from_secs(8),
        || {
            let (snapshot, _) = client
                .read_snapshot(&ReadSnapshotReq {
                    group_id: id.into(),
                    turn_id: Some(reply.turn_id.clone()),
                    watch_seqs: None,
                    limit: None,
                })
                .unwrap();
            (snapshot.selected_turn?.turn.status == "completed").then_some(())
        },
    );
    client.shutdown_daemon().unwrap();
}

#[test]
fn desktop_unknown_chat_requires_confirmation_before_rotating_key() {
    let mut state = DesktopState::new();
    state.select_group(Some("g1".into()));
    let first = state.prepare_submit("第一条").unwrap();
    state.select_group(Some("g2".into()));
    state.on_submit_error("g1", &ApiError::new("SUBMIT_OUTCOME_UNKNOWN", "reply lost"));
    state.select_group(Some("g1".into()));
    state.on_ime_preedit("mei");
    assert!(!state.can_submit("第一条"));
    assert!(state.prepare_submit("第一条").is_err());
    assert!(!state.confirm_new_submission());
    state.on_ime_commit("没");
    let retry = state.prepare_submit("别的草稿").unwrap();
    assert_eq!(retry.client_message_id, first.client_message_id);
    assert_eq!(retry.text, first.text);
    assert!(!state.confirm_new_submission());
    state.on_submit_error("g1", &ApiError::new("STORAGE_BUSY", "busy"));
    assert!(state.confirm_new_submission());
    assert_ne!(
        state.prepare_submit("别的草稿").unwrap().client_message_id,
        first.client_message_id
    );
}

#[test]
fn desktop_state_epoch_revision_seq_ime_idempotency_and_stop_labels() {
    let mut state = DesktopState::new();
    assert_eq!(state.connection_mode, ConnectionMode::IdleEmpty);

    // Empty read without DB remains IdleEmpty; with DB becomes ReadonlyOffline; UDS becomes DaemonConnected.
    state.apply_group_list(
        swarmbot::protocol::ListGroupsResp {
            ok: true,
            items: Vec::new(),
            bots: Vec::new(),
        },
        ReadOrigin::ReadonlySqlite,
        false,
    );
    assert_eq!(state.connection_mode, ConnectionMode::IdleEmpty);

    state.apply_group_list(
        swarmbot::protocol::ListGroupsResp {
            ok: true,
            items: vec![dummy_group("g1", "1"), dummy_group("g2", "1")],
            bots: Vec::new(),
        },
        ReadOrigin::ReadonlySqlite,
        true,
    );
    assert_eq!(state.connection_mode, ConnectionMode::ReadonlyOffline);
    assert_eq!(state.selected_group_id.as_deref(), Some("g1"));

    let e1 = state.view_epoch;
    let e2 = state.select_turn(Some("t1".into()));
    assert!(e2 > e1);

    // Stale epoch, wrong group, and non-numeric revision are ignored.
    assert_eq!(
        state.apply_snapshot(
            e1,
            ReadSnapshotResp {
                ok: true,
                revision: "10".into(),
                last_read_seq: "0".into(),
                latest_seq: "10".into(),
                group: dummy_group("g1", "10"),
                active_turns: vec![],
                recent_turns: vec![],
                selected_turn: None,
                recent_messages: vec![],
                watched_messages: vec![],
            },
            ReadOrigin::DaemonUds,
        ),
        SnapshotApplyOutcome::IgnoredStaleEpoch
    );
    assert_eq!(
        state.apply_snapshot(
            e2,
            ReadSnapshotResp {
                ok: true,
                revision: "10".into(),
                last_read_seq: "0".into(),
                latest_seq: "10".into(),
                group: dummy_group("g2", "10"),
                active_turns: vec![],
                recent_turns: vec![],
                selected_turn: None,
                recent_messages: vec![],
                watched_messages: vec![],
            },
            ReadOrigin::DaemonUds,
        ),
        SnapshotApplyOutcome::IgnoredGroupMismatch
    );
    assert_eq!(
        state.apply_snapshot(
            e2,
            ReadSnapshotResp {
                ok: true,
                revision: "bad".into(),
                last_read_seq: "0".into(),
                latest_seq: "10".into(),
                group: dummy_group("g1", "bad"),
                active_turns: vec![],
                recent_turns: vec![],
                selected_turn: None,
                recent_messages: vec![],
                watched_messages: vec![],
            },
            ReadOrigin::DaemonUds,
        ),
        SnapshotApplyOutcome::IgnoredInvalidRevision
    );

    // Numeric revision ("9" < "10"), numeric seq ordering ("2", "9", "10"), in-place watched_messages update, turn dedup.
    let shared_turn = dummy_turn("t1", "g1", "2", "running");
    assert_eq!(
        state.apply_snapshot(
            e2,
            ReadSnapshotResp {
                ok: true,
                revision: "10".into(),
                last_read_seq: "0".into(),
                latest_seq: "10".into(),
                group: dummy_group("g1", "10"),
                active_turns: vec![shared_turn.clone()],
                recent_turns: vec![shared_turn],
                selected_turn: None,
                recent_messages: vec![
                    dummy_msg(10, "t1", "summary", "十"),
                    dummy_msg(2, "t1", "progress", "旧进度"),
                    dummy_msg(9, "t1", "chat", "九"),
                ],
                watched_messages: vec![],
            },
            ReadOrigin::DaemonUds,
        ),
        SnapshotApplyOutcome::Applied {
            should_snap_to_end: true
        }
    );
    assert_eq!(state.merged_turns().len(), 1);
    assert_eq!(
        state.messages_by_seq.keys().copied().collect::<Vec<_>>(),
        vec![2, 9, 10]
    );
    assert_eq!(
        state.apply_snapshot(
            e2,
            ReadSnapshotResp {
                ok: true,
                revision: "9".into(),
                last_read_seq: "0".into(),
                latest_seq: "9".into(),
                group: dummy_group("g1", "9"),
                active_turns: vec![],
                recent_turns: vec![],
                selected_turn: None,
                recent_messages: vec![],
                watched_messages: vec![],
            },
            ReadOrigin::DaemonUds,
        ),
        SnapshotApplyOutcome::IgnoredStaleRevision
    );

    // Finishing an existing progress card can add lines without changing its sequence.
    assert_eq!(
        state.apply_snapshot(
            e2,
            ReadSnapshotResp {
                ok: true,
                revision: "10".into(),
                last_read_seq: "0".into(),
                latest_seq: "10".into(),
                group: dummy_group("g1", "10"),
                active_turns: vec![],
                recent_turns: vec![],
                selected_turn: None,
                recent_messages: vec![],
                watched_messages: vec![dummy_msg(2, "t1", "progress", "完成\n新增一行")],
            },
            ReadOrigin::DaemonUds
        ),
        SnapshotApplyOutcome::Applied {
            should_snap_to_end: true
        }
    );

    // Scroll anchor away from bottom: appending message must NOT steal scroll.
    state.on_scroll(1000.0, 400.0, 120.0);
    assert!(state.should_show_jump_to_bottom());
    assert!(!state.at_tail);
    assert_eq!(
        state.apply_snapshot(
            e2,
            ReadSnapshotResp {
                ok: true,
                revision: "11".into(),
                last_read_seq: "0".into(),
                latest_seq: "11".into(),
                group: dummy_group("g1", "11"),
                active_turns: vec![],
                recent_turns: vec![],
                selected_turn: None,
                recent_messages: vec![dummy_msg(11, "t1", "chat", "十一")],
                watched_messages: vec![dummy_msg(2, "t1", "progress", "原地更新")],
            },
            ReadOrigin::DaemonUds,
        ),
        SnapshotApplyOutcome::Applied {
            should_snap_to_end: false
        }
    );
    assert_eq!(
        state.messages_by_seq.get(&2).unwrap().content_md,
        "原地更新"
    );

    // IME preedit blocks submit; empty preedit / commit / closed reset it.
    state.on_ime_preedit("qun zhu");
    assert!(state.is_composing());
    assert!(!state.can_submit("你好"));
    assert!(state.prepare_submit("你好").is_err());
    state.on_ime_preedit("");
    assert!(!state.is_composing());
    state.on_ime_preedit("qun");
    state.on_ime_commit("群");
    assert!(!state.is_composing());
    state.on_ime_preedit("tuo");
    state.on_ime_closed();
    assert!(!state.is_composing());

    // Idempotency key reuse across retryable errors, rotation on draft change or conflict, and cross-group isolation.
    let req1 = state.prepare_submit("第一条").expect("submit 1");
    assert!(!state.can_submit("第一条"));
    assert!(state.prepare_submit("第一条").is_err());
    state.on_submit_error("g1", &ApiError::new("STORAGE_BUSY", "busy"));
    assert!(state.can_submit("第一条"));
    let req1_retry = state.prepare_submit("第一条").expect("retry 1");
    assert_eq!(req1.client_message_id, req1_retry.client_message_id);
    state.on_submit_error("g1", &ApiError::new("IDEMPOTENCY_CONFLICT", "conflict"));
    let req1_after_conflict = state.prepare_submit("第一条").expect("after conflict");
    assert_ne!(
        req1.client_message_id,
        req1_after_conflict.client_message_id
    );

    // Cross-group late submit/stop acks release locks without hijacking new group.
    let g1_epoch = state.view_epoch;
    state.select_group(Some("g2".into()));
    let req2 = state
        .prepare_submit("第一条")
        .expect("g2 independent of g1");
    state.on_submit_success(
        "g1",
        g1_epoch,
        &SubmitTurnResp {
            ok: true,
            accepted: true,
            deduplicated: false,
            turn_id: "t-late-g1".into(),
            status: "running".into(),
            trigger_mode: "mention".into(),
            user_message_seq: "99".into(),
            revision: "99".into(),
        },
    );
    assert!(!state.can_submit("第一条"));
    assert!(state.prepare_submit("第一条").is_err());
    state.on_submit_error("g2", &ApiError::new("STORAGE_BUSY", "busy"));
    assert!(state.can_submit("第一条"));
    assert_eq!(
        state.prepare_submit("第一条").unwrap().client_message_id,
        req2.client_message_id
    );
    state.on_submit_error("g2", &ApiError::new("STORAGE_BUSY", "busy"));
    assert_eq!(state.selected_group_id.as_deref(), Some("g2"));
    assert!(state.selected_turn_id.is_none());

    state.stop_submitting_turn_ids.insert("t-g1".into());
    state.on_stop_ack(
        "g1",
        g1_epoch,
        &StopTurnResp {
            ok: true,
            turn_id: "t-g1".into(),
            status: "stopping".into(),
            stop_id: Some("stop-1".into()),
            cancel_epoch: 1,
            revision: "100".into(),
        },
    );
    assert!(!state.stop_submitting_turn_ids.contains("t-g1"));
    state.select_group(Some("g1".into()));
    assert!(state.can_submit("第一条"), "late success must release g1");
    state.select_group(Some("g2".into()));

    // Stop guard and Chinese status labels (including cancellation diagnostic separation).
    state.selected_turn_id = None;
    assert!(!state.can_stop_selected_turn());
    assert!(state.begin_stop_selected_turn().is_err());

    let mut t_stopping = dummy_turn("ts", "g2", "1", "stopping");
    assert_eq!(turn_status_label(&t_stopping, true), "正在提交停止");
    assert_eq!(turn_status_label(&t_stopping, false), "正在停止");
    t_stopping.error_code = Some("OUTCOME_UNKNOWN".into());
    assert_eq!(turn_status_label(&t_stopping, false), "停止结果待核实");
    t_stopping.status = "stopped".into();
    t_stopping.stop_id = Some("sid-1".into());
    assert_eq!(turn_status_label(&t_stopping, false), "已手动停止");
    t_stopping.status = "waiting_user".into();
    assert_eq!(turn_status_label(&t_stopping, false), "待核实");

    let stop_turn = dummy_turn("t-stopped", "g2", "2", "stopped");
    let failed_in_stop_run = RunView {
        run_id: "r-1".into(),
        sender_model: None,
        turn_id: "t-stopped".into(),
        dispatch_id: "d-1".into(),
        root_run_id: "r-1".into(),
        slot_epoch: Some(1),
        bot_id: "member-1".into(),
        admitted_epoch: 1,
        through_source_seq: 1,
        process_stage: Some("accepted".into()),
        terminal_receipt: Some(RunReceipt {
            v: 1,
            execution_id: "e-1".into(),
            dispatch_id: "d-1".into(),
            run_id: "r-1".into(),
            attempt_epoch: 1,
            status: "failed".into(),
            reason_code: "ACP_EXITED_EARLY".into(),
            exit_code: Some(143),
            finished_at_ms: now_ms(),
            summary: None,
            output_ref: None,
        }),
        drain_receipt: Some(DrainReceipt {
            v: 1,
            execution_id: "e-1".into(),
            run_id: "r-1".into(),
            attempt_epoch: 1,
            stop_id: Some("sid-1".into()),
            verdict: "tree_exited".into(),
            observed_at_ms: now_ms(),
            owner_boot_id: "boot-1".into(),
        }),
    };
    let mut pending = failed_in_stop_run.clone();
    pending.drain_receipt = None;
    assert_eq!(
        run_status_label(&pending, &dummy_turn("ts", "g2", "1", "stopping")).0,
        "正在停止"
    );
    let (label_stopped, diag_stopped) = run_status_label(&failed_in_stop_run, &stop_turn);
    assert_eq!(label_stopped, "已手动停止");
    assert!(diag_stopped.unwrap().contains("ACP_EXITED_EARLY"));

    let fail_turn = dummy_turn("t-failed", "g2", "3", "failed");
    let (label_failed, diag_failed) = run_status_label(&failed_in_stop_run, &fail_turn);
    assert_eq!(label_failed, "执行失败");
    assert!(diag_failed.unwrap().contains("ACP_EXITED_EARLY"));
}

fn wait_until<T>(label: &str, timeout: Duration, mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(val) = poll() {
            return val;
        }
        thread::sleep(Duration::from_millis(40));
    }
    panic!("timeout waiting for: {label}");
}

#[test]
fn desktop_client_daemon_lifecycle_siblings_stop_offline_fallback_and_restart_readback() {
    let guard = TempGuard::new("client-lifecycle");
    let dir = guard.path();
    write_bots(dir, default_stub_bots());

    let client = DesktopClient::new(DesktopClientConfig {
        data_dir: dir.to_path_buf(),
        daemon_bin: Some(PathBuf::from(env!("CARGO_BIN_EXE_swarmbot"))),
        allow_offline_stub: true,
        offline_hold_until_finish: true,
    })
    .expect("desktop client");

    // 1. Cold empty read: readonly SQLite without creating swarm.db or starting daemon.
    let (empty_list, origin0) = client.list_groups().expect("cold empty list");
    assert_eq!(origin0, ReadOrigin::ReadonlySqlite);
    assert!(empty_list.items.is_empty());
    assert_eq!(empty_list.bots.len(), 3);
    assert!(!dir.join("swarm.db").exists());
    assert!(!dir.join("runtime.sock").exists());

    // 2. CreateGroup lazily starts daemon.
    let created = client
        .create_group(&CreateGroupReq {
            name: "同群双轮测试".into(),
            coordinator_bot_id: "lead".into(),
            member_bot_ids: vec!["member-1".into(), "member-2".into()],
            workspace_ref: None,
            default_multi_model_enabled: Some(false),
        })
        .expect("create group");
    let group_id = created.group.id.clone();

    let (listed, origin1) = client.list_groups().expect("list via uds");
    assert_eq!(origin1, ReadOrigin::DaemonUds);
    assert_eq!(listed.items.len(), 1);
    assert_eq!(listed.items[0].id, group_id);

    // 3. Submit concurrent turns A and B in the same group.
    let turn_a = client
        .submit_turn(&SubmitTurnReq {
            group_id: group_id.clone(),
            client_message_id: new_uuid(),
            text: "@成员一 执行任务A".into(),
            mentions: None,
            attachments: None,
            comparison: None,
        })
        .expect("submit A")
        .turn_id;
    let turn_b = client
        .submit_turn(&SubmitTurnReq {
            group_id: group_id.clone(),
            client_message_id: new_uuid(),
            text: "@成员二 执行任务B".into(),
            mentions: None,
            attachments: None,
            comparison: None,
        })
        .expect("submit B")
        .turn_id;

    let run_id_a = wait_until("turn A accepted", Duration::from_secs(5), || {
        let (snap, _) = client
            .read_snapshot(&ReadSnapshotReq {
                group_id: group_id.clone(),
                turn_id: Some(turn_a.clone()),
                watch_seqs: None,
                limit: None,
            })
            .ok()?;
        let st = snap.selected_turn?;
        if st.turn.status == "running" && !st.runs.is_empty() {
            Some(st.runs[0].run_id.clone())
        } else {
            None
        }
    });
    let run_id_b = wait_until("turn B accepted", Duration::from_secs(5), || {
        let (snap, _) = client
            .read_snapshot(&ReadSnapshotReq {
                group_id: group_id.clone(),
                turn_id: Some(turn_b.clone()),
                watch_seqs: None,
                limit: None,
            })
            .ok()?;
        let st = snap.selected_turn?;
        if st.turn.status == "running" && !st.runs.is_empty() {
            Some(st.runs[0].run_id.clone())
        } else {
            None
        }
    });

    // 4. Stop only Turn A; Turn A becomes stopped + tree_exited while Turn B keeps running with same run_id.
    let stop_resp = client
        .stop_turn(&StopTurnReq {
            group_id: group_id.clone(),
            turn_id: turn_a.clone(),
        })
        .expect("stop A");
    assert_eq!(stop_resp.status, "stopping");
    assert!(stop_resp.stop_id.is_some());
    assert!(stop_resp.cancel_epoch >= 1);

    wait_until(
        "turn A stopped + tree_exited",
        Duration::from_secs(8),
        || {
            let (snap, _) = client
                .read_snapshot(&ReadSnapshotReq {
                    group_id: group_id.clone(),
                    turn_id: Some(turn_a.clone()),
                    watch_seqs: None,
                    limit: None,
                })
                .ok()?;
            let st = snap.selected_turn?;
            if st.turn.status == "stopped"
                && st
                    .runs
                    .first()
                    .and_then(|r| r.drain_receipt.as_ref())
                    .is_some_and(|d| d.verdict == "tree_exited")
            {
                Some(())
            } else {
                None
            }
        },
    );

    let (snap_b_while_a_stopped, _) = client
        .read_snapshot(&ReadSnapshotReq {
            group_id: group_id.clone(),
            turn_id: Some(turn_b.clone()),
            watch_seqs: None,
            limit: None,
        })
        .expect("read B while A stopped");
    let st_b = snap_b_while_a_stopped.selected_turn.unwrap();
    assert_eq!(st_b.turn.status, "running");
    assert_eq!(st_b.runs[0].run_id, run_id_b);

    // 5. Release Turn B and wait for completed.
    fs::create_dir_all(dir.join("fault")).unwrap();
    fs::write(
        dir.join("fault").join(format!("finish-turn-{turn_b}")),
        b"1",
    )
    .unwrap();
    wait_until("turn B completed", Duration::from_secs(5), || {
        let (snap, _) = client
            .read_snapshot(&ReadSnapshotReq {
                group_id: group_id.clone(),
                turn_id: Some(turn_b.clone()),
                watch_seqs: None,
                limit: None,
            })
            .ok()?;
        let st = snap.selected_turn?;
        (st.turn.status == "completed").then_some(())
    });

    // 6. Shutdown daemon and verify readonly SQLite fallback without launching daemon.
    client.shutdown_daemon().expect("shutdown daemon");
    wait_until("daemon socket removed", Duration::from_secs(5), || {
        (!dir.join("runtime.sock").exists()).then_some(())
    });

    let (offline_list, offline_list_origin) = client.list_groups().expect("offline list_groups");
    assert_eq!(offline_list_origin, ReadOrigin::ReadonlySqlite);
    assert_eq!(offline_list.items.len(), 1);
    assert!(!dir.join("runtime.sock").exists());

    let (offline_snap_a, offline_snap_origin) = client
        .read_snapshot(&ReadSnapshotReq {
            group_id: group_id.clone(),
            turn_id: Some(turn_a.clone()),
            watch_seqs: None,
            limit: None,
        })
        .expect("offline snapshot A");
    assert_eq!(offline_snap_origin, ReadOrigin::ReadonlySqlite);
    assert_eq!(
        offline_snap_a.selected_turn.as_ref().unwrap().turn.status,
        "stopped"
    );
    assert_eq!(
        offline_snap_a.selected_turn.as_ref().unwrap().runs[0]
            .drain_receipt
            .as_ref()
            .unwrap()
            .verdict,
        "tree_exited"
    );

    // 7. Reconnect daemon and confirm consistent readback with zero re-dispatch.
    client.connect_daemon().expect("reconnect daemon");
    let (re_snap_a, re_origin_a) = client
        .read_snapshot(&ReadSnapshotReq {
            group_id: group_id.clone(),
            turn_id: Some(turn_a.clone()),
            watch_seqs: None,
            limit: None,
        })
        .expect("reconnected snapshot A");
    assert_eq!(re_origin_a, ReadOrigin::DaemonUds);
    let st_a2 = re_snap_a.selected_turn.unwrap();
    assert_eq!(st_a2.turn.status, "stopped");
    assert_eq!(st_a2.runs.len(), 1);
    assert_eq!(st_a2.runs[0].run_id, run_id_a);

    let (re_snap_b, _) = client
        .read_snapshot(&ReadSnapshotReq {
            group_id,
            turn_id: Some(turn_b),
            watch_seqs: None,
            limit: None,
        })
        .expect("reconnected snapshot B");
    let st_b2 = re_snap_b.selected_turn.unwrap();
    assert_eq!(st_b2.turn.status, "completed");
    assert_eq!(st_b2.runs.len(), 1);
    assert_eq!(st_b2.runs[0].run_id, run_id_b);

    // Confirm raw UDS call worked through DesktopClient and cleanup works cleanly.
    let _ = runtime::call_uds(dir, "ListGroups", serde_json::json!({})).unwrap();
}

#[test]
fn desktop_live_mode_rejects_the_default_product_tree_without_opening_it() {
    let default = swarmbot::os_proc::real_passwd_home_dir()
        .unwrap()
        .join("Library/Application Support/SwarmBot");
    for root in [
        default.clone(),
        default.join("db"),
        default.parent().unwrap().to_owned(),
        default.with_file_name("swarmbot"),
    ] {
        let cfg = DesktopClientConfig {
            data_dir: root,
            ..Default::default()
        };
        let error = DesktopClient::new(cfg)
            .and_then(|c| c.with_codex(std::env::current_exe().unwrap()))
            .unwrap_err();
        assert_eq!(error.code, "PROTECTED_PATH_FORBIDDEN");
    }
}

#[test]
fn real_cli_blocked_and_default_allow_offline_stub_false_refuses_execution() {
    let guard = TempGuard::new("cli-blocked");
    let dir = guard.path();
    let mut bots = default_stub_bots();
    bots.push(BotEntry {
        id: "real-codex".into(),
        name: "Codex".into(),
        agent: "codex".into(),
        enabled: true,
        custom_command: None,
    });
    write_bots(dir, bots);

    // 1. offline_hold_until_finish without allow_offline_stub is invalid.
    let cfg_err = DesktopClient::new(DesktopClientConfig {
        data_dir: dir.to_path_buf(),
        daemon_bin: Some(PathBuf::from(env!("CARGO_BIN_EXE_swarmbot"))),
        allow_offline_stub: false,
        offline_hold_until_finish: true,
    })
    .unwrap_err();
    assert_eq!(cfg_err.code, "INVALID_CONFIG");

    // 2. Default allow_offline_stub=false launches daemon without stub permission and blocks execution.
    let client_default = DesktopClient::new(DesktopClientConfig {
        data_dir: dir.to_path_buf(),
        daemon_bin: Some(PathBuf::from(env!("CARGO_BIN_EXE_swarmbot"))),
        allow_offline_stub: false,
        offline_hold_until_finish: false,
    })
    .unwrap();
    let grp = client_default
        .create_group(&CreateGroupReq {
            name: "禁执行验证群".into(),
            coordinator_bot_id: "lead".into(),
            member_bot_ids: vec!["member-1".into(), "real-codex".into()],
            workspace_ref: None,
            default_multi_model_enabled: None,
        })
        .unwrap()
        .group;
    let isolated = client_default
        .clone()
        .with_codex(std::env::current_exe().unwrap())
        .unwrap();
    assert_eq!(
        isolated.ensure_daemon_running().unwrap_err().code,
        "EXECUTION_MODE_MISMATCH"
    );
    assert_eq!(
        client_default
            .clone()
            .with_codex("codex".into())
            .unwrap_err()
            .code,
        "INVALID_CONFIG"
    );
    let stub_blocked = client_default
        .submit_turn(&SubmitTurnReq {
            group_id: grp.id.clone(),
            client_message_id: new_uuid(),
            text: "@成员一 测试默认关闭".into(),
            mentions: None,
            attachments: None,
            comparison: None,
        })
        .unwrap_err();
    assert_eq!(stub_blocked.code, "EXECUTION_GUARD_UNAVAILABLE");
    client_default.shutdown_daemon().unwrap();
    wait_until("default daemon closed", Duration::from_secs(5), || {
        (!dir.join("runtime.sock").exists()).then_some(())
    });

    // 3. Even with allow_offline_stub=true, real CLI bot (codex) is refused with EXECUTION_GUARD_UNAVAILABLE.
    let client_stub = DesktopClient::new(DesktopClientConfig {
        data_dir: dir.to_path_buf(),
        daemon_bin: Some(PathBuf::from(env!("CARGO_BIN_EXE_swarmbot"))),
        allow_offline_stub: true,
        offline_hold_until_finish: false,
    })
    .unwrap();
    let cli_blocked = client_stub
        .submit_turn(&SubmitTurnReq {
            group_id: grp.id,
            client_message_id: new_uuid(),
            text: "@Codex 测试真实CLI拦截".into(),
            mentions: None,
            attachments: None,
            comparison: None,
        })
        .unwrap_err();
    assert_eq!(cli_blocked.code, "EXECUTION_GUARD_UNAVAILABLE");
}
