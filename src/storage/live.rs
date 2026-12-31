//! A consultation releases its slot while waiting. A fresh, fenced dispatch resumes the caller.
use super::*;
use crate::{admin::BotDetails, agent};
use serde::Serialize;

#[derive(Serialize, Deserialize)]
pub(super) struct Team {
    depth: usize,
    profiles: BTreeMap<String, (BotDetails, u64)>,
}
fn revoked() -> ApiError {
    ApiError::new("POLICY_REVOKED", "执行授权、协作链或模型配置已失效。")
}
pub(super) fn valid_model(s: &str) -> bool {
    s.starts_with("gpt-")
        && s.len() < 80
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
}
fn model(d: &BotDetails) -> &str {
    d.model.as_deref().unwrap_or(agent::DEFAULT_MODEL)
}
pub(super) fn freeze<'a>(
    dir: &Path,
    bots: impl Iterator<Item = &'a BotEntry>,
    compare: Option<&comparison::Comparison>,
) -> ApiResult<Team> {
    let details = crate::admin::load_details(dir)?;
    let mut profiles = BTreeMap::new();
    for bot in bots {
        if bot.agent != "codex" || bot.custom_command.is_some() {
            return Err(revoked());
        }
        let d = details.get(&bot.id).cloned().unwrap_or_default();
        if !valid_model(model(&d)) {
            return Err(ApiError::new(
                "MODEL_UNAVAILABLE",
                "需要受支持的订阅模型名。",
            ));
        }
        profiles.insert(
            bot.id.clone(),
            (d, crate::admin::write_epoch(dir, &bot.id)?),
        );
    }
    if let Some(c) = compare {
        let comparison::Comparison::Codex { bot_id, models } = c else {
            return Err(revoked());
        };
        let (d, _) = profiles.get(bot_id).ok_or_else(revoked)?;
        if !models.iter().any(|m| m == model(d))
            || models.iter().any(|m| {
                m != model(d)
                    && !d
                        .extra_models
                        .iter()
                        .any(|p| p.agent == "codex" && p.model.as_ref() == Some(m))
            })
        {
            return Err(comparison::invalid(
                "请使用目标成员的主模型及已配置的 Codex 附加模型。",
            ));
        }
    }
    Ok(Team {
        profiles,
        depth: agent::depth(),
    })
}
impl Team {
    pub(super) fn current(&self, dir: &Path, id: &str) -> ApiResult<&BotDetails> {
        let (d, epoch) = self.profiles.get(id).ok_or_else(revoked)?;
        let bots = load_bots(dir)?;
        if bots.get(id).is_none_or(|b| b.agent != "codex")
            || check_live_bot_execution_policy(&bots, id, false).is_err()
            || crate::admin::write_epoch(dir, id)? != *epoch
            || crate::admin::load_details(dir)?
                .remove(id)
                .unwrap_or_default()
                != *d
        {
            return Err(revoked());
        }
        Ok(d)
    }
    fn allows(&self, dir: &Path, stack: &[Frame], target: &str) -> ApiResult<bool> {
        let mut seen = BTreeSet::new();
        if stack.len() >= self.depth.min(agent::depth()) {
            return Ok(false);
        }
        for (i, frame) in stack.iter().enumerate() {
            let to = stack.get(i + 1).map_or(target, |f| &f.bot);
            if !seen.insert(&frame.bot)
                || !self
                    .current(dir, &frame.bot)?
                    .allowed_peer_ids
                    .iter()
                    .any(|b| b == to)
            {
                return Ok(false);
            }
        }
        Ok(!seen.iter().any(|b| b.as_str() == target) && self.current(dir, target).is_ok())
    }
}
#[derive(Serialize, Deserialize, Clone)]
struct Frame {
    bot: String,
    task: String,
}
#[derive(Serialize, Deserialize, Default)]
struct Link {
    stack: Vec<Frame>,
    task: String,
    reply: Option<String>,
}
fn link(conn: &Connection, turn: &str, item: Option<&str>) -> ApiResult<Option<Link>> {
    let Some(parent) =
        item.and_then(|s| s.strip_prefix("peer:").or_else(|| s.strip_prefix("back:")))
    else {
        return Ok(None);
    };
    let raw:String=conn.query_row("SELECT json_extract(telemetry_json,'$.next') FROM swarm_group_messages WHERE turn_id=?1 AND run_id=?2 AND msg_kind='progress'",params![turn,parent],|r|r.get(0))?;
    snapshot_json(&raw).map(Some)
}
fn team(conn: &Connection, turn: &str) -> ApiResult<Team> {
    let raw: String = conn.query_row(
        "SELECT json_extract(config_snapshot_json,'$.team') FROM swarm_group_turns WHERE id=?1",
        [turn],
        |r| r.get(0),
    )?;
    snapshot_json(&raw)
}
impl Team {
    fn allows_link(
        &self,
        conn: &Connection,
        dir: &Path,
        turn: &str,
        item: Option<&str>,
        next: &Link,
        bot: &str,
    ) -> ApiResult<bool> {
        let Some(parent) = item.and_then(|s| s.strip_prefix("back:")) else {
            return self.allows(dir, &next.stack, bot);
        };
        // The return stack no longer includes the sender. Recheck the original edge before delivery.
        let sender:String=conn.query_row(
            "SELECT r.bot_id FROM swarm_turn_runs r JOIN swarm_turn_dispatches d ON d.id=r.dispatch_id AND d.turn_id=r.turn_id
             WHERE r.turn_id=?1 AND r.run_id=?2 AND d.receipt_id=r.run_id AND d.dispatch_state='settled' AND json_extract(r.terminal_receipt_json,'$.status')='completed'",
            params![turn,parent], |row|row.get(0))?;
        let mut stack = next.stack.clone();
        stack.push(Frame {
            bot: bot.into(),
            task: String::new(),
        });
        Ok(next.reply.is_some() && self.allows(dir, &stack, &sender)?)
    }
}

