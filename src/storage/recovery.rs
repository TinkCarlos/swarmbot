//! Recovery advances a member's existing dispatch and leaves all prior runs immutable.
use super::*;
use crate::admin::PERMISSIONS;
use serde::Serialize;

pub(crate) const RECOVERABLE_REASON: &str = "OFFLINE_RECOVERABLE_FAILURE";
pub(super) fn retryable(code: &str) -> bool {
    matches!(
        code,
        RECOVERABLE_REASON | crate::agent::RETRY | crate::agent::UNAVAILABLE
    )
}
const WAITING: &str = "MEMBER_RECOVERY_REQUIRED";
const AUTO_DECIDED: &str = "dispatch.recovery.auto_decided";

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Policy {
    permission_mode: String,
    seatbelt_profile: Option<String>,
    max_total_tokens: Option<u64>,
    fallback_bot_ids: Vec<String>,
}
type Policies = BTreeMap<String, Policy>;

fn policies(dir: &Path) -> ApiResult<Policies> {
    let details = crate::admin::load_details(dir)?;
    Ok(details
        .into_iter()
        .map(|(id, d)| {
            (
                id,
                Policy {
                    permission_mode: d.permission_mode,
                    seatbelt_profile: d.seatbelt_profile,
                    max_total_tokens: d.max_total_tokens,
                    fallback_bot_ids: d.fallback_bot_ids,
                },
            )
        })
        .collect())
}

fn default_policy() -> Policy {
    Policy {
        permission_mode: "chat".into(),
        seatbelt_profile: None,
        max_total_tokens: None,
        fallback_bot_ids: Vec::new(),
    }
}

pub(super) fn freeze_policy(dir: &Path, members: &[&BotEntry]) -> ApiResult<Value> {
    let mut live = policies(dir)?;
    Ok(json!(members
        .iter()
        .map(|bot| {
            (
                bot.id.clone(),
                live.remove(&bot.id).unwrap_or_else(default_policy),
            )
        })
        .collect::<Policies>()))
}

