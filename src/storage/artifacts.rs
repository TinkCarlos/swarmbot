//! Explicit file permissions for one offline export or a frozen live workspace scope.
use super::*;
use crate::workspace::{
    ObjectiveGate, PublishMode, RootFence, Workspace, WorkspaceError, WorkspacePolicy,
    WorkspaceReport, WorkspaceStatus,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Scope {
    pub paths: Vec<String>,
    pub policy: WorkspacePolicy,
}
#[derive(Serialize, Deserialize)]
pub(super) struct Grant {
    #[serde(default)]
    scope: Option<Scope>,
    binding: String,
    directory: String,
    epoch: String,
    writers: std::collections::BTreeMap<String, (Option<u64>, u64)>,
}
impl Grant {
    pub(super) fn set_scope(&mut self, scope: &Scope) -> ApiResult<()> {
        scope.policy.validate().map_err(failure)?;
        if scope.paths.is_empty()
            || scope.paths.len() > 32
            || scope.paths.iter().collect::<BTreeSet<_>>().len() != scope.paths.len()
            || scope
                .paths
                .iter()
                .any(|p| p.len() > 512 || !p.split('/').all(crate::attachments::safe_component))
        {
            return Err(ApiError::new(
                "INVALID_WORKSPACE_PLAN",
                "请选择 1–32 个安全的相对文件名。",
            ));
        }
        self.scope = Some(scope.clone());
        Ok(())
    }
}
pub(super) fn patch_scope(
    conn: &Connection,
    dir: &Path,
    group: &str,
    turn: &str,
    run: &str,
    ws: &Workspace,
) -> ApiResult<Scope> {
    let workbench = conn.query_row(
        "SELECT json_extract(config_snapshot_json,'$.mode')=?3 FROM swarm_group_turns WHERE id=?1 AND group_id=?2",
        params![turn,group,crate::workbench::ledger::MODE], |r| r.get::<_, Option<bool>>(0))?.unwrap_or(false);
    if workbench {
        let (raw, epoch, identity, original_budget, current_budget): (String,String,String,Option<u64>,Option<u64>) = conn.query_row(
            "SELECT json_extract(t.config_snapshot_json,'$.artifacts.scope'),json_extract(t.config_snapshot_json,'$.bindingEpoch'),
                json_extract(t.config_snapshot_json,'$.directoryIdentity'),json_extract(s.policy_json,'$.bot.maxTotalTokens'),json_extract(b.config_json,'$.maxTotalTokens')
             FROM swarm_group_turns t JOIN swarm_groups g ON g.id=t.group_id AND g.status='active'
             JOIN swarm_turn_runs r ON r.turn_id=t.id AND r.run_id=?3
             JOIN swarm_turn_dispatches d ON d.turn_id=t.id AND d.id=r.dispatch_id AND d.receipt_id=r.run_id
             JOIN swarm_slots s ON s.turn_id=t.id AND s.id=r.slot_id AND s.current_run_id=r.run_id AND s.epoch=r.slot_epoch
             JOIN swarm_trees tree ON tree.root_run_id=r.root_run_id AND tree.turn_id=t.id AND tree.stop_op_id IS NULL
             JOIN swarm_bots b ON b.id=r.bot_id AND b.retired_ms IS NULL AND b.grant_epoch=json_extract(s.policy_json,'$.grantEpoch')
             WHERE g.id=?1 AND t.id=?2 AND t.stop_id IS NULL AND t.status IN ('completed','partial','failed')
             AND d.phase='member' AND d.dispatch_state='settled' AND json_type(t.config_snapshot_json,'$.artifacts.scope')='object'
             AND (json_extract(s.policy_json,'$.assignment.controlled') IS NOT 1
                  OR (t.status='completed' AND json_extract(r.terminal_receipt_json,'$.status')='completed'))
             AND json_extract(s.policy_json,'$.bot.permissionMode') IN ('agent','full') AND json_extract(b.config_json,'$.permissionMode') IN ('agent','full')
             AND (
               COALESCE(json_extract(b.config_json,'$.seatbeltProfile'),'workspace_write')='workspace_write'
               OR (json_extract(b.config_json,'$.permissionMode')='full' AND json_extract(b.config_json,'$.seatbeltProfile')='off')
             )
             AND json_extract(b.config_json,'$.enabled')=1
             AND (g.coordinator_bot_id=b.id OR EXISTS(SELECT 1 FROM swarm_group_members m WHERE m.group_id=g.id AND m.bot_id=b.id))
             AND json_extract(r.terminal_receipt_json,'$.outputRef')=r.run_id AND json_extract(r.drain_receipt_json,'$.verdict')='tree_exited'",
            params![group,turn,run], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
        ).optional()?.ok_or_else(denied)?;
        if epoch != binding_epoch(conn,group)? || identity != ws.directory_identity() { return Err(denied()); }
        let mut scope: Scope = snapshot_json(&raw)?;
        if scope.policy.max_total_tokens.is_some() && conn.query_row(
            "SELECT json_extract(config_snapshot_json,'$.executionV4') IS 1 FROM swarm_group_turns WHERE id=?1",
            [turn],|r|r.get::<_,bool>(0))? {
            crate::workbench::ledger::check_turn_usage(conn,turn,None,scope.policy.max_total_tokens)
                .map_err(|_|ApiError::new("BUDGET_EXCEEDED","整轮用量未通过工作区预算复核"))?;
        }
        scope.policy.max_total_tokens = scope.policy.max_total_tokens.into_iter().chain(original_budget).chain(current_budget).min();
        return Ok(scope);
    }
    let (bot,raw):(String,String)=conn.query_row(
        "SELECT r.bot_id,json_extract(t.config_snapshot_json,'$.artifacts') FROM swarm_group_turns t
         JOIN swarm_turn_runs r ON r.turn_id=t.id JOIN swarm_turn_dispatches d ON d.id=r.dispatch_id AND d.turn_id=t.id
         WHERE t.group_id=?1 AND t.id=?2 AND r.run_id=?3 AND d.receipt_id=r.run_id AND d.dispatch_state='settled'
           AND d.phase='member' AND t.stop_id IS NULL AND t.status IN ('completed','partial','failed')
           AND json_extract(t.config_snapshot_json,'$.mode')=?4
           AND json_extract(r.terminal_receipt_json,'$.outputRef')=r.run_id
           AND json_extract(r.drain_receipt_json,'$.verdict')='tree_exited'",
        params![group,turn,run,crate::agent::MODE], |r| Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or_else(denied)?;
    let grant: Grant = snapshot_json(&raw)?;
    if grant.binding != ws.binding_id()
        || grant.epoch != binding_epoch(conn, group)?
        || !grant.writers.contains_key(&bot)
        || !frozen_role(dir, conn, turn, "member", &bot)?
    {
        return Err(denied());
    }
    let (frozen_budget, epoch) = grant.writers.get(&bot).ok_or_else(denied)?;
    let details = crate::admin::load_details(dir)?;
    let current = details
        .get(&bot)
        .filter(|d| permitted(d))
        .ok_or_else(denied)?;
    if crate::admin::write_epoch(dir, &bot)? != *epoch {
        return Err(denied());
    }
    let mut scope = grant.scope.ok_or_else(denied)?;
    scope.policy.max_total_tokens = scope
        .policy
        .max_total_tokens
        .into_iter()
        .chain(*frozen_budget)
        .chain(current.max_total_tokens)
        .min();
    Ok(scope)
}

pub(crate) fn binding_epoch(conn: &Connection, group: &str) -> ApiResult<String> {
    Ok(conn.query_row("SELECT id FROM swarm_audit_logs WHERE target_type='group' AND target_id=?1 AND outcome='ok'
        AND (action IN ('group.create','group.restore') OR (action='group.update' AND json_extract(summary_json,'$.directoryChanged')=1))
        ORDER BY rowid DESC LIMIT 1",params![group],|row|row.get(0))?)
}
fn denied() -> ApiError {
    ApiError::new(
        "POLICY_REVOKED",
        "新建成员文件需要群目录、agent 或 full 权限和 workspace_write 档位。配置已变时请重新确认。",
    )
}
fn permitted(details: &crate::admin::BotDetails) -> bool {
    matches!(details.permission_mode.as_str(), "agent" | "full")
        && details.seatbelt_profile.as_deref() == Some("workspace_write")
}
fn failure(e: WorkspaceError) -> ApiError {
    ApiError::new(e.code, e.message)
}
pub(super) fn authorize(
    conn: &Connection,
    dir: &Path,
    group: &str,
    revision: String,
    writers: Vec<String>,
) -> ApiResult<Grant> {
    let root = groups::bound_directory(conn, group, &revision)?;
    let details = crate::admin::load_details(dir)?;
    if writers.is_empty()
        || writers
            .iter()
            .any(|id| !details.get(id).is_some_and(permitted))
    {
        return Err(denied());
    }
    let ws = Workspace::open(Path::new(&root), dir).map_err(failure)?;
    let identity: String = conn.query_row(
        "SELECT workspace_identity FROM swarm_groups WHERE id=?1",
        params![group],
        |row| row.get(0),
    )?;
    if ws.directory_identity() != identity {
        return Err(denied());
    }
    let writers = writers
        .into_iter()
        .map(|id| {
            let epoch = crate::admin::write_epoch(dir, &id)?;
            Ok((id.clone(), (details[&id].max_total_tokens, epoch)))
        })
        .collect::<ApiResult<_>>()?;
    check_root(conn, &ws.directory_identity())?;
    Ok(Grant {
        scope: None,
        binding: ws.binding_id(),
        directory: ws.directory_identity(),
        epoch: binding_epoch(conn, group)?,
        writers,
    })
}

pub(crate) struct Plan {
    grant: Grant,
    root: String,
    bot: String,
    target: String,
    mode: PublishMode,
    draft: Option<crate::workspace::WorkspaceRun>,
    edits: Vec<live::Edit>,
}
impl Storage {
    pub(crate) fn artifact_plan(&self, claimed: &ClaimedRun) -> ApiResult<Option<Plan>> {
        let (raw,root,seq,order,compare):(Option<String>,Option<String>,i64,i64,bool)=self.conn.query_row(
        "SELECT json_extract(t.config_snapshot_json,'$.artifacts'),g.workspace_dir,t.user_message_seq,d.plan_order,d.model_key IS NOT NULL
         FROM swarm_turn_dispatches d JOIN swarm_group_turns t ON t.id=d.turn_id
         JOIN swarm_groups g ON t.group_id=g.id WHERE t.id=?1 AND d.id=?2 AND d.phase='member'",
        params![claimed.turn_id,claimed.dispatch_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
        let Some(raw) = raw else { return Ok(None) };
        Ok(Some(Plan {
            draft: None,
            edits: Vec::new(),
            grant: snapshot_json(&raw)?,
            root: root.ok_or_else(denied)?,
            bot: claimed.bot_id.clone(),
            target: format!("SwarmBot-{seq}-result-{order}.md"),
            mode: if compare {
                PublishMode::PatchOnly
            } else {
                PublishMode::Auto
            },
        }))
    }
}

#[derive(Serialize, Deserialize)]
struct Intent {
    #[serde(default)]
    staging: bool,
    #[serde(default)]
    not_sent: bool,
    root: String,
    target: String,
    claimed: ClaimedRun,
    receipt: RunReceipt,
    drain: DrainReceipt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seal: Option<Seal>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Seal {
    manifest_sha256: String,
    sha256: String,
    original_status: WorkspaceStatus,
}

pub(super) fn finish_evidence(
    tx: &rusqlite::Transaction<'_>,
    claimed: &ClaimedRun,
    receipt: &RunReceipt,
) -> ApiResult<()> {
    let raw: Option<String> = tx
        .query_row(
            "SELECT json_extract(intent_json,'$.seal') FROM swarm_artifact_intents WHERE run_id=?",
            [&claimed.run_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    let proof=if let Some(raw)=raw {
        if receipt.output_ref.as_ref()!=Some(&claimed.run_id) { return Ok(()); }
        Some(("artifact.sealed",serde_json::to_value(snapshot_json::<Seal>(&raw)?).map_err(|_|unknown())?))
    } else if receipt.output_ref.is_none() && receipt.status=="completed" && tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_audit_logs WHERE target_type='run' AND target_id=?1 AND action='artifact.noChanges' AND outcome='accepted')",
        [&claimed.run_id],|r|r.get::<_,bool>(0))? {
        Some(("artifact.noChanges",json!({})))
    } else { None };
    if let Some((action, summary)) = proof {
        insert_audit_tx(
            tx,
            &AuditEntry {
                actor_source: "system",
                actor_user: "runtime",
                request_id: &new_uuid(),
                action,
                target_type: "run",
                target_id: Some(&claimed.run_id),
                outcome: "ok",
                error_code: None,
                summary,
            },
        )?;
    }
    Ok(())
}

pub(crate) fn has_seal(conn: &Connection, run: &str, manifest: &str, sha: &str) -> ApiResult<bool> {
    Ok(conn.query_row("SELECT fusion_v5=0 OR EXISTS(SELECT 1 FROM swarm_audit_logs a WHERE a.target_type='run' AND a.target_id=r.run_id
        AND a.action='artifact.sealed' AND a.outcome='ok' AND json_extract(a.summary_json,'$.manifestSha256')=?2
        AND json_extract(a.summary_json,'$.sha256')=?3) FROM swarm_turn_runs r WHERE r.run_id=?1",
        params![run,manifest,sha],|r|r.get(0)).optional()?.unwrap_or(false))
}

pub(crate) fn check_root(conn: &Connection, binding: &str) -> ApiResult<()> {
    check_root_except(conn, binding, None)
}

pub(super) fn check_root_except(
    conn: &Connection,
    binding: &str,
    except: Option<&str>,
) -> ApiResult<()> {
    if conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_artifact_intents WHERE binding=?1)
         OR EXISTS(SELECT 1 FROM swarm_patch_applies a
           LEFT JOIN swarm_export_previews e ON a.turn_id=e.turn_id AND a.patch_ref=e.patch_id
           LEFT JOIN swarm_assets s ON s.turn_id=a.turn_id AND s.id=a.patch_ref AND s.kind='direct_patch'
           WHERE (e.identity=?1 OR json_extract(s.proof_json,'$.directoryIdentity')=?1 OR (e.patch_id IS NULL AND s.id IS NULL))
             AND a.status IN ('queued','starting','unknown') AND (?2 IS NULL OR a.id<>?2))",
        params![binding,except],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(ApiError::new(
            "WORKSPACE_UNKNOWN",
            "该目录有尚未对账的写入。请先核对交付文件和运行回执。",
        ));
    }
    Ok(())
}

pub(crate) fn blocked(receipt: &mut RunReceipt, e: ApiError) {
    receipt.status = "failed".into();
    receipt.reason_code = e.code.into();
    receipt.summary = Some(format!("CoW · 未写入：{}", e.message));
}

impl Plan {
    fn check_access(&self, st: &Storage, claimed: &ClaimedRun) -> ApiResult<()> {
        let (_, epoch) = self.grant.writers.get(&self.bot).ok_or_else(denied)?;
        let bots = load_bots(&st.data_dir)?;
        if !crate::admin::load_details(&st.data_dir)?
            .get(&self.bot)
            .is_some_and(permitted)
            || crate::admin::write_epoch(&st.data_dir, &self.bot)? != *epoch
            || check_live_bot_execution_policy(&bots, &self.bot, true).is_err()
            || (bots[&self.bot].agent == "codex") != self.grant.scope.is_some()
            || (self.grant.scope.is_some()
                && !frozen_role(
                    &st.data_dir,
                    &st.conn,
                    &claimed.turn_id,
                    "member",
                    &self.bot,
                )?)
            || claimed.bot_id != self.bot
            || binding_epoch(&st.conn, &claimed.group_id)? != self.grant.epoch
        {
            return Err(denied());
        }
        Ok(())
    }
    pub(crate) fn prepare(
        &mut self,
        dir: &Path,
        id: &str,
        fence: &RootFence,
        task: &mut crate::agent::Task,
    ) -> ApiResult<()> {
        cow::connect(dir)?;
        let scope = self.grant.scope.as_ref().ok_or_else(denied)?;
        let ws = Workspace::open(Path::new(&self.root), dir).map_err(failure)?;
        if ws.binding_id() != self.grant.binding {
            return Err(denied());
        }
        let mut policy = scope.policy.clone();
        policy.max_total_tokens = policy.max_total_tokens.into_iter().chain(task.budget).min();
        task.budget = policy.max_total_tokens;
        let draft = ws
            .begin_with_id(fence, policy, self.mode, &scope.paths, id.to_owned())
            .map_err(failure)?;
        task.input["files"] = json!(draft.inputs().map_err(failure)?);
        self.target = json!(scope.paths).to_string();
        self.draft = Some(draft);
        Ok(())
    }
    pub(crate) fn validate_input(&self, st: &Storage, claimed: &ClaimedRun) -> ApiResult<()> {
        self.check_access(st, claimed)?;
        check_root(&st.conn, &self.grant.directory)
    }
    pub(crate) fn stage(
        &mut self,
        files: &Value,
        edits: Vec<live::Edit>,
        tokens: u64,
    ) -> ApiResult<()> {
        let run = self.draft.as_mut().ok_or_else(denied)?;
        run.account_tokens(tokens).map_err(failure)?;
        let mut paths = BTreeSet::new();
        for edit in &edits {
            if !paths.insert(&edit.path) || files.get(&edit.path).is_none() {
                return Err(ApiError::new(
                    "GATE_FAILED",
                    "修改路径重复或不在冻结文件清单内。",
                ));
            }
        }
        self.edits = edits
            .into_iter()
            .filter(|e| files[&e.path].as_str() != Some(&e.content))
            .collect();
        Ok(())
    }

    fn stage_private<G>(
        &mut self,
        storage: &std::sync::Mutex<Storage>,
        dir: &Path,
        receipt: &RunReceipt,
        claimed: &ClaimedRun,
        fence: &RootFence,
        admit: impl FnOnce() -> ApiResult<G>,
    ) -> ApiResult<()> {
        if self.edits.is_empty() {
            return Ok(());
        }
        let run = self.draft.as_mut().ok_or_else(denied)?;
        let files = json!(run.inputs().map_err(failure)?);
        cow::stage(
            dir,
            &receipt.run_id,
            &files,
            &self.edits,
            self.mode == PublishMode::PatchOnly,
            fence,
            admit,
            || {
                storage
                    .lock()
                    .expect("storage mutex poisoned")
                    .reset_stage_not_sent(&receipt.run_id, &self.grant.directory)
            },
        )?;
        for edit in std::mem::take(&mut self.edits) {
            run.stage_proposal(edit.path, edit.content.into_bytes())
                .map_err(failure)?;
        }
        let st = storage.lock().expect("storage mutex poisoned");
        self.check_access(&st, claimed)?;
        let n=st.conn.execute("UPDATE swarm_artifact_intents SET intent_json=json_set(intent_json,'$.staging',json('false'))
            WHERE run_id=?1 AND binding=?2 AND json_extract(intent_json,'$.staging')=1",params![receipt.run_id,self.grant.directory])?;
        if n != 1 {
            return Err(denied());
        }
        Ok(())
    }
    // This short permit is the authorization boundary. No workspace access under the DB lock.
    pub(crate) fn permit(
        &self,
        st: &mut Storage,
        claimed: &ClaimedRun,
        receipt: &RunReceipt,
        drain: &DrainReceipt,
    ) -> ApiResult<()> {
        self.check_access(st, claimed)?;
        if drain.verdict != "tree_exited" {
            return Err(denied());
        }
        let tx = st
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        check_root(&tx, &self.grant.directory)?;
        if binding_epoch(&tx, &claimed.group_id)? != self.grant.epoch {
            return Err(denied());
        }
        // An unchanged private draft cannot publish. It must not leave a root-wide intent.
        if self.draft.is_some() && self.edits.is_empty() {
            return Ok(());
        }
        let intent = Intent {
            staging: self.draft.is_some(),
            not_sent: self.draft.is_some(),
            root: self.root.clone(),
            target: self.target.clone(),
            claimed: claimed.clone(),
            receipt: receipt.clone(),
            drain: drain.clone(),
            seal: None,
        };
        let updated=tx.execute("INSERT INTO swarm_artifact_intents(binding,run_id,intent_json)
          SELECT ?1,?2,?3 FROM swarm_turn_dispatches d JOIN swarm_group_turns t ON d.turn_id=t.id
          JOIN swarm_groups g ON g.id=t.group_id
          WHERE g.id=?4 AND g.status='active' AND g.workspace_dir=?5 AND t.id=?6 AND t.execution_id=?7
            AND t.cancel_epoch=?8 AND t.stop_id IS NULL AND t.status IN ('pending','planning','running')
            AND d.id=?9 AND d.phase='member' AND d.receipt_id=?2 AND d.observed_epoch=?8 AND d.dispatch_state='accepted'",
            params![self.grant.directory,claimed.run_id,json!(intent).to_string(),claimed.group_id,self.root,claimed.turn_id,claimed.execution_id,claimed.admitted_epoch,claimed.dispatch_id])?;
        if updated != 1 {
            return Err(denied());
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn publish<G>(
        mut self,
        storage: &std::sync::Mutex<Storage>,
        dir: &Path,
        receipt: &mut RunReceipt,
        claimed: &ClaimedRun,
        fence: &RootFence,
        admit: impl FnOnce() -> ApiResult<G>,
    ) -> ApiResult<()> {
        if let Err(e) = self.stage_private(storage, dir, receipt, claimed, fence, admit) {
            if e.code == "COW_OUTCOME_UNKNOWN" {
                return Err(e);
            }
            blocked(receipt, e);
            return Ok(());
        }
        let prepare = || {
            let ws = Workspace::open(Path::new(&self.root), dir).map_err(failure)?;
            if self.grant.binding != ws.binding_id() {
                return Err(denied());
            }
            let policy = WorkspacePolicy {
                write_scope_globs: vec![self.target.clone()],
                objective_gates: vec![ObjectiveGate::FileExists(self.target.clone())],
                max_total_tokens: self.grant.writers[&self.bot].0,
                forbidden_patterns: vec![crate::workspace::ForbiddenPattern::ContentLiteral(
                    "-----BEGIN PRIVATE KEY-----".into(),
                )],
            };
            let content = receipt.summary.as_deref().ok_or_else(denied)?;
            let data = format!("# {}\n\n{content}\n", self.bot);
            ws.begin_new(
                fence,
                policy,
                self.mode,
                &self.target,
                &receipt.run_id,
                data.as_bytes(),
            )
            .map_err(failure)
        };
        let seal = |report: &WorkspaceReport,
                    manifest: Option<&str>|
         -> crate::workspace::Result<()> {
            let write = || -> ApiResult<()> {
                let mut st = storage.lock().expect("storage mutex poisoned");
                if let Some(manifest) = manifest {
                    let proof = Seal {
                        manifest_sha256: manifest.into(),
                        sha256: report.sha256.clone().ok_or_else(unknown)?,
                        original_status: report.status,
                    };
                    let n=st.conn.execute("UPDATE swarm_artifact_intents SET intent_json=json_set(intent_json,'$.seal',json(?3))
                        WHERE run_id=?1 AND binding=?2 AND json_extract(intent_json,'$.staging')=0",
                        params![claimed.run_id,self.grant.directory,json!(proof).to_string()])?;
                    if n != 1 {
                        return Err(unknown());
                    }
                } else {
                    let tx = st
                        .conn
                        .transaction_with_behavior(TransactionBehavior::Immediate)?;
                    insert_audit_tx(
                        &tx,
                        &AuditEntry {
                            actor_source: "system",
                            actor_user: "runtime",
                            request_id: &new_uuid(),
                            action: "artifact.noChanges",
                            target_type: "run",
                            target_id: Some(&claimed.run_id),
                            outcome: "accepted",
                            error_code: None,
                            summary: json!({}),
                        },
                    )?;
                    tx.commit()?;
                }
                Ok(())
            };
            write().map_err(|e| WorkspaceError {
                code: e.code,
                message: e.message,
            })
        };
        if let Some(run) = self.draft {
            let report = run.finish_sealed(seal).map_err(failure)?;
            if !fence.is_drained() {
                return Err(unknown());
            }
            if report.status == WorkspaceStatus::Stopped && fence.is_stopped() {
                return Ok(());
            }
            if report.status == WorkspaceStatus::NoChanges {
                receipt
                    .summary
                    .get_or_insert_default()
                    .push_str("\nCoW · 文件未变化。");
                return Ok(());
            }
            if report.patch_id.is_none() && report.status == WorkspaceStatus::GateFailed {
                blocked(
                    receipt,
                    ApiError::new("GATE_FAILED", report.reason.unwrap_or_default()),
                );
                return Ok(());
            }
            return record(receipt, &self.target, report);
        }
        if self.grant.scope.is_some() {
            return Err(denied());
        }
        let run = match prepare() {
            Ok(run) => run,
            Err(e) => {
                blocked(receipt, e);
                return Ok(());
            }
        };
        let report = run.finish_sealed(seal).map_err(failure)?;
        if !fence.is_drained() {
            return Err(unknown());
        }
        if report.status == WorkspaceStatus::Stopped && fence.is_stopped() {
            return Ok(());
        }
        record(receipt, &self.target, report)
    }
}

fn unknown() -> ApiError {
    ApiError::new("OUTCOME_UNKNOWN", "交付未确认，请核对工作区。")
}
fn record(receipt: &mut RunReceipt, target: &str, report: WorkspaceReport) -> ApiResult<()> {
    let matches = if target.starts_with('[') {
        let allowed: Vec<String> = snapshot_json(target)?;
        !report.changed_paths.is_empty() && report.changed_paths.iter().all(|p| allowed.contains(p))
    } else {
        report.changed_paths == [target]
    };
    if report.patch_id.as_ref() != Some(&receipt.run_id) || !matches {
        return Err(unknown());
    }
    let state = match report.status {
        WorkspaceStatus::Stopped => "已停止，未写入",
        WorkspaceStatus::Merged => "已合并",
        WorkspaceStatus::Skipped => "已生成独立补丁，未写回",
        WorkspaceStatus::Conflict | WorkspaceStatus::GateFailed => {
            receipt.status = "failed".into();
            receipt.reason_code = "ARTIFACT_BLOCKED".into();
            "冲突或门禁未通过，未写入"
        }
        _ => return Err(unknown()),
    };
    receipt.output_ref = report.patch_id;
    if let Some(summary) = &mut receipt.summary {
        summary.push_str(&format!(
            "\nCoW · {state}：{}",
            report.changed_paths.join("、")
        ));
        if target.starts_with('[') {
            summary.push_str(&format!(
                "\n补丁：.swarmbot-workspaces/{}/changes.patch",
                receipt.run_id
            ));
        }
        if !report.conflicting_paths.is_empty() {
            summary.push_str(&format!("\n冲突：{}", report.conflicting_paths.join("、")))
        }
        if let Some(reason) = report.reason {
            summary.push_str(&format!("\n{reason}"))
        }
    }
    Ok(())
}

impl Storage {
    pub(crate) fn admit_stage(&self, claimed: &ClaimedRun) -> ApiResult<()> {
        let n=self.conn.execute("UPDATE swarm_artifact_intents SET intent_json=json_set(intent_json,'$.not_sent',json('false'))
            WHERE run_id=?1 AND json_extract(intent_json,'$.not_sent')=1 AND json_extract(intent_json,'$.staging')=1
              AND EXISTS (SELECT 1 FROM swarm_group_turns t JOIN swarm_turn_dispatches d ON t.id=d.turn_id
                WHERE t.id=?2 AND t.execution_id=?3 AND t.cancel_epoch=?4 AND t.stop_id IS NULL
                AND t.status IN ('pending','planning','running') AND d.id=?5 AND d.receipt_id=?1 AND d.dispatch_state='accepted')",
            params![claimed.run_id,claimed.turn_id,claimed.execution_id,claimed.admitted_epoch,claimed.dispatch_id])?;
        if n != 1 {
            return Err(denied());
        }
        Ok(())
    }
    pub(crate) fn reset_stage_not_sent(&self, run_id: &str, binding: &str) -> ApiResult<()> {
        let n = self.conn.execute(
            "UPDATE swarm_artifact_intents SET intent_json=json_set(intent_json,'$.not_sent',json('true'))
             WHERE run_id=?1 AND binding=?2 AND json_extract(intent_json,'$.staging')=1 AND json_extract(intent_json,'$.not_sent')=0",
            params![run_id, binding],
        )?;
        if n != 1 {
            return Err(unknown());
        }
        Ok(())
    }
    pub(super) fn reconcile_artifacts(&mut self, allow_stub: bool) -> ApiResult<()> {
        let pending = self
            .conn
            .prepare("SELECT binding,run_id,intent_json FROM swarm_artifact_intents")?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (binding, id, raw) in pending {
            let mut intent: Intent = snapshot_json(&raw)?;
            let Ok(ws) = Workspace::open(Path::new(&intent.root), &self.data_dir) else {
                continue;
            };
            if ws.directory_identity() != binding
                || intent.claimed.run_id != id
                || intent.receipt.run_id != id
            {
                continue;
            }
            if intent.staging {
                // The host could not have published before the durable staging transition.
                if !intent.not_sent && cow::drain(&self.data_dir, &id).is_err() {
                    continue;
                }
                if let Some(stop_id) = self.current_turn_stop_id(&intent.claimed.turn_id)? {
                    intent.drain.stop_id = Some(stop_id.clone());
                    self.commit_cancel_result(&intent.claimed, &stop_id, &intent.drain, None)?;
                } else {
                    let tx = self
                        .conn
                        .transaction_with_behavior(TransactionBehavior::Immediate)?;
                    insert_audit_tx(
                        &tx,
                        &AuditEntry {
                            actor_source: "system",
                            actor_user: "runtime",
                            request_id: &new_uuid(),
                            action: "artifact.stage_drained",
                            target_type: "run",
                            target_id: Some(&id),
                            outcome: "ok",
                            error_code: None,
                            summary: json!({"published":false}),
                        },
                    )?;
                    tx.execute(
                        "DELETE FROM swarm_artifact_intents WHERE run_id=?1 AND binding=?2",
                        params![id, binding],
                    )?;
                    tx.commit()?;
                }
                continue;
            }
            // Read a matching durable outcome; never replay an interrupted file operation.
            let Ok((preview, _)) = ws.review_preview(&id, &binding) else {
                continue;
            };
            if let Some(seal) = &intent.seal {
                if !ws.artifact_identity(&id).is_ok_and(|(manifest, sha)| {
                    manifest == seal.manifest_sha256 && sha == seal.sha256
                }) {
                    continue;
                }
            } else {
                let v5: bool = self.conn.query_row(
                    "SELECT fusion_v5 FROM swarm_turn_runs WHERE run_id=?",
                    [&id],
                    |r| r.get(0),
                )?;
                if v5 {
                    continue;
                }
            }
            let stop = self.current_turn_stop_id(&intent.claimed.turn_id)?;
            if (preview.report.status == WorkspaceStatus::Stopped && stop.is_none())
                || record(&mut intent.receipt, &intent.target, preview.report.clone()).is_err()
            {
                continue;
            }
            if let Some(stop_id) = stop {
                intent.drain.stop_id = Some(stop_id.clone());
                self.commit_cancel_result(
                    &intent.claimed,
                    &stop_id,
                    &intent.drain,
                    Some(&intent.receipt),
                )?;
                continue;
            }
            if self
                .commit_dispatch_result(
                    &intent.claimed,
                    &intent.receipt,
                    &intent.drain,
                    None,
                    allow_stub,
                )?
                .is_none()
            {
                // A previously fenced turn stays unknown; record only the proven filesystem result.
                let tx = self
                    .conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)?;
                let n=tx.execute("UPDATE swarm_group_messages SET patch_ref=?1, merge_status=json_extract(?2,'$')
                    WHERE run_id=?1 AND turn_id=?3 AND group_id=?4 AND msg_kind='progress'
                    AND EXISTS(SELECT 1 FROM swarm_turn_dispatches WHERE receipt_id=?1 AND dispatch_state='unknown')",
                    params![id,json!(preview.report.status).to_string(),intent.claimed.turn_id,intent.claimed.group_id])?;
                if n == 1 {
                    insert_audit_tx(
                        &tx,
                        &AuditEntry {
                            actor_source: "system",
                            actor_user: "runtime",
                            request_id: &new_uuid(),
                            action: "artifact.reconciled",
                            target_type: "run",
                            target_id: Some(&id),
                            outcome: "ok",
                            error_code: None,
                            summary: json!({"fileStatus":preview.report.status}),
                        },
                    )?;
                    finish_evidence(&tx, &intent.claimed, &intent.receipt)?;
                    tx.execute("DELETE FROM swarm_artifact_intents WHERE run_id=?1", [&id])?;
                    bump_group_revision_tx(&tx, &intent.claimed.group_id, now_ms())?;
                }
                tx.commit()?;
            }
        }
        Ok(())
    }
}
