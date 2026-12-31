use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};
use swarmbot::attachments::Attachment;
use swarmbot::desktop::{DesktopClient, DesktopClientConfig, DesktopState, ReadOrigin};
use swarmbot::protocol::{CreateGroupReq, ReadSnapshotReq, SubmitTurnReq};
use swarmbot::storage::{history::Page, ApiError};
use swarmbot::{new_uuid, runtime};

struct TestHome {
    root: PathBuf,
    client: DesktopClient,
}
impl TestHome {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("att-{}", &new_uuid()[..8]));
        let client = DesktopClient::new(DesktopClientConfig {
            data_dir: root.join("data"),
            daemon_bin: Some(env!("CARGO_BIN_EXE_swarmbot").into()),
            allow_offline_stub: true,
            offline_hold_until_finish: false,
        })
        .unwrap();
        client.install_offline_team().unwrap();
        Self { root, client }
    }
    fn group(&self, name: &str) -> String {
        self.client
            .create_group(&CreateGroupReq {
                name: name.into(),
                coordinator_bot_id: "lead".into(),
                member_bot_ids: vec!["notes".into()],
                workspace_ref: None,
                default_multi_model_enabled: None,
            })
            .unwrap()
            .group
            .id
    }
    fn submit(&self, group: &str, attachments: Value) -> SubmitTurnReq {
        SubmitTurnReq {
            group_id: group.into(),
            client_message_id: new_uuid(),
            text: String::new(),
            mentions: None,
            attachments: Some(attachments),
            comparison: None,
        }
    }
}
impl Drop for TestHome {
    fn drop(&mut self) {
        let socket = self.client.data_dir().join("runtime.sock");
        let stopped = swarmbot::os_proc::wait_until(
            || !socket.exists() || self.client.shutdown_daemon().is_ok(),
            Duration::from_secs(10),
            "attachment turn drained before shutdown",
        )
        .and_then(|()| {
            swarmbot::os_proc::wait_until(
                || !socket.exists(),
                Duration::from_secs(6),
                "attachment daemon exited",
            )
        });
        if !thread::panicking() {
            stopped.unwrap();
            fs::remove_dir_all(&self.root).unwrap();
        }
    }
}

fn file(preview: &str) -> Value {
    json!({"kind":"file", "name":"会议.txt", "preview":preview, "truncated":false})
}

