use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use swarmbot::admin::handle;
use swarmbot::desktop::{DesktopClient, DesktopClientConfig};
use swarmbot::protocol::{BotEntry, BotStoreFile};
use swarmbot::{new_uuid, runtime, storage, OFFLINE_STUB_AGENT};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("a{}", &new_uuid()[..8]));
        fs::create_dir_all(root.join("data")).unwrap();
        Self(root)
    }

    fn data(&self) -> PathBuf {
        self.0.join("data")
    }

    fn call(&self, body: Value) -> Value {
        let response = handle(&self.data(), body).unwrap();
        assert_eq!(response["ok"], true);
        response
    }

    fn export(&self, value: Value) -> PathBuf {
        let path = self.0.join("export.json");
        fs::write(&path, value.to_string()).unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("clean isolated test directory");
    }
}

// Same existing offline bot fixture as tests/ui_contracts.rs (lead / member-1 / member-2).
fn stub(id: &str, name: &str) -> Value {
    json!({"id":id,"name":name,"agent":OFFLINE_STUB_AGENT,"enabled":true})
}

#[test]
fn create_edit_disable_and_metadata_are_compatible() {
    let f = Fixture::new();
    let file = f.data().join("bots.json");
    let sidecar = f.data().join("bot-details.json");
    assert!(f.call(json!({"action":"list"}))["items"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(!file.exists());
    let mut bot = stub("lead", "  群主  ");
    let create = json!({"action":"save_bot","create":true,"bot":bot});
    assert_eq!(f.call(create.clone())["item"]["basics"]["name"], "群主");
    assert!(handle(&f.data(), create).is_err());
    assert!(!sidecar.exists());
    let before = fs::read(&file).unwrap();
    let details = json!({
        "permissionMode":"plan","routingPrompt":"决定任务\n复核结果",
        "model":"gpt-example","extraModels":[{"agent":"claude","model":"sonnet"}],
        "fallbackBotIds":["member-1"],"allowedPeerIds":["member-2"],"maxTotalTokens":128,
        "seatbeltProfile":"read_only"
    });
    f.call(json!({"action":"save_details","id":"lead","details":details}));
    assert_eq!(before, fs::read(&file).unwrap());
    bot["enabled"] = json!(false);
    bot["name"] = json!("群主（停用）");
    f.call(json!({"action":"save_bot","create":false,"bot":bot}));
    let stored = f.call(json!({"action":"details","id":"lead"}));
    for (key, expected) in details.as_object().unwrap() {
        if key != "extraModels" {
            assert_eq!(stored["details"][key], *expected);
        }
    }
    assert_eq!(stored["details"]["extraModels"][0]["model"], "sonnet");
    let bots = storage::load_bots(&f.data()).unwrap();
    assert_eq!(bots["lead"].name, "群主（停用）");
    assert_eq!(
        storage::check_live_bot_execution_policy(&bots, "lead", true)
            .unwrap_err()
            .0,
        "POLICY_REVOKED"
    );
    assert!(serde_json::from_slice::<BotStoreFile>(&fs::read(&file).unwrap()).is_ok());
    assert!(fs::metadata(&file).unwrap().permissions().mode() & 0o777 == 0o600);
    assert!(fs::metadata(&sidecar).unwrap().permissions().mode() & 0o777 == 0o600);
    assert_eq!(fs::read_dir(f.data()).unwrap().count(), 3);
    let compare = fs::read(&sidecar).unwrap();
    for invalid in [
        json!({"permissionMode":"bogus"}),
        json!({"fallbackBotIds":["lead"]}),
        json!({"allowedPeerIds":["member-1","member-1"]}),
        json!({"maxTotalTokens":0}),
        json!({"cliCommand":"not-allowed"}),
        json!({"extraModels":[{"agent":"pi","model":"x"},{"agent":"pi","model":"x"}]}),
    ] {
        assert!(handle(
            &f.data(),
            json!({"action":"save_details","id":"lead","details":invalid})
        )
        .is_err());
        assert_eq!(fs::read(&sidecar).unwrap(), compare);
    }
    for id in ["", "lead-", "A", "a--a", "a/b"] {
        assert!(handle(
            &f.data(),
            json!({"action":"save_bot","create":true,"bot":stub(id, "名称")})
        )
        .is_err());
    }
}

#[test]
fn write_revocation_epochs_survive_restores_without_affecting_other_bots() {
    let f = Fixture::new();
    let mut bot = stub("lead", "群主");
    f.call(json!({"action":"save_bot","create":true,"bot":bot}));
    f.call(json!({"action":"save_bot","create":true,"bot":stub("member-1","成员一")}));
    let path = f.data().join("bot-write-epochs.json");
    let epochs = || serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap();
    let save_details =
        |details: &Value| f.call(json!({"action":"save_details","id":"lead","details":details}));
    let save_bot = |bot: &Value| f.call(json!({"action":"save_bot","create":false,"bot":bot}));
    let mut details = json!({"permissionMode":"full","seatbeltProfile":"workspace_write"});
    save_details(&details);
    details["routingPrompt"] = json!("复核");
    save_details(&details);
    bot["name"] = json!("新名称");
    save_bot(&bot);
    assert!(!path.exists());

    details["permissionMode"] = json!("agent");
    save_details(&details);
    assert_eq!(epochs(), json!({"lead":1}));
    details["permissionMode"] = json!("full");
    save_details(&details);
    assert_eq!(epochs(), json!({"lead":1}));
    details["seatbeltProfile"] = json!("read_only");
    save_details(&details);
    assert_eq!(epochs(), json!({"lead":2}));
    details["seatbeltProfile"] = json!("workspace_write");
    save_details(&details);
    assert_eq!(epochs(), json!({"lead":2}));
    details["maxTotalTokens"] = json!(128);
    save_details(&details);
    assert_eq!(epochs(), json!({"lead":3}));
    details["maxTotalTokens"] = json!(64);
    save_details(&details);
    assert_eq!(epochs(), json!({"lead":4}));
    details["maxTotalTokens"] = Value::Null;
    save_details(&details);
    assert_eq!(epochs(), json!({"lead":4}));

    bot["enabled"] = json!(false);
    save_bot(&bot);
    assert_eq!(epochs(), json!({"lead":5}));
    save_bot(&bot);
    bot["enabled"] = json!(true);
    save_bot(&bot);
    assert_eq!(epochs(), json!({"lead":5}));
    bot["agent"] = json!("pi");
    save_bot(&bot);
    assert_eq!(epochs(), json!({"lead":6}));
    bot["agent"] = json!(OFFLINE_STUB_AGENT);
    save_bot(&bot);
    assert_eq!(epochs(), json!({"lead":6}));

    for body in [
        json!({"action":"save_details","id":"lead","details":{"writeEpoch":0}}),
        json!({"action":"save_bot","create":false,"bot":{"id":"lead","name":"群主","agent":OFFLINE_STUB_AGENT,"enabled":true,"writeEpoch":0}}),
    ] {
        assert_eq!(handle(&f.data(), body).unwrap_err().code, "INVALID_REQUEST");
    }
    assert_eq!(epochs(), json!({"lead":6}));
    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn a_failed_epoch_update_does_not_change_either_policy_file() {
    let f = Fixture::new();
    let mut bot = stub("lead", "群主");
    f.call(json!({"action":"save_bot","create":true,"bot":bot}));
    f.call(json!({"action":"save_details","id":"lead","details":{"permissionMode":"agent","seatbeltProfile":"workspace_write"}}));
    let roster = f.data().join("bots.json");
    let details = f.data().join("bot-details.json");
    let before = [fs::read(&roster).unwrap(), fs::read(&details).unwrap()];
    let path = f.data().join("bot-write-epochs.json");
    for broken in ["{", r#"{"lead":18446744073709551615}"#] {
        fs::write(&path, broken).unwrap();
        bot["enabled"] = json!(false);
        for body in [
            json!({"action":"save_bot","create":false,"bot":bot}),
            json!({"action":"save_details","id":"lead","details":{"permissionMode":"agent","seatbeltProfile":"read_only"}}),
        ] {
            assert!(handle(&f.data(), body).is_err());
            assert_eq!(
                [fs::read(&roster).unwrap(), fs::read(&details).unwrap()],
                before
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), broken);
        }
    }
}

#[test]
fn a_failed_policy_write_still_invalidates_the_old_epoch() {
    let f = Fixture::new();
    f.call(json!({"action":"save_bot","create":true,"bot":stub("lead","群主")}));
    let mut old = json!({
        "lead":{"permissionMode":"agent","seatbeltProfile":"workspace_write"},
        "member-1":{"routingPrompt":""}
    });
    // A legacy sidecar exactly at the size limit cannot fit the normalized replacement details.
    old["member-1"]["routingPrompt"] = json!("x".repeat(2 * 1024 * 1024 - old.to_string().len()));
    let path = f.data().join("bot-details.json");
    let previous = old.to_string();
    fs::write(&path, &previous).unwrap();
    let error = handle(&f.data(), json!({"action":"save_details","id":"lead","details":{"permissionMode":"agent","seatbeltProfile":"read_only"}})).unwrap_err();
    assert_eq!(error.code, "BOT_LIMIT");
    assert_eq!(fs::read_to_string(path).unwrap(), previous);
    assert_eq!(
        fs::read_to_string(f.data().join("bot-write-epochs.json")).unwrap(),
        "{\"lead\":1}\n"
    );
}

#[test]
fn import_previews_conflicts_and_invalid_rows_and_only_copies_whitelisted_fields() {
    let f = Fixture::new();
    f.call(json!({"action":"save_bot","create":true,"bot":stub("lead","群主（本地名称）")}));
    let file = f.data().join("bots.json");
    let source = f.export(json!({"version":1,"bots":[
        stub("lead","群主"),
        {"id":"member-1","name":"成员一","agent":"codex","enabled":true,
         "permissionMode":"plan","routingPrompt":"审查","model":"gpt-example","cliCommand":"drop-command","extraArgs":["drop-args"],
         "apiKey":"drop-key","env":{"TOKEN":"drop-token"},"extraModels":[{"agent":"pi","model":"gpt-example","secret":"drop-secret"}]},
        stub("member-1","成员一重复"),
        stub("bad/id","非法 ID"),
        {"id":"member-2","name":"成员二","agent":"pi","enabled":true,"permissionMode":"write"},
        stub("member-2","成员二"),
    ],"pluginEnabled":false}));
    let bytes = fs::read(&source).unwrap();
    let original = fs::read(&file).unwrap();
    let preview = f.call(json!({"action":"preview_import","source":source}));
    assert_eq!(fs::read(&file).unwrap(), original);
    assert!(!f.data().join("bot-details.json").exists());
    let rows = preview["report"]["rows"].as_array().unwrap();
    let statuses: Vec<_> = rows
        .iter()
        .map(|item| item["status"].as_str().unwrap())
        .collect();
    assert_eq!(
        statuses,
        [
            "skipped_existing",
            "ready",
            "skipped_duplicate",
            "invalid",
            "invalid",
            "ready"
        ]
    );
    assert!(rows[3]["reason"].as_str().unwrap().contains("id"));
    assert!(rows[4]["reason"]
        .as_str()
        .unwrap()
        .contains("permissionMode"));
    let token = &preview["report"]["previewId"];
    let applied = f.call(json!({"action":"apply_import","previewId":token}));
    assert_eq!(applied["report"]["rows"][1]["status"], "imported");
    let bots = storage::load_bots(&f.data()).unwrap();
    assert_eq!(bots.len(), 3);
    assert_eq!(bots["lead"].name, "群主（本地名称）");
    assert_eq!(bots["member-1"].custom_command, None);
    assert!(storage::check_live_bot_execution_policy(&bots, "member-1", true).is_err());
    assert!(storage::check_live_bot_execution_policy(&bots, "member-2", true).is_ok());
    assert_eq!(
        f.call(json!({"action":"details","id":"member-1"}))["details"]["routingPrompt"],
        "审查"
    );
    assert_eq!(fs::read(&source).unwrap(), bytes);
    assert_eq!(fs::read_dir(&f.0).unwrap().count(), 2);
    for contents in [
        preview.to_string(),
        applied.to_string(),
        fs::read_to_string(&file).unwrap(),
        fs::read_to_string(f.data().join("bot-details.json")).unwrap(),
    ] {
        assert!(!contents.contains("drop-"));
    }
    assert!(handle(
        &f.data(),
        json!({"action":"apply_import","previewId":token})
    )
    .is_err());
    let repeat = f.call(json!({"action":"preview_import","source":source}));
    assert!(repeat["report"]["previewId"].is_null());
}

#[test]
fn import_rechecks_source_and_target_at_confirmation() {
    let f = Fixture::new();
    let other = Fixture::new();
    let source = f.export(json!({"bots":[stub("lead","群主")]}));
    let preview = f.call(json!({"action":"preview_import","source":source}));
    let token = &preview["report"]["previewId"];
    assert!(handle(
        &other.data(),
        json!({"action":"apply_import","previewId":token})
    )
    .is_err());
    f.export(json!({"bots":[stub("lead","改动后")]}));
    assert_eq!(
        handle(
            &f.data(),
            json!({"action":"apply_import","previewId":token})
        )
        .unwrap_err()
        .code,
        "IMPORT_SOURCE_CHANGED"
    );
    assert!(!f.data().join("bots.json").exists());
    let preview = f.call(json!({"action":"preview_import","source":source}));
    f.call(json!({"action":"save_bot","create":true,"bot":stub("lead","刚存在的群主")}));
    let result =
        f.call(json!({"action":"apply_import","previewId":preview["report"]["previewId"]}));
    assert_eq!(result["report"]["rows"][0]["status"], "skipped_existing");
    assert_eq!(
        storage::load_bots(&f.data()).unwrap()["lead"].name,
        "刚存在的群主"
    );
    // An item that was shown as skipped cannot become a confirmed candidate.
    f.export(json!({"bots":[stub("lead","群主"),stub("member-1","成员一")]}));
    let preview = f.call(json!({"action":"preview_import","source":source}));
    let roster = f.data().join("bots.json");
    fs::remove_file(&roster).unwrap();
    let error = handle(
        &f.data(),
        json!({"action":"apply_import","previewId":preview["report"]["previewId"]}),
    )
    .unwrap_err();
    assert_eq!(error.code, "IMPORT_TARGET_CHANGED");
    assert!(!roster.exists());
    assert_eq!(
        f.call(json!({"action":"preview_import","source":f.0.join("missing.json")}))["report"]
            ["found"],
        false
    );
    fs::write(&source, "{").unwrap();
    assert_eq!(
        handle(
            &f.data(),
            json!({"action":"preview_import","source":source})
        )
        .unwrap_err()
        .code,
        "IMPORT_SOURCE_INVALID"
    );
}

#[test]
fn source_and_target_symlinks_are_refused_and_cannot_modify_original_bytes() {
    let f = Fixture::new();
    let source = f.export(json!({"bots":[stub("lead","群主")]}));
    let original = fs::read(&source).unwrap();
    let link = f.0.join("linked.json");
    symlink(&source, &link).unwrap();
    assert!(handle(&f.data(), json!({"action":"preview_import","source":link})).is_err());
    fs::remove_file(&link).unwrap();
    symlink(f.0.join("absent.json"), &link).unwrap();
    assert!(handle(&f.data(), json!({"action":"preview_import","source":link})).is_err());
    let parent_link = f.0.join("parent-link");
    symlink(&f.0, &parent_link).unwrap();
    assert!(handle(
        &f.data(),
        json!({"action":"preview_import","source":parent_link.join("export.json")})
    )
    .is_err());
    assert!(handle(
        &f.data(),
        json!({"action":"preview_import","source":f.0.join("Settings.JSON")})
    )
    .is_err());
    let local = f.data().join("bots.json");
    symlink(&source, &local).unwrap();
    let create = json!({"action":"save_bot","create":true,"bot":stub("lead","群主")});
    assert!(handle(&f.data(), create.clone()).is_err());
    fs::remove_file(local).unwrap();
    symlink(&source, f.data().join("bot-details.json")).unwrap();
    assert!(handle(&f.data(), create).is_err());
    assert_eq!(original, fs::read(&source).unwrap());
}

#[test]
fn health_reports_path_without_launch_and_reports_unknown_login() {
    let f = Fixture::new();
    // Check the already-built local binary through a fixture name; only its metadata may be used.
    symlink(env!("CARGO_BIN_EXE_swarmbot"), f.0.join("cursor-agent")).unwrap();
    let bots = BotStoreFile {
        bots: vec![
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
                agent: "cursor".into(),
                enabled: true,
                custom_command: None,
            },
            BotEntry {
                id: "member-2".into(),
                name: "成员二".into(),
                agent: OFFLINE_STUB_AGENT.into(),
                enabled: true,
                custom_command: Some("legacy-blocked-command".into()),
            },
        ],
    };
    fs::write(
        f.data().join("bots.json"),
        serde_json::to_vec(&bots).unwrap(),
    )
    .unwrap();
    let response =
        f.call(json!({"action":"health","ids":["lead","member-1","member-2"],"searchDirs":[f.0]}));
    let items = response["health"].as_array().unwrap();
    assert!(items[0]["path"].is_null());
    assert_eq!(items[0]["loginStatus"], "不适用");
    assert_eq!(
        items[1]["path"],
        json!(fs::canonicalize(env!("CARGO_BIN_EXE_swarmbot")).unwrap())
    );
    assert_eq!(items[1]["loginStatus"], "未知（未查）");
    assert!(items[1]["capability"]
        .as_str()
        .unwrap()
        .contains("不可运行"));
    assert!(items[2]["path"].is_null());
    assert!(items[2]["pathStatus"].as_str().unwrap().contains("已阻止"));
    assert!(!response.to_string().contains("legacy-blocked-command"));
    f.call(json!({"action":"save_bot","create":false,"bot":stub("member-2","仍阻止旧命令")}));
    let saved = storage::load_bots(&f.data()).unwrap();
    assert!(storage::check_live_bot_execution_policy(&saved, "member-2", true).is_err());
    assert!(storage::check_live_bot_execution_policy(&saved, "member-1", true).is_err());
}

#[test]
fn private_uds_writes_and_public_list_reads_compatible_bot_summary() {
    let f = Fixture::new();
    let client = DesktopClient::new(DesktopClientConfig {
        data_dir: f.data(),
        daemon_bin: Some(PathBuf::from(env!("CARGO_BIN_EXE_swarmbot"))),
        ..DesktopClientConfig::default()
    })
    .unwrap();
    client.ensure_daemon_running().unwrap();
    struct Shutdown<'a>(&'a DesktopClient);
    impl Drop for Shutdown<'_> {
        fn drop(&mut self) {
            self.0.shutdown_daemon().expect("stop isolated daemon");
        }
    }
    let _shutdown = Shutdown(&client);
    let body = json!({"action":"save_bot","create":true,"bot":stub("lead","群主")});
    let response = runtime::call_uds(client.data_dir(), "Admin", body).unwrap();
    assert_eq!(response["ok"], true, "{response}");
    let (list, _) = client.list_groups().unwrap();
    assert_eq!(list.bots[0].id, "lead");
    let rejected = runtime::call_uds(
        client.data_dir(),
        "Admin",
        json!({"action":"run","command":"not-allowed"}),
    )
    .unwrap();
    assert_eq!(rejected["ok"], false);
    assert_eq!(rejected["code"], "INVALID_REQUEST");
}
