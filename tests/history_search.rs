#![cfg(target_os = "macos")]

use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};
use swarmbot::{
    new_uuid, os_proc,
    runtime::{self, RuntimeConfig, V2Config},
    sha256_hex,
};

const SECRET: [u8; 32] = [0x37; 32];

struct Fixture {
    base: PathBuf,
    data: PathBuf,
    daemon: Option<thread::JoinHandle<swarmbot::storage::ApiResult<()>>>,
}

impl Fixture {
    fn new() -> Self {
        let base = Path::new("/tmp")
            .canonicalize()
            .unwrap()
            .join(format!("hs-{}", &new_uuid()[..12]));
        fs::create_dir(&base).unwrap();
        let data = base.join("data");
        fs::create_dir(&data).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();

        let worker = base.join("worker.sh");
        fs::write(
            &worker,
            "#!/bin/sh\n/bin/cat > /dev/null\nprintf '%s\\n' '{\"ok\":true,\"text\":\"ok\"}'\n",
        )
        .unwrap();
        fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();

        let mut f = Self {
            base,
            data,
            daemon: None,
        };
        f.start();
        f
    }

    fn start(&mut self) {
        let data = self.data.clone();
        let worker = self.base.join("worker.sh");
        let cfg = RuntimeConfig {
            allow_offline_stub: true,
            ..RuntimeConfig::default()
        };
        self.daemon = Some(thread::spawn(move || {
            runtime::run_daemon_v2(
                &data,
                cfg,
                V2Config {
                    handshake_secret: SECRET,
                    node: Some("/bin/sh".into()),
                    worker: Some(worker),
                },
            )
        }));
        os_proc::wait_until(
            || self.data.join("runtime.sock").exists(),
            Duration::from_secs(5),
            "history_search runtime socket",
        )
        .unwrap();
    }

    fn close(&mut self) {
        if let Some(handle) = self.daemon.take() {
            let _ = self.call("Shutdown", json!({}));
            handle.join().unwrap().unwrap();
        }
    }

    fn call(&self, op: &str, body: Value) -> Value {
        runtime::call_uds_v2(&self.data, &SECRET, op, body, Some(new_uuid())).unwrap()
    }

    fn ok(&self, op: &str, body: Value) -> Value {
        let r = self.call(op, body);
        assert_eq!(r["ok"], true, "{op}: {r}");
        r
    }

    fn code(&self, op: &str, body: Value, expected: &str) -> Value {
        let r = self.call(op, body);
        assert_eq!(r["ok"], false, "{op} unexpectedly succeeded: {r}");
        assert_eq!(r["code"], expected, "{op}: {r}");
        r
    }

    fn db(&self) -> Connection {
        Connection::open(self.data.join("swarm.db")).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if self.daemon.is_some() && !thread::panicking() {
            self.close();
        }
        if self.daemon.is_none() {
            let _ = fs::remove_dir_all(&self.base);
        }
    }
}

fn seed_group(conn: &Connection, group_id: &str, name: &str, status: &str) {
    conn.execute(
        "INSERT INTO swarm_groups(id,name,coordinator_bot_id,status,revision,last_read_seq,created_at_ms,updated_at_ms,deleted_at_ms)
         VALUES (?1,?2,'lead',?3,1,0,1000,1000,?4)",
        params![
            group_id,
            name,
            status,
            if status == "deleted" { Some(2000i64) } else { None }
        ],
    )
    .unwrap();
}

fn seed_turn(conn: &Connection, turn_id: &str, group_id: &str, user_seq: i64, started_at: i64) {
    let req_sha = sha256_hex(turn_id.as_bytes());
    conn.execute(
        "INSERT INTO swarm_group_turns(id,group_id,execution_id,actor_id,client_message_id,request_sha256,source,trigger_mode,input_snapshot_json,config_snapshot_json,user_message_seq,status,started_at_ms,updated_at_ms)
         VALUES (?1,?2,?3,'owner',?4,?5,'desktop','coordinator','{}','{}',?6,'completed',?7,?7)",
        params![
            turn_id,
            group_id,
            format!("exec-{turn_id}"),
            format!("msg-{turn_id}"),
            req_sha,
            user_seq,
            started_at
        ],
    )
    .unwrap();
}

