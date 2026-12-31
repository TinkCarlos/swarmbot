use super::*;
use std::collections::HashSet;
use crate::admin::{AGENTS, PERMISSIONS};

pub const DEFAULT_BOTS_SEED_VERSION: i64 = 1;
pub const LEGACY_AUTO_BOT_IDS: [&str; 6] = [
    "auto-pi",
    "auto-claude",
    "auto-codex",
    "auto-cursor",
    "auto-opencode",
    "auto-antigravity",
];
const DEFAULT_ZEROGROK_BOTS_JSON: &str = include_str!("default_bots.json");

pub fn default_zerogrok_bots(now: &str) -> Result<Vec<Value>> {
    let doc: Value = serde_json::from_str(DEFAULT_ZEROGROK_BOTS_JSON)?;
    let raw = doc
        .get("bots")
        .and_then(Value::as_array)
        .ok_or("内置默认 Bot 列表缺少 bots 数组")?;
    let empty = State::default();
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let mut clean = item.clone();
        if let Some(obj) = clean.as_object_mut() {
            obj.remove("createdAt");
            obj.remove("updatedAt");
        }
        out.push(bot(clean, &empty, true, now.to_owned())?);
    }
    Ok(out)
}

pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

pub fn solo(agent: &str) -> bool {
    agent == "dsh" || AGENTS[1..].contains(&agent)
}

pub fn local_solo(agent: &str) -> bool {
    matches!(
        agent,
        "pi" | "codex" | "cursor" | "opencode" | "antigravity" | "claude" | "dsh"
    )
}

fn profile(p: &mut Value, profile_only: bool) -> Result<Vec<String>> {
    let keys = [
        "agent",
        "model",
        "contextWindow",
        "reasoningEffort",
        "speedMode",
    ];
    let map = p.as_object_mut().ok_or("模型必须为对象")?;
    if profile_only && map.keys().any(|k| !keys.contains(&k.as_str())) {
        return Err("未知附加模型字段".into());
    }
    let agent = map
        .get("agent")
        .and_then(Value::as_str)
        .ok_or("缺少 agent")?;
    if !solo(agent) && (profile_only || agent != "direct") {
        return Err("工具不支持".into());
    }
    if agent == "dsh" && ["reasoningEffort", "contextWindow", "speedMode"].iter().any(|key| map.contains_key(*key)) {
        return Err("DSH 不接受自定义推理、上下文或速度参数".into());
    }
    let mut key = vec![agent.to_owned()];
    for k in &keys[1..] {
        let model = *k == "model";
        let s = match map.get(*k) {
            None => "",
            Some(v) => v.as_str().ok_or("模型参数应为字符串")?.trim(),
        };
        if s.is_empty() {
            map.remove(*k);
            key.push(if model {
                "default".into()
            } else {
                String::new()
            });
            continue;
        }
        let allowed: &[u8] = if model { b"_./:-+#@" } else { b"_.-" };
        if s.len() > if model { 128 } else { 32 }
            || !s.as_bytes()[0].is_ascii_alphanumeric()
            || !s
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || allowed.contains(&c))
            || s.split('/').any(|v| matches!(v, "" | "." | ".."))
        {
            return Err(format!("非法模型参数 {k}").into());
        }
        key.push(s.into());
        map.insert(k.to_string(), json!(s));
    }
    Ok(key)
}

pub fn solo_selection(mut selected: Value, _default_agent: &str) -> Result<Value> {
    let map = selected.as_object_mut().ok_or("工具参数必须为对象")?;
    let permission = map.remove("permissionMode").unwrap_or(json!("chat"));
    profile(&mut selected, true)?;
    let chosen_agent = selected["agent"].as_str().unwrap_or("");
    if !local_solo(chosen_agent) {
        return Err("不支持该独立会话工具".into());
    }
    if !matches!(permission.as_str(), Some("chat" | "plan" | "ask")) {
        return Err("独立聊天仅支持只读、规划和询问模式；交互写入请进入原生终端".into());
    }
    selected["permissionMode"] = permission;
    Ok(selected)
}

const DANGEROUS_EXTRA_ARGS: &[&str] = &[
    "--dangerously-skip-permissions",
    "--yolo",
    "--allow-all",
    "--no-sandbox",
    "--disable-sandbox",
    "--shell",
];