fn no_elevation(candidate: &Policy, ceiling: &Policy) -> bool {
    fn rank(policy: &Policy) -> Option<(usize, u8, u64)> {
        let permission = PERMISSIONS
            .iter()
            .position(|p| *p == policy.permission_mode)?;
        let seatbelt = match policy.seatbelt_profile.as_deref() {
            Some("read_only") => 0,
            Some("workspace_write") => 1,
            None | Some("off") => 2,
            _ => return None,
        };
        Some((
            permission,
            seatbelt,
            policy.max_total_tokens.unwrap_or(u64::MAX),
        ))
    }
    matches!((rank(candidate), rank(ceiling)), (Some((cp, cs, ct)), Some((p, s, t)))
        if cp <= p && cs <= s && ct <= t)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FrozenRecovery {
    mode: String,
    #[serde(default)]
    recovery_policy: Policies,
}

pub(super) struct FailedRun {
    pub(super) run_id: String,
    pub(super) root_run_id: String,
    pub(super) slot_epoch: i64,
    root_bot: String,
    bot_id: String,
    dispatch_id: String,
    current: bool,
    comparison: bool,
    admitted_epoch: i64,
    pub(super) receipt: RunReceipt,
}

fn failures(conn: &Connection, turn_id: &str) -> ApiResult<Vec<FailedRun>> {
    let mut stmt = conn.prepare(
        "SELECT r.run_id,r.root_run_id,COALESCE(r.slot_epoch,1),root.bot_id,r.bot_id,d.id,
                COALESCE(d.receipt_id=r.run_id AND d.dispatch_state='settled' AND
                   d.observed_epoch=r.admitted_epoch AND t.cancel_epoch=r.admitted_epoch AND t.stop_id IS NULL,0),
                r.admitted_epoch,r.terminal_receipt_json,r.drain_receipt_json,r.process_identity_json,t.execution_id,d.model_key IS NOT NULL
         FROM swarm_turn_dispatches d
         JOIN swarm_group_turns t ON t.id=d.turn_id
         JOIN swarm_turn_runs r ON r.turn_id=d.turn_id AND r.dispatch_id=d.id
         JOIN swarm_turn_runs root ON root.run_id=r.root_run_id AND root.dispatch_id=d.id AND root.turn_id=d.turn_id
         WHERE d.turn_id=?1 AND d.phase='member' AND (d.model_key IS NULL OR d.model_key LIKE 'codex:%')
           AND r.terminal_receipt_json IS NOT NULL AND r.drain_receipt_json IS NOT NULL
           AND r.process_identity_json IS NOT NULL
         ORDER BY d.plan_order,COALESCE(r.slot_epoch,1)",
    )?;
    let mut rows = stmt.query([turn_id])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let receipt: RunReceipt = snapshot_json(&row.get::<_, String>(8)?)?;
        if receipt.status != "failed" {
            continue;
        }
        let drain: DrainReceipt = snapshot_json(&row.get::<_, String>(9)?)?;
        let identity: ProcessIdentityRecord = snapshot_json(&row.get::<_, String>(10)?)?;
        let execution: String = row.get(11)?;
        let run_id: String = row.get(0)?;
        let dispatch_id: String = row.get(5)?;
        let admitted_epoch = row.get::<_, i64>(7)?;
        if receipt.v == PROTOCOL_VERSION
            && drain.v == PROTOCOL_VERSION
            && receipt.run_id == run_id
            && drain.run_id == run_id
            && receipt.dispatch_id == dispatch_id
            && receipt.execution_id == execution
            && drain.execution_id == execution
            && receipt.attempt_epoch == admitted_epoch
            && drain.attempt_epoch == admitted_epoch
            && drain.stop_id.is_none()
            && drain.verdict == "tree_exited"
            && identity.stage == "accepted"
            && drain.owner_boot_id == identity.owner_boot_id
            && identity.job.is_some()
            && identity.leaf.is_some()
        {
            result.push(FailedRun {
                run_id,
                root_run_id: row.get(1)?,
                slot_epoch: row.get(2)?,
                root_bot: row.get(3)?,
                bot_id: row.get(4)?,
                dispatch_id,
                current: row.get(6)?,
                comparison: row.get(12)?,
                admitted_epoch,
                receipt,
            });
        }
    }
    Ok(result)
}

pub(super) fn verify_receipt(
    tx: &Transaction<'_>,
    dir: &Path,
    claimed: &ClaimedRun,
    receipt: &RunReceipt,
    drain: &DrainReceipt,
    allow_stub: bool,
) -> ApiResult<()> {
    let identity: Option<String> = tx
        .query_row(
            "SELECT r.process_identity_json FROM swarm_turn_runs r
         JOIN swarm_turn_dispatches d ON d.id=r.dispatch_id AND d.turn_id=r.turn_id
         WHERE r.run_id=?1 AND r.bot_id=?2 AND d.phase='member' AND (d.model_key IS NULL OR d.model_key LIKE 'codex:%')",
            params![claimed.run_id, claimed.bot_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    if (allow_stub || crate::agent::binary().is_some()) && receipt.status == "failed" {
        if let Some(raw) = identity {
            let record: ProcessIdentityRecord = snapshot_json(&raw)?;
            if record.stage == "accepted"
                && record.job.is_some()
                && record.leaf.is_some()
                && validate_cleanup_witness(dir, &claimed.run_id, &raw, &drain.owner_boot_id)
                    .as_deref()
                    == Some("tree_exited")
            {
                return Ok(());
            }
        }
    }
    Err(ApiError::new(
        "STATE_CONFLICT",
        "缺少可核实的成员故障与进程出清证据。",
    ))
}

pub(super) const BACKOFF_MS: i64 = 5000;
// Derive a durable cool-down from the exact prior receipt, including after daemon restart.
impl Storage {
    pub(crate) fn retry_delay(&self, dispatch: &str) -> ApiResult<Duration> {
        let finished: Option<i64> = self.conn.query_row(
            "SELECT json_extract(r.terminal_receipt_json,'$.finishedAtMs') FROM swarm_turn_dispatches d
             JOIN swarm_turn_runs r ON r.run_id=d.receipt_id AND r.dispatch_id=d.id
             WHERE d.id=?1 AND d.dispatch_state='queued' AND json_extract(r.terminal_receipt_json,'$.reasonCode')=?2",
            params![dispatch,crate::agent::RETRY],|r|r.get(0)).optional()?;
        let remaining = finished.map_or(0, |end| {
            end.saturating_add(BACKOFF_MS)
                .saturating_sub(now_ms())
                .clamp(0, BACKOFF_MS)
        });
        Ok(Duration::from_millis(remaining as u64))
    }
}

/// Queued replacement retains the prior receipt until StartAccepted, including across a daemon restart.
pub(super) fn queued_parent(conn: &Connection, dispatch: &str) -> ApiResult<Option<FailedRun>> {
    let row = conn.query_row(
        "SELECT turn_id,receipt_id,observed_epoch FROM swarm_turn_dispatches
         WHERE id=?1 AND dispatch_state='queued' AND phase='member' AND (model_key IS NULL OR model_key LIKE 'codex:%') AND receipt_id IS NOT NULL
           AND receipt_id=(SELECT r.run_id FROM swarm_turn_runs r
               WHERE r.turn_id=swarm_turn_dispatches.turn_id AND r.dispatch_id=?1
               ORDER BY COALESCE(r.slot_epoch,1) DESC LIMIT 1)",
        [dispatch], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)),
    ).optional()?;
    let Some((turn, parent, epoch)) = row else {
        return Ok(None);
    };
    Ok(failures(conn, &turn)?
        .into_iter()
        .rev()
        .find(|r| r.dispatch_id == dispatch)
        .filter(|r| {
            r.run_id == parent
                && r.admitted_epoch == epoch
                && r.slot_epoch < i64::MAX
                && retryable(&r.receipt.reason_code)
        }))
}

