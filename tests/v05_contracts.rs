use rusqlite::Connection;
use serde_json::json;
use std::fs;
use std::os::unix::fs::symlink;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use swarmbot::os_proc;
use swarmbot::protocol::{
    BotEntry, BotStoreFile, CreateGroupReq, DrainReceipt, ProcessIdentityRecord, ReadSnapshotReq,
    RunReceipt, ShutdownReq, SubmitTurnReq,
};
use swarmbot::runtime;
use swarmbot::storage::{self, Storage};
use swarmbot::{new_uuid, now_ms, MAX_RESPONSE_BYTES, OFFLINE_STUB_AGENT, PROTOCOL_VERSION};

fn temp_case_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from("/private/tmp").join(format!("swarmbot-test-{name}-{}", new_uuid()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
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

#[test]
fn schema_zero_fk_migration_guards_and_explain_plans() {
    let dir = temp_case_dir("schema");
    let st = Storage::open(&dir).expect("open storage");
    let (ver, journal, sync, fk) = st.sqlite_diagnostics().expect("diag");
    assert!(!ver.is_empty());
    assert_eq!(journal.to_lowercase(), "wal");
    assert_eq!(sync, 2);
    assert_eq!(fk, 0);

    let plans = st.explain_query_plans().expect("explain plans");
    assert!(plans["Q1a"]
        .iter()
        .any(|l| l.contains("idx_messages_group_seq")));
    assert!(plans["Q1b"]
        .iter()
        .any(|l| l.contains("SEARCH") && l.contains("idx_messages_group_seq")));
    assert!(plans["Q1c"]
        .iter()
        .any(|l| l.contains("SEARCH") && l.contains("idx_messages_group_seq")));
    assert!(plans["Q2"]
        .iter()
        .any(|l| l.contains("SEARCH") && l.contains("idx_turns_idempotency")));
    assert!(plans["Q3"]
        .iter()
        .any(|l| l.contains("idx_turns_active_status")));
    assert!(plans["Q4a"].iter().any(|l| l.contains("idx_audit_at")));
    assert!(plans["Q4b"]
        .iter()
        .any(|l| l.contains("SEARCH") && l.contains("idx_audit_at")));
    assert!(plans["Q5"].iter().any(|l| l.contains("SEARCH")));

    drop(st);

    // Verify internal runtime queries also avoid full-table scans on swarm_group_turns / swarm_turn_runs.
    let raw = Connection::open(dir.join("swarm.db")).unwrap();
    let reconcile_plan: Vec<String> = raw
        .prepare("EXPLAIN QUERY PLAN SELECT id FROM swarm_group_turns WHERE status IN ('pending','planning','running','verifying','recovering','waiting_user','stopping') AND status != 'waiting_user'")
        .unwrap()
        .query_map([], |r| r.get(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        reconcile_plan
            .iter()
            .any(|l| l.contains("idx_turns_active_status")),
        "reconcile query did not use idx_turns_active_status: {reconcile_plan:?}"
    );
    let join_plan: Vec<String> = raw
        .prepare("EXPLAIN QUERY PLAN SELECT COUNT(*) FROM swarm_turn_dispatches d LEFT JOIN swarm_turn_runs r ON r.turn_id = d.turn_id AND r.dispatch_id = d.id WHERE d.turn_id='t1'")
        .unwrap()
        .query_map([], |r| r.get(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        join_plan
            .iter()
            .any(|l| l.contains("SEARCH")
                && (l.contains("idx_turn_runs_turn_root") || l.contains("idx_fusion_run_dispatch")))
            && !join_plan.iter().any(|l| l.starts_with("SCAN")),
        "LEFT JOIN did not use run index: {join_plan:?}"
    );

    assert_eq!(
        raw.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        5
    );
    let table_count: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(table_count, 23);
    for (label, sql) in [
        ("db12_trees_project", "EXPLAIN QUERY PLAN SELECT root_run_id,turn_id,started_ms FROM swarm_trees WHERE project_id='p1' AND (started_ms,root_run_id)<(100,'r') ORDER BY started_ms DESC,root_run_id DESC LIMIT 20"),
        ("db12_events_root", "EXPLAIN QUERY PLAN SELECT id,run_id,run_seq,kind FROM swarm_events WHERE root_run_id='r1' AND id>0 ORDER BY id LIMIT 20"),
        ("db12_slots_branch", "EXPLAIN QUERY PLAN SELECT current_run_id,epoch,phase FROM swarm_slots WHERE dispatch_id='d1' AND branch_key='m:1'"),
        ("db12_leases_bot", "EXPLAIN QUERY PLAN SELECT task_key,model_key FROM swarm_leases WHERE bot_id='b1'"),
        ("db12_direct_session", "EXPLAIN QUERY PLAN SELECT id FROM swarm_direct_turns WHERE actor_id='owner' AND session_id='s1' AND (started_ms,id)<(100,'d') ORDER BY started_ms DESC,id DESC LIMIT 20"),
        ("db12_trees_turn", "EXPLAIN QUERY PLAN SELECT root_run_id,cancel_epoch FROM swarm_trees WHERE turn_id='t1'"),
        ("db12_runs_dispatch", "EXPLAIN QUERY PLAN SELECT run_id,slot_epoch FROM swarm_turn_runs WHERE dispatch_id='d1' ORDER BY slot_epoch DESC LIMIT 1"),
    ] {
        let plan: Vec<String> = raw
            .prepare(sql)
            .unwrap()
            .query_map([], |r| r.get(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            plan.iter().any(|l| l.contains("SEARCH")) && !plan.iter().any(|l| l.starts_with("SCAN")),
            "{label} did not use index SEARCH: {plan:?}"
        );
    }

    // A v1 installation must migrate cleanly to v5 without hiding a conflicting table.
    let v1_dir = temp_case_dir("schema-v1");
    {
        let v1_raw = Connection::open(v1_dir.join("swarm.db")).unwrap();
        v1_raw.execute_batch(swarmbot::storage::SCHEMA_V1_SQL).unwrap();
        v1_raw
            .execute(
                "INSERT INTO schema_migrations(version, name, applied_at_ms) VALUES (1, 'v1_iced_exec_chain', 1)",
                [],
            )
            .unwrap();
        v1_raw
            .execute_batch("CREATE TABLE swarm_artifact_intents(unrelated TEXT);")
            .unwrap();
        assert!(Storage::open(&v1_dir).is_err());
        assert_eq!(
            v1_raw
                .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        v1_raw
            .execute_batch("DROP TABLE swarm_artifact_intents")
            .unwrap();
        drop(Storage::open(&v1_dir).expect("upgrade v1 to v5"));
        assert_eq!(
            v1_raw
                .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            5
        );
        let upgraded_tables: i64 = v1_raw
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(upgraded_tables, 23);
    }
    let _ = fs::remove_dir_all(&v1_dir);

    // Higher schema version must be refused.
    raw.execute(
        "INSERT INTO schema_migrations(version, name, applied_at_ms) VALUES (6, 'future_v6', 1)",
        [],
    )
    .unwrap();
    drop(raw);
    let ver_err = Storage::open(&dir).err().expect("v6 schema must fail");
    assert_eq!(ver_err.code, "SCHEMA_VERSION_UNSUPPORTED");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn protected_plugin_dirs_intermediate_symlink_and_writer_lock_enforced() {
    let home = os_proc::real_passwd_home_dir().expect("passwd home");
    for rel in [
        ".gemini/config/plugins/zerogrok",
        ".gemini/config/plugins/zerogrok/subdir",
        ".gemini/antigravity/plugin_data/zerogrok",
        ".gemini",
    ] {
        let err = storage::validate_data_dir(&home.join(rel)).unwrap_err();
        assert_eq!(err.code, "PROTECTED_PATH_FORBIDDEN", "failed for {rel}");
    }

    let base = temp_case_dir("symlink");
    let real_dir = base.join("real");
    let link_dir = base.join("link");
    fs::create_dir_all(&real_dir).unwrap();
    symlink(&real_dir, &link_dir).unwrap();
    assert_eq!(
        storage::validate_data_dir(&link_dir).unwrap_err().code,
        "FORBIDDEN_SYMLINK"
    );
    // Intermediate symlink inside path must also be refused.
    assert_eq!(
        storage::validate_data_dir(&link_dir.join("nested-sub"))
            .unwrap_err()
            .code,
        "FORBIDDEN_SYMLINK"
    );

    let st1 = Storage::open(&real_dir).expect("first writer lock");
    let err2 = Storage::open(&real_dir)
        .err()
        .expect("second writer must fail");
    assert_eq!(err2.code, "WRITER_LOCK_HELD");
    drop(st1);

    // Symlinked -wal file must be rejected by open_readonly_snapshot.
    let wal_path = real_dir.join("swarm.db-wal");
    let _ = fs::remove_file(&wal_path);
    symlink(real_dir.join("writer.lock"), &wal_path).unwrap();
    let wal_err = storage::open_readonly_snapshot(
        &real_dir,
        &ReadSnapshotReq {
            group_id: "g".into(),
            turn_id: None,
            watch_seqs: None,
            limit: None,
        },
    )
    .unwrap_err();
    assert_eq!(wal_err.code, "FORBIDDEN_SYMLINK");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn real_cli_hard_disabled_and_live_policy_revocation_blocks_queued_reconcile() {
    let dir = temp_case_dir("nocli");
    let mut bots_vec = default_stub_bots();
    bots_vec.push(BotEntry {
        id: "real-codex".into(),
        name: "Codex".into(),
        agent: "codex".into(),
        enabled: true,
        custom_command: None,
    });
    bots_vec.push(BotEntry {
        id: "custom-cmd".into(),
        name: "Custom".into(),
        agent: OFFLINE_STUB_AGENT.into(),
        enabled: true,
        custom_command: Some("/bin/echo".into()),
    });
    write_bots(&dir, bots_vec);
    let bots = storage::load_bots(&dir).unwrap();

    let mut st = Storage::open(&dir).unwrap();
    let grp = st
        .create_group(
            &new_uuid(),
            "owner",
            &CreateGroupReq {
                name: "测试群".into(),
                coordinator_bot_id: "lead".into(),
                member_bot_ids: vec!["member-1".into(), "real-codex".into(), "custom-cmd".into()],
                workspace_ref: None,
                default_multi_model_enabled: None,
            },
            &bots,
        )
        .unwrap();

    assert_eq!(
        st.submit_turn(
            &new_uuid(),
            "owner",
            &SubmitTurnReq {
                group_id: grp.group.id.clone(),
                client_message_id: "m-real-cli".into(),
                text: "尝试真实 CLI".into(),
                mentions: Some(vec!["real-codex".into()]),
                attachments: None,
                comparison: None,
            },
            &bots,
            true,
        )
        .unwrap_err()
        .code,
        "EXECUTION_GUARD_UNAVAILABLE"
    );
    assert_eq!(
        st.submit_turn(
            &new_uuid(),
            "owner",
            &SubmitTurnReq {
                group_id: grp.group.id.clone(),
                client_message_id: "m-custom-cmd".into(),
                text: "尝试自定义命令".into(),
                mentions: Some(vec!["custom-cmd".into()]),
                attachments: None,
                comparison: None,
            },
            &bots,
            true,
        )
        .unwrap_err()
        .code,
        "EXECUTION_GUARD_UNAVAILABLE"
    );
    assert_eq!(
        st.submit_turn(
            &new_uuid(),
            "owner",
            &SubmitTurnReq {
                group_id: grp.group.id.clone(),
                client_message_id: "m-stub-disabled".into(),
                text: "未显式启用离线替身".into(),
                mentions: Some(vec!["member-1".into()]),
                attachments: None,
                comparison: None,
            },
            &bots,
            false,
        )
        .unwrap_err()
        .code,
        "EXECUTION_GUARD_UNAVAILABLE"
    );

    // Queue a valid stub turn, then revoke member-1 in bots.json before restart reconcile!
    let queued = st
        .submit_turn(
            &new_uuid(),
            "owner",
            &SubmitTurnReq {
                group_id: grp.group.id.clone(),
                client_message_id: "m-queued-revoke".into(),
                text: "重启前撤权验证".into(),
                mentions: Some(vec!["member-1".into()]),
                attachments: None,
                comparison: None,
            },
            &bots,
            true,
        )
        .unwrap();

    let mut revoked_bots = default_stub_bots();
    revoked_bots[1].enabled = false;
    revoked_bots[1].agent = "codex".into();
    revoked_bots[1].custom_command = Some("/bin/echo".into());
    write_bots(&dir, revoked_bots);

    let auto = st.reconcile_on_startup(true).unwrap();
    assert!(auto.is_empty(), "revoked queued bot must NOT auto-launch");
    let snap = st
        .read_snapshot(&ReadSnapshotReq {
            group_id: grp.group.id,
            turn_id: Some(queued.response.turn_id),
            watch_seqs: None,
            limit: None,
        })
        .unwrap();
    let sel = snap.selected_turn.unwrap();
    assert_eq!(sel.turn.status, "waiting_user");
    assert_eq!(sel.turn.error_code.as_deref(), Some("POLICY_REVOKED"));
    assert_eq!(sel.dispatches[0].dispatch_state, "cancelled");
    assert!(sel.runs.is_empty());

    drop(st);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn submit_idempotency_mentions_capabilities_snapshot_bounds_and_cross_group() {
    let dir = temp_case_dir("contracts");
    let mut bots_vec = default_stub_bots();
    bots_vec.push(BotEntry {
        id: "member-dup".into(),
        name: "成员一".into(),
        agent: OFFLINE_STUB_AGENT.into(),
        enabled: true,
        custom_command: None,
    });
    write_bots(&dir, bots_vec);
    let bots = storage::load_bots(&dir).unwrap();
    let mut st = Storage::open(&dir).unwrap();

    let g1 = st
        .create_group(
            &new_uuid(),
            "owner",
            &CreateGroupReq {
                name: "群一".into(),
                coordinator_bot_id: "lead".into(),
                member_bot_ids: vec!["member-1".into(), "member-2".into(), "member-dup".into()],
                workspace_ref: None,
                default_multi_model_enabled: None,
            },
            &bots,
        )
        .unwrap();
    let g2 = st
        .create_group(
            &new_uuid(),
            "owner",
            &CreateGroupReq {
                name: "群二".into(),
                coordinator_bot_id: "lead".into(),
                member_bot_ids: vec!["member-1".into()],
                workspace_ref: None,
                default_multi_model_enabled: None,
            },
            &bots,
        )
        .unwrap();

    // Empty message, attachments, and ANY non-null comparison (including []) rejected.
    assert_eq!(
        st.submit_turn(
            &new_uuid(),
            "owner",
            &SubmitTurnReq {
                group_id: g1.group.id.clone(),
                client_message_id: "c-empty".into(),
                text: "   \n\t ".into(),
                mentions: None,
                attachments: None,
                comparison: None,
            },
            &bots,
            true,
        )
        .unwrap_err()
        .code,
        "EMPTY_MESSAGE"
    );
    assert_eq!(
        st.submit_turn(
            &new_uuid(),
            "owner",
            &SubmitTurnReq {
                group_id: g1.group.id.clone(),
                client_message_id: "c-cmp-arr".into(),
                text: "非法空数组对比".into(),
                mentions: None,
                attachments: None,
                comparison: Some(json!([])),
            },
            &bots,
            true,
        )
        .unwrap_err()
        .code,
        "CAPABILITY_NOT_ENABLED"
    );

    // Ambiguous duplicate display name rejected.
    assert_eq!(
        st.submit_turn(
            &new_uuid(),
            "owner",
            &SubmitTurnReq {
                group_id: g1.group.id.clone(),
                client_message_id: "c-ambig".into(),
                text: "请 @成员一 处理".into(),
                mentions: None,
                attachments: None,
                comparison: None,
            },
            &bots,
            true,
        )
        .unwrap_err()
        .code,
        "AMBIGUOUS_MENTION"
    );

    // Emails, scoped packages, AND bare domains like @member-1.com must NOT trigger mention mode.
    let domain_turn = st
        .submit_turn(
            &new_uuid(),
            "owner",
            &SubmitTurnReq {
                group_id: g1.group.id.clone(),
                client_message_id: "c-domain".into(),
                text: "发给 user@member-1.com 检查 @member-1/pkg 和 @member-1.com".into(),
                mentions: None,
                attachments: None,
                comparison: None,
            },
            &bots,
            true,
        )
        .unwrap();
    assert_eq!(domain_turn.response.trigger_mode, "coordinator");

    // Idempotent replay vs conflict.
    let replay = st
        .submit_turn(
            &new_uuid(),
            "owner",
            &SubmitTurnReq {
                group_id: g1.group.id.clone(),
                client_message_id: "c-domain".into(),
                text: "发给 user@member-1.com 检查 @member-1/pkg 和 @member-1.com".into(),
                mentions: None,
                attachments: None,
                comparison: None,
            },
            &bots,
            true,
        )
        .unwrap();
    assert!(replay.response.deduplicated);
    assert_eq!(replay.response.turn_id, domain_turn.response.turn_id);
    assert_eq!(
        st.submit_turn(
            &new_uuid(),
            "owner",
            &SubmitTurnReq {
                group_id: g1.group.id.clone(),
                client_message_id: "c-domain".into(),
                text: "改成不同正文".into(),
                mentions: None,
                attachments: None,
                comparison: None,
            },
            &bots,
            true,
        )
        .unwrap_err()
        .code,
        "IDEMPOTENCY_CONFLICT"
    );

    // 25 x 30KB compliant turns -> ReadSnapshot stays well under 512 KiB via bounded summaries!
    let big_text = "a".repeat(30_000);
    let mut seqs = Vec::new();
    for i in 0..25 {
        let out = st
            .submit_turn(
                &new_uuid(),
                "owner",
                &SubmitTurnReq {
                    group_id: g2.group.id.clone(),
                    client_message_id: format!("big-{i}"),
                    text: big_text.clone(),
                    mentions: Some(vec!["member-1".into()]),
                    attachments: None,
                    comparison: None,
                },
                &bots,
                true,
            )
            .unwrap();
        seqs.push(out.response.user_message_seq);
    }
    let big_snap = st
        .read_snapshot(&ReadSnapshotReq {
            group_id: g2.group.id.clone(),
            turn_id: None,
            watch_seqs: Some(seqs[..5].to_vec()),
            limit: Some(50),
        })
        .unwrap();
    let encoded = serde_json::to_vec(&big_snap).unwrap();
    assert!(
        encoded.len() < MAX_RESPONSE_BYTES,
        "snapshot exceeded 512 KiB: {}",
        encoded.len()
    );
    assert_eq!(big_snap.watched_messages.len(), 5);
    assert!(big_snap.recent_messages[0]
        .content_md
        .ends_with("…[truncated]"));

    // Cross-group StopTurn & ReadSnapshot return NOT_FOUND.
    assert_eq!(
        st.request_stop_turn(
            &new_uuid(),
            "owner",
            &g2.group.id,
            &domain_turn.response.turn_id
        )
        .unwrap_err()
        .code,
        "NOT_FOUND"
    );

    // ShutdownReq rejects unknown fields strictly.
    assert!(serde_json::from_value::<ShutdownReq>(json!({"evil": 1})).is_err());

    drop(st);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pid_reuse_stopping_crash_consistency_and_unknown_convergence() {
    let dir = temp_case_dir("reconcile-edge");
    write_bots(&dir, default_stub_bots());
    let bots = storage::load_bots(&dir).unwrap();
    let mut st = Storage::open(&dir).unwrap();

    let grp = st
        .create_group(
            &new_uuid(),
            "owner",
            &CreateGroupReq {
                name: "恢复边界群".into(),
                coordinator_bot_id: "lead".into(),
                member_bot_ids: vec!["member-1".into(), "member-2".into()],
                workspace_ref: None,
                default_multi_model_enabled: None,
            },
            &bots,
        )
        .unwrap();

    let t1 = st
        .submit_turn(
            &new_uuid(),
            "owner",
            &SubmitTurnReq {
                group_id: grp.group.id.clone(),
                client_message_id: "c-reuse".into(),
                text: "PID复用场景".into(),
                mentions: Some(vec!["member-1".into()]),
                attachments: None,
                comparison: None,
            },
            &bots,
            true,
        )
        .unwrap();
    let claimed1 = st
        .claim_dispatch(&t1.queued_dispatch_ids[0])
        .unwrap()
        .unwrap();
    let mut fake_reuse = os_proc::own_identity().unwrap();
    fake_reuse.stamp = "1:999999".into();
    let boot = os_proc::boot_id().unwrap();
    st.register_supervisor(
        &claimed1,
        &ProcessIdentityRecord {
            v: PROTOCOL_VERSION,
            owner_boot_id: boot.clone(),
            stage: "registered".into(),
            guard: fake_reuse.clone(),
            job: None,
            leaf: None,
        },
    )
    .unwrap();

    // Case B: stopping turn interrupted before permit; reconcile must keep stopping/OUTCOME_UNKNOWN with matching message & audit.
    let t2 = st
        .submit_turn(
            &new_uuid(),
            "owner",
            &SubmitTurnReq {
                group_id: grp.group.id.clone(),
                client_message_id: "c-stop-crash".into(),
                text: "停止中断场景".into(),
                mentions: Some(vec!["member-1".into(), "member-2".into()]),
                attachments: None,
                comparison: None,
            },
            &bots,
            true,
        )
        .unwrap();
    let claimed2 = st
        .claim_dispatch(&t2.queued_dispatch_ids[0])
        .unwrap()
        .unwrap();
    st.register_supervisor(
        &claimed2,
        &ProcessIdentityRecord {
            v: PROTOCOL_VERSION,
            owner_boot_id: boot,
            stage: "registered".into(),
            guard: fake_reuse,
            job: None,
            leaf: None,
        },
    )
    .unwrap();
    let stop_out = st
        .request_stop_turn(&new_uuid(), "owner", &grp.group.id, &t2.response.turn_id)
        .unwrap();
    assert_eq!(stop_out.response.status, "stopping");

    let auto1 = st.reconcile_on_startup(true).unwrap();
    assert!(auto1.is_empty());
    let snap1_a = st
        .read_snapshot(&ReadSnapshotReq {
            group_id: grp.group.id.clone(),
            turn_id: Some(t1.response.turn_id.clone()),
            watch_seqs: None,
            limit: None,
        })
        .unwrap();
    let sel_a = snap1_a.selected_turn.unwrap();
    assert_eq!(sel_a.turn.status, "waiting_user");
    assert_eq!(sel_a.turn.error_code.as_deref(), Some("OUTCOME_UNKNOWN"));

    let snap1_b = st
        .read_snapshot(&ReadSnapshotReq {
            group_id: grp.group.id.clone(),
            turn_id: Some(t2.response.turn_id.clone()),
            watch_seqs: None,
            limit: None,
        })
        .unwrap();
    let sel_b = snap1_b.selected_turn.unwrap();
    assert_eq!(sel_b.turn.status, "stopping");
    assert_eq!(sel_b.turn.error_code.as_deref(), Some("OUTCOME_UNKNOWN"));
    assert!(sel_b
        .turn
        .error_message
        .as_deref()
        .unwrap_or("")
        .contains("停止结果待核实"));

    assert!(st.reconcile_on_startup(true).unwrap().is_empty());

    // Simulate a legacy/partial crash where a dispatch is already `unknown` while turn stayed `running`: reconcile must converge it!
    let t3 = st
        .submit_turn(
            &new_uuid(),
            "owner",
            &SubmitTurnReq {
                group_id: grp.group.id.clone(),
                client_message_id: "c-unknown-converge".into(),
                text: "未知派发收敛".into(),
                mentions: Some(vec!["member-1".into()]),
                attachments: None,
                comparison: None,
            },
            &bots,
            true,
        )
        .unwrap();
    drop(st);
    {
        let raw = Connection::open(dir.join("swarm.db")).unwrap();
        raw.execute(
            "UPDATE swarm_group_turns SET status='running' WHERE id=?1",
            [&t3.response.turn_id],
        )
        .unwrap();
        raw.execute(
            "UPDATE swarm_turn_dispatches SET dispatch_state='unknown' WHERE turn_id=?1",
            [&t3.response.turn_id],
        )
        .unwrap();
    }
    let mut st2 = Storage::open(&dir).unwrap();
    assert!(st2.reconcile_on_startup(true).unwrap().is_empty());
    let sel_c = st2
        .read_snapshot(&ReadSnapshotReq {
            group_id: grp.group.id,
            turn_id: Some(t3.response.turn_id),
            watch_seqs: None,
            limit: None,
        })
        .unwrap()
        .selected_turn
        .unwrap();
    assert_eq!(sel_c.turn.status, "waiting_user");
    assert_eq!(sel_c.turn.error_code.as_deref(), Some("OUTCOME_UNKNOWN"));

    // Offline fault without --allow-offline-stub rejected.
    let cfg_err = runtime::run_daemon(
        &dir,
        runtime::RuntimeConfig {
            allow_offline_stub: false,
            offline_hold_until_finish: false,
            offline_fault: Some(runtime::OfflineFaultMode::BeforePermit),
            parent_pid: None,
        },
    )
    .unwrap_err();
    assert_eq!(cfg_err.code, "INVALID_CONFIG");

    drop(st2);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn live_non_stopping_unknown_convergence_and_active_turns_index() {
    let dir = temp_case_dir("live-unknown");
    write_bots(&dir, default_stub_bots());
    let bots = storage::load_bots(&dir).unwrap();
    let mut st = Storage::open(&dir).unwrap();

    let grp = st
        .create_group(
            &new_uuid(),
            "owner",
            &CreateGroupReq {
                name: "活态收敛群".into(),
                coordinator_bot_id: "lead".into(),
                member_bot_ids: vec!["member-1".into(), "member-2".into()],
                workspace_ref: None,
                default_multi_model_enabled: None,
            },
            &bots,
        )
        .unwrap();

    // (a) Single-dispatch turn encountering non-stopping mark_stop_outcome_unknown must converge to waiting_user immediately.
    let single = st
        .submit_turn(
            &new_uuid(),
            "owner",
            &SubmitTurnReq {
                group_id: grp.group.id.clone(),
                client_message_id: "c-live-single".into(),
                text: "单派发活态异常".into(),
                mentions: Some(vec!["member-1".into()]),
                attachments: None,
                comparison: None,
            },
            &bots,
            true,
        )
        .unwrap();
    let claimed_single = st
        .claim_dispatch(&single.queued_dispatch_ids[0])
        .unwrap()
        .unwrap();
    st.mark_stop_outcome_unknown(
        &grp.group.id,
        &single.response.turn_id,
        &claimed_single.dispatch_id,
        "live permit fence failed",
    )
    .unwrap();
    let snap_single = st
        .read_snapshot(&ReadSnapshotReq {
            group_id: grp.group.id.clone(),
            turn_id: Some(single.response.turn_id),
            watch_seqs: None,
            limit: None,
        })
        .unwrap()
        .selected_turn
        .unwrap();
    assert_eq!(snap_single.turn.status, "waiting_user");
    assert_eq!(
        snap_single.turn.error_code.as_deref(),
        Some("OUTCOME_UNKNOWN")
    );
    assert_eq!(snap_single.dispatches[0].dispatch_state, "unknown");

    // (b) Dual-dispatch turn: member-1 becomes unknown while member-2 is accepted, then member-2 finishes.
    let dual = st
        .submit_turn(
            &new_uuid(),
            "owner",
            &SubmitTurnReq {
                group_id: grp.group.id.clone(),
                client_message_id: "c-live-dual".into(),
                text: "双派发部分未知收敛".into(),
                mentions: Some(vec!["member-1".into(), "member-2".into()]),
                attachments: None,
                comparison: None,
            },
            &bots,
            true,
        )
        .unwrap();
    let c1 = st
        .claim_dispatch(&dual.queued_dispatch_ids[0])
        .unwrap()
        .unwrap();
    let c2 = st
        .claim_dispatch(&dual.queued_dispatch_ids[1])
        .unwrap()
        .unwrap();
    let boot = os_proc::boot_id().unwrap();
    let me = os_proc::own_identity().unwrap();
    let reg = ProcessIdentityRecord {
        v: PROTOCOL_VERSION,
        owner_boot_id: boot.clone(),
        stage: "registered".into(),
        guard: me.clone(),
        job: None,
        leaf: None,
    };
    st.register_supervisor(&c2, &reg).unwrap();
    let acc = ProcessIdentityRecord {
        v: PROTOCOL_VERSION,
        owner_boot_id: boot.clone(),
        stage: "accepted".into(),
        guard: me.clone(),
        job: Some(me.clone()),
        leaf: Some(me),
    };
    assert!(st.commit_start_accepted(&c2, &acc).unwrap());

    // c1 fails before commit -> turn stays `running` because c2 is still accepted.
    st.mark_stop_outcome_unknown(
        &grp.group.id,
        &dual.response.turn_id,
        &c1.dispatch_id,
        "c1 failed before permit",
    )
    .unwrap();
    let snap_mid = st
        .read_snapshot(&ReadSnapshotReq {
            group_id: grp.group.id.clone(),
            turn_id: Some(dual.response.turn_id.clone()),
            watch_seqs: None,
            limit: None,
        })
        .unwrap()
        .selected_turn
        .unwrap();
    assert_eq!(snap_mid.turn.status, "running");

    // Now c2 completes -> must preserve c2 receipt AND converge turn to waiting_user / OUTCOME_UNKNOWN!
    let now = now_ms();
    let r2 = RunReceipt {
        v: PROTOCOL_VERSION,
        execution_id: c2.execution_id.clone(),
        dispatch_id: c2.dispatch_id.clone(),
        run_id: c2.run_id.clone(),
        attempt_epoch: c2.admitted_epoch,
        status: "completed".into(),
        reason_code: "OK".into(),
        exit_code: Some(0),
        finished_at_ms: now,
        summary: Some("offline-result".into()),
        output_ref: None,
    };
    let d2 = DrainReceipt {
        v: PROTOCOL_VERSION,
        execution_id: c2.execution_id.clone(),
        run_id: c2.run_id.clone(),
        attempt_epoch: c2.admitted_epoch,
        stop_id: None,
        verdict: "tree_exited".into(),
        observed_at_ms: now,
        owner_boot_id: boot,
    };
    assert!(st.commit_run_completed(&c2, &r2, &d2).unwrap());

    let snap_end = st
        .read_snapshot(&ReadSnapshotReq {
            group_id: grp.group.id.clone(),
            turn_id: Some(dual.response.turn_id),
            watch_seqs: None,
            limit: None,
        })
        .unwrap();
    let sel_end = snap_end.selected_turn.unwrap();
    assert_eq!(sel_end.turn.status, "waiting_user");
    assert_eq!(sel_end.turn.error_code.as_deref(), Some("OUTCOME_UNKNOWN"));
    assert_eq!(sel_end.dispatches[0].dispatch_state, "unknown");
    assert_eq!(sel_end.dispatches[1].dispatch_state, "settled");
    let r_c1 = sel_end
        .runs
        .iter()
        .find(|r| r.run_id == c1.run_id)
        .expect("missing c1 run");
    let r_c2 = sel_end
        .runs
        .iter()
        .find(|r| r.run_id == c2.run_id)
        .expect("missing c2 run");
    assert!(r_c1.terminal_receipt.is_none());
    assert_eq!(
        r_c2.terminal_receipt.as_ref().map(|r| r.status.as_str()),
        Some("completed")
    );
    assert_eq!(snap_end.active_turns.len(), 2);

    // (c) Live check_permit_fence must reject when bots.json disables a registered dispatch mid-flight,
    // and mark_stop_outcome_unknown moves that live turn out of running/pending into waiting_user.
    let live_rev = st
        .submit_turn(
            &new_uuid(),
            "owner",
            &SubmitTurnReq {
                group_id: grp.group.id.clone(),
                client_message_id: "c-live-fence-revoke".into(),
                text: "活态开门前撤权".into(),
                mentions: Some(vec!["member-1".into()]),
                attachments: None,
                comparison: None,
            },
            &bots,
            true,
        )
        .unwrap();
    let c3 = st
        .claim_dispatch(&live_rev.queued_dispatch_ids[0])
        .unwrap()
        .unwrap();
    let guard_me = os_proc::own_identity().unwrap();
    let boot3 = os_proc::boot_id().unwrap();
    st.register_supervisor(
        &c3,
        &ProcessIdentityRecord {
            v: PROTOCOL_VERSION,
            owner_boot_id: boot3.clone(),
            stage: "registered".into(),
            guard: guard_me.clone(),
            job: None,
            leaf: None,
        },
    )
    .unwrap();
    assert!(st.check_permit_fence(&c3, &guard_me, &boot3, true).unwrap());
    let mut disabled_bots = default_stub_bots();
    disabled_bots[1].enabled = false;
    write_bots(&dir, disabled_bots);
    assert!(!st.check_permit_fence(&c3, &guard_me, &boot3, true).unwrap());
    st.mark_stop_outcome_unknown(
        &grp.group.id,
        &live_rev.response.turn_id,
        &c3.dispatch_id,
        "permit fence rejected after live bot revocation",
    )
    .unwrap();
    let snap_rev = st
        .read_snapshot(&ReadSnapshotReq {
            group_id: grp.group.id,
            turn_id: Some(live_rev.response.turn_id),
            watch_seqs: None,
            limit: None,
        })
        .unwrap();
    let sel_rev = snap_rev.selected_turn.unwrap();
    assert_eq!(sel_rev.turn.status, "waiting_user");
    assert_eq!(sel_rev.turn.error_code.as_deref(), Some("OUTCOME_UNKNOWN"));
    assert_eq!(snap_rev.active_turns.len(), 3);
    drop(st);

    // Verify ReadSnapshot active_turns SQL hits idx_turns_active_status directly.
    let raw = Connection::open(dir.join("swarm.db")).unwrap();
    let active_plan: Vec<String> = raw
        .prepare("EXPLAIN QUERY PLAN SELECT id,group_id,execution_id,status,trigger_mode,cancel_epoch,stop_id,error_code,error_message,summary_text,user_message_seq,started_at_ms FROM swarm_group_turns WHERE status IN ('pending','planning','running','verifying','recovering','waiting_user','stopping') AND group_id='g1'")
        .unwrap()
        .query_map([], |r| r.get(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        active_plan
            .iter()
            .any(|l| l.contains("idx_turns_active_status")),
        "active_turns did not use idx_turns_active_status: {active_plan:?}"
    );
    drop(raw);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn zombie_leader_reparented_sigterm_ignoring_leaf_drained_safely() {
    let dir = temp_case_dir("zombie-reparent");
    let leaf_pid_file = dir.join("leaf.pid");
    let release_file = dir.join("release");
    let script = format!(
        "/bin/sh -c 'trap \"\" TERM; exec /bin/sleep 30' </dev/null >/dev/null 2>&1 & echo $! > '{}'; while [ ! -f '{}' ]; do /bin/sleep 0.02; done; exit 0",
        leaf_pid_file.display(),
        release_file.display()
    );
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn zombie leader sh");

    let job_pid = child.id() as i32;
    os_proc::wait_until(
        || fs::read_to_string(&leaf_pid_file).is_ok_and(|s| !s.trim().is_empty()),
        Duration::from_secs(3),
        "leaf.pid written",
    )
    .unwrap();
    let job_ident = os_proc::identity(job_pid).expect("job must be live while waiting for release");
    let leaf_pid: i32 = fs::read_to_string(&leaf_pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let recorded_leaf = os_proc::identity(leaf_pid).expect("leaf must be live under job");
    assert_eq!(recorded_leaf.ppid, job_pid);
    assert_eq!(recorded_leaf.pgid, job_pid);

    // Release job so it exits into an unreaped zombie leader while leaf stays alive under PID 1.
    fs::write(&release_file, "go\n").unwrap();
    os_proc::wait_until(
        || os_proc::identity(leaf_pid).is_some_and(|now| now.ppid == 1 && now.pgid == job_pid),
        Duration::from_secs(3),
        "leaf reparented to PID 1 after leader became zombie",
    )
    .unwrap();

    os_proc::drain_verified_tree(&mut child, &job_ident, &recorded_leaf)
        .expect("drain_verified_tree must handle zombie leader + reparented SIGTERM-ignoring leaf");

    assert!(os_proc::identity_gone(&job_ident));
    assert!(os_proc::identity_gone(&recorded_leaf));
    assert!(os_proc::pgid_members(job_pid).unwrap().is_empty());

    let _ = fs::remove_dir_all(&dir);
}