fn valid_cli_command(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }
    if s.len() > 512
        || s.contains('\0')
        || s.chars().any(char::is_control)
        || s.chars().any(|c| matches!(c, ' ' | '\t' | ';' | '|' | '&' | '$' | '`' | '>' | '<'))
    {
        return false;
    }
    let p = Path::new(s);
    if !p.is_absolute()
        || p.components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return false;
    }
    if let Ok(meta) = fs::symlink_metadata(p) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return false;
        }
    }
    true
}

pub(crate) fn restrictions_for_bot(bot: &Value) -> Value {
    let mut out = json!({});
    if let Some(cmd) = bot.get("cliCommand").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        if let Ok(meta) = fs::symlink_metadata(cmd) {
            out["cliCommandIdentity"] = json!({
                "path": cmd,
                "dev": meta.dev(),
                "ino": meta.ino(),
                "len": meta.len(),
                "mtime": meta.mtime(),
            });
        } else {
            out["cliCommandIdentity"] = json!({ "path": cmd, "present": false });
        }
    }
    out
}

pub fn bot(mut b: Value, state: &State, create: bool, now: String) -> Result<Value> {
    let primary = profile(&mut b, false)?;
    if b["lightweightV4"] == true
        && (b["agent"] != "pi"
            || b["useAcp"] == true
            || !b["model"].as_str().is_some_and(|m| m.contains('/'))
            || ["cliCommand", "extraArgs", "contextWindow", "speedMode"]
                .iter()
                .any(|k| b.get(*k).is_some()))
    {
        return Err("轻量调用须使用明确的 Pi 供应商/模型，不支持自定义 CLI 配置".into());
    }
    if b["controlledEditsV4"] == true
        && (b["lightweightV4"] != true
            || !matches!(b["permissionMode"].as_str(), Some("agent" | "full"))
            || b["seatbeltProfile"] == "read_only")
    {
        return Err("受控修改须为已授权轻量调用的可写成员".into());
    }
    if b["agent"] == "direct" {
        let provider = field(&b, "providerId")?;
        if provider.len() > 128 || provider.trim() != provider || provider.chars().any(char::is_control)
            || b["model"].as_str().is_none() || b["permissionMode"] != "chat"
            || ["cliCommand", "extraArgs", "extraModels", "useAcp", "contextWindow", "reasoningEffort",
                "speedMode", "sessionPersistence", "warmPool", "seatbeltProfile", "allowedPeerIds",
                "fallbackBotIds"].iter().any(|key| b.get(*key).is_some())
        {
            return Err("直连 Bot 只接受已配置的供应商和模型，不支持 CLI 或工具权限".into());
        }
    }
    if b["agent"] == "dsh" && (b["permissionMode"] == "full"
        || b["useAcp"] == true || b.get("cliCommand").is_some() || b.get("extraArgs").is_some()
        || ["extraModels", "fallbackBotIds", "allowedPeerIds", "seatbeltProfile"].iter().any(|k| b.get(*k).is_some())
        || b["sessionPersistence"] == true || b["warmPool"] == true)
    {
        return Err("DSH 仅支持受限的 headless 会话".into());
    }
    let map = b.as_object_mut().unwrap();
    if create {
        map.entry("id").or_insert(json!(new_uuid()));
    }
    map.entry("enabled").or_insert(json!(true));
    let id = field(&b, "id")?.to_owned();
    if !valid_id(&id) {
        return Err("Bot ID 应为最多 64 位小写字母、数字和连字符".into());
    }
    for (k, v) in b.as_object().unwrap() {
        let ok = match k.as_str() {
            "presetGreeting" => v.as_str().is_some_and(|s| {
                !s.trim().is_empty()
                    && s.chars().count() <= 160
                    && !s.chars().any(char::is_control)
                    && !crate::attachments::may_contain_credentials(s)
            }),
            "lightweightV4" | "controlledEditsV4" => v.is_boolean(),
            "providerId" => b["agent"] == "direct",
            "id" | "agent" | "model" | "contextWindow" | "reasoningEffort" | "speedMode"
            | "extraModels" => true,
            "name" | "routingPrompt" | "systemPrompt" => v.as_str().is_some_and(|s| {
                !s.contains('\0')
                    && match k.as_str() {
                        "name" => s.trim().encode_utf16().count() <= 100,
                        "routingPrompt" => s.trim().encode_utf16().count() <= 10000,
                        _ => true,
                    }
            }),
            "avatar" => v
                .as_str()
                .is_some_and(|a| matches!(a.as_bytes(), [b'0'..=b'9'] | [b'1', b'0'..=b'3'])),
            "permissionMode" => v.as_str().is_some_and(|p| PERMISSIONS.contains(&p)),
            "seatbeltProfile" => {
                matches!(v.as_str(), Some("off" | "read_only" | "workspace_write"))
            }
            "timeoutMs" | "idleTimeoutMs" => matches!(v.as_u64(), Some(0 | 1000..=3600000)),
            "maxTotalTokens" | "tokenWarningThreshold" => {
                matches!(v.as_u64(), Some(1..=1000000000))
            }
            "enabled" | "useAcp" | "sessionPersistence" | "warmPool" => v.is_boolean(),
            "allowedPeerIds" | "fallbackBotIds" => {
                let ids: Vec<String> = serde_json::from_value(v.clone())?;
                let mut seen = HashSet::new();
                ids.len() <= 64
                    && ids
                        .iter()
                        .all(|x| valid_id(x) && x != &id && seen.insert(x))
            }
            "cliCommand" => v.as_str().is_some_and(|s| valid_cli_command(s.trim())),
            "extraArgs" => v.as_array().is_some_and(|arr| {
                arr.len() <= 64
                    && arr.iter().all(|item| {
                        item.as_str().is_some_and(|s| {
                            let s = s.trim();
                            !s.is_empty()
                                && s.len() <= 512
                                && !s.contains('\0')
                                && !s.chars().any(char::is_control)
                                && !DANGEROUS_EXTRA_ARGS.contains(&s)
                        })
                    })
            }),
            _ => false,
        };
        if !ok {
            return Err(format!("不支持或非法的 Bot 字段 {k}").into());
        }
    }
    for k in ["name", "routingPrompt", "permissionMode"] {
        b[k] = json!(field(&b, k)?.trim());
    }
    if let Some(cmd) = b.get("cliCommand").and_then(Value::as_str).map(str::trim).map(str::to_owned) {
        if cmd.is_empty() {
            b.as_object_mut().unwrap().remove("cliCommand");
        } else {
            b["cliCommand"] = json!(cmd);
        }
    }
    if let Some(items) = b.get_mut("extraModels") {
        let items = items.as_array_mut().ok_or("附加模型应为数组")?;
        if items.len() > 4 {
            return Err("最多四个附加模型".into());
        }
        let mut seen = HashSet::from([primary]);
        for item in items {
            if item["agent"] == "dsh" {
                return Err("DSH 仅支持主模型，不能作为附加档".into());
            }
            if !seen.insert(profile(item, true)?) {
                return Err("模型重复".into());
            }
        }
    }
    let old = state.bots.iter().find(|b| b["id"] == id);
    if create == old.is_some() {
        return Err("Bot ID 已存在或编辑目标不存在".into());
    }
    b["createdAt"] = old.map_or_else(|| json!(now), |b| b["createdAt"].clone());
    b["updatedAt"] = json!(now);
    Ok(b)
}