pub(super) fn member_permitted(
    conn: &Connection,
    dir: &Path,
    dispatch: &str,
    bot: &str,
) -> ApiResult<bool> {
    let (turn,item,writable,original):(String,Option<String>,bool,String)=conn.query_row(
        "SELECT t.id,d.plan_item_id,json_extract(t.config_snapshot_json,'$.artifacts') IS NOT NULL,r.bot_id
         FROM swarm_group_turns t JOIN swarm_turn_dispatches d ON t.id=d.turn_id
         JOIN swarm_turn_runs r ON r.dispatch_id=d.id AND r.turn_id=t.id AND r.root_run_id=r.run_id WHERE d.id=?1",
        [dispatch],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    if item.as_deref().is_some_and(|i| i.starts_with("back:")) && original != bot {
        return Ok(false);
    }
    let team = team(conn, &turn)?;
    let next = link(conn, &turn, item.as_deref())?.unwrap_or_default();
    if writable && next.stack.is_empty() && !conn.query_row("SELECT EXISTS(SELECT 1 FROM swarm_group_turns t,json_each(t.config_snapshot_json,'$.artifacts.writers') w WHERE t.id=?1 AND w.key=?2)",params![turn,bot],|r|r.get::<_,bool>(0))?{return Ok(false)}
    Ok(team
        .allows_link(conn, dir, &turn, item.as_deref(), &next, bot)
        .unwrap_or(false))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Question {
    bot_id: String,
    task: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Edit {
    pub path: String,
    pub content: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    #[serde(default)]
    text: String,
    #[serde(default)]
    edits: Vec<Edit>,
    peer: Option<Question>,
}

pub(crate) struct Prepared {
    pub task: agent::Task,
    pub writer: bool,
}
impl Storage {
    pub(crate) fn is_live(&self, c: &ClaimedRun) -> ApiResult<bool> {
        Ok(self.conn.query_row("SELECT json_extract(config_snapshot_json,'$.mode')=?2 FROM swarm_group_turns WHERE id=?1",params![c.turn_id,agent::MODE],|r|r.get(0))?)
    }
    pub(crate) fn agent_task(&self, c: &ClaimedRun) -> ApiResult<Prepared> {
        let (phase,key,item,input,plan,root):(String,Option<String>,Option<String>,String,Option<String>,String)=self.conn.query_row(
            "SELECT d.phase,d.model_key,d.plan_item_id,t.input_snapshot_json,t.plan_json,root.bot_id FROM swarm_turn_dispatches d JOIN swarm_group_turns t ON d.turn_id=t.id JOIN swarm_turn_runs r ON r.dispatch_id=d.id JOIN swarm_turn_runs root ON r.root_run_id=root.run_id AND root.dispatch_id=d.id WHERE t.id=?1 AND d.id=?2 AND r.run_id=?3 AND r.bot_id=?4",
            params![c.turn_id,c.dispatch_id,c.run_id,c.bot_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))?;
        let team = team(&self.conn, &c.turn_id)?;
        let d = team.current(&self.data_dir, &c.bot_id)?;
        let input: Value = snapshot_json(&input)?;
        let comparison = comparison::frozen(&input)?;
        let attachments = crate::attachments::parse(input.get("attachments"))?;
        let text = crate::attachments::task_text(
            input["text"].as_str().ok_or_else(revoked)?,
            &attachments,
        );
        let mut data =
            json!({"id":c.bot_id,"role":d.routing_prompt,"permission":d.permission_mode});
        let mut writer = false;
        let mut selected = model(d);
        let roles = |ids: Vec<&String>| {
            ids.into_iter()
                .map(|id| json!({"id":id,"role":team.profiles[id].0.routing_prompt}))
                .collect::<Vec<_>>()
        };
        match phase.as_str() {
            "planner" => {
                data["text"] = json!(text);
                let ids = team
                    .profiles
                    .keys()
                    .filter(|id| **id != c.bot_id && team.current(&self.data_dir, id).is_ok())
                    .collect();
                data["members"] = json!(roles(ids));
                data["comparisonBotId"] = json!(comparison.as_ref().map(|c| c.bot_id()));
            }
            "summary" => {
                data["text"] = json!(text);
                data["outcomes"] = json!(member_outcomes(&self.conn, &c.turn_id)?
                    .into_iter()
                    .map(|(id, ok, answer)| json!({"id":id,"ok":ok,"answer":bounded(answer)}))
                    .collect::<Vec<_>>());
            }
            "member" => {
                let mut link = link(&self.conn, &c.turn_id, item.as_deref())?.unwrap_or_default();
                if (item
                    .as_deref()
                    .is_some_and(|item| item.starts_with("back:"))
                    && root != c.bot_id)
                    || !team.allows_link(
                        &self.conn,
                        &self.data_dir,
                        &c.turn_id,
                        item.as_deref(),
                        &link,
                        &c.bot_id,
                    )?
                {
                    return Err(revoked());
                }
                if link.task.is_empty() {
                    comparison::strategy(comparison.as_ref(), &root, key.as_deref())?;
                    if let Some(key) = key.as_deref() {
                        selected = key.strip_prefix("codex:").ok_or_else(revoked)?;
                    }
                    link.task = original_task(
                        &text,
                        plan.as_deref(),
                        &root,
                        item.as_deref(),
                        key.as_deref(),
                        comparison.as_ref(),
                    )?;
                }
                writer = link.stack.is_empty();
                let mut ids = Vec::new();
                if plan.is_some() && link.reply.is_none() && key.is_none() {
                    link.stack.push(Frame {
                        bot: c.bot_id.clone(),
                        task: String::new(),
                    });
                    for id in &d.allowed_peer_ids {
                        if !comparison.as_ref().is_some_and(|v| v.bot_id() == id)
                            && team
                                .allows(&self.data_dir, &link.stack, id)
                                .unwrap_or(false)
                        {
                            ids.push(id)
                        }
                    }
                }
                if writer {
                    data["userRequest"] = json!(text);
                }
                data["task"] = json!(link.task);
                data["peers"] = json!(roles(ids));
                data["peerAnswer"] = json!(link.reply);
            }
            _ => return Err(revoked()),
        }
        Ok(Prepared {
            task: agent::Task {
                model: selected.into(),
                phase,
                input: data,
                budget: d.max_total_tokens,
            },
            writer,
        })
    }
}
fn original_task(
    text: &str,
    plan: Option<&str>,
    bot: &str,
    item: Option<&str>,
    key: Option<&str>,
    compare: Option<&comparison::Comparison>,
) -> ApiResult<String> {
    let Some(raw) = plan else {
        return if item.is_none() {
            Ok(text.into())
        } else {
            Err(revoked())
        };
    };
    let Some(Plan::Assign {
        items,
        comparison_plan_item_id,
        ..
    }) = Plan::parse(raw)
    else {
        return Err(revoked());
    };
    if !comparison::plan_binds(compare, comparison_plan_item_id.as_deref(), &items) {
        return Err(revoked());
    }
    let id = item.ok_or_else(revoked)?;
    let id = match key {
        Some(k) => id.strip_suffix(&format!(":{k}")).ok_or_else(revoked)?,
        None => id,
    };
    items
        .into_iter()
        .find(|it| it.item_id == id && it.bot_id == bot)
        .map(|it| it.task)
        .ok_or_else(revoked)
}
fn bounded(mut s: String) -> String {
    if s.len() > 7500 {
        s.truncate(s.floor_char_boundary(7500));
        s.push('…')
    }
    while json!({"peerAnswer":s}).to_string().len() > 8192 {
        s.truncate(s.floor_char_boundary(s.len() * 3 / 4))
    }
    s
}

#[test]
fn peer_budget_counts_the_serialized_utf8_envelope() {
    let original = include_str!("live.rs");
    assert!(original.len() > 8192);
    let answer = bounded(original.to_owned());
    assert!(!answer.is_empty() && original.starts_with(answer.trim_end_matches('…')));
    assert!(json!({"peerAnswer":answer}).to_string().len() <= 8192);
}

pub(crate) struct Completion {
    pub text: String,
    pub edits: Vec<Edit>,
    pub telemetry: Value,
}
impl Prepared {
    pub(crate) fn answer(&self, a: agent::Answer) -> ApiResult<Completion> {
        let invalid = || {
            ApiError::new(
                "AGENT_OUTPUT_INVALID",
                "响应格式、Peer 授权或交接长度无效。未执行。 ",
            )
        };
        if a.model != self.task.model
            || a.tokens == 0
            || self.task.budget.is_some_and(|n| a.tokens > n)
        {
            return Err(invalid());
        }
        let mut result = Completion {
            text: a.text,
            edits: Vec::new(),
            telemetry: json!({"model":a.model,"tokens":a.tokens}),
        };
        if self.task.phase == "member" {
            let m: Member = serde_json::from_str(&result.text).map_err(|_| invalid())?;
            if let Some(peer) = m.peer {
                if !m.edits.is_empty()
                    || !m.text.trim().is_empty()
                    || peer.task.trim().is_empty()
                    || !self.task.input["peers"]
                        .as_array()
                        .is_some_and(|peers| peers.iter().any(|v| v["id"] == peer.bot_id))
                {
                    return Err(invalid());
                }
                let request = json!({"botId":peer.bot_id,"task":peer.task});
                if request.to_string().len() > 8192 {
                    return Err(invalid());
                }
                result.text = format!("向 @{} 确认：{}", peer.bot_id, peer.task);
                result.telemetry["question"] = request;
                result.telemetry["assignment"] = self.task.input["task"].clone();
            } else {
                if m.text.trim().is_empty()
                    || (!m.edits.is_empty() && !self.task.input["files"].is_object())
                    || m.edits.len() > 32
                {
                    return Err(invalid());
                }
                result.text = m.text;
                result.edits = m.edits;
            }
        }
        Ok(result)
    }
}

pub(super) fn advance(
    tx: &Transaction<'_>,
    dir: &Path,
    c: &ClaimedRun,
    receipt: &RunReceipt,
    now: i64,
    mut meta: Value,
) -> ApiResult<Option<Vec<String>>> {
    let item: Option<String> = tx.query_row(
        "SELECT plan_item_id FROM swarm_turn_dispatches WHERE id=?1",
        [&c.dispatch_id],
        |r| r.get(0),
    )?;
    let mut stack = link(tx, &c.turn_id, item.as_deref())?
        .unwrap_or_default()
        .stack;
    let question = meta
        .get_mut("question")
        .map(Value::take)
        .map(serde_json::from_value::<Question>)
        .transpose()
        .map_err(|_| revoked())?;
    let next = if let Some(q) = question {
        stack.push(Frame {
            bot: c.bot_id.clone(),
            task: meta["assignment"]
                .take()
                .as_str()
                .ok_or_else(revoked)?
                .into(),
        });
        Some((
            "peer",
            q.bot_id,
            Link {
                stack,
                task: q.task,
                reply: None,
            },
        ))
    } else if let Some(parent) = stack.pop() {
        Some((
            "back",
            parent.bot,
            Link {
                stack,
                task: parent.task,
                reply: receipt.summary.clone().map(bounded),
            },
        ))
    } else {
        None
    };
    let mut queued = None;
    if let Some((kind, bot, link)) = next.filter(|_| receipt.status == "completed") {
        let team = team(tx, &c.turn_id)?;
        let allowed = team.allows(dir, &link.stack, &bot).unwrap_or(false)
            && team.current(dir, &c.bot_id).is_ok();
        let order: i64 = tx.query_row(
            "SELECT MAX(plan_order)+1 FROM swarm_turn_dispatches WHERE turn_id=?1",
            [&c.turn_id],
            |r| r.get(0),
        )?;
        let target = std::slice::from_ref(&bot);
        if !allowed
            || order > 64
            || !has_queue_capacity(tx, 1)?
            || settings::check_capacity(tx, dir, target).is_err()
            || comparison::check_conflicts(tx, Some(&c.turn_id), target, None).is_err()
        {
            tx.execute("UPDATE swarm_group_turns SET error_code='PEER_DENIED',error_message='协作权限已撤销或并发、深度超限。' WHERE id=?1",[&c.turn_id])?;
        } else {
            let id = new_uuid();
            tx.execute("INSERT INTO swarm_turn_dispatches(id,turn_id,plan_order,phase,plan_item_id,root_bot_id,dispatch_state,observed_epoch,updated_at_ms) VALUES(?1,?2,?3,'member',?4,?5,'queued',?6,?7)",params![id,c.turn_id,order,format!("{kind}:{}",c.run_id),bot,c.admitted_epoch,now])?;
            meta["next"] = json!(link);
            queued = Some(vec![id]);
        }
    }
    tx.execute("UPDATE swarm_group_messages SET sender_agent='codex',sender_model=?1,telemetry_json=?2 WHERE run_id=?3 AND msg_kind='progress'",params![meta["model"].as_str(),meta.to_string(),c.run_id])?;
    Ok(queued)
}