struct Eligibility<'a> {
    dir: &'a Path,
    conn: &'a Connection,
    bots: &'a HashMap<String, BotEntry>,
    group: GroupView,
    frozen: FrozenRecovery,
    live: Policies,
    allow_stub: bool,
}

impl<'a> Eligibility<'a> {
    fn load(
        conn: &'a Connection,
        dir: &'a Path,
        group_id: &str,
        turn_id: &str,
        bots: &'a HashMap<String, BotEntry>,
        allow_stub: bool,
    ) -> ApiResult<Self> {
        let group = load_active_group(conn, group_id)?
            .ok_or_else(|| ApiError::new("NOT_FOUND", "群组不存在或已删除。"))?;
        let raw = conn
            .query_row(
                "SELECT config_snapshot_json FROM swarm_group_turns WHERE id=?1 AND group_id=?2",
                params![turn_id, group_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .ok_or_else(|| ApiError::new("NOT_FOUND", "该群没有指定轮次。"))?;
        Ok(Self {
            dir,
            conn,
            bots,
            group,
            frozen: snapshot_json(&raw)?,
            live: policies(dir)?,
            allow_stub,
        })
    }

    fn live_member(&self, bot: &str) -> bool {
        self.group.member_bot_ids.iter().any(|id| id == bot)
            && check_live_bot_execution_policy(self.bots, bot, self.allow_stub).is_ok()
    }

    fn live_fallback(&self, failed: &FailedRun, bot: &str) -> bool {
        self.live_member(&failed.bot_id)
            && self
                .live
                .get(&failed.bot_id)
                .is_some_and(|p| p.fallback_bot_ids.iter().any(|id| id == bot))
    }

    fn allows(&self, failed: &FailedRun, bot: &str) -> ApiResult<bool> {
        if (failed.comparison && bot != failed.root_bot)
            || !self.live_member(bot)
            || !match self.frozen.mode.as_str() {
                "readonly_offline_stub" => self.bots[bot].agent == OFFLINE_STUB_AGENT,
                crate::agent::MODE => {
                    self.bots[bot].agent == "codex"
                        && live::member_permitted(self.conn, self.dir, &failed.dispatch_id, bot)?
                }
                _ => false,
            }
        {
            return Ok(false);
        }
        let frozen = &self.frozen.recovery_policy;
        let (Some(target), Some(root), Some(last)) = (
            frozen.get(bot),
            frozen.get(&failed.root_bot),
            frozen.get(&failed.bot_id),
        ) else {
            return Ok(false);
        };
        let default = default_policy();
        let live = self.live.get(bot).unwrap_or(&default);
        let previous = [failed.root_bot.as_str(), failed.bot_id.as_str()];
        if !no_elevation(target, root)
            || !no_elevation(target, last)
            || !no_elevation(live, target)
            || previous
                .iter()
                .any(|id| !no_elevation(live, self.live.get(*id).unwrap_or(&default)))
        {
            return Ok(false);
        }
        let comparing = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM swarm_turn_dispatches
             WHERE root_bot_id=?1 AND id<>?2 AND (model_key IS NOT NULL OR ?3)
               AND dispatch_state IN ('queued','starting','accepted','unknown'))",
            params![bot, failed.dispatch_id, failed.comparison],
            |r| r.get::<_, bool>(0),
        )?;
        Ok(!comparing)
    }
}

