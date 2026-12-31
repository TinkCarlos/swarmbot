//! Workbench v5 management, settings, onboarding, diagnostics/GC, import, access, delivery, and update/reload (API-15, 28, 30, 31).
use super::*;
use crate::admin::cli_path;
use crate::storage::{ApiError, ApiResult, Storage};
use crate::{new_uuid, now_ms, os_proc, sha256_hex};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

const MAX_IMPORT_BYTES: u64 = 2 * 1024 * 1024;
const DEFAULT_ANTIGRAVITY_BOTS: &str = ".gemini/antigravity/plugin_data/zerogrok/bots.json";

pub(crate) fn check_health(conn: &Connection, body: &Value) -> std::result::Result<Value, String> {
    let filter_agent = body.get("agent").and_then(Value::as_str);
    let search_dirs: Vec<PathBuf> = body
        .get("searchDirs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default();
    let mut stmt = conn
        .prepare("WITH attempts AS (
              SELECT r.bot_id, r.created_at_ms, json_extract(r.terminal_receipt_json,'$.status') AS outcome,
                     ROW_NUMBER() OVER (PARTITION BY r.bot_id ORDER BY r.created_at_ms DESC, r.run_id DESC) AS position
              FROM swarm_turn_runs r
              JOIN swarm_turn_dispatches d ON d.id=r.dispatch_id AND d.receipt_id=r.run_id
              JOIN swarm_bots b ON b.id=r.bot_id AND b.retired_ms IS NULL
              JOIN swarm_slots s ON s.current_run_id=r.run_id AND s.id=r.slot_id
              WHERE json_extract(s.policy_json,'$.grantEpoch')=b.grant_epoch
                AND json_extract(s.policy_json,'$.assignment.preset') IS NOT 1
                AND NOT EXISTS(SELECT 1 FROM swarm_group_messages m WHERE m.run_id=r.run_id AND m.msg_kind='progress'
                    AND json_extract(m.telemetry_json,'$.executionStrategy')='preset')
                AND json_extract(s.policy_json,'$.bot.agent')=json_extract(b.config_json,'$.agent')
                AND json_extract(s.policy_json,'$.bot.providerId') IS json_extract(b.config_json,'$.providerId')
                AND json_extract(s.policy_json,'$.bot.model') IS json_extract(b.config_json,'$.model')
                AND json_extract(s.policy_json,'$.bot.reasoningEffort') IS json_extract(b.config_json,'$.reasoningEffort')
                AND json_extract(s.policy_json,'$.bot.contextWindow') IS json_extract(b.config_json,'$.contextWindow')
                AND json_extract(s.policy_json,'$.bot.speedMode') IS json_extract(b.config_json,'$.speedMode')
                AND json_extract(s.policy_json,'$.bot.permissionMode')=json_extract(b.config_json,'$.permissionMode')
                AND r.created_at_ms>=b.changed_ms AND d.model_key IS json_extract(b.config_json,'$.model')
                AND r.terminal_receipt_json IS NOT NULL
            )
            SELECT b.config_json, a.outcome, a.created_at_ms, b.revision, c.digest
            FROM swarm_bots b
            LEFT JOIN attempts a ON a.bot_id=b.id AND a.position=1
            LEFT JOIN swarm_ops c ON c.actor='system' AND c.scope='circuit_breaker' AND c.op='bot'
              AND c.intent=b.id AND json_extract(c.result_json,'$.open')=1
            WHERE b.retired_ms IS NULL ORDER BY b.id")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?,
            r.get::<_, Option<i64>>(2)?, r.get::<_, i64>(3)?, r.get::<_, Option<String>>(4)?)))
        .map_err(|e| e.to_string())?;
    let mut cache: HashMap<String, Option<PathBuf>> = HashMap::new();
    let mut health = Vec::new();
    for row in rows {
        let (raw, last_status, last_run_at, revision, breaker) = row.map_err(|e| e.to_string())?;
        let bot: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        let agent = bot["agent"].as_str().unwrap_or("");
        if let Some(f) = filter_agent {
            if agent != f {
                continue;
            }
        }
        let id = bot["id"].as_str().unwrap_or("").to_owned();
        let name = bot["name"].as_str().unwrap_or("").to_owned();
        let enabled = bot["enabled"] == true;
        let custom_cmd = bot.get("cliCommand").and_then(Value::as_str);
        let binary_name = match agent {
            "pi" => Some("pi"),
            "dsh" => Some("dsh"),
            "codex" => Some("codex"),
            "cursor" => Some("cursor-agent"),
            "opencode" => Some("opencode"),
            "antigravity" | "acp" => Some("agy"),
            "claude" => Some("claude"),
            _ => None,
        };
        let path = if let Some(cmd) = custom_cmd.filter(|s| !s.is_empty()) {
            let p = PathBuf::from(cmd);
            if p.is_absolute() && fs::symlink_metadata(&p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file()) {
                Some(p)
            } else {
                None
            }
        } else if agent == "codex" {
            crate::agent::binary().map(Path::to_path_buf).or_else(|| {
                cache
                    .entry("codex".into())
                    .or_insert_with(|| cli_path("codex", &search_dirs))
                    .clone()
            })
        } else {
            binary_name.and_then(|bin| {
                cache
                    .entry(bin.into())
                    .or_insert_with(|| cli_path(bin, &search_dirs))
                    .clone()
            })
        };
        let login_status = if agent == "codex" && crate::agent::binary().is_some() {
            if crate::agent::login_present() {
                "已配置 ChatGPT 登录线索"
            } else {
                "未检测到可用 ChatGPT 登录"
            }
        } else {
            "未知（未查）"
        };
        health.push(json!({
            "id": id,
            "name": name,
            "agent": agent,
            "enabled": enabled,
            "path": path,
            "pathStatus": if agent == "direct" { "模型供应商 API" } else if path.is_some() { "找到可执行文件" } else { "未找到可执行文件" },
            "updatedAt": bot["updatedAt"],
            "lastStatus": last_status,
            "lastRunAt": last_run_at,
            "circuitOpen": breaker.is_some_and(|digest| digest == sha256_hex(format!("{id}:{revision}").as_bytes())),
            "loginStatus": login_status,
            "permissionMode": bot["permissionMode"],
        }));
    }
    Ok(json!({ "health": health }))
}