struct SeedMsg<'a> {
    seq: Option<i64>,
    msg_id: &'a str,
    group_id: &'a str,
    turn_id: &'a str,
    sender_name: &'a str,
    content_md: &'a str,
    run_id: Option<&'a str>,
    created_at_ms: i64,
}

fn seed_msg(conn: &Connection, m: SeedMsg<'_>) -> i64 {
    match m.seq {
        Some(explicit_seq) => {
            conn.execute(
                "INSERT INTO swarm_group_messages(seq,id,group_id,turn_id,sender_type,sender_name,msg_kind,content_md,run_id,created_at_ms)
                 VALUES (?1,?2,?3,?4,'member',?5,'chat',?6,?7,?8)",
                params![
                    explicit_seq,
                    m.msg_id,
                    m.group_id,
                    m.turn_id,
                    m.sender_name,
                    m.content_md,
                    m.run_id,
                    m.created_at_ms
                ],
            )
            .unwrap();
            explicit_seq
        }
        None => {
            conn.execute(
                "INSERT INTO swarm_group_messages(id,group_id,turn_id,sender_type,sender_name,msg_kind,content_md,run_id,created_at_ms)
                 VALUES (?1,?2,?3,'member',?4,'chat',?5,?6,?7)",
                params![
                    m.msg_id,
                    m.group_id,
                    m.turn_id,
                    m.sender_name,
                    m.content_md,
                    m.run_id,
                    m.created_at_ms
                ],
            )
            .unwrap();
            conn.last_insert_rowid()
        }
    }
}