pub(super) fn replacement_permitted(
    conn: &Connection,
    dir: &Path,
    claimed: &ClaimedRun,
    bots: &HashMap<String, BotEntry>,
    allow_stub: bool,
) -> ApiResult<bool> {
    let parent: Option<String> = conn.query_row(
        "SELECT parent_run_id FROM swarm_turn_runs WHERE run_id=?1",
        [&claimed.run_id],
        |r| r.get(0),
    )?;
    let Some(parent) = parent else {
        return Ok(true);
    };
    let Some(failed) = failures(conn, &claimed.turn_id)?
        .into_iter()
        .find(|r| r.run_id == parent)
    else {
        return Ok(false);
    };
    settings::check_submit(dir)?;
    let eligibility = Eligibility::load(conn, dir, &claimed.group_id, &claimed.turn_id, bots, allow_stub)?;
    let automatic: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_audit_logs WHERE target_type='run' AND target_id=?1
             AND action=?2 AND outcome='ok')",
        params![parent, AUTO_DECIDED],
        |r| r.get(0),
    )?;
    Ok(
        (!automatic || eligibility.live_fallback(&failed, &claimed.bot_id))
            && eligibility.allows(&failed, &claimed.bot_id)?,
    )
}

fn queue(
    tx: &Transaction<'_>,
    failed: &FailedRun,
    turn_id: &str,
    bot: &str,
    now: i64,
) -> ApiResult<()> {
    let updated = tx.execute(
        "UPDATE swarm_turn_dispatches SET dispatch_state='queued',root_bot_id=?4,updated_at_ms=?5
         WHERE id=?1 AND turn_id=?2 AND receipt_id=?3 AND dispatch_state='settled'
           AND phase='member' AND (model_key IS NULL OR (model_key LIKE 'codex:%' AND root_bot_id=?4)) AND observed_epoch=?6
           AND EXISTS (SELECT 1 FROM swarm_turn_runs r WHERE r.run_id=?3 AND r.dispatch_id=?1
                AND r.turn_id=?2 AND COALESCE(r.slot_epoch,1)=?7 AND r.admitted_epoch=?6
                AND NOT EXISTS (SELECT 1 FROM swarm_turn_runs newer WHERE newer.turn_id=?2
                    AND newer.dispatch_id=?1 AND COALESCE(newer.slot_epoch,1)>?7))
           AND EXISTS (SELECT 1 FROM swarm_group_turns t WHERE t.id=?2 AND t.cancel_epoch=?6
                AND t.stop_id IS NULL AND (t.status='running' OR (t.status='waiting_user' AND t.error_code=?8)))
           AND NOT EXISTS (SELECT 1 FROM swarm_turn_dispatches other WHERE other.turn_id=?2
                AND (other.dispatch_state!='settled' OR other.phase='summary'))",
        params![failed.dispatch_id, turn_id, failed.run_id, bot, now, failed.admitted_epoch, failed.slot_epoch, WAITING],
    )?;
    if updated != 1 {
        return Err(ApiError::new(
            "STATE_CONFLICT",
            "原槽位已变化、未出清或本轮已停止。",
        ));
    }
    Ok(())
}

