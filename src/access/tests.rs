use super::*;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

const ORIGIN: &str = "https://swarm.example.test";
const HOST: &str = "swarm.example.test";

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!("web-{}", &crate::new_uuid()[..12]));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self(dir)
    }

    fn configure(&self, proxy: &str) {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.0.join("webui-proxy.json"))
            .unwrap();
        write!(file, "{}", json!({"origin":ORIGIN, "proxyKey":proxy})).unwrap();
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        shutdown(&self.0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn http(dir: &Path, raw: &str) -> String {
    let mut stream = UnixStream::connect(dir.join(SOCKET)).unwrap();
    stream.set_read_timeout(Some(IO_BUDGET)).unwrap();
    stream.write_all(raw.as_bytes()).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
}

fn get(path: &str, proxy: &str, headers: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: {HOST}\r\nX-Swarm-Proxy-Proto: https\r\nX-Swarm-Proxy-Key: {proxy}\r\nX-Swarm-UI: 1\r\n{headers}\r\n")
}

fn post(path: &str, proxy: &str, origin: &str, headers: &str, body: Value) -> String {
    format!("POST {path} HTTP/1.1\r\nHost: {HOST}\r\nX-Swarm-Proxy-Proto: https\r\nX-Swarm-Proxy-Key: {proxy}\r\nX-Swarm-UI: 1\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}\r\n{body}", body.to_string().len())
}

fn assert_status(response: &str, status: u16) {
    assert!(
        response.starts_with(&format!("HTTP/1.1 {status} ")),
        "unexpected HTTP status (headers redacted)"
    );
}

fn control(dir: &Path, action: &str) -> ApiResult<Value> {
    handle(dir, json!({"action":action}))
}

#[test]
fn default_closed_and_proxy_configuration_fail_closed() {
    let dir = TestDir::new();
    let denied = control(&dir.0, "open").unwrap_err();
    assert_eq!(denied.code, "WEBUI_PROXY_REQUIRED");
    assert!(!dir.0.join(SOCKET).exists());
    assert_eq!(control(&dir.0, "status").unwrap()["enabled"], false);
    assert_eq!(control(&dir.0, "im").unwrap_err().code, "IM_DISABLED");
    assert!(handle(&dir.0, json!({"action":"open", "proxyVerified":true})).is_err());
    assert!(authority("http://swarm.example.test").is_none());
    assert!(authority("https://swarm.example.test:443").is_none());
    assert!(authority("https://swarm.example.test@evil.test").is_none());
    assert!(authority("https://swarm.example.test/path").is_none());
    assert_eq!(
        authority("https://swarm.example.test:8443"),
        Some("swarm.example.test:8443")
    );
    dir.configure(&new_secret().unwrap());
    let config = dir.0.join("webui-proxy.json");
    fs::set_permissions(&config, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        control(&dir.0, "open").unwrap_err().code,
        "WEBUI_PROXY_REQUIRED"
    );
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    fs::rename(&config, dir.0.join("other.json")).unwrap();
    std::os::unix::fs::symlink(dir.0.join("other.json"), &config).unwrap();
    assert_eq!(
        control(&dir.0, "open").unwrap_err().code,
        "WEBUI_PROXY_REQUIRED"
    );
    assert!(!dir.0.join(SOCKET).exists());
}

#[test]
fn dedicated_socket_login_revocation_and_strict_requests() {
    let dir = TestDir::new();
    let proxy = new_secret().unwrap();
    dir.configure(&proxy);
    let opened = control(&dir.0, "open").unwrap();
    let code = opened["loginCode"].as_str().unwrap();
    assert_eq!(opened["proxySeen"], false);
    assert_eq!(
        fs::metadata(dir.0.join(SOCKET)).unwrap().mode() & 0o777,
        0o600
    );
    assert_status(&http(&dir.0, &get("/", &new_secret().unwrap(), "")), 403);
    assert_eq!(control(&dir.0, "status").unwrap()["proxySeen"], false);
    assert_status(
        &http(&dir.0, &get("/", &proxy, "Host: another.test\r\n")),
        400,
    );
    assert_status(
        &http(&dir.0, &get("/", &proxy, "Transfer-Encoding: chunked\r\n")),
        400,
    );
    assert_status(
        &http(
            &dir.0,
            &get("/", &proxy, "Origin: https://another.test\r\n"),
        ),
        403,
    );
    assert_status(
        &http(
            &dir.0,
            &get("/", &proxy, "").replace(HOST, "wrong.example.test"),
        ),
        403,
    );
    assert_status(
        &http(
            &dir.0,
            &get("/", &proxy, "").replace("Proto: https", "Proto: http"),
        ),
        403,
    );
    let static_response = http(&dir.0, &get("/", &proxy, ""));
    assert_status(&static_response, 200);
    assert!(static_response.contains("frame-ancestors 'none'"));
    assert_eq!(control(&dir.0, "status").unwrap()["proxySeen"], true);
    assert!(control(&dir.0, "status")
        .unwrap()
        .get("loginCode")
        .is_none());
    assert_status(&http(&dir.0, &get("/api/swarm/groups", &proxy, "")), 401);
    let login = |origin| post("/api/swarm/login", &proxy, origin, "", json!({"code":code}));
    assert_status(&http(&dir.0, &login("https://another.test")), 403);
    let response = http(&dir.0, &login(ORIGIN));
    assert_status(&response, 200);
    let cookie = response
        .lines()
        .find_map(|line| line.strip_prefix("Set-Cookie: "))
        .unwrap();
    assert!(cookie.contains("Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=3600"));
    let cookie = cookie.split(';').next().unwrap();
    assert_ne!(cookie.split_once('=').unwrap().1, code);
    assert_status(&http(&dir.0, &login(ORIGIN)), 401);
    let auth = format!("Cookie: {cookie}\r\n");
    assert_status(
        &http(
            &dir.0,
            &get(
                "/api/swarm/groups",
                &proxy,
                &format!("Cookie: {cookie}; {cookie}\r\n"),
            ),
        ),
        401,
    );
    let raw = get("/api/swarm/groups", &proxy, &auth).replace("X-Swarm-UI: 1\r\n", "");
    assert_status(&http(&dir.0, &raw), 403);
    assert_status(
        &http(
            &dir.0,
            &post("/api/swarm/im", &proxy, ORIGIN, &auth, json!({})),
        ),
        404,
    );
    assert_status(
        &http(
            &dir.0,
            &post("/api/swarm/Shutdown", &proxy, ORIGIN, &auth, json!({})),
        ),
        404,
    );
    assert_status(
        &http(
            &dir.0,
            &post("/api/swarm/logout", &proxy, ORIGIN, &auth, json!({})),
        ),
        200,
    );
    assert_status(&http(&dir.0, &get("/api/swarm/groups", &proxy, &auth)), 401);
    assert_eq!(control(&dir.0, "close").unwrap()["enabled"], false);
    assert!(!dir.0.join(SOCKET).exists());
    let audit = fs::read_to_string(dir.0.join("webui-audit.jsonl")).unwrap();
    assert!(audit.contains("\"source\":\"webui\""));
    assert!(audit.contains("session.logout"));
    assert!(!audit.contains(code) && !audit.contains(&proxy) && !audit.contains(cookie));
}

#[test]
fn expiration_and_rate_limit_do_not_grant_a_session() {
    let dir = TestDir::new();
    let proxy = new_secret().unwrap();
    dir.configure(&proxy);
    let opened = control(&dir.0, "open").unwrap();
    let code = opened["loginCode"].as_str().unwrap();
    let state = Arc::clone(&SERVERS.lock().unwrap()[&dir.0].state);
    state.auth.lock().unwrap().login.as_mut().unwrap().expires = Instant::now();
    let request = post("/api/swarm/login", &proxy, ORIGIN, "", json!({"code":code}));
    for _ in 0..6 {
        assert_status(&http(&dir.0, &request), 401);
    }
    let limited = http(&dir.0, &request);
    assert_status(&limited, 429);
    assert!(limited.contains("Retry-After: 60"));
    assert!(state.auth.lock().unwrap().session.is_none());
}

#[test]
fn authenticated_web_uses_daemon_receipts_without_spawning_execution() {
    use crate::protocol::{BotEntry, BotStoreFile, CreateGroupReq};
    use crate::storage::{MutationSource, Storage};
    use rusqlite::Connection;

    let dir = TestDir::new();
    let proxy = new_secret().unwrap();
    dir.configure(&proxy);
    let bots = BotStoreFile {
        bots: ["lead", "member"]
            .into_iter()
            .map(|id| BotEntry {
                id: id.into(),
                name: id.into(),
                agent: crate::OFFLINE_STUB_AGENT.into(),
                enabled: true,
                custom_command: None,
            })
            .collect(),
    };
    fs::write(dir.0.join("bots.json"), serde_json::to_vec(&bots).unwrap()).unwrap();
    let bots = storage::load_bots(&dir.0).unwrap();
    let mut db = Storage::open(&dir.0).unwrap();
    let owner = format!("uid:{}", unsafe { libc::geteuid() });
    let group = db
        .create_group(
            &crate::new_uuid(),
            &owner,
            &CreateGroupReq {
                name: "隔离 WebUI 验收".into(),
                coordinator_bot_id: "lead".into(),
                member_bot_ids: vec!["member".into()],
                workspace_ref: None,
                default_multi_model_enabled: None,
            },
            &bots,
        )
        .unwrap()
        .group
        .id;
    let client_id = crate::new_uuid();
    let text = "@member 只持久化受理，不启动工作进程";
    // Seed a persisted receipt via real Storage; no supervisor/CLI/model or external process runs.
    let seeded = db
        .submit_turn_from(
            &crate::new_uuid(),
            &owner,
            &SubmitTurnReq {
                group_id: group.clone(),
                client_message_id: client_id.clone(),
                text: text.into(),
                mentions: None,
                attachments: None,
                comparison: None,
            },
            &bots,
            true,
            MutationSource::WebUi,
        )
        .unwrap()
        .response
        .turn_id;
    drop(db);
    let data_dir = dir.0.clone();
    let daemon =
        thread::spawn(move || runtime::run_daemon(&data_dir, runtime::RuntimeConfig::default()));
    let call = |op, body| runtime::call_uds(&dir.0, op, body).unwrap();
    os_proc::wait_until(
        || dir.0.join("runtime.sock").exists(),
        IO_BUDGET,
        "isolated daemon socket",
    )
    .unwrap();
    assert_eq!(call("Access", json!({"action":"status"}))["enabled"], false);
    let open = call("Access", json!({"action":"open"}));
    let response = http(
        &dir.0,
        &post(
            "/api/swarm/login",
            &proxy,
            ORIGIN,
            "",
            json!({"code":open["loginCode"]}),
        ),
    );
    assert_status(&response, 200);
    let cookie = response
        .lines()
        .find_map(|line| line.strip_prefix("Set-Cookie: "))
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let auth = format!("Cookie: {cookie}\r\n");
    let endpoint = format!("/api/swarm/groups/{group}/turns");
    let submit = |id: &str, body: &str| {
        http(
            &dir.0,
            &post(
                &endpoint,
                &proxy,
                ORIGIN,
                &auth,
                json!({"clientMessageId":id,"text":body}),
            ),
        )
    };
    let replay = submit(&client_id, text);
    assert_status(&replay, 202);
    let json_body = |response: &str| {
        serde_json::from_str::<Value>(response.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    assert_eq!(json_body(&replay)["turnId"], seeded);
    assert_eq!(json_body(&replay)["deduplicated"], true);
    assert_status(&submit(&client_id, "不同正文"), 409);
    assert_status(&submit(&crate::new_uuid(), text), 403);
    let snapshot_path = format!("/api/swarm/groups/{group}/snapshot?turnId={seeded}");
    let snapshot = || json_body(&http(&dir.0, &get(&snapshot_path, &proxy, &auth)));
    let from_web = snapshot();
    let messages = |suffix: &str| {
        let path = format!("/api/swarm/groups/{group}/messages{suffix}");
        let response = http(&dir.0, &get(&path, &proxy, &auth));
        assert_status(&response, 200);
        json_body(&response)
    };
    let page = messages("");
    let seq = page["items"][0]["seq"].as_str().unwrap();
    assert_eq!(
        messages(&format!("?seq={seq}"))["items"][0]["contentMd"],
        text
    );
    assert_eq!(messages(&format!("?beforeSeq={seq}"))["items"], json!([]));
    assert_eq!(from_web["recentMessages"].as_array().unwrap().len(), 1);
    assert_eq!(
        from_web["selectedTurn"]["dispatches"][0]["rootBotId"],
        "member"
    );
    let stop = || {
        json_body(&http(
            &dir.0,
            &post(
                &format!("{endpoint}/{seeded}/stop"),
                &proxy,
                ORIGIN,
                &auth,
                json!({}),
            ),
        ))
    };
    assert_eq!(stop()["status"], "stopped");
    assert_eq!(stop()["cancelEpoch"], 1);
    assert_eq!(snapshot()["selectedTurn"]["turn"]["status"], "stopped");

    let writer = Connection::open(dir.0.join("swarm.db")).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    writer.execute("UPDATE swarm_group_messages SET msg_kind='progress', content_md='已完成' WHERE group_id=? AND seq=?", rusqlite::params![group, seq]).unwrap();
    writer.execute(
        "WITH RECURSIVE burst(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM burst WHERE n<65)
         INSERT INTO swarm_group_messages(id,group_id,turn_id,sender_type,sender_name,msg_kind,content_md,created_at_ms)
         SELECT 'burst-'||n,?1,?2,'system','member','summary','结果 '||n,1 FROM burst",
        rusqlite::params![group, seeded],
    ).unwrap();
    writer
        .execute(
            "UPDATE swarm_groups SET revision=revision+1 WHERE id=?",
            [&group],
        )
        .unwrap();
    writer.execute_batch("COMMIT").unwrap();
    let watch = |value: &str| {
        http(
            &dir.0,
            &get(&format!("{snapshot_path}&watchSeqs={value}"), &proxy, &auth),
        )
    };
    let watched = watch(seq);
    assert_status(&watched, 200);
    let watched = json_body(&watched);
    assert_eq!(watched["recentMessages"].as_array().unwrap().len(), 30);
    assert!(watched["recentMessages"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["seq"] != seq));
    assert_eq!(watched["watchedMessages"][0]["contentMd"], "已完成");
    let mut cursor = watched["recentMessages"][0]["seq"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut recovered = 0;
    loop {
        let page = messages(&format!("?beforeSeq={cursor}"));
        recovered += page["items"].as_array().unwrap().len();
        let Some(next) = page["nextCursor"].as_str() else {
            break;
        };
        cursor = next.to_owned();
    }
    assert_eq!(recovered, 36);
    for invalid in [
        "",
        "0",
        "01",
        "1,,2",
        "1&watchSeqs=2",
        &vec!["1"; 31].join(","),
    ] {
        assert_status(&watch(invalid), 400);
    }

    let desktop = call("ReadSnapshot", json!({"groupId":group,"turnId":seeded}));
    assert_eq!(desktop["selectedTurn"]["turn"]["status"], "stopped");
    let db = Connection::open(dir.0.join("swarm.db")).unwrap();
    let provenance: (String, i64, i64) = db.query_row(
        "SELECT (SELECT source FROM swarm_group_turns WHERE id=?),
                (SELECT count(*) FROM swarm_audit_logs WHERE actor_source='webui' AND action='turn.stop' AND outcome='accepted'),
                (SELECT count(*) FROM swarm_audit_logs WHERE actor_source='webui' AND action='turn.submit' AND outcome='denied')",
        [&seeded], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).unwrap();
    assert_eq!(provenance, ("webui".into(), 1, 2));
    assert_eq!(call("Shutdown", json!({}))["ok"], true);
    daemon.join().unwrap().unwrap();
    assert!(!dir.0.join(SOCKET).exists());
}