pub(crate) fn agent_options(body: &Value) -> Value {
    let filter = body.get("agent").and_then(Value::as_str);
    let all = vec![
        json!({ "agent": "pi", "supportsContextWindow": false, "supportsReasoningEffort": true, "supportsSpeedMode": false, "supportsMcpBridge": true }),
        json!({ "agent": "codex", "supportsContextWindow": true, "supportsReasoningEffort": true, "supportsSpeedMode": true, "supportsMcpBridge": true }),
        json!({ "agent": "cursor", "supportsContextWindow": true, "supportsReasoningEffort": true, "supportsSpeedMode": true, "supportsMcpBridge": true }),
        json!({ "agent": "opencode", "supportsContextWindow": false, "supportsReasoningEffort": true, "supportsSpeedMode": false, "supportsMcpBridge": true }),
        json!({ "agent": "antigravity", "supportsContextWindow": false, "supportsReasoningEffort": true, "supportsSpeedMode": false, "supportsMcpBridge": true }),
        json!({ "agent": "claude", "supportsContextWindow": false, "supportsReasoningEffort": true, "supportsSpeedMode": false, "supportsMcpBridge": true }),
        json!({ "agent": "dsh", "supportsContextWindow": false, "supportsReasoningEffort": false, "supportsSpeedMode": false, "supportsMcpBridge": false }),
        json!({ "agent": "acp", "supportsContextWindow": false, "supportsReasoningEffort": false, "supportsSpeedMode": false, "supportsMcpBridge": true }),
    ];
    let agents: Vec<Value> = if let Some(a) = filter {
        all.into_iter().filter(|x| x["agent"] == a).collect()
    } else {
        all
    };
    json!({
        "agents": agents,
        "permissionModes": ["chat", "plan", "ask", "agent", "full"],
        "seatbeltProfiles": ["off", "read_only", "workspace_write"],
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateSettingsReq {
    #[serde(default)]
    plugin_enabled: Option<bool>,
    #[serde(default)]
    group_engine_v2: Option<bool>,
    #[serde(default)]
    native_session_v4: Option<bool>,
    #[serde(default)]
    context_v4: Option<bool>,
    #[serde(default)]
    dispatch_v4: Option<bool>,
    #[serde(default)]
    execution_v4: Option<bool>,
    #[serde(default)]
    execution_v5: Option<bool>,
    #[serde(default)]
    greeting_strategy: Option<run::Greeting>,
    #[serde(default)]
    max_concurrent_per_account: Option<usize>,
    #[serde(default)]
    max_account_tokens: Option<u64>,
    #[serde(default)]
    all_enabled: Option<bool>,
    #[serde(default)]
    locale: Option<String>,
    #[serde(default)]
    theme: Option<String>,
    #[serde(default)]
    auto_update: Option<bool>,
    #[serde(default)]
    max_concurrent_per_bot: Option<usize>,
    #[serde(default)]
    max_concurrent_global: Option<usize>,
    #[serde(default)]
    max_concurrent_per_engine: Option<usize>,
    #[serde(default)]
    max_runs_retained: Option<usize>,
    #[serde(default)]
    cancel_active_runs: Option<bool>,
}

pub(crate) fn update_settings(
    storage: &Mutex<Storage>,
    cancel_all_fn: impl FnOnce() -> Vec<String>,
    body: Value,
) -> std::result::Result<Value, String> {
    if body.get("executionV5").is_some_and(|v| !v.is_boolean()) {
        return Err("INVALID_SETTINGS: executionV5 必须为布尔值".into());
    }
    let req: UpdateSettingsReq =
        serde_json::from_value(body).map_err(|e| format!("INVALID_REQUEST: 设置参数无效：{e}"))?;
    if req
        .max_concurrent_per_account
        .is_some_and(|n| !(1..=50).contains(&n))
        || req
            .max_account_tokens
            .is_some_and(|n| n > 9_007_199_254_740_991)
    {
        return Err("INVALID_SETTINGS: 账号并发须为 1–50，Token 预算须为非负安全整数".into());
    }
    if let Some(v) = req.max_concurrent_global {
        if !(1..=50).contains(&v) {
            return Err("INVALID_SETTINGS: 全局并发上限须为 1–50".into());
        }
    }
    if let Some(v) = req.max_concurrent_per_engine {
        if !(1..=30).contains(&v) {
            return Err("INVALID_SETTINGS: 每引擎并发上限须为 1–30".into());
        }
    }
    if let Some(v) = req.max_concurrent_per_bot {
        if !(1..=5).contains(&v) {
            return Err("INVALID_SETTINGS: 每 Bot 并发上限须为 1–5".into());
        }
    }
    if let Some(v) = req.max_runs_retained {
        if !(20..=5000).contains(&v) {
            return Err("INVALID_SETTINGS: 历史保留窗口须为 20–5000".into());
        }
    }
    if let Some(loc) = &req.locale {
        if !matches!(loc.as_str(), "zh" | "en") {
            return Err("INVALID_SETTINGS: locale 仅支持 zh 或 en".into());
        }
    }
    if let Some(th) = &req.theme {
        if !matches!(th.as_str(), "system" | "light" | "dark") {
            return Err("INVALID_SETTINGS: theme 仅支持 system、light 或 dark".into());
        }
    }

    let mut st = storage.lock().expect("storage mutex poisoned");
    let tx = st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let (mut prefs, rev): (Value, i64) = tx
        .query_row("SELECT prefs_json, revision FROM swarm_settings WHERE id=1", [], |r| {
            let raw: String = r.get(0)?;
            let rev: i64 = r.get(1)?;
            Ok((serde_json::from_str(&raw).unwrap_or_else(|_| json!({})), rev))
        })
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| (json!({}), 0));
    if !prefs.is_object() {
        prefs = json!({});
    }
    let obj = prefs.as_object_mut().unwrap();
    if let Some(v) = req.plugin_enabled {
        obj.insert("pluginEnabled".into(), json!(v));
    } else {
        obj.entry("pluginEnabled").or_insert(json!(true));
    }
    if let Some(v) = req.group_engine_v2 {
        obj.insert("groupEngineV2".into(), json!(v));
    } else {
        obj.entry("groupEngineV2").or_insert(json!(true));
    }
    if let Some(v) = req.execution_v5 {
        obj.insert("executionV5".into(), json!(v));
    }
    if let Some(v) = req.execution_v4 {
        obj.insert("executionV4".into(), json!(v));
    }
    if let Some(strategy) = req.greeting_strategy {
        obj.insert("greetingStrategy".into(), json!(strategy));
    }
    if let Some(v) = req.dispatch_v4 {
        obj.insert("dispatchV4".into(), json!(v));
    }
    if obj.get("dispatchV4") != Some(&json!(true)) {
        if req.execution_v4 == Some(true) {
            return Err("INVALID_SETTINGS: executionV4 需要同时启用 dispatchV4".into());
        }
        if req.dispatch_v4 == Some(false) {
            obj.insert("executionV4".into(), json!(false));
        }
    }
    if let Some(v) = req.max_account_tokens {
        obj.insert("maxAccountTokens".into(), json!(v));
    }
    if let Some(v) = req.max_concurrent_per_account {
        obj.insert("maxConcurrentPerAccount".into(), json!(v));
    }
    if let Some(enabled) = req.context_v4 {
        if obj.get("contextV4").and_then(Value::as_bool) != Some(enabled) {
            tx.execute("DELETE FROM swarm_host_sessions WHERE owner='native-v4'", [])
                .map_err(|e| e.to_string())?;
            obj.insert("nativeSessionGeneration".into(), json!(new_uuid()));
        }
        obj.insert("contextV4".into(), json!(enabled));
    }
    if let Some(v) = req.native_session_v4 {
        if obj.get("nativeSessionV4").and_then(Value::as_bool) != Some(v) {
            tx.execute("DELETE FROM swarm_host_sessions WHERE owner IN ('native-v4','resume')", [])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM swarm_ops WHERE actor='system' AND scope='resume_watermark'", [])
                .map_err(|e| e.to_string())?;
            obj.insert("nativeSessionGeneration".into(), json!(new_uuid()));
        }
        obj.insert("nativeSessionV4".into(), json!(v));
    }
    if let Some(v) = req.locale {
        obj.insert("locale".into(), json!(v));
    }
    if let Some(v) = req.theme {
        obj.insert("theme".into(), json!(v));
    }
    if let Some(v) = req.auto_update {
        obj.insert("autoUpdate".into(), json!(v));
    }
    if let Some(v) = req.max_concurrent_global {
        obj.insert("maxConcurrentGlobal".into(), json!(v));
    } else {
        obj.entry("maxConcurrentGlobal").or_insert(json!(10));
    }
    if let Some(v) = req.max_concurrent_per_engine {
        obj.insert("maxConcurrentPerEngine".into(), json!(v));
    } else {
        obj.entry("maxConcurrentPerEngine").or_insert(json!(6));
    }
    if let Some(v) = req.max_concurrent_per_bot {
        obj.insert("maxConcurrentPerBot".into(), json!(v));
    } else {
        obj.entry("maxConcurrentPerBot").or_insert(json!(5));
    }
    if let Some(v) = req.max_runs_retained {
        obj.insert("maxRunsRetained".into(), json!(v));
    } else {
        obj.entry("maxRunsRetained").or_insert(json!(500));
    }

    let now = now_ms();
    if rev == 0 {
        tx.execute(
            "INSERT INTO swarm_settings(id,revision,prefs_json,active_build,updated_ms) VALUES(1,1,?1,'swarmbot-v5',?2)",
            params![prefs.to_string(), now],
        )
        .map_err(|e| e.to_string())?;
    } else {
        tx.execute(
            "UPDATE swarm_settings SET revision=revision+1, prefs_json=?1, updated_ms=?2 WHERE id=1",
            params![prefs.to_string(), now],
        )
        .map_err(|e| e.to_string())?;
    }

    let mut all_affected = 0usize;
    if let Some(all_en) = req.all_enabled {
        let mut stmt = tx
            .prepare("SELECT id, revision, grant_epoch, config_json FROM swarm_bots WHERE retired_ms IS NULL")
            .map_err(|e| e.to_string())?;
        let rows: Vec<(String, i64, i64, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .map_err(|e| e.to_string())?
            .collect::<rusqlite::Result<_>>()
            .map_err(|e| e.to_string())?;
        for (id, brev, gepoch, cfg_raw) in rows {
            let mut cfg: Value = serde_json::from_str(&cfg_raw).map_err(|e| e.to_string())?;
            if cfg["enabled"].as_bool() != Some(all_en) {
                run::native::invalidate_bot(&tx, &id).map_err(|e|e.to_string())?;
                cfg["enabled"] = json!(all_en);
                let next_ge = if !all_en { gepoch + 1 } else { gepoch };
                tx.execute(
                    "UPDATE swarm_bots SET revision=?2, grant_epoch=?3, config_json=?4, changed_ms=?5 WHERE id=?1",
                    params![id, brev + 1, next_ge, cfg.to_string(), now],
                )
                .map_err(|e| e.to_string())?;
                all_affected += 1;
            }
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    drop(st);

    let cancelled_runs = if req.plugin_enabled == Some(false) && req.cancel_active_runs == Some(true) {
        cancel_all_fn()
    } else {
        Vec::new()
    };

    Ok(json!({
        "settings": {
            "pluginEnabled": prefs["pluginEnabled"],
            "groupEngineV2": prefs["groupEngineV2"],
            "nativeSessionV4": prefs["nativeSessionV4"].as_bool().unwrap_or(false),
            "executionV4": prefs["executionV4"].as_bool().unwrap_or(false),
            "executionV5": prefs["executionV5"] == true,
            "greetingStrategy": prefs["greetingStrategy"].as_str().unwrap_or("light"),
            "dispatchV4": prefs["dispatchV4"].as_bool().unwrap_or(false),
            "maxConcurrentPerAccount": prefs["maxConcurrentPerAccount"].as_u64().unwrap_or(50),
            "maxAccountTokens": prefs["maxAccountTokens"].as_u64().unwrap_or(0),
            "contextV4": prefs["contextV4"].as_bool().unwrap_or(prefs["nativeSessionV4"] == true),
            "locale": prefs.get("locale").cloned().unwrap_or(json!("zh")),
            "theme": prefs.get("theme").cloned().unwrap_or(json!("system")),
            "autoUpdate": prefs.get("autoUpdate").cloned().unwrap_or(json!(false)),
            "maxConcurrentGlobal": prefs["maxConcurrentGlobal"],
            "maxConcurrentPerEngine": prefs["maxConcurrentPerEngine"],
            "maxConcurrentPerBot": prefs["maxConcurrentPerBot"],
            "maxRunsRetained": prefs["maxRunsRetained"],
            "revision": (rev + 1).to_string(),
        },
        "affectedBotsCount": all_affected,
        "cancelledRunIds": cancelled_runs,
    }))
}

const ONBOARDING_TOOLS: [(&str, &str, &str); 7] = [
    ("pi", "Pi", "pi"),
    ("claude", "Claude Code", "claude"),
    ("codex", "Codex", "codex"),
    ("cursor", "Cursor", "cursor-agent"),
    ("opencode", "OpenCode", "opencode"),
    ("antigravity", "Antigravity", "agy"),
    ("dsh", "DeepSeek Harness", "dsh"),
];

pub(crate) fn onboarding(storage: &Mutex<Storage>, body: &Value) -> std::result::Result<Value, String> {
    let action = body.get("action").and_then(Value::as_str).unwrap_or("status");
    if !matches!(action, "status" | "detect" | "install" | "dismiss") {
        return Err("INVALID_REQUEST: onboarding action 无效".into());
    }
    let mut st = storage.lock().expect("storage mutex poisoned");
    let tx = st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let now = now_ms();
    let (mut prefs, rev): (Value, i64) = tx
        .query_row("SELECT prefs_json, revision FROM swarm_settings WHERE id=1", [], |r| {
            let raw: String = r.get(0)?;
            let rev: i64 = r.get(1)?;
            Ok((serde_json::from_str(&raw).unwrap_or_else(|_| json!({})), rev))
        })
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| (json!({}), 0));
    if !prefs.is_object() {
        prefs = json!({});
    }
    let mut ob = prefs
        .get("onboarding")
        .cloned()
        .unwrap_or_else(|| json!({"firstRunPending": true, "dismissed": false}));

    match action {
        "dismiss" => {
            let dismissed = body.get("dismissed").and_then(Value::as_bool).unwrap_or(true);
            ob["dismissed"] = json!(dismissed);
            ob["firstRunPending"] = json!(!dismissed);
            if dismissed {
                ob["completedAt"] = json!(now);
            }
        }
        "detect" => {
            if body.get("undismiss").and_then(Value::as_bool) == Some(true) {
                ob["dismissed"] = json!(false);
            }
            let probe_map: HashMap<&str, &Value> = body
                .get("probes")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let agent = item.get("agent").or_else(|| item.get("tool")).and_then(Value::as_str)?;
                            Some((agent, item))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut tools_out = Vec::new();
            for (tool, label, cli) in ONBOARDING_TOOLS {
                let probe = probe_map.get(tool).copied();
                let fallback_path = if tool == "codex" {
                    crate::agent::binary().map(Path::to_path_buf).or_else(|| cli_path(cli, &[]))
                } else {
                    cli_path(cli, &[])
                };
                let probe_path = probe
                    .and_then(|p| p.get("binaryPath"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from);
                let path = probe_path.or(fallback_path);
                let installed = probe
                    .and_then(|p| p.get("installed"))
                    .and_then(Value::as_bool)
                    .unwrap_or_else(|| path.is_some());
                let authenticated = probe
                    .and_then(|p| p.get("authenticated"))
                    .and_then(Value::as_bool)
                    .unwrap_or_else(|| tool == "codex" && crate::agent::login_present());
                let version = probe
                    .and_then(|p| p.get("version"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let auth_detail = probe
                    .and_then(|p| p.get("authDetail"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let bot_id: Option<String> = tx
                    .query_row(
                        "SELECT id FROM swarm_bots WHERE retired_ms IS NULL AND json_extract(config_json,'$.agent')=?1 ORDER BY changed_ms ASC LIMIT 1",
                        [tool],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                tools_out.push(json!({
                    "tool": tool,
                    "label": label,
                    "cliName": cli,
                    "installed": installed,
                    "authenticated": authenticated,
                    "version": version,
                    "authDetail": auth_detail,
                    "binaryPath": path,
                    "botId": bot_id,
                    "botCreated": false,
                    "installPhase": if installed { "installed" } else { "idle" },
                }));
            }
            ob["lastScannedAt"] = json!(now);
            ob["tools"] = json!(tools_out);
        }
        "install" => {
            let tools: Vec<String> = body
                .get("tools")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .ok_or("INVALID_REQUEST: tools 须为 1–7 项合法工具名")?;
            let mut seen = BTreeSet::new();
            if tools.is_empty()
                || tools.len() > ONBOARDING_TOOLS.len()
                || tools.iter().any(|t| !seen.insert(t.as_str()) || !ONBOARDING_TOOLS.iter().any(|(id, _, _)| id == t))
            {
                return Err("INVALID_REQUEST: 仅支持去重的 1–7 项 pi/claude/codex/cursor/opencode/antigravity/dsh".into());
            }
            let mut tools_out = Vec::new();
            for t in &tools {
                let (_, label, cli) = ONBOARDING_TOOLS.iter().find(|(id, _, _)| id == t).unwrap();
                let installed = cli_path(cli, &[]).is_some();
                tools_out.push(json!({
                    "tool": t,
                    "label": label,
                    "cliName": cli,
                    "installed": installed,
                    "installPhase": if installed { "installed" } else { "queued" },
                    "installError": if installed { Value::Null } else { json!("自动安装需本人终端授权；未擅自执行外部安装脚本") },
                }));
            }
            ob["tools"] = json!(tools_out);
        }
        _ => {}
    }

    prefs["onboarding"] = ob.clone();
    if rev == 0 {
        tx.execute(
            "INSERT INTO swarm_settings(id,revision,prefs_json,active_build,updated_ms) VALUES(1,1,?1,'swarmbot-v5',?2)",
            params![prefs.to_string(), now],
        )
        .map_err(|e| e.to_string())?;
    } else {
        tx.execute(
            "UPDATE swarm_settings SET revision=revision+1, prefs_json=?1, updated_ms=?2 WHERE id=1",
            params![prefs.to_string(), now],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;

    Ok(json!({
        "onboarding": {
            "firstRunPending": ob.get("firstRunPending").cloned().unwrap_or(json!(true)),
            "dismissed": ob.get("dismissed").cloned().unwrap_or(json!(false)),
            "completedAt": ob.get("completedAt"),
            "lastScannedAt": ob.get("lastScannedAt"),
            "scanning": false,
            "activeInstalls": 0,
            "tools": ob.get("tools").cloned().unwrap_or_else(|| json!([])),
        }
    }))
}

pub(crate) fn diagnose(storage: &Mutex<Storage>, body: &Value) -> std::result::Result<Value, String> {
    let run_gc = body.get("runGc").and_then(Value::as_bool).unwrap_or(false);
    let preview_token = body.get("previewToken").and_then(Value::as_str);

    let data_dir = storage.lock().expect("storage mutex poisoned").data_dir.clone();
    let conn = crate::storage::readonly_connection(&data_dir).map_err(|e| e.message)?;

    let retention: usize = conn
        .query_row("SELECT prefs_json FROM swarm_settings WHERE id=1", [], |r| r.get::<_, String>(0))
        .optional()
        .map_err(|e| e.to_string())?
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("maxRunsRetained").and_then(Value::as_u64))
        .map(|n| n.clamp(20, 5000) as usize)
        .unwrap_or(500);
    // Allow explicit test override only when bounded in 0..=5000 for deterministic retention tests?
    // Wait: keep strict 20..=5000 from settings, or allow `retentionOverride`? No, specs say retention 20..5000.

    let (sqlite_ver, journal, sync, fk) = {
        let st = storage.lock().expect("storage mutex poisoned");
        st.sqlite_diagnostics().map_err(|e| e.message)?
    };
    let active_trees: i64 = conn
        .query_row("SELECT COUNT(*) FROM swarm_trees WHERE finished_ms IS NULL", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let total_trees: i64 = conn
        .query_row("SELECT COUNT(*) FROM swarm_trees", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;

    // Find candidate finished trees beyond retention, strictly protecting pending/applicable assets & active turns.
    let mut stmt = conn
        .prepare(
            "SELECT root_run_id, turn_id, run_count, gc_state
             FROM swarm_trees
             WHERE finished_ms IS NOT NULL AND gc_state NOT IN ('active','protected','collected')
             ORDER BY finished_ms DESC, root_run_id DESC",
        )
        .map_err(|e| e.to_string())?;
    let finished_trees: Vec<(String, String, i64, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .map_err(|e| e.to_string())?
        .collect::<rusqlite::Result<_>>()
        .map_err(|e| e.to_string())?;

    let mut retained_runs = 0usize;
    let mut eligible_trees = Vec::new();
    let mut protected_trees = Vec::new();
    for (root_id, turn_id, run_count, _gc_state) in finished_trees {
        // Check if protected by pending applies, unapplied applicable assets, or unsettled dispatches/ops.
        let has_pending_apply: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM swarm_patch_applies WHERE turn_id=?1 AND status IN ('queued','starting','unknown'))",
                [&turn_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let has_applicable_asset: bool = conn
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM swarm_assets a
                    WHERE a.turn_id=?1
                      AND a.kind IN ('workspace_patch','direct_patch','native_history','direct_export')
                      AND a.state IN ('live','held','sealed')
                      AND NOT EXISTS(
                          SELECT 1 FROM swarm_patch_applies p
                          WHERE p.turn_id=a.turn_id AND p.patch_ref=a.id AND p.status='applied'
                      )
                      AND NOT EXISTS(
                          SELECT 1 FROM swarm_audit_logs l
                          WHERE l.target_type='run' AND l.target_id=a.id AND l.action='patch.discard' AND l.outcome='ok'
                      )
                )",
                [&turn_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let has_open_dispatch: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM swarm_turn_dispatches WHERE turn_id=?1 AND dispatch_state NOT IN ('settled','cancelled'))",
                [&turn_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;

        if has_pending_apply || has_applicable_asset || has_open_dispatch {
            protected_trees.push(root_id);
            retained_runs += run_count.max(1) as usize;
            continue;
        }
        if retained_runs < retention {
            retained_runs += run_count.max(1) as usize;
            continue;
        }
        eligible_trees.push((root_id, turn_id));
    }

    // Also find private run/sandbox artifacts belonging to eligible trees
    let mut candidate_run_ids = Vec::new();
    let mut candidate_asset_ids = Vec::new();
    for (root_id, turn_id) in &eligible_trees {
        let mut r_stmt = conn
            .prepare("SELECT run_id FROM swarm_turn_runs WHERE root_run_id=?1 AND turn_id=?2")
            .map_err(|e| e.to_string())?;
        let rids: Vec<String> = r_stmt
            .query_map(params![root_id, turn_id], |r| r.get(0))
            .map_err(|e| e.to_string())?
            .collect::<rusqlite::Result<_>>()
            .map_err(|e| e.to_string())?;
        candidate_run_ids.extend(rids);

        let mut a_stmt = conn
            .prepare(
                "SELECT id, relative_key FROM swarm_assets WHERE turn_id=?1 AND state IN ('sealed','eligible','removed')
                 AND kind IN ('workspace_patch','direct_patch')",
            )
            .map_err(|e| e.to_string())?;
        let assets: Vec<(String, String)> = a_stmt
            .query_map([turn_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?
            .collect::<rusqlite::Result<_>>()
            .map_err(|e| e.to_string())?;
        candidate_asset_ids.extend(assets);
    }

    let plan_fp = sha256_hex(
        &serde_json::to_vec(&(&eligible_trees, &candidate_run_ids, &candidate_asset_ids))
            .map_err(|e| e.to_string())?,
    );

    if !run_gc {
        let token = if eligible_trees.is_empty() {
            None
        } else {
            let t = new_uuid();
            let mut st = storage.lock().expect("storage mutex poisoned");
            let tx = st
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO swarm_ops(id,actor,scope,op,intent,digest,state,target_id,result_json,updated_ms)
                 VALUES(?1,'desktop','diagnose','gcPreview',?2,?3,'accepted',?2,?4,?5)",
                params![new_uuid(), t, plan_fp, json!({"trees": eligible_trees.len()}).to_string(), now_ms()],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            Some(t)
        };
        return Ok(json!({
            "dryRun": true,
            "diagnostics": {
                "sqliteVersion": sqlite_ver,
                "journalMode": journal,
                "synchronous": sync,
                "foreignKeys": fk != 0,
                "activeTrees": active_trees,
                "totalTrees": total_trees,
                "retention": retention,
            },
            "gcPreview": {
                "eligibleTrees": eligible_trees.len(),
                "protectedTrees": protected_trees.len(),
                "eligibleRuns": candidate_run_ids.len(),
                "eligibleAssets": candidate_asset_ids.len(),
                "token": token,
                "fingerprint": plan_fp,
            }
        }));
    }

    let token = preview_token.ok_or("STALE_PREVIEW: 执行 GC 必须先预览并传入 previewToken")?;
    let mut st = storage.lock().expect("storage mutex poisoned");
    let tx = st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let stored_fp: Option<String> = tx
        .query_row(
            "SELECT digest FROM swarm_ops WHERE actor='desktop' AND scope='diagnose' AND op='gcPreview' AND intent=?1 AND state='accepted'",
            [token],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if stored_fp.as_deref() != Some(&plan_fp) {
        return Err("STALE_PREVIEW: GC 预览已过期或范围已变化，请重新预览".into());
    }
    tx.execute(
        "UPDATE swarm_ops SET state='done', updated_ms=?2 WHERE actor='desktop' AND scope='diagnose' AND op='gcPreview' AND intent=?1",
        params![token, now_ms()],
    )
    .map_err(|e| e.to_string())?;

    let mut removed_dirs = 0usize;
    let safe_remove_private = |base: &Path, sub: &str, name: &str| -> bool {
        if uuid::Uuid::parse_str(name).is_err() {
            return false;
        }
        let target = base.join(sub).join(name);
        if let Ok(meta) = fs::symlink_metadata(&target) {
            if !meta.file_type().is_symlink() && meta.is_dir() {
                return fs::remove_dir_all(&target).is_ok();
            }
        }
        false
    };

    for rid in &candidate_run_ids {
        if safe_remove_private(&data_dir, "runs", rid) {
            removed_dirs += 1;
        }
        if safe_remove_private(&data_dir, "sandboxes", rid) {
            removed_dirs += 1;
        }
    }
    for (aid, rel_key) in &candidate_asset_ids {
        if let Some(sub_id) = rel_key.strip_prefix(".swarmbot-workspaces/") {
            if safe_remove_private(&data_dir, ".swarmbot-workspaces", sub_id) {
                removed_dirs += 1;
            }
        }
        tx.execute(
            "UPDATE swarm_assets SET state='removed', updated_ms=?2 WHERE id=?1",
            params![aid, now_ms()],
        )
        .map_err(|e| e.to_string())?;
        let _ = super::ledger::audit(&tx, "artifact.gc", "run", aid, json!({}));
    }
    for (root_id, _) in &eligible_trees {
        tx.execute(
            "UPDATE swarm_trees SET gc_state='collected' WHERE root_run_id=?1",
            [root_id],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;

    Ok(json!({
        "dryRun": false,
        "gcResult": {
            "collectedTrees": eligible_trees.len(),
            "protectedTrees": protected_trees.len(),
            "removedPrivateDirs": removed_dirs,
        }
    }))
}

fn read_import_file_readonly(data_dir: &Path, source_opt: Option<&str>) -> std::result::Result<Option<(PathBuf, Vec<u8>)>, String> {
    let mut source = if let Some(raw) = source_opt {
        PathBuf::from(raw)
    } else {
        os_proc::real_passwd_home_dir()
            .ok_or("IMPORT_SOURCE_UNAVAILABLE: 无法定位用户主目录")?
            .join(DEFAULT_ANTIGRAVITY_BOTS)
    };
    // Map both sides to /private so a /var vs /private/var spelling cannot dodge the data_dir check.
    let private = |p: &Path| {
        if cfg!(target_os = "macos") && ["/tmp", "/var", "/etc"].iter().any(|d| p.starts_with(d)) {
            Path::new("/private").join(p.strip_prefix("/").unwrap())
        } else {
            p.to_path_buf()
        }
    };
    source = private(&source);
    let data_dir = private(data_dir);
    let name = source.file_name().and_then(|s| s.to_str()).unwrap_or_default();
    if !source.is_absolute()
        || source.starts_with(&data_dir)
        || source.components().any(|c| c == Component::ParentDir)
        || !name.to_ascii_lowercase().ends_with(".json")
        || name.eq_ignore_ascii_case("settings.json")
    {
        return Err("IMPORT_SOURCE_INVALID: 导入源路径无效".into());
    }
    let parent = source.parent().ok_or("IMPORT_SOURCE_INVALID: 缺少父目录")?;
    // Open directory chain with O_NOFOLLOW + O_DIRECTORY (zero writes, zero symlink follow).
    let mut dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_CLOEXEC)
        .open("/")
        .map_err(|e| format!("IMPORT_SOURCE_UNAVAILABLE: {e}"))?;
    for comp in parent.components() {
        match comp {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(seg) => {
                let cseg = CString::new(seg.as_bytes()).map_err(|e| e.to_string())?;
                let fd = unsafe {
                    libc::openat(
                        dir.as_raw_fd(),
                        cseg.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                if fd < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.kind() == std::io::ErrorKind::NotFound {
                        return Ok(None);
                    }
                    if err.raw_os_error() == Some(libc::ELOOP) {
                        return Err("FORBIDDEN_SYMLINK: 拒绝通过符号链接读取导入源".into());
                    }
                    return Err(format!("IMPORT_SOURCE_UNAVAILABLE: {err}"));
                }
                dir = unsafe { File::from_raw_fd(fd) };
            }
            _ => return Err("IMPORT_SOURCE_INVALID: 不允许上级路径跳转".into()),
        }
    }
    let cname = CString::new(name.as_bytes()).map_err(|e| e.to_string())?;
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            cname.as_ptr(),
            libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::NotFound {
            return Ok(None);
        }
        if err.raw_os_error() == Some(libc::ELOOP) {
            return Err("FORBIDDEN_SYMLINK: 拒绝读取符号链接导入文件".into());
        }
        return Err(format!("IMPORT_SOURCE_UNAVAILABLE: {err}"));
    }
    let file = unsafe { File::from_raw_fd(fd) };
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_IMPORT_BYTES {
        return Err("IMPORT_SOURCE_INVALID: 要求不超过 2 MiB 的单链接普通文件".into());
    }
    let mut bytes = Vec::new();
    (&file).take(MAX_IMPORT_BYTES + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_IMPORT_BYTES {
        return Err("IMPORT_SOURCE_INVALID: 导出文件超过 2 MiB".into());
    }
    Ok(Some((source, bytes)))
}

fn parse_import_candidates(
    conn: &Connection,
    bytes: &[u8],
) -> std::result::Result<(Vec<Value>, Vec<Value>), String> {
    let doc: Value = serde_json::from_slice(bytes)
        .map_err(|_| "IMPORT_SOURCE_INVALID: 导入文件不是合法 JSON".to_owned())?;
    let raw_bots = doc
        .get("bots")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= 500)
        .ok_or("IMPORT_SOURCE_INVALID: 缺少 bots 数组或超过 500 条")?;

    let mut local_ids = BTreeSet::new();
    {
        let mut stmt = conn
            .prepare("SELECT id FROM swarm_bots WHERE retired_ms IS NULL")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for r in rows {
            local_ids.insert(r.map_err(|e| e.to_string())?);
        }
    }

    let dummy_state = State::default();
    let now_iso = now_ms().to_string();
    let mut seen_src = BTreeSet::new();
    let mut rows = Vec::with_capacity(raw_bots.len());
    let mut candidates = Vec::new();

    for (idx, item) in raw_bots.iter().enumerate() {
        let mut item_clean = item.clone();
        if let Some(obj) = item_clean.as_object_mut() {
            obj.remove("createdAt");
            obj.remove("updatedAt");
            obj.entry("routingPrompt").or_insert_with(|| json!("导入成员"));
            obj.entry("permissionMode").or_insert_with(|| json!("chat"));
        }
        match super::config::bot(item_clean, &dummy_state, true, now_iso.clone()) {
            Ok(valid_bot) => {
                let id = valid_bot["id"].as_str().unwrap_or("").to_owned();
                if !seen_src.insert(id.clone()) {
                    rows.push(json!({
                        "number": idx + 1,
                        "id": id,
                        "name": valid_bot["name"],
                        "agent": valid_bot["agent"],
                        "permissionMode": valid_bot["permissionMode"],
                        "status": "skipped_duplicate",
                        "reason": "源文件重复 ID",
                    }));
                } else if local_ids.contains(&id) {
                    rows.push(json!({
                        "number": idx + 1,
                        "id": id,
                        "name": valid_bot["name"],
                        "agent": valid_bot["agent"],
                        "permissionMode": valid_bot["permissionMode"],
                        "status": "skipped_existing",
                        "reason": "本地已存在，保留本地配置",
                    }));
                } else {
                    rows.push(json!({
                        "number": idx + 1,
                        "id": id,
                        "name": valid_bot["name"],
                        "agent": valid_bot["agent"],
                        "permissionMode": valid_bot["permissionMode"],
                        "status": "ready",
                    }));
                    candidates.push(valid_bot);
                }
            }
            Err(e) => {
                rows.push(json!({
                    "number": idx + 1,
                    "id": item.get("id"),
                    "status": "invalid",
                    "reason": e.to_string(),
                }));
            }
        }
    }
    Ok((rows, candidates))
}

pub(crate) fn import_preview(
    storage: &Mutex<Storage>,
    actor: &str,
    body: &Value,
) -> std::result::Result<Value, String> {
    let source_opt = body
        .get("sourceRef")
        .or_else(|| body.get("source"))
        .and_then(Value::as_str);
    let data_dir = storage.lock().expect("storage mutex poisoned").data_dir.clone();
    let Some((_path, bytes)) = read_import_file_readonly(&data_dir, source_opt)? else {
        return Ok(json!({ "found": false, "rows": [] }));
    };
    let source_sha = sha256_hex(&bytes);

    let mut st = storage.lock().expect("storage mutex poisoned");
    let tx = st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let local_rev: i64 = tx
        .query_row("SELECT revision FROM swarm_settings WHERE id=1", [], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or(1);
    let (rows, candidates) = parse_import_candidates(&tx, &bytes)?;
    let batch_id = new_uuid();
    let detail = json!({
        "sourceRef": source_opt,
        "localRev": local_rev.to_string(),
        "rows": rows,
        "candidateIds": candidates.iter().filter_map(|b| b["id"].as_str()).collect::<Vec<_>>(),
    });
    tx.execute(
        "INSERT INTO swarm_import_logs(id,actor_id,client_import_id,request_sha256,source_kind,source_sha256,before_sha256,after_sha256,status,imported_count,skipped_conflict_count,skipped_invalid_count,detail_json,created_at_ms)
         VALUES(?1,?2,?1,?3,?4,?5,NULL,?5,'prepared',0,0,0,?6,?7)",
        params![
            batch_id,
            actor,
            source_sha,
            if source_opt.is_some() { "selected_export" } else { "antigravity" },
            source_sha,
            detail.to_string(),
            now_ms()
        ],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;

    Ok(json!({
        "found": true,
        "batchId": batch_id,
        "sourceSha": source_sha,
        "localRev": local_rev.to_string(),
        "rows": rows,
    }))
}

pub(crate) fn import_apply(
    storage: &Mutex<Storage>,
    actor: &str,
    body: &Value,
) -> std::result::Result<Value, String> {
    let batch_id = field(body, "batchId").map_err(|e| e.to_string())?;
    let expected_sha = field(body, "sourceSha").map_err(|e| e.to_string())?;
    let expected_rev = field(body, "localRev").map_err(|e| e.to_string())?;
    if body.get("confirm").and_then(Value::as_bool) != Some(true) {
        return Err("INVALID_REQUEST: 导入确认必须传 confirm=true".into());
    }
    let selection: Option<BTreeSet<String>> = body
        .get("selection")
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()
        .map_err(|e| e.to_string())?;

    let data_dir = storage.lock().expect("storage mutex poisoned").data_dir.clone();
    let mut st = storage.lock().expect("storage mutex poisoned");
    let tx = st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;

    let (status, old_sha, detail_raw): (String, String, String) = tx
        .query_row(
            "SELECT status, source_sha256, detail_json FROM swarm_import_logs WHERE id=?1 AND actor_id=?2",
            params![batch_id, actor],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "IMPORT_PREVIEW_REQUIRED: 导入批次不存在，请重新预览".to_owned())?;
    let detail: Value = serde_json::from_str(&detail_raw).unwrap_or(Value::Null);
    if status == "applied" {
        tx.commit().map_err(|e| e.to_string())?;
        return Ok(json!({
            "batchId": batch_id,
            "status": "applied",
            "deduplicated": true,
            "rows": detail.get("rows").cloned().unwrap_or(json!([])),
        }));
    }
    if old_sha != expected_sha || detail["localRev"].as_str() != Some(expected_rev) {
        return Err("IMPORT_SOURCE_CHANGED: 导入预览摘要或本地修订不匹配，请重新预览".into());
    }
    let cur_rev: i64 = tx
        .query_row("SELECT revision FROM swarm_settings WHERE id=1", [], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or(1);
    if cur_rev.to_string() != expected_rev {
        return Err("STALE: 本地配置修订已变化，请重新预览".into());
    }

    let source_opt = detail.get("sourceRef").and_then(Value::as_str);
    let Some((_path, bytes)) = read_import_file_readonly(&data_dir, source_opt)? else {
        return Err("IMPORT_SOURCE_CHANGED: 源文件已不可用，请重新预览".into());
    };
    if sha256_hex(&bytes) != expected_sha {
        return Err("IMPORT_SOURCE_CHANGED: 源文件已变化，请重新预览".into());
    }

    let (mut rows, candidates) = parse_import_candidates(&tx, &bytes)?;
    let now = now_ms();
    let mut imported_count = 0i64;
    let mut conflict_count = 0i64;
    let mut invalid_count = 0i64;
    for r in &rows {
        match r["status"].as_str() {
            Some("skipped_existing" | "skipped_duplicate") => conflict_count += 1,
            Some("invalid") => invalid_count += 1,
            _ => {}
        }
    }

    for bot in candidates {
        let id = bot["id"].as_str().unwrap_or("");
        if let Some(sel) = &selection {
            if !sel.contains(id) {
                continue;
            }
        }
        let restrictions = super::config::restrictions_for_bot(&bot);
        tx.execute(
            "INSERT INTO swarm_bots(id,revision,grant_epoch,config_json,restrictions_json,retired_ms,changed_ms)
             VALUES(?1,1,0,?2,?3,NULL,?4)
             ON CONFLICT(id) DO UPDATE SET revision=swarm_bots.revision+1, grant_epoch=swarm_bots.grant_epoch+1, config_json=excluded.config_json, restrictions_json=excluded.restrictions_json, retired_ms=NULL, changed_ms=excluded.changed_ms WHERE swarm_bots.retired_ms IS NOT NULL",
            params![id, bot.to_string(), restrictions.to_string(), now],
        )
        .map_err(|e| e.to_string())?;
        imported_count += 1;
    }
    for r in &mut rows {
        if r["status"] == "ready" {
            let id = r["id"].as_str().unwrap_or("");
            if selection.as_ref().is_none_or(|sel| sel.contains(id)) {
                r["status"] = json!("imported");
            }
        }
    }

    if cur_rev > 0 {
        tx.execute(
            "UPDATE swarm_settings SET revision=revision+1, updated_ms=?1 WHERE id=1",
            [now],
        )
        .map_err(|e| e.to_string())?;
    }
    let after_sha = sha256_hex(&json!(&rows).to_string().into_bytes());
    tx.execute(
        "UPDATE swarm_import_logs SET status='applied', after_sha256=?2, imported_count=?3, skipped_conflict_count=?4, skipped_invalid_count=?5, detail_json=?6, finished_at_ms=?7 WHERE id=?1",
        params![
            batch_id,
            after_sha,
            imported_count,
            conflict_count,
            invalid_count,
            json!({"rows": rows}).to_string(),
            now
        ],
    )
    .map_err(|e| e.to_string())?;
    let _ = super::ledger::audit(
        &tx,
        "import.apply",
        "import",
        batch_id,
        json!({"importedCount": imported_count, "skippedConflict": conflict_count, "skippedInvalid": invalid_count}),
    );
    tx.commit().map_err(|e| e.to_string())?;

    Ok(json!({
        "batchId": batch_id,
        "status": "applied",
        "importedCount": imported_count,
        "skippedConflictCount": conflict_count,
        "skippedInvalidCount": invalid_count,
        "rows": rows,
    }))
}

pub(crate) fn import_status(conn: &Connection, actor: &str, body: &Value) -> std::result::Result<Value, String> {
    let batch_id = field(body, "batchId").map_err(|e| e.to_string())?;
    let row: Option<(String, String, i64, i64, i64, String)> = conn
        .query_row(
            "SELECT status, source_sha256, imported_count, skipped_conflict_count, skipped_invalid_count, detail_json
             FROM swarm_import_logs WHERE id=?1 AND actor_id=?2",
            params![batch_id, actor],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let (status, source_sha, imp, confl, inv, detail_raw) =
        row.ok_or_else(|| "NOT_FOUND: 导入批次不存在".to_owned())?;
    let detail: Value = serde_json::from_str(&detail_raw).unwrap_or(Value::Null);
    Ok(json!({
        "batchId": batch_id,
        "status": status,
        "sourceSha": source_sha,
        "importedCount": imp,
        "skippedConflictCount": confl,
        "skippedInvalidCount": inv,
        "rows": detail.get("rows").cloned().unwrap_or(json!([])),
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ViewBundle {
    format: String,
    ui_build_id: String,
    ui_abi: String,
    total_chunks: usize,
    utf8_bytes: usize,
    sha256: String,
    signature: String,
    #[serde(default)]
    chunks: Vec<String>,
}

fn validate_view_bundle(bundle: &ViewBundle) -> std::result::Result<(), String> {
    if bundle.format != "swarm-view-v1"
        || bundle.ui_build_id.trim().is_empty()
        || bundle.ui_abi.trim().is_empty()
        || bundle.total_chunks == 0
        || bundle.signature.trim().is_empty()
        || bundle.sha256.len() != 64
    {
        return Err("INVALID_BUNDLE: 无效的 swarm-view-v1 资源包元数据".into());
    }
    if bundle.chunks.len() != bundle.total_chunks {
        return Err("INVALID_BUNDLE: 块数量与 totalChunks 不符".into());
    }
    let full: String = bundle.chunks.concat();
    if full.len() != bundle.utf8_bytes || sha256_hex(full.as_bytes()) != bundle.sha256 {
        return Err("INVALID_BUNDLE: swarm-view-v1 摘要或字节长度校验失败".into());
    }
    let lower = full.to_ascii_lowercase();
    if lower.contains("<script") || lower.contains("javascript:") || lower.contains("http://") || lower.contains("https://") {
        return Err("INVALID_BUNDLE: 声明式视图包禁止包含脚本或远端 URL".into());
    }
    Ok(())
}

fn set_active_build(conn: &Connection, build: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO swarm_settings(id,revision,prefs_json,active_build,updated_ms) VALUES(1,1,'{}',?1,?2)
         ON CONFLICT(id) DO UPDATE SET active_build=excluded.active_build, updated_ms=excluded.updated_ms",
        params![build, now_ms()],
    )
    .map(|_| ())
}

pub(crate) fn update(
    storage: &Mutex<Storage>,
    active_count: usize,
    cancel_all_fn: impl FnOnce() -> Vec<String>,
    body: &Value,
) -> ApiResult<Value> {
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new("INVALID_REQUEST", "缺少 update action"))?;
    let conn = {
        let st = storage.lock().expect("storage mutex poisoned");
        let active_build: String = st
            .conn
            .query_row("SELECT active_build FROM swarm_settings WHERE id=1", [], |r| r.get(0))
            .optional()?
            .unwrap_or_else(|| "swarmbot-v5".into());
        let auto_update: bool = st
            .conn
            .query_row("SELECT prefs_json FROM swarm_settings WHERE id=1", [], |r| r.get::<_, String>(0))
            .optional()?
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.get("autoUpdate").and_then(Value::as_bool))
            .unwrap_or(false);
        (active_build, auto_update)
    };
    let (current_version, auto_update) = conn;
    match action {
        "checkUpdate" | "installUpdate" => {
            if body.get("manifest").is_none() && body.get("remoteUrl").is_none() {
                return Err(ApiError::new(
                    "UNAVAILABLE",
                    format!("未配置独立更新源，保留当前版本 {current_version}"),
                ));
            }
            if let Some(url) = body.get("remoteUrl").and_then(Value::as_str) {
                if !url.is_empty() && body.get("manifest").is_none() {
                    return Err(ApiError::new(
                        "UNAVAILABLE",
                        format!("无法连接独立更新源，保留当前版本 {current_version}"),
                    ));
                }
            }
            let manifest = body
                .get("manifest")
                .ok_or_else(|| ApiError::new("UNAVAILABLE", "缺少更新清单"))?;
            let latest = manifest
                .get("version")
                .and_then(Value::as_str)
                .ok_or_else(|| ApiError::new("INVALID_REQUEST", "更新清单缺少 version"))?;
            let force = body.get("forceWhileBusy").and_then(Value::as_bool).unwrap_or(false);
            if action == "installUpdate" && active_count > 0 && !force {
                return Err(ApiError::new(
                    "BUSY",
                    "存在活跃协作任务，请确认 forceWhileBusy 或等待收口",
                ));
            }
            if action == "installUpdate" {
                let st = storage.lock().expect("storage mutex poisoned");
                set_active_build(&st.conn, latest)?;
            }
            Ok(json!({
                "ok": true,
                "currentVersion": current_version,
                "latestVersion": latest,
                "autoUpdate": auto_update,
                "activeRunsBlocking": active_count,
                "phase": if action == "installUpdate" { "applied" } else { "available" },
                "restartRequired": false,
                "reloadRequired": action == "installUpdate",
            }))
        }
        "readUiChunk" => {
            let raw_bundle = body
                .get("bundle")
                .ok_or_else(|| ApiError::new("UNAVAILABLE", "未提供 swarm-view-v1 管理视图资源包"))?;
            let bundle: ViewBundle = serde_json::from_value(raw_bundle.clone())
                .map_err(|e| ApiError::new("INVALID_REQUEST", format!("资源包格式无效：{e}")))?;
            validate_view_bundle(&bundle)
                .map_err(|e| ApiError::new("INVALID_REQUEST", e))?;
            let idx = body.get("chunkIndex").and_then(Value::as_u64).unwrap_or(0) as usize;
            let chunk = bundle
                .chunks
                .get(idx)
                .cloned()
                .ok_or_else(|| ApiError::new("INVALID_RANGE", "chunkIndex 越界"))?;
            if chunk.encode_utf16().count() > 200_000 {
                return Err(ApiError::new("TOO_LARGE", "单个 UI 块超过 200000 UTF-16 单元"));
            }
            Ok(json!({
                "ok": true,
                "format": bundle.format,
                "uiBuildId": bundle.ui_build_id,
                "uiAbi": bundle.ui_abi,
                "chunkIndex": idx,
                "totalChunks": bundle.total_chunks,
                "chunk": chunk,
            }))
        }
        "reload" => {
            let Some(raw_bundle) = body.get("bundle") else {
                return Ok(json!({
                    "ok": true,
                    "reloaded": false,
                    "reason": "未提供候选 swarm-view-v1 资源包，保留当前构建与活跃运行",
                    "buildId": current_version,
                    "uiBuildId": current_version,
                }));
            };
            let bundle: ViewBundle = match serde_json::from_value(raw_bundle.clone()) {
                Ok(b) => b,
                Err(e) => {
                    return Ok(json!({
                        "ok": true,
                        "reloaded": false,
                        "reason": format!("候选包无效：{e}"),
                        "buildId": current_version,
                    }));
                }
            };
            if let Err(e) = validate_view_bundle(&bundle) {
                return Ok(json!({
                    "ok": true,
                    "reloaded": false,
                    "reason": e,
                    "buildId": current_version,
                }));
            }
            let cancelled = cancel_all_fn();
            let now = now_ms();
            let st = storage.lock().expect("storage mutex poisoned");
            set_active_build(&st.conn, &bundle.ui_build_id)?;
            Ok(json!({
                "ok": true,
                "reloaded": true,
                "codeChanged": false,
                "uiChanged": bundle.ui_build_id != current_version,
                "previousBuildId": current_version,
                "buildId": current_version,
                "previousUiBuildId": current_version,
                "uiBuildId": bundle.ui_build_id,
                "loadedAt": now,
                "cancelledRunsCount": cancelled.len(),
                "cancelledRunsIds": cancelled,
            }))
        }
        _ => Err(ApiError::new("INVALID_REQUEST", "未知 update action")),
    }
}