pub fn group(mut input: Value, state: &State, create: bool) -> Result<Group> {
    if create && input.get("id").is_none() {
        input["id"] = json!(new_uuid());
    }
    let mut g: Group = serde_json::from_value(input)?;
    g.name = g.name.trim().into();
    if !valid_id(&g.id)
        || g.name.is_empty()
        || g.name.contains('\0')
        || g.name.encode_utf16().count() > crate::MAX_GROUP_NAME_UTF16
        || g.member_ids.len() > crate::MAX_GROUP_MEMBERS
    {
        return Err("群 ID、名称或成员数量无效".into());
    }
    if !create {
        let old = state
            .groups
            .iter()
            .find(|old| old.id == g.id)
            .ok_or("群不存在")?;
        if g.project_id.is_some() && g.project_id != old.project_id {
            return Err("不能更改群所属项目".into());
        }
        g.project_id.clone_from(&old.project_id);
    }
    if let Some(pid) = &g.project_id {
        state.project(pid)?;
    }
    let mut seen = HashSet::new();
    for id in std::iter::once(&g.owner_id)
        .filter(|id| !id.is_empty())
        .chain(&g.member_ids)
    {
        if !seen.insert(id) {
            return Err("成员不能重复".into());
        }
        state.enabled(id)?;
    }
    Ok(g)
}
