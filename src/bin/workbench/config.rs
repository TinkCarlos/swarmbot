use super::*;
use std::collections::HashSet;
use swarmbot::admin::AGENTS;

pub fn valid_id(s: &str) -> bool {
    s.len() <= 64
        && s.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

pub fn solo(agent: &str) -> bool {
    AGENTS[1..].contains(&agent) && agent != "acp"
}

fn profile(p: &mut Value, extra: bool) -> Result<Vec<String>> {
    let keys = [
        "agent",
        "model",
        "contextWindow",
        "reasoningEffort",
        "speedMode",
    ];
    let map = p.as_object_mut().ok_or("模型必须为对象")?;
    if extra && map.keys().any(|k| !keys.contains(&k.as_str())) {
        return Err("未知附加模型字段".into());
    }
    let agent = map
        .get("agent")
        .and_then(Value::as_str)
        .ok_or("缺少 agent")?;
    if !solo(agent) {
        return Err("工具不支持".into());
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

pub fn solo_selection(mut selected: Value, agent: &str) -> Result<Value> {
    let map = selected.as_object_mut().ok_or("工具参数必须为对象")?;
    let permission = map.remove("permissionMode").unwrap_or(json!("chat"));
    profile(&mut selected, true)?;
    if selected["agent"] != agent {
        return Err("不能切换此会话的工具".into());
    }
    if !matches!(permission.as_str(), Some("chat" | "plan" | "ask")) {
        return Err("独立聊天仅支持只读、规划和询问模式；交互写入请进入原生终端".into());
    }
    selected["permissionMode"] = permission;
    Ok(selected)
}

pub fn bot(mut b: Value, state: &State, create: bool, now: String) -> Result<Value> {
    let primary = profile(&mut b, false)?;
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
            "permissionMode" => v
                .as_str()
                .is_some_and(|p| matches!(p, "chat" | "plan" | "ask")),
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
                    && ids.iter().all(|x| {
                        x != &id && seen.insert(x) && state.bots.iter().any(|b| b["id"] == *x)
                    })
            }
            "extraArgs" => v.as_array().is_some_and(Vec::is_empty),
            _ => false,
        };
        if !ok {
            if k == "permissionMode" {
                return Err("此独立运行器无 CoW 沙箱，Bot 仅支持 chat、plan、ask 权限模式".into());
            }
            return Err(format!("不支持或非法的 Bot 字段 {k}").into());
        }
    }
    for k in ["name", "routingPrompt", "permissionMode"] {
        b[k] = json!(field(&b, k)?.trim());
    }
    b.as_object_mut().unwrap().remove("extraArgs");
    if let Some(items) = b.get_mut("extraModels") {
        let items = items.as_array_mut().ok_or("附加模型应为数组")?;
        if items.len() > 4 {
            return Err("最多四个附加模型".into());
        }
        let mut seen = HashSet::from([primary]);
        for item in items {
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
        || g.name.encode_utf16().count() > swarmbot::MAX_GROUP_NAME_UTF16
        || g.member_ids.len() > swarmbot::MAX_GROUP_MEMBERS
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
    if g.owner_id.is_empty() {
        if !g.member_ids.is_empty() {
            return Err("有成员时必须选择群主".into());
        }
        return Ok(g);
    }
    let mut seen = HashSet::new();
    for id in std::iter::once(&g.owner_id).chain(&g.member_ids) {
        if !seen.insert(id) {
            return Err("群主和成员不能重复".into());
        }
        state.enabled(id)?;
    }
    Ok(g)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bots_cannot_use_write_capable_modes_without_a_sandbox() {
        let bot_with = |mode: &str| json!({"id":"b1","name":"b","agent":"pi","routingPrompt":"r","permissionMode":mode});
        for mode in ["agent", "full"] {
            assert!(bot(bot_with(mode), &State::default(), true, "0".into()).is_err());
        }
        assert!(bot(bot_with("plan"), &State::default(), true, "0".into()).is_ok());
    }
}