#[test]
fn search_history_empty_and_cross_group_visibility() {
    let f = Fixture::new();

    // Empty / whitespace needle short-circuits cleanly.
    for blank in ["", "   ", "\t  \n "] {
        let r = f.ok("SearchHistory", json!({ "needle": blank }));
        assert_eq!(r["items"], json!([]));
        assert_eq!(r["next"], Value::Null);
        assert_eq!(r["complete"], true);
    }

    // Create groups via Storage / DB: two active, one archived/deleted.
    f.ok("InstallOfflineTeam", json!({}));
    let g1 = new_uuid();
    let g2 = new_uuid();
    let g_arch = new_uuid();
    f.ok(
        "ManageGroup",
        json!({"action":"create","createId":g1,"form":{"name":"Alpha Group","coordinatorBotId":"lead","memberBotIds":["notes"],"workspaceDir":null}}),
    );
    f.ok(
        "ManageGroup",
        json!({"action":"create","createId":g2,"form":{"name":"Beta Group","coordinatorBotId":"lead","memberBotIds":["notes"],"workspaceDir":null}}),
    );
    let arch_created = f.ok(
        "ManageGroup",
        json!({"action":"create","createId":g_arch,"form":{"name":"Archived Group","coordinatorBotId":"lead","memberBotIds":["notes"],"workspaceDir":null}}),
    );
    let arch_rev = arch_created["group"]["configRevision"]
        .as_str()
        .unwrap()
        .to_owned();

    let conn = f.db();
    let t1 = new_uuid();
    let t2 = new_uuid();
    let t3 = new_uuid();
    let t_arch = new_uuid();
    seed_turn(&conn, &t1, &g1, 1, 1000);
    seed_turn(&conn, &t2, &g1, 2, 2000);
    seed_turn(&conn, &t3, &g2, 3, 3000);
    seed_turn(&conn, &t_arch, &g_arch, 4, 4000);

    // Same literal across multiple active groups & turns, plus archived group and special chars/CJK.
    let s1 = seed_msg(
        &conn,
        SeedMsg {
            seq: None,
            msg_id: &new_uuid(),
            group_id: &g1,
            turn_id: &t1,
            sender_name: "记录员",
            content_md: "Check Cargo.toml and a_b/c%d.rs with 甲",
            run_id: None,
            created_at_ms: 1001,
        },
    );
    let s2 = seed_msg(
        &conn,
        SeedMsg {
            seq: None,
            msg_id: &new_uuid(),
            group_id: &g1,
            turn_id: &t2,
            sender_name: "群主",
            content_md: "Second turn also mentions Cargo.toml!",
            run_id: Some("run-2"),
            created_at_ms: 2001,
        },
    );
    let s3 = seed_msg(
        &conn,
        SeedMsg {
            seq: None,
            msg_id: &new_uuid(),
            group_id: &g2,
            turn_id: &t3,
            sender_name: "复核员",
            content_md: "Beta also has Cargo.toml here",
            run_id: None,
            created_at_ms: 3001,
        },
    );
    seed_msg(
        &conn,
        SeedMsg {
            seq: None,
            msg_id: &new_uuid(),
            group_id: &g_arch,
            turn_id: &t_arch,
            sender_name: "SecretSender",
            content_md: "Archived secret Cargo.toml leak check",
            run_id: None,
            created_at_ms: 4001,
        },
    );
    drop(conn);

    // Archive g_arch through ManageGroup.
    f.ok(
        "ManageGroup",
        json!({"action":"archive","groupId":g_arch,"expectedConfigRevision":arch_rev}),
    );

    // Search with outer spaces trimmed (" Cargo.toml ") -> returns 3 hits in DESC seq order, never archived!
    let res = f.ok("SearchHistory", json!({ "needle": " Cargo.toml " }));
    assert_eq!(res["complete"], true);
    assert_eq!(res["next"], Value::Null);
    let items = res["items"].as_array().unwrap();
    assert_eq!(items.len(), 3, "unexpected items: {res}");
    assert_eq!(items[0]["key"]["seq"], s3.to_string());
    assert_eq!(items[0]["groupName"], "Beta Group");
    assert_eq!(items[1]["key"]["seq"], s2.to_string());
    assert_eq!(items[1]["runId"], "run-2");
    assert_eq!(items[2]["key"]["seq"], s1.to_string());

    // Exact path/punctuation & single CJK character searches.
    let path_res = f.ok("SearchHistory", json!({ "needle": "a_b/c%d.rs" }));
    assert_eq!(path_res["items"].as_array().unwrap().len(), 1);
    assert_eq!(path_res["items"][0]["key"]["seq"], s1.to_string());

    let cjk_res = f.ok("SearchHistory", json!({ "needle": "甲" }));
    assert_eq!(cjk_res["items"].as_array().unwrap().len(), 1);
    assert_eq!(cjk_res["items"][0]["key"]["seq"], s1.to_string());

    // Case sensitivity: "cargo.toml" != "Cargo.toml".
    let lower_res = f.ok("SearchHistory", json!({ "needle": "cargo.toml" }));
    assert_eq!(lower_res["items"].as_array().unwrap().len(), 0);
    assert_eq!(lower_res["complete"], true);

    // Archived group message must never be returned.
    let secret_res = f.ok("SearchHistory", json!({ "needle": "Archived secret" }));
    assert_eq!(secret_res["items"].as_array().unwrap().len(), 0);
    assert_eq!(secret_res["complete"], true);

    // stop.sock rejects SearchHistory / LocateHit / ReadHitBlock.
    let stop_err = runtime::call_uds_v2_on_socket(
        &f.data,
        &SECRET,
        true,
        "SearchHistory",
        json!({ "needle": "Cargo.toml" }),
        Some(new_uuid()),
    )
    .unwrap();
    assert_eq!(stop_err["code"], "FORBIDDEN");
}