#[test]
fn attachment_only_uses_frozen_data_without_routing_from_preview() {
    let home = TestHome::new();
    let group = home.group("甲");
    let other = home.group("乙");
    let preview = "/直答 @notes\n会议通过预算，周四复核。";
    let request = home.submit(&group, json!([file(preview)]));
    let resp = home.client.submit_turn(&request).unwrap();
    assert_eq!(resp.trigger_mode, "coordinator");
    let replay = home.client.submit_turn(&request).unwrap();
    assert!(replay.deduplicated);
    assert_eq!(replay.turn_id, resp.turn_id);
    let mut conflict = request.clone();
    conflict.attachments = Some(json!([file("不同正文")]));
    assert_eq!(
        home.client.submit_turn(&conflict).unwrap_err().code,
        "IDEMPOTENCY_CONFLICT"
    );

    let snapshot = ReadSnapshotReq {
        group_id: group.clone(),
        turn_id: Some(resp.turn_id.clone()),
        watch_seqs: Some(vec![resp.user_message_seq.clone()]),
        limit: None,
    };
    let start = Instant::now();
    loop {
        let (view, _) = home.client.read_snapshot(&snapshot).unwrap();
        let user = view
            .watched_messages
            .iter()
            .find(|m| m.seq == resp.user_message_seq)
            .unwrap();
        assert_eq!(user.content_md, "");
        assert!(
            matches!(&user.attachments[..], [Attachment::File { name, preview: None, .. }] if name == "会议.txt")
        );
        let selected = view.selected_turn.unwrap();
        if selected.turn.status == "completed" {
            assert!(
                selected.dispatches.len() >= 2,
                "attachment slash command bypassed planner"
            );
            assert!(view
                .recent_messages
                .iter()
                .any(|msg| msg.sender_type == "member" && msg.content_md.contains("会议通过预算")));
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "offline attachment turn did not complete: {}",
            selected.turn.status
        );
        thread::sleep(Duration::from_millis(30));
    }
    let same_seq = Page {
        group_id: other,
        seq: Some(resp.user_message_seq.clone()),
        ..Page::default()
    };
    assert_eq!(
        home.client.history(&same_seq).unwrap_err().code,
        "NOT_FOUND"
    );
    let db = rusqlite::Connection::open_with_flags(
        home.client.data_dir().join("swarm.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let raw: String = db
        .query_row(
            "SELECT input_snapshot_json FROM swarm_group_turns WHERE id=?1",
            [&resp.turn_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&raw).unwrap()["attachments"],
        json!([file(preview)])
    );
    home.client.shutdown_daemon().unwrap();
    let (after, origin) = home.client.read_snapshot(&snapshot).unwrap();
    assert!(matches!(origin, ReadOrigin::ReadonlySqlite));
    assert_eq!(after.watched_messages[0].attachments.len(), 1);
    let history = home
        .client
        .history(&Page {
            group_id: group,
            seq: Some(resp.user_message_seq),
            ..Page::default()
        })
        .unwrap();
    assert_eq!(json!(history.items[0].attachments), json!([file(preview)]));
}

#[test]
fn uds_rejects_paths_credentials_and_unbound_references() {
    let home = TestHome::new();
    let group = home.group("安全边界");
    let mut injection = file("普通内容");
    injection["path"] = json!("/private/not-opened.txt");
    for item in [
        injection,
        file("来自(/private/not-opened.txt)"),
        file("password = redacted-example"),
        file(&"甲".repeat(700)),
        json!({"kind":"file","name":"settings.json","preview":"never opened","truncated":false}),
        json!({"kind":"file","name":"会议.txt","preview":"普通内容","truncated":true,"assetId":"../etc/passwd"}),
        json!({"kind":"file","name":"会议.txt","preview":"普通内容","truncated":true,"assetId":format!("att:{}", "a".repeat(64))}),
        json!({"kind":"workspacePath","path":"../notes.txt","workspaceRevision":new_uuid()}),
        json!({"kind":"workspacePath","path":"docs/notes.txt","workspaceRevision":new_uuid()}),
    ] {
        assert_eq!(
            home.client
                .submit_turn(&home.submit(&group, json!([item])))
                .unwrap_err()
                .code,
            "INVALID_ATTACHMENT"
        );
    }
    let too_many = vec![file("审稿正文"); 33];
    assert_eq!(
        home.client
            .submit_turn(&home.submit(&group, json!(too_many)))
            .unwrap_err()
            .code,
        "INVALID_ATTACHMENT"
    );
    assert_eq!(
        home.client
            .submit_turn(&home.submit(&group, json!([])))
            .unwrap_err()
            .code,
        "EMPTY_MESSAGE"
    );
    let read = runtime::call_uds(
        home.client.data_dir(),
        "ReadSnapshot",
        json!({"groupId":group}),
    )
    .unwrap();
    assert_eq!(read["recentMessages"], json!([]));
}

#[test]
fn desktop_attachment_draft_preserves_retry_and_isolates_groups() {
    let mut state = DesktopState::new();
    state.select_group(Some("甲".into()));
    state
        .add_attachment(serde_json::from_value(file("会议纪要")).unwrap())
        .unwrap();
    assert!(state.can_submit(""));
    state.on_ime_preedit("组字");
    assert!(!state.can_submit(""));
    state.on_ime_closed();
    let first = state.prepare_submit("").unwrap();
    state.remove_attachment(0);
    assert_eq!(
        state.draft_attachments().len(),
        1,
        "submitting attachment changed"
    );
    state.select_group(Some("乙".into()));
    assert!(!state.can_submit(""));
    state.on_submit_error("甲", &ApiError::new("STORAGE_BUSY", "暂不可用"));
    state.select_group(Some("甲".into()));
    let retry = state.prepare_submit("").unwrap();
    assert_eq!(retry.client_message_id, first.client_message_id);
    assert_eq!(retry.attachments, first.attachments);
    state.on_submit_error("甲", &ApiError::new("STORAGE_BUSY", "暂不可用"));
    state.remove_attachment(0);
    assert!(!state.can_submit(""));
    state
        .add_attachment(serde_json::from_value(file("另一份纪要")).unwrap())
        .unwrap();
    assert_ne!(
        state.prepare_submit("").unwrap().client_message_id,
        first.client_message_id
    );
}

#[test]
fn desktop_selection_only_captures_reviewable_data_and_workspace_relative_reference() {
    let home = TestHome::new();
    let workspace = home.root.join("work");
    fs::create_dir(&workspace).unwrap();
    let path = workspace.join("会议.txt");
    fs::write(
        &path,
        format!("计划见 /Users/example/internal.docx\n{}", "中".repeat(900)),
    )
    .unwrap();
    let document = swarmbot::attachments::selected_file(home.client.data_dir(), &path).unwrap();
    assert!(
        matches!(document, Attachment::File { preview: Some(ref text), truncated: true, .. }
        if text.contains("已省略含路径的行") && !text.contains("/Users") && text.len() <= 2048)
    );
    let response = runtime::call_uds(home.client.data_dir(), "ManageGroup", json!({"action":"create", "createId":new_uuid(),
        "form":{"name":"绑定工作区", "workspaceDir":workspace, "coordinatorBotId":"lead", "memberBotIds":["notes"]}})).unwrap();
    let group = response["group"]["id"].as_str().unwrap();
    let details = home.client.attachment_group(group).unwrap();
    let reference =
        swarmbot::attachments::selected_workspace_path(home.client.data_dir(), &path, details)
            .unwrap();
    assert_eq!(reference.label(), "会议.txt");
    let other = home.group("另一个群");
    assert_eq!(
        home.client
            .submit_turn(&home.submit(&other, json!([&reference])))
            .unwrap_err()
            .code,
        "INVALID_ATTACHMENT"
    );
    fs::remove_file(&path).unwrap();
    let turn = home
        .client
        .submit_turn(&home.submit(group, json!([reference])))
        .unwrap();
    let detail = home
        .client
        .history(&Page {
            group_id: group.to_owned(),
            seq: Some(turn.user_message_seq),
            ..Page::default()
        })
        .unwrap();
    assert_eq!(
        json!(detail.items[0].attachments),
        json!([{"kind":"workspacePath","path":"会议.txt"}])
    );

    let max_batch = vec![file("三十两上限验证"); swarmbot::attachments::MAX_ATTACHMENTS];
    assert_eq!(max_batch.len(), 32);
    let batch_turn = home
        .client
        .submit_turn(&home.submit(group, json!(max_batch)))
        .unwrap();
    assert!(batch_turn.accepted);
}

#[test]
fn high_confidence_credential_redaction_preserves_hashes_and_ordinary_prose() {
    let home = TestHome::new();
    let group = home.group("脱敏与哈希放行");
    let dir = home.root.join("redaction-samples");
    fs::create_dir(&dir).unwrap();

    for blocked_name in [".env", "id_rsa", "cert.pem", "credentials.json", "secrets.txt"] {
        let p = dir.join(blocked_name);
        fs::write(&p, "safe text").unwrap();
        assert_eq!(
            swarmbot::attachments::selected_file(home.client.data_dir(), &p)
                .unwrap_err()
                .code,
            "INVALID_ATTACHMENT",
            "sensitive filename must still be rejected: {blocked_name}"
        );
    }

    let git_sha = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    let sha256 = "23d77527311aadbc74a362c8438584d9cfbc8b94fb030521651e3c194a6f28ec";
    let sample_uuid = "550e8400-e29b-41d4-a716-446655440000";
    let raw_sk = "sk-proj-AbCdEf1234567890GhIjKlMnOpQrStUv";
    let raw_ghp = "ghp_1234567890abcdefABCDEF1234567890abcd";
    let raw_pat = "github_pat_11ABCDEFG0123456789abcdef_ABCDEFG0123456789abcdef";
    let raw_aws = "AKIAIOSFODNN7EXAMPLE";
    let raw_slack = concat!("xoxb-", "123456789012-", "1234567890123-", "AbCdEfGhIjKlMnOpQrStUvWx");
    let raw_gkey = "AIzaSyA1234567890abcdefGHIJKLMNOPQRSTUV";
    let raw_jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
    let raw_bearer = "myBearerSecretToken_987654321";
    let raw_db_pass = "dbS3cr3tPass!";
    let raw_kv_pass = "my_super_secret_pw_99";
    let raw_cn_key = "cn_secret_value_888";

    let content = format!(
        "架构讨论：多 agent 群聊十分消耗 token，但密码重置页面与 maxTotalTokens: 32000 属于普通研发描述。\n\
         Git Commit: {git_sha}\n\
         Artifact SHA256: {sha256}\n\
         Session UUID: {sample_uuid}\n\
         OpenAI: {raw_sk}\n\
         GitHub: {raw_ghp}, {raw_pat}\n\
         AWS: {raw_aws}\n\
         Slack: {raw_slack}\n\
         Google: {raw_gkey}\n\
         JWT: {raw_jwt}\n\
         Header: Authorization: Bearer {raw_bearer}\n\
         DB: postgres://admin:{raw_db_pass}@db.internal:5432/app\n\
         password = {raw_kv_pass}\n\
         密钥：{raw_cn_key}\n\
         -----BEGIN RSA PRIVATE KEY-----\n\
         MIIEpAIBAAKCAQEAtestPrivateKeyMaterialDoNotLeak1234567890\n\
         -----END RSA PRIVATE KEY-----\n\
         尾部补充段落：{}",
        "普通日志行 ".repeat(260)
    );
    let sample_file = dir.join("release-audit.log");
    fs::write(&sample_file, &content).unwrap();

    let att = swarmbot::attachments::selected_file(home.client.data_dir(), &sample_file).unwrap();
    let asset_id = att.asset_id().expect("large redacted file must create swarm_assets entry").to_owned();
    let full = swarmbot::attachments::read_attachment_full(home.client.data_dir(), &asset_id).unwrap();

    for secret in [
        raw_sk,
        raw_ghp,
        raw_pat,
        raw_aws,
        raw_slack,
        raw_gkey,
        raw_jwt,
        raw_bearer,
        raw_db_pass,
        raw_kv_pass,
        raw_cn_key,
        "MIIEpAIBAAKCAQEAtestPrivateKeyMaterialDoNotLeak1234567890",
    ] {
        assert!(!full.contains(secret), "leaked secret {secret} in {full}");
        if let Attachment::File { preview: Some(ref p), .. } = att {
            assert!(!p.contains(secret), "leaked secret {secret} in preview {p}");
        }
    }
    for expected in [
        "[REDACTED:API_KEY]",
        "[REDACTED:GITHUB_TOKEN]",
        "[REDACTED:AWS_KEY]",
        "[REDACTED:SLACK_TOKEN]",
        "[REDACTED:GOOGLE_API_KEY]",
        "[REDACTED:JWT]",
        "[REDACTED:BEARER_TOKEN]",
        "[REDACTED:URL_CREDENTIAL]",
        "[REDACTED:SECRET]",
        "[REDACTED:PRIVATE_KEY]",
        git_sha,
        sha256,
        sample_uuid,
        "多 agent 群聊十分消耗 token",
        "maxTotalTokens: 32000",
    ] {
        assert!(full.contains(expected), "missing expected {expected} in {full}");
    }
    assert_eq!(
        swarmbot::attachments::redact_credentials(&full).1,
        0,
        "redaction output must be strictly idempotent"
    );

    let submitted = home
        .client
        .submit_turn(&home.submit(&group, json!([att])))
        .unwrap();
    assert!(submitted.accepted);

    // Review regressions:
    // (1) `[REDACTED:...]` straddling the 2048-byte preview boundary must never self-fail validate().
    let boundary_file = dir.join("boundary-redaction.txt");
    fs::write(
        &boundary_file,
        format!("{}\npassword = my_secret_123\n{}", "a".repeat(2031), "b".repeat(120)),
    )
    .unwrap();
    let boundary_att =
        swarmbot::attachments::selected_file(home.client.data_dir(), &boundary_file).unwrap();
    if let Attachment::File {
        preview: Some(ref p),
        ..
    } = boundary_att
    {
        assert!(!p.contains("my_secret_123"), "{p}");
        assert_eq!(swarmbot::attachments::redact_credentials(p).1, 0, "{p}");
    }

    // (2) Multi-URL on one line, camelCase keys, AWS_SECRET_ACCESS_KEY, composite prefix+tail secret,
    //     and ordinary English `bearer authentication` prose non-false-positive.
    let edge_file = dir.join("edge-redaction.json");
    let edge_content = concat!(
        "We use bearer authentication and bearer credentials in prose.\n",
        "urls: http://host1:8080,postgres://admin:multiUrlPass1@db.internal:5432/app;redis://u:multiUrlPass2@r1:6379\n",
        "{\"clientSecret\": \"oauth_secret_999\", \"accessToken\": \"ya29_token_value_111\", \"dbPassword\": \"prod_pw_2026\"}\n",
        "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMIK7MDENGbPxRfiCYEXAMPLEKEY\n",
        "password = sk-1234567890abcdef123456!TailSecret\n"
    );
    fs::write(&edge_file, edge_content).unwrap();
    let edge_att =
        swarmbot::attachments::selected_file(home.client.data_dir(), &edge_file).unwrap();
    let Attachment::File {
        preview: Some(ref edge_preview),
        ..
    } = edge_att
    else {
        panic!("expected file attachment");
    };
    assert!(
        edge_preview.contains("We use bearer authentication and bearer credentials in prose."),
        "{edge_preview}"
    );
    for leaked in [
        "multiUrlPass1",
        "multiUrlPass2",
        "oauth_secret_999",
        "ya29_token_value_111",
        "prod_pw_2026",
        "wJalrXUtnFEMIK7MDENGbPxRfiCYEXAMPLEKEY",
        "!TailSecret",
    ] {
        assert!(!edge_preview.contains(leaked), "leaked {leaked} in {edge_preview}");
    }
    // Ordinary English `bearer authentication` prose must ALSO be accepted directly over UDS without false rejection.
    let prose_turn = home
        .client
        .submit_turn(&home.submit(
            &group,
            json!([file("We use bearer authentication and bearer credentials in prose.")]),
        ))
        .unwrap();
    assert!(prose_turn.accepted);
}

#[test]
fn large_attachment_chunks_into_swarm_assets_and_lru_protects_active_turns() {
    use std::os::unix::fs::MetadataExt;

    let home = TestHome::new();
    let group = home.group("大附件分块与配额");
    let dir = home.root.join("large-files");
    fs::create_dir(&dir).unwrap();

    // >72 KiB multi-byte UTF-8 text (spans 3 x 32 KiB chunks across 3-byte Chinese scalars).
    let make_large = |tag: &str, count: usize| -> String {
        let mut s = format!("头部标识-{tag}\n");
        for i in 0..count {
            s.push_str(&format!("第{i:04}行：跨切片多字节中文日志内容验证_{tag}；\n"));
        }
        s
    };
    let text_a = make_large("ACTIVE_A", 1400);
    let text_b = make_large("OLD_EVICT_B", 1400);
    let text_c = make_large("NEW_KEEP_C", 1400);
    assert!(text_a.len() > 68 * 1024);

    let path_a = dir.join("active_a.log");
    let path_b = dir.join("old_b.log");
    let path_c = dir.join("new_c.log");
    fs::write(&path_a, &text_a).unwrap();
    fs::write(&path_b, &text_b).unwrap();
    fs::write(&path_c, &text_c).unwrap();

    let att_a = swarmbot::attachments::selected_file(home.client.data_dir(), &path_a).unwrap();
    let aid_a = att_a.asset_id().unwrap().to_owned();
    let sha_a = aid_a.strip_prefix("att:").unwrap();
    let asset_dir_a = home
        .client
        .data_dir()
        .join("assets")
        .join("attachments")
        .join(sha_a);
    assert_eq!(fs::symlink_metadata(&asset_dir_a).unwrap().mode() & 0o777, 0o700);
    assert_eq!(
        fs::symlink_metadata(asset_dir_a.join("chunk-0000.txt"))
            .unwrap()
            .mode()
            & 0o777,
        0o600
    );
    let chunk0 =
        swarmbot::attachments::read_attachment_chunk(home.client.data_dir(), &aid_a, 0).unwrap();
    let chunk1 =
        swarmbot::attachments::read_attachment_chunk(home.client.data_dir(), &aid_a, 1).unwrap();
    let chunk2 =
        swarmbot::attachments::read_attachment_chunk(home.client.data_dir(), &aid_a, 2).unwrap();
    assert!(chunk0.len() <= swarmbot::attachments::ATTACHMENT_CHUNK_BYTES);
    assert!(chunk1.len() <= swarmbot::attachments::ATTACHMENT_CHUNK_BYTES);
    assert_eq!(
        format!("{chunk0}{chunk1}{chunk2}"),
        text_a.trim_end_matches('\n')
    );
    assert_eq!(
        swarmbot::attachments::read_attachment_full(home.client.data_dir(), &aid_a).unwrap(),
        text_a.trim_end_matches('\n')
    );

    thread::sleep(Duration::from_millis(5));
    let att_b = swarmbot::attachments::selected_file(home.client.data_dir(), &path_b).unwrap();
    let aid_b = att_b.asset_id().unwrap().to_owned();
    thread::sleep(Duration::from_millis(5));
    let att_c = swarmbot::attachments::selected_file(home.client.data_dir(), &path_c).unwrap();
    let aid_c = att_c.asset_id().unwrap().to_owned();

    // Mark asset A as bound to an in-flight running turn in swarm_group_turns, while keeping A oldest.
    {
        let conn = rusqlite::Connection::open(home.client.data_dir().join("swarm.db")).unwrap();
        let fake_turn = new_uuid();
        conn.execute(
            "INSERT INTO swarm_group_turns(id,group_id,execution_id,actor_id,client_message_id,request_sha256,source,trigger_mode,input_snapshot_json,config_snapshot_json,user_message_seq,status,cancel_epoch,started_at_ms,updated_at_ms)
             VALUES (?1,?2,?3,'uid:test',?4,?5,'desktop','coordinator',?6,'{}',1,'running',0,100,100)",
            rusqlite::params![
                fake_turn,
                group,
                new_uuid(),
                new_uuid(),
                "0".repeat(64),
                json!({"attachments": [att_a]}).to_string()
            ],
        )
        .unwrap();
        conn.execute(
            "UPDATE swarm_assets SET turn_id=?2, updated_ms=100 WHERE id=?1",
            rusqlite::params![aid_a, fake_turn],
        )
        .unwrap();
    }

    // Enforce a quota smaller than (A + B + C) so oldest non-active asset B must be evicted while A (active) & C (kept) survive.
    let quota = (text_a.len() + text_c.len() + 1024) as u64;
    let evicted =
        swarmbot::attachments::enforce_attachment_quota(home.client.data_dir(), quota, Some(&aid_c))
            .unwrap();
    assert_eq!(evicted, 1);
    assert!(swarmbot::attachments::read_attachment_full(home.client.data_dir(), &aid_a).is_ok());
    assert!(swarmbot::attachments::read_attachment_full(home.client.data_dir(), &aid_c).is_ok());
    assert_eq!(
        swarmbot::attachments::read_attachment_full(home.client.data_dir(), &aid_b)
            .unwrap_err()
            .code,
        "NOT_FOUND"
    );
    let sha_b = aid_b.strip_prefix("att:").unwrap();
    assert!(
        !home
            .client
            .data_dir()
            .join("assets")
            .join("attachments")
            .join(sha_b)
            .exists()
    );
    // Clean up synthetic running turn before Drop shuts daemon down.
    let conn = rusqlite::Connection::open(home.client.data_dir().join("swarm.db")).unwrap();
    conn.execute(
        "UPDATE swarm_group_turns SET status='completed' WHERE actor_id='uid:test'",
        [],
    )
    .unwrap();
}