fn check_capacity(
    tx: &Transaction<'_>,
    dir: &Path,
    failed: &FailedRun,
    turn_id: &str,
    bot: &str,
) -> ApiResult<()> {
    settings::check_submit(dir)?;
    if !has_queue_capacity(tx, 1)? {
        return Err(ApiError::new("BUSY", "执行队列已满。"));
    }
    let target = [bot.to_owned()];
    settings::check_capacity(tx, dir, &target)?;
    // A comparison replacement reuses its own reserved bot; others must not hit another turn's reservation.
    if failed.comparison {
        return Ok(());
    }
    comparison::check_conflicts(tx, Some(turn_id), &target, None)
}

/// Runs only after all siblings have settled; never queues planner or summary here.
pub(super) fn advance(
    dir: &Path,
    tx: &Transaction<'_>,
    claimed: &ClaimedRun,
    bots: Option<&HashMap<String, BotEntry>>,
    allow_stub: bool,
    now: i64,
) -> ApiResult<Option<Vec<String>>> {
    let pending: Vec<_> = failures(tx, &claimed.turn_id)?
        .into_iter()
        .filter(|r| r.current && retryable(&r.receipt.reason_code))
        .collect();
    if pending.is_empty() {
        return Ok(None);
    }
    // Unreadable or revoked policy must not undo the terminal receipt.
    let eligibility = bots.and_then(|bots| {
        Eligibility::load(tx, dir, &claimed.group_id, &claimed.turn_id, bots, allow_stub).ok()
    });
    for failure in pending
        .iter()
        .filter(|r| !r.comparison && r.slot_epoch == 1 && retryable(&r.receipt.reason_code))
    {
        let decided: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM swarm_audit_logs WHERE target_type='run' AND target_id=?2 AND action=?1)",
            params![AUTO_DECIDED, failure.run_id], |r| r.get(0),
        )?;
        if decided {
            continue;
        }
        let mut next = None;
        if let Some(policy) = eligibility.as_ref() {
            if let Some(frozen) = policy.frozen.recovery_policy.get(&failure.bot_id) {
                for candidate in &frozen.fallback_bot_ids {
                    if candidate != &failure.bot_id
                        && policy.live_fallback(failure, candidate)
                        && policy.allows(failure, candidate)?
                        && check_capacity(tx, dir, failure, &claimed.turn_id, candidate).is_ok()
                    {
                        queue(tx, failure, &claimed.turn_id, candidate, now)?;
                        next = Some(candidate);
                        break;
                    }
                }
            }
        }
        insert_audit_tx(
            tx,
            &AuditEntry {
                actor_source: "system",
                actor_user: "runtime",
                request_id: &new_uuid(),
                action: AUTO_DECIDED,
                target_type: "run",
                target_id: Some(&failure.run_id),
                outcome: if next.is_some() { "ok" } else { "denied" },
                error_code: None,
                summary: json!({"turnId": claimed.turn_id, "dispatchId": failure.dispatch_id, "replacementBotId": next}),
            },
        )?;
        if next.is_some() {
            return Ok(Some(vec![failure.dispatch_id.clone()]));
        }
    }
    close_turn(
        tx,
        claimed,
        "waiting_user",
        None,
        Some((
            WAITING,
            "成员故障已确认，已保留兄弟成果；请查看失败报告或替换该槽位。",
        )),
        now,
    )?;
    Ok(Some(Vec::new()))
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadFailureReportsReq {
    pub group_id: String,
    pub turn_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplaceRunReq {
    pub group_id: String,
    pub turn_id: String,
    pub run_id: String,
    pub bot_id: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureReport {
    pub run_id: String,
    pub dispatch_id: String,
    pub bot_id: String,
    pub slot_id: String,
    pub slot_epoch: i64,
    pub classification: &'static str,
    pub reason: String,
    pub completed_steps: u32,
    pub touched_files: Vec<String>,
    pub suggested_action: &'static str,
    pub replacement_candidates: Vec<String>,
}

fn report(failed: FailedRun, replacement_candidates: Vec<String>) -> FailureReport {
    let suggested_action = if !replacement_candidates.is_empty() {
        "选择合格成员替换该槽位。"
    } else {
        "查看该次失败与兄弟成果；该次运行目前不可替换。"
    };
    FailureReport {
        run_id: failed.run_id,
        bot_id: failed.bot_id,
        slot_id: failed.dispatch_id.clone(),
        dispatch_id: failed.dispatch_id,
        slot_epoch: failed.slot_epoch,
        classification: if retryable(&failed.receipt.reason_code) {
            "recoverable"
        } else {
            "non_recoverable"
        },
        reason: failed.receipt.summary.unwrap_or(failed.receipt.reason_code),
        completed_steps: 0,
        touched_files: Vec::new(),
        suggested_action,
        replacement_candidates,
    }
}

pub(super) fn persist_report(tx: &Transaction<'_>, claimed: &ClaimedRun) -> ApiResult<()> {
    if let Some(failed) = failures(tx, &claimed.turn_id)?
        .into_iter()
        .find(|r| r.run_id == claimed.run_id)
    {
        tx.execute(
            "UPDATE swarm_group_messages SET failure_report_json=?3 WHERE group_id=?1 AND run_id=?2 AND msg_kind='progress'",
            params![claimed.group_id, claimed.run_id, json!(report(failed, Vec::new())).to_string()],
        )?;
    }
    Ok(())
}

fn ready_for_manual(conn: &Connection, group_id: &str, turn_id: &str) -> ApiResult<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_group_turns t
         WHERE t.id=?1 AND t.group_id=?2 AND t.status='waiting_user' AND t.error_code=?3 AND t.stop_id IS NULL
           AND NOT EXISTS (SELECT 1 FROM swarm_turn_dispatches d WHERE d.turn_id=t.id
               AND (d.dispatch_state!='settled' OR d.phase='summary')))",
        params![turn_id, group_id, WAITING], |r| r.get(0),
    )?)
}

