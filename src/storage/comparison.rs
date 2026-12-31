use super::*;
use crate::runtime::offline::{PlanItem, Strategy};
use serde::Serialize;

const PEER_DEPTH_DEFAULT: usize = 3;
const PEER_DEPTH_LIMIT: usize = 5;
const PEER_HANDOFF_BYTES: usize = 8 * 1024;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "mode",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum Comparison {
    Codex {
        bot_id: String,
        models: Vec<String>,
    },
    Offline {
        bot_id: String,
        strategy_keys: Vec<Strategy>,
    },
}

impl Comparison {
    pub fn parse(value: &Value) -> ApiResult<Self> {
        let mut comparison: Self = serde_json::from_value(value.clone())
            .map_err(|_| invalid("选择一个 Bot 及 2–5 种不同的内置离线方案。"))?;
        let Self::Offline {
            bot_id,
            strategy_keys,
        } = &mut comparison
        else {
            let Self::Codex { bot_id, models } = &mut comparison else {
                unreachable!()
            };
            models.sort_unstable();
            if bot_id.trim().is_empty()
                || !(2..=5).contains(&models.len())
                || models.windows(2).any(|x| x[0] == x[1])
                || models.iter().any(|m| !super::live::valid_model(m))
            {
                return Err(invalid("选择一个成员的 2–5 个不同 Codex 模型。"));
            }
            return Ok(comparison);
        };
        strategy_keys.sort_unstable();
        if bot_id.trim().is_empty()
            || !(2..=5).contains(&strategy_keys.len())
            || strategy_keys.windows(2).any(|pair| pair[0] == pair[1])
        {
            return Err(invalid("选择一个 Bot 及 2–5 种不同的内置离线方案。"));
        }
        Ok(comparison)
    }

    pub fn bot_id(&self) -> &str {
        match self {
            Self::Offline { bot_id, .. } | Self::Codex { bot_id, .. } => bot_id,
        }
    }

    fn strategies(&self) -> &[Strategy] {
        match self {
            Self::Offline { strategy_keys, .. } => strategy_keys,
            _ => &[],
        }
    }
}

pub(super) fn frozen(input: &Value) -> ApiResult<Option<Comparison>> {
    match input.get("comparison") {
        Some(value) if !value.is_null() => Comparison::parse(value).map(Some),
        _ => Ok(None),
    }
}

pub(super) fn invalid(message: &str) -> ApiError {
    ApiError::new("COMPARISON_TARGET_INVALID", message)
}

pub(super) struct Dispatch<'a> {
    pub bot_id: &'a str,
    pub item_id: Option<String>,
    pub model_key: Option<String>,
}

pub(super) fn model_key(strategy: Strategy) -> String {
    format!("offline:{}", strategy.key())
}

pub(super) fn task<'a>(
    bot_id: &'a str,
    item_id: Option<&str>,
    comparison: Option<&Comparison>,
) -> Vec<Dispatch<'a>> {
    match comparison.filter(|c| c.bot_id() == bot_id) {
        Some(Comparison::Codex { models, .. }) => models
            .iter()
            .map(|model| {
                let key = format!("codex:{model}");
                Dispatch {
                    bot_id,
                    item_id: item_id.map(|id| format!("{id}:{key}")),
                    model_key: Some(key),
                }
            })
            .collect(),
        Some(c) => c
            .strategies()
            .iter()
            .map(|&strategy| {
                let model_key = model_key(strategy);
                Dispatch {
                    bot_id,
                    item_id: item_id.map(|item| format!("{item}:{model_key}")),
                    model_key: Some(model_key),
                }
            })
            .collect(),
        None => vec![Dispatch {
            bot_id,
            item_id: item_id.map(str::to_owned),
            model_key: None,
        }],
    }
}

pub(super) fn strategy(
    comparison: Option<&Comparison>,
    bot: &str,
    key: Option<&str>,
) -> ApiResult<Option<Strategy>> {
    let no_binding = || invalid("派发与已冻结的离线对比方案不一致。");
    match (comparison.filter(|c| c.bot_id() == bot), key) {
        (None, None) => Ok(None),
        (Some(Comparison::Codex { models, .. }), Some(key))
            if models.iter().any(|m| key.strip_prefix("codex:") == Some(m)) =>
        {
            Ok(None)
        }
        (Some(c), Some(key)) => c
            .strategies()
            .iter()
            .copied()
            .find(|&strategy| model_key(strategy) == key)
            .map(Some)
            .ok_or_else(no_binding),
        _ => Err(no_binding()),
    }
}