#[test]
fn slice_boundary_256_and_seq_holes_do_not_falsely_report_complete() {
    let f = Fixture::new();
    let conn = f.db();

    let g_active = new_uuid();
    let g_deleted = new_uuid();
    let t_active = new_uuid();
    let t_deleted = new_uuid();
    seed_group(&conn, &g_active, "Active256", "active");
    seed_group(&conn, &g_deleted, "Deleted256", "deleted");
    seed_turn(&conn, &t_active, &g_active, 1, 1000);
    seed_turn(&conn, &t_deleted, &g_deleted, 2, 2000);

    // Put an old matching hit at seq=2 (leaving seq=1 absent as a hole).
    let hit_seq = seed_msg(
        &conn,
        SeedMsg {
            seq: Some(2),
            msg_id: &new_uuid(),
            group_id: &g_active,
            turn_id: &t_active,
            sender_name: "OldBot",
            content_md: "Deep historical NeedleAtBottom",
            run_id: None,
            created_at_ms: 1000,
        },
    );

    // Put 256 newer rows above seq=2 with seq holes (e.g., seq 10, 12, 14, ...),
    // mixing non-matching active rows and deleted-group rows that even contain the needle.
    for i in 0..256i64 {
        let seq = 10 + i * 2;
        if i % 3 == 0 {
            seed_msg(
                &conn,
                SeedMsg {
                    seq: Some(seq),
                    msg_id: &new_uuid(),
                    group_id: &g_deleted,
                    turn_id: &t_deleted,
                    sender_name: "Ghost",
                    content_md: "NeedleAtBottom inside deleted group",
                    run_id: None,
                    created_at_ms: 2000 + i,
                },
            );
        } else {
            seed_msg(
                &conn,
                SeedMsg {
                    seq: Some(seq),
                    msg_id: &new_uuid(),
                    group_id: &g_active,
                    turn_id: &t_active,
                    sender_name: "Chatter",
                    content_md: &format!("filler message {i}"),
                    run_id: None,
                    created_at_ms: 2000 + i,
                },
            );
        }
    }
    drop(conn);

    // Slice 1: scans exactly 256 rows (seq 520 down to 10). None visible match.
    // Must return complete=false and a valid next cursor!
    let page1 = f.ok("SearchHistory", json!({ "needle": "NeedleAtBottom" }));
    assert_eq!(page1["items"], json!([]));
    assert_eq!(page1["complete"], false, "256-row slice must not falsely report complete=true: {page1}");
    let cursor1 = page1["next"]
        .as_str()
        .expect("cursor must be present on 256-row slice boundary")
        .to_owned();

    // Slice 2: scans remaining row seq=2 (< 256 rows), finds the active hit, and reaches natural EOF.
    let page2 = f.ok(
        "SearchHistory",
        json!({ "needle": "NeedleAtBottom", "cursor": cursor1 }),
    );
    assert_eq!(page2["complete"], true);
    assert_eq!(page2["next"], Value::Null);
    let items = page2["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["key"]["seq"], hit_seq.to_string());

    // Exact 256 rows total with lowest seq > 1 (seq=10..=520, no seq=2):
    // Create a fresh fixture for exact 256-row EOF check.
    let f2 = Fixture::new();
    let c2 = f2.db();
    let g2 = new_uuid();
    let t2 = new_uuid();
    seed_group(&c2, &g2, "Exact256", "active");
    seed_turn(&c2, &t2, &g2, 1, 1000);
    for i in 0..256i64 {
        seed_msg(
            &c2,
            SeedMsg {
                seq: Some(5 + i),
                msg_id: &new_uuid(),
                group_id: &g2,
                turn_id: &t2,
                sender_name: "Bot",
                content_md: &format!("row {i}"),
                run_id: None,
                created_at_ms: 1000 + i,
            },
        );
    }
    drop(c2);

    let p1 = f2.ok("SearchHistory", json!({ "needle": "nonexistent" }));
    assert_eq!(p1["complete"], false);
    let c = p1["next"].as_str().unwrap().to_owned();
    let p2 = f2.ok(
        "SearchHistory",
        json!({ "needle": "nonexistent", "cursor": c }),
    );
    assert_eq!(p2["items"], json!([]));
    assert_eq!(p2["complete"], true);
    assert_eq!(p2["next"], Value::Null);

    // Switching needle cancels old cursor (STALE).
    let f3 = Fixture::new();
    let c3 = f3.db();
    let g3 = new_uuid();
    let t3 = new_uuid();
    seed_group(&c3, &g3, "CursorTest", "active");
    seed_turn(&c3, &t3, &g3, 1, 1000);
    seed_msg(
        &c3,
        SeedMsg {
            seq: Some(10),
            msg_id: &new_uuid(),
            group_id: &g3,
            turn_id: &t3,
            sender_name: "B",
            content_md: "alpha beta 1",
            run_id: None,
            created_at_ms: 1000,
        },
    );
    seed_msg(
        &c3,
        SeedMsg {
            seq: Some(20),
            msg_id: &new_uuid(),
            group_id: &g3,
            turn_id: &t3,
            sender_name: "B",
            content_md: "alpha beta 2",
            run_id: None,
            created_at_ms: 1001,
        },
    );
    drop(c3);

    let a1 = f3.ok("SearchHistory", json!({ "needle": "alpha", "limit": 1 }));
    assert_eq!(a1["complete"], false);
    let cur_alpha = a1["next"].as_str().unwrap().to_owned();

    // Passing alpha's cursor with needle="beta" must fail STALE.
    f3.code(
        "SearchHistory",
        json!({ "needle": "beta", "cursor": cur_alpha, "limit": 1 }),
        "STALE",
    );
    // Starting a new search for "beta" destroys/cancels the old "alpha" cursor.
    let b1 = f3.ok("SearchHistory", json!({ "needle": "beta", "limit": 1 }));
    assert_eq!(b1["items"].as_array().unwrap().len(), 1);
    f3.code(
        "SearchHistory",
        json!({ "needle": "alpha", "cursor": cur_alpha, "limit": 1 }),
        "STALE",
    );
}

#[test]
fn locate_hit_context_read_hit_block_utf8_and_hit_gone() {
    let f = Fixture::new();
    f.ok("InstallOfflineTeam", json!({}));
    let g1 = new_uuid();
    let created = f.ok(
        "ManageGroup",
        json!({"action":"create","createId":g1,"form":{"name":"Locate Group","coordinatorBotId":"lead","memberBotIds":["notes"],"workspaceDir":null}}),
    );
    let rev = created["group"]["configRevision"]
        .as_str()
        .unwrap()
        .to_owned();

    let conn = f.db();
    let t_old = new_uuid();
    let t_new = new_uuid();
    seed_turn(&conn, &t_old, &g1, 1, 1000);
    seed_turn(&conn, &t_new, &g1, 16, 2000);

    // 14 before messages, 1 target long UTF-8 message (>70 KiB), 14 after messages.
    for i in 1..=14 {
        seed_msg(
            &conn,
            SeedMsg {
                seq: None,
                msg_id: &new_uuid(),
                group_id: &g1,
                turn_id: &t_old,
                sender_name: "User",
                content_md: &format!("before-{i:02}"),
                run_id: None,
                created_at_ms: 1000 + i,
            },
        );
    }

    // Long message with multi-byte CJK chars spanning across 32 KiB and 64 KiB boundaries.
    let prefix = "前".repeat(12_000); // 36,000 bytes (> 32 KiB)
    let needle = "精确命中Token_v1";
    let suffix = "后".repeat(13_000); // 39,000 bytes -> total > 75 KiB
    let long_body = format!("{prefix}{needle}{suffix}");
    let target_msg_id = new_uuid();
    let target_seq = seed_msg(
        &conn,
        SeedMsg {
            seq: None,
            msg_id: &target_msg_id,
            group_id: &g1,
            turn_id: &t_old,
            sender_name: "notes",
            content_md: &long_body,
            run_id: Some("run-target"),
            created_at_ms: 1500,
        },
    );

    for i in 1..=14 {
        seed_msg(
            &conn,
            SeedMsg {
                seq: None,
                msg_id: &new_uuid(),
                group_id: &g1,
                turn_id: &t_new,
                sender_name: "lead",
                content_md: &format!("after-{i:02}"),
                run_id: None,
                created_at_ms: 2000 + i,
            },
        );
    }

    // Also test long needle (> 96 scalars) snippet capping vs untruncated hitRange.
    let long_needle = "长".repeat(110);
    let long_needle_body = format!("{} {} {}", "左".repeat(60), long_needle, "右".repeat(60));
    let long_needle_seq = seed_msg(
        &conn,
        SeedMsg {
            seq: None,
            msg_id: &new_uuid(),
            group_id: &g1,
            turn_id: &t_new,
            sender_name: "notes",
            content_md: &long_needle_body,
            run_id: None,
            created_at_ms: 2500,
        },
    );
    drop(conn);

    // Search for long_needle and verify snippet scalar limits and exact untruncated hitRange.
    let ln_res = f.ok("SearchHistory", json!({ "needle": long_needle }));
    let ln_hit = &ln_res["items"][0];
    assert_eq!(ln_hit["key"]["seq"], long_needle_seq.to_string());
    let sn_chars = ln_hit["snippet"].as_str().unwrap().chars().count();
    assert!(
        sn_chars <= 48 + 96 + 48,
        "snippet exceeds scalar budget: {sn_chars}"
    );
    let r_start = ln_hit["hitRange"][0].as_u64().unwrap() as usize;
    let r_end = ln_hit["hitRange"][1].as_u64().unwrap() as usize;
    assert_eq!(&long_needle_body[r_start..r_end], long_needle);

    // Search for `needle` in the >75 KiB message.
    let search_res = f.ok("SearchHistory", json!({ "needle": needle }));
    let hit = &search_res["items"][0];
    assert_eq!(hit["key"]["seq"], target_seq.to_string());
    let hit_sha = hit["bodySha"].as_str().unwrap().to_owned();
    assert_eq!(hit_sha, sha256_hex(long_body.as_bytes()));

    // LocateHit returns group, selectedTurn (t_old, NOT t_new), anchor, <=12 before/after context, hitBlock.
    let located = f.ok(
        "LocateHit",
        json!({
            "key": hit["key"],
            "needle": needle,
            "bodySha": hit_sha,
            "hitRange": hit["hitRange"],
        }),
    );
    assert_eq!(located["group"]["id"], g1);
    assert_eq!(located["selectedTurn"]["turn"]["id"], t_old);
    assert_eq!(located["anchor"]["seq"], target_seq.to_string());

    let before = located["beforeContext"].as_array().unwrap();
    let after = located["afterContext"].as_array().unwrap();
    assert_eq!(before.len(), 12);
    assert_eq!(after.len(), 12);
    assert_eq!(before[0]["contentMd"], "before-03");
    assert_eq!(before[11]["contentMd"], "before-14");
    assert_eq!(after[0]["contentMd"], "after-01");
    assert_eq!(after[11]["contentMd"], "after-12");

    // hitBlock contains the match even though it's > 32 KiB into the message.
    assert!(
        located["hitBlock"]["text"]
            .as_str()
            .unwrap()
            .contains(needle),
        "hitBlock should contain the match"
    );

    // ReadHitBlock reconstructs the entire >75 KiB UTF-8 body cleanly across char boundaries.
    let mut reconstructed = String::new();
    let mut offset: usize = 0;
    loop {
        let block = f.ok(
            "ReadHitBlock",
            json!({
                "key": hit["key"],
                "bodySha": hit_sha,
                "offset": offset,
            }),
        );
        reconstructed.push_str(block["text"].as_str().unwrap());
        match block["next"].as_u64() {
            Some(next) => offset = next as usize,
            None => break,
        }
    }
    assert_eq!(reconstructed, long_body);
    assert_eq!(sha256_hex(reconstructed.as_bytes()), hit_sha);

    // Non-char-boundary offset must be rejected with INVALID_RANGE (offset=1 is inside 3-byte '前').
    f.code(
        "ReadHitBlock",
        json!({
            "key": hit["key"],
            "bodySha": hit_sha,
            "offset": 1,
        }),
        "INVALID_RANGE",
    );

    // Mismatched hitRange or bodySha triggers HIT_GONE.
    f.code(
        "LocateHit",
        json!({
            "key": hit["key"],
            "needle": needle,
            "bodySha": hit_sha,
            "hitRange": [0, 3],
        }),
        "HIT_GONE",
    );
    f.code(
        "LocateHit",
        json!({
            "key": hit["key"],
            "needle": needle,
            "bodySha": "0".repeat(64),
            "hitRange": hit["hitRange"],
        }),
        "HIT_GONE",
    );
    f.code(
        "ReadHitBlock",
        json!({
            "key": hit["key"],
            "bodySha": "0".repeat(64),
            "offset": 0,
        }),
        "HIT_GONE",
    );

    // Mutating content_md in DB causes HIT_GONE on LocateHit & ReadHitBlock (even if needle exists elsewhere).
    {
        let conn = f.db();
        conn.execute(
            "UPDATE swarm_group_messages SET content_md='modified' WHERE seq=?1",
            params![target_seq],
        )
        .unwrap();
    }
    f.code(
        "LocateHit",
        json!({
            "key": hit["key"],
            "needle": needle,
            "bodySha": hit_sha,
            "hitRange": hit["hitRange"],
        }),
        "HIT_GONE",
    );
    f.code(
        "ReadHitBlock",
        json!({
            "key": hit["key"],
            "bodySha": hit_sha,
            "offset": 0,
        }),
        "HIT_GONE",
    );

    // Archiving group causes HIT_GONE on remaining hits (long_needle_seq).
    f.ok(
        "ManageGroup",
        json!({"action":"archive","groupId":g1,"expectedConfigRevision":rev}),
    );
    f.code(
        "LocateHit",
        json!({
            "key": ln_hit["key"],
            "needle": long_needle,
            "bodySha": ln_hit["bodySha"],
            "hitRange": ln_hit["hitRange"],
        }),
        "HIT_GONE",
    );
    f.code(
        "ReadHitBlock",
        json!({
            "key": ln_hit["key"],
            "bodySha": ln_hit["bodySha"],
            "offset": 0,
        }),
        "HIT_GONE",
    );
}

#[test]
fn workbench_archived_group_session_excluded_until_restored() {
    let f = Fixture::new();
    f.ok(
        "WorkbenchCreateBot",
        json!({
            "bot": {
                "id": "wb-bot",
                "name": "WbBot",
                "agent": "pi",
                "enabled": true,
                "routingPrompt": "help",
                "permissionMode": "chat"
            }
        }),
    );
    let g_arch = f.ok(
        "WorkbenchCreateGroup",
        json!({ "group": { "name": "ArchGroup", "ownerId": "wb-bot", "memberIds": [] } }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let g_live = f.ok(
        "WorkbenchCreateGroup",
        json!({ "group": { "name": "LiveGroup", "ownerId": "wb-bot", "memberIds": [] } }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let s_arch = f.ok(
        "WorkbenchCreateSession",
        json!({ "kind": "group", "targetId": g_arch }),
    )["createdId"]
        .as_str()
        .unwrap()
        .to_owned();
    let _s_live = f.ok(
        "WorkbenchCreateSession",
        json!({ "kind": "group", "targetId": g_live }),
    );

    let conn = f.db();
    let t_arch = new_uuid();
    let t_live = new_uuid();
    seed_turn(&conn, &t_arch, &g_arch, 1, 1000);
    seed_turn(&conn, &t_live, &g_live, 2, 1001);
    seed_msg(
        &conn,
        SeedMsg {
            seq: None,
            msg_id: &new_uuid(),
            group_id: &g_arch,
            turn_id: &t_arch,
            sender_name: "User",
            content_md: "shared token WB_ARCH_CHECK_2026 in arch group",
            run_id: None,
            created_at_ms: 1000,
        },
    );
    seed_msg(
        &conn,
        SeedMsg {
            seq: None,
            msg_id: &new_uuid(),
            group_id: &g_live,
            turn_id: &t_live,
            sender_name: "User",
            content_md: "shared token WB_ARCH_CHECK_2026 in live group",
            run_id: None,
            created_at_ms: 1001,
        },
    );
    drop(conn);

    let before = f.ok("SearchHistory", json!({ "needle": "WB_ARCH_CHECK_2026" }));
    let before_items = before["items"].as_array().unwrap();
    assert_eq!(before_items.len(), 2);
    let arch_hit = before_items
        .iter()
        .find(|h| h["key"]["groupId"] == g_arch)
        .unwrap()
        .clone();

    // Archiving the workbench session excludes its group from SearchHistory, LocateHit, and ReadHitBlock.
    f.ok(
        "WorkbenchUpdateSessions",
        json!({ "ids": [s_arch], "action": "archive" }),
    );
    let after_arch = f.ok("SearchHistory", json!({ "needle": "WB_ARCH_CHECK_2026" }));
    let after_items = after_arch["items"].as_array().unwrap();
    assert_eq!(after_items.len(), 1);
    assert_eq!(after_items[0]["key"]["groupId"], g_live);

    f.code(
        "LocateHit",
        json!({
            "key": arch_hit["key"],
            "needle": "WB_ARCH_CHECK_2026",
            "bodySha": arch_hit["bodySha"],
            "hitRange": arch_hit["hitRange"],
        }),
        "HIT_GONE",
    );
    f.code(
        "ReadHitBlock",
        json!({
            "key": arch_hit["key"],
            "bodySha": arch_hit["bodySha"],
            "offset": 0,
        }),
        "HIT_GONE",
    );

    // Restoring the workbench session immediately restores cross-group visibility.
    f.ok(
        "WorkbenchUpdateSessions",
        json!({ "ids": [s_arch], "action": "restore" }),
    );
    let after_restore = f.ok("SearchHistory", json!({ "needle": "WB_ARCH_CHECK_2026" }));
    assert_eq!(after_restore["items"].as_array().unwrap().len(), 2);
    let located = f.ok(
        "LocateHit",
        json!({
            "key": arch_hit["key"],
            "needle": "WB_ARCH_CHECK_2026",
            "bodySha": arch_hit["bodySha"],
            "hitRange": arch_hit["hitRange"],
        }),
    );
    assert_eq!(located["group"]["id"], g_arch);
}