impl Storage {
    pub fn read_failure_reports(
        &self,
        req: &ReadFailureReportsReq,
        allow_stub: bool,
    ) -> ApiResult<Vec<FailureReport>> {
        if crate::workbench::ledger::is_turn(&self.conn,&req.group_id,&req.turn_id)? {
            return crate::workbench::ledger::failure_reports(&self.conn,&req.group_id,&req.turn_id);
        }
        let found: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM swarm_group_turns t JOIN swarm_groups g ON g.id=t.group_id AND g.status='active' WHERE t.id=?1 AND g.id=?2)",
            params![req.turn_id, req.group_id],
            |r| r.get(0),
        )?;
        if !found {
            return Err(ApiError::new("NOT_FOUND", "该群没有指定轮次。"));
        }
        let bots = load_bots(&self.data_dir).ok();
        let eligibility = if (allow_stub || crate::agent::binary().is_some())
            && settings::check_submit(&self.data_dir).is_ok()
            && ready_for_manual(&self.conn, &req.group_id, &req.turn_id)?
        {
            bots.as_ref().and_then(|bots| {
                Eligibility::load(
                    &self.conn,
                    &self.data_dir,
                    &req.group_id,
                    &req.turn_id,
                    bots,
                    allow_stub,
                )
                .ok()
            })
        } else {
            None
        };
        failures(&self.conn, &req.turn_id)?
            .into_iter()
            .map(|failed| {
                let recoverable = retryable(&failed.receipt.reason_code);
                let mut candidates = Vec::new();
                if let Some(policy) = eligibility
                    .as_ref()
                    .filter(|_| failed.current && recoverable)
                {
                    for bot in &policy.group.member_bot_ids {
                        if policy.allows(&failed, bot)? {
                            candidates.push(bot.clone());
                        }
                    }
                }
                Ok(report(failed, candidates))
            })
            .collect()
    }

    pub(crate) fn fault_target(&self, claimed: &ClaimedRun) -> ApiResult<bool> {
        Ok(self.conn.query_row(
            "SELECT phase='member' AND (model_key IS NULL OR model_key LIKE 'codex:%') FROM swarm_turn_dispatches WHERE id=?1",
            [&claimed.dispatch_id],
            |r| r.get(0),
        )?)
    }

    pub fn replace_run(
        &mut self,
        request_id: &str,
        actor_id: &str,
        req: &ReplaceRunReq,
        allow_stub: bool,
    ) -> ApiResult<ReplaceRunResp> {
        if !allow_stub && crate::agent::binary().is_none() {
            return Err(ApiError::new(
                "EXECUTION_GUARD_UNAVAILABLE",
                "未启用受控执行引擎，不能替换运行。",
            ));
        }
        let bots = load_bots(&self.data_dir)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let eligibility =
            Eligibility::load(&tx, &self.data_dir, &req.group_id, &req.turn_id, &bots, allow_stub)?;
        if !ready_for_manual(&tx, &req.group_id, &req.turn_id)? {
            return Err(ApiError::new(
                "STATE_CONFLICT",
                "本轮未处于可手动恢复状态。",
            ));
        }
        let failed = failures(&tx, &req.turn_id)?
            .into_iter()
            .find(|r| {
                r.run_id == req.run_id
                    && r.current
                    && r.slot_epoch < i64::MAX
                    && retryable(&r.receipt.reason_code)
            })
            .ok_or_else(|| {
                ApiError::new("STATE_CONFLICT", "该成员并非当前已出清的可恢复失败运行。")
            })?;
        if !eligibility.allows(&failed, &req.bot_id)? {
            return Err(ApiError::new(
                "POLICY_REVOKED",
                "目标不是轮次冻结且当前仍合格的同群成员。",
            ));
        }
        check_capacity(&tx, &self.data_dir, &failed, &req.turn_id, &req.bot_id)?;
        let now = now_ms();
        queue(&tx, &failed, &req.turn_id, &req.bot_id, now)?;
        tx.execute(
            "UPDATE swarm_group_turns SET status='running',error_code=NULL,error_message=NULL,updated_at_ms=?2
             WHERE id=?1", params![req.turn_id, now],
        )?;
        insert_audit_tx(
            &tx,
            &AuditEntry {
                actor_source: "desktop",
                actor_user: actor_id,
                request_id,
                action: "dispatch.recovery.manual",
                target_type: "run",
                target_id: Some(&req.run_id),
                outcome: "ok",
                error_code: None,
                summary: json!({"turnId": req.turn_id, "dispatchId": failed.dispatch_id, "replacementBotId": req.bot_id}),
            },
        )?;
        bump_group_revision_tx(&tx, &req.group_id, now)?;
        tx.commit()?;
        Ok(ReplaceRunResp {
            ok: true,
            turn_id: req.turn_id.clone(),
            dispatch_id: failed.dispatch_id,
            slot_epoch: failed.slot_epoch + 1,
        })
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceRunResp {
    pub ok: bool,
    pub turn_id: String,
    pub dispatch_id: String,
    pub slot_epoch: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_stub_false_denies_auto_advance_and_replacement_permitted() {
        let dir = PathBuf::from("/private/tmp")
            .join(format!("swarmbot-rec-unit-{}", &new_uuid()[..8]));
        fs::create_dir_all(&dir).unwrap();
        os_proc::set_mode(&dir, 0o700).unwrap();
        let bots_json = json!({"bots": [
            {"id":"lead","name":"lead","agent":OFFLINE_STUB_AGENT,"enabled":true},
            {"id":"root","name":"root","agent":OFFLINE_STUB_AGENT,"enabled":true},
            {"id":"backup","name":"backup","agent":OFFLINE_STUB_AGENT,"enabled":true}
        ]});
        fs::write(dir.join("bots.json"), bots_json.to_string()).unwrap();
        fs::write(
            dir.join("bot-details.json"),
            json!({"root":{"permissionMode":"chat","fallbackBotIds":["backup"]}}).to_string(),
        )
        .unwrap();
        let mut st = Storage::open(&dir).unwrap();
        let bots = load_bots(&dir).unwrap();
        let group = st
            .create_group(
                &new_uuid(),
                "owner",
                &CreateGroupReq {
                    name: "stub-gating".into(),
                    coordinator_bot_id: "lead".into(),
                    member_bot_ids: vec!["root".into(), "backup".into()],
                    workspace_ref: None,
                    default_multi_model_enabled: None,
                },
                &bots,
            )
            .unwrap()
            .group
            .id;
        let turn = st
            .submit_turn(
                &new_uuid(),
                "owner",
                &SubmitTurnReq {
                    group_id: group.clone(),
                    text: "检查".into(),
                    client_message_id: new_uuid(),
                    mentions: Some(vec!["root".into()]),
                    attachments: None,
                    comparison: None,
                },
                &bots,
                true,
            )
            .unwrap()
            .response
            .turn_id;
        let dispatch_id: String = st
            .conn
            .query_row(
                "SELECT id FROM swarm_turn_dispatches WHERE turn_id=?1",
                [&turn],
                |r| r.get(0),
            )
            .unwrap();
        let claimed = st.claim_dispatch(&dispatch_id).unwrap().unwrap();
        let boot = os_proc::boot_id().unwrap();
        let me = os_proc::own_identity().unwrap();
        let ident = ProcessIdentityRecord {
            v: PROTOCOL_VERSION,
            stage: "accepted".into(),
            owner_boot_id: boot.clone(),
            guard: me.clone(),
            job: Some(me.clone()),
            leaf: Some(me),
        };
        st.register_supervisor(&claimed, &ident).unwrap();
        assert!(st.commit_start_accepted(&claimed, &ident).unwrap());
        let receipt = RunReceipt {
            v: PROTOCOL_VERSION,
            execution_id: claimed.execution_id.clone(),
            dispatch_id: claimed.dispatch_id.clone(),
            run_id: claimed.run_id.clone(),
            attempt_epoch: claimed.admitted_epoch,
            status: "failed".into(),
            reason_code: RECOVERABLE_REASON.into(),
            exit_code: Some(1),
            finished_at_ms: now_ms(),
            summary: Some("failed".into()),
            output_ref: None,
        };
        let drain = DrainReceipt {
            v: PROTOCOL_VERSION,
            execution_id: claimed.execution_id.clone(),
            run_id: claimed.run_id.clone(),
            attempt_epoch: claimed.admitted_epoch,
            stop_id: None,
            verdict: "tree_exited".into(),
            observed_at_ms: now_ms(),
            owner_boot_id: boot,
        };
        st.conn
            .execute(
                "UPDATE swarm_turn_dispatches SET dispatch_state='settled' WHERE id=?1",
                [&dispatch_id],
            )
            .unwrap();
        st.conn
            .execute(
                "UPDATE swarm_turn_runs SET terminal_receipt_json=?2, drain_receipt_json=?3 WHERE run_id=?1",
                params![
                    claimed.run_id,
                    serde_json::to_string(&receipt).unwrap(),
                    serde_json::to_string(&drain).unwrap()
                ],
            )
            .unwrap();

        // 1. advance(..., allow_stub = false) must deny offline-stub auto fallback.
        {
            let tx = st
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .unwrap();
            let queued = advance(&dir, &tx, &claimed, Some(&bots), false, now_ms())
                .unwrap()
                .unwrap();
            assert!(queued.is_empty(), "allow_stub=false must not queue backup");
            let outcome: String = tx
                .query_row(
                    "SELECT outcome FROM swarm_audit_logs WHERE target_id=?1 AND action=?2",
                    params![claimed.run_id, AUTO_DECIDED],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(outcome, "denied");
            tx.rollback().unwrap();
        }

        // 2. advance(..., allow_stub = true) queues backup, and replacement_permitted honors allow_stub.
        {
            let tx = st
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .unwrap();
            let queued = advance(&dir, &tx, &claimed, Some(&bots), true, now_ms())
                .unwrap()
                .unwrap();
            assert_eq!(queued, vec![dispatch_id.clone()]);
            tx.commit().unwrap();
        }
        let next = st.claim_dispatch(&dispatch_id).unwrap().unwrap();
        assert_eq!(next.bot_id, "backup");
        assert!(!replacement_permitted(&st.conn, &dir, &next, &bots, false).unwrap());
        assert!(replacement_permitted(&st.conn, &dir, &next, &bots, true).unwrap());

        let _ = fs::remove_dir_all(&dir);
    }
}