pub(super) fn check_conflicts(
    tx: &Transaction<'_>,
    exclude_turn: Option<&str>,
    targets: &[String],
    incoming: Option<&Comparison>,
) -> ApiResult<()> {
    if targets.is_empty() {
        return Ok(());
    }
    let mut stmt = tx.prepare_cached(
        "SELECT d.phase, d.root_bot_id, d.model_key, t.input_snapshot_json,
                COALESCE(json_extract(t.config_snapshot_json,'$.mode')=?3,0)
         FROM swarm_turn_dispatches d JOIN swarm_group_turns t ON t.id=d.turn_id
         WHERE d.dispatch_state IN ('queued','starting','accepted','unknown')
           AND d.phase IN ('planner','member') AND (?1 IS NULL OR t.id<>?1)
           AND (d.phase='planner' OR d.root_bot_id IN (SELECT value FROM json_each(?2)))",
    )?;
    let mut rows = stmt.query(params![
        exclude_turn,
        json!(targets).to_string(),
        crate::workbench::ledger::MODE
    ])?;
    while let Some(row) = rows.next()? {
        let phase: String = row.get(0)?;
        let key: Option<String> = row.get(2)?;
        let existing = if phase == "planner" || key.is_some() {
            frozen(&snapshot_json(&row.get::<_, String>(3)?)?)?
        } else {
            None
        };
        let bot: String = if phase == "planner" {
            // A pending planner reserves its explicit comparison target before publishing.
            match &existing {
                Some(c) if targets.iter().any(|id| id == c.bot_id()) => c.bot_id().into(),
                _ => continue,
            }
        } else {
            row.get(1)?
        };
        // workbench.v2 dispatches store raw model names, not offline comparison keys.
        if key.is_some() && !row.get::<_, bool>(4)? {
            strategy(existing.as_ref(), &bot, key.as_deref())?;
        }
        if existing.as_ref() != incoming.filter(|c| c.bot_id() == bot) {
            return Err(ApiError::new(
                "COMPARISON_TASK_CONFLICT",
                format!("Bot {bot} 有其他未收口任务，不能并行使用不同的对比配置。"),
            ));
        }
    }
    Ok(())
}

pub(super) fn plan_binds(
    comparison: Option<&Comparison>,
    item_id: Option<&str>,
    items: &[PlanItem],
) -> bool {
    match (comparison, item_id) {
        (None, None) => true,
        (Some(c), Some(id)) => {
            let mut matching = items.iter().filter(|item| item.bot_id == c.bot_id());
            matching.next().is_some_and(|item| item.item_id == id) && matching.next().is_none()
        }
        _ => false,
    }
}

pub(super) fn authorize_peer(
    is_root_planner: bool,
    allowed: bool,
    parent_depth: usize,
    item: &PlanItem,
) -> ApiResult<()> {
    // This checks the public first-level plan. Nested consultations are checked in live::Team.
    if !is_root_planner
        || !allowed
        || parent_depth != 0
        || parent_depth
            .checked_add(1)
            .is_none_or(|depth| depth > PEER_DEPTH_DEFAULT.min(PEER_DEPTH_LIMIT))
    {
        return Err(ApiError::new(
            "PLAN_INVALID",
            "计划超出当轮 Peer 授权范围，未派发成员。",
        ));
    }
    let size = serde_json::to_vec(item)
        .map_err(|_| ApiError::new("PLAN_INVALID", "无法编码 Peer 交接。"))?
        .len();
    if size > PEER_HANDOFF_BYTES {
        return Err(ApiError::new(
            "PLAN_INVALID",
            "Peer 交接超过 8192 个 UTF-8 字节，未派发成员。",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_requires_root_and_current_scope_and_bounds_entire_handoff() {
        let mut item = PlanItem {
            item_id: "item-1".into(),
            bot_id: "notes".into(),
            summary: "整理".into(),
            task: "资料".into(),
        };
        assert!(authorize_peer(true, true, 0, &item).is_ok());
        for (root, allowed, depth) in [
            (false, true, 0),
            (true, false, 0),
            (true, true, 1),
            (true, true, 3),
            (true, true, 5),
        ] {
            assert_eq!(
                authorize_peer(root, allowed, depth, &item)
                    .unwrap_err()
                    .code,
                "PLAN_INVALID"
            );
        }
        let exact = PEER_HANDOFF_BYTES - serde_json::to_vec(&item).unwrap().len();
        item.task.push_str(&"a".repeat(exact));
        assert!(authorize_peer(true, true, 0, &item).is_ok());
        item.task.push('字');
        assert_eq!(
            authorize_peer(true, true, 0, &item).unwrap_err().code,
            "PLAN_INVALID"
        );
    }
}
