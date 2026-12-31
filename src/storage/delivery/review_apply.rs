//! WorkspacePatch approval ledger; Markdown remains in the parent module (legacy seq=0).
use super::*;
use crate::workspace::{review, ApplyAttempt, PreparedReview};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const TTL: Duration = Duration::from_secs(300);
#[derive(Default)]
pub(in crate::storage) struct ReviewTickets(BTreeMap<(String, String), Ticket>);
struct Ticket {
    id: String,
    issued: Instant,
    key: Key,
    seq: i64,
    digest: String,
    sha: String,
    revision: String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
struct Key {
    group: Option<String>,
    turn: String,
    run: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    action: Operation,
    group_id: Option<String>,
    turn_id: Option<String>,
    direct_turn_id: Option<String>,
    run_id: String,
    patch_id: Option<String>,
    sha256: Option<String>,
    revision: Option<String>,
    review_id: Option<String>,
    apply_seq: Option<String>,
    confirm: Option<bool>,
    reject_batch: Option<bool>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Operation {
    Preview,
    Prepare,
    Discard,
    Confirm,
    Status,
}
impl Request {
    fn key(&self) -> ApiResult<Key> {
        let (group, turn) = match (&self.group_id, &self.turn_id, &self.direct_turn_id) {
            (Some(group), Some(turn), None) => (Some(group.clone()), turn.clone()),
            (None, None, Some(turn)) => (None, turn.clone()),
            _ => return Err(bad()),
        };
        if uuid::Uuid::parse_str(&self.run_id)
            .ok()
            .is_none_or(|u| u.to_string() != self.run_id)
            || turn.is_empty()
            || turn.len() > 128
            || group
                .as_ref()
                .is_some_and(|g| g.is_empty() || g.len() > 128)
            || self.patch_id.as_ref().is_some_and(|p| p != &self.run_id)
        {
            return Err(bad());
        }
        let good = match self.action {
            Operation::Preview => {
                self.patch_id.is_none()
                    && self.sha256.is_none()
                    && self.revision.is_none()
                    && self.review_id.is_none()
                    && self.apply_seq.is_none()
                    && self.confirm.is_none()
                    && self.reject_batch.is_none()
            }
            Operation::Prepare => {
                self.revision.as_ref().is_some_and(|s| valid_sha(s))
                    && self.sha256.is_none()
                    && self.review_id.is_none()
                    && self.apply_seq.is_none()
                    && self.confirm.is_none()
                    && self.reject_batch.is_none()
            }
            Operation::Discard => {
                (self.review_id.is_some() || (self.reject_batch == Some(true) && self.patch_id.is_some()))
                    && self.sha256.is_none()
                    && self.revision.is_none()
                    && self.apply_seq.is_none()
                    && self.confirm.is_none()
            }
            Operation::Confirm => {
                self.confirm == Some(true)
                    && self.patch_id.is_some()
                    && self.sha256.as_ref().is_some_and(|s| valid_sha(s))
                    && self.revision.is_none()
                    && self.reject_batch.is_none()
            }
            Operation::Status => {
                self.patch_id.is_some()
                    && self.sha256.as_ref().is_some_and(|s| valid_sha(s))
                    && self.revision.is_none()
                    && self.review_id.is_none()
                    && self.confirm.is_none()
                    && self.reject_batch.is_none()
            }
        };
        if !good {
            return Err(bad());
        }
        Ok(Key {
            group,
            turn,
            run: self.run_id.clone(),
        })
    }
    fn seq(&self) -> ApiResult<Option<i64>> {
        self.apply_seq
            .as_ref()
            .map(|v| {
                v.parse::<i64>()
                    .ok()
                    .filter(|n| *n >= 0 && n.to_string() == *v)
                    .ok_or_else(bad)
            })
            .transpose()
    }
}

fn valid_sha(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn bad() -> ApiError {
    ApiError::new("INVALID_REQUEST", "补丁请求字段不符")
}
fn revoked() -> ApiError {
    ApiError::new("POLICY_REVOKED", "补丁写入权限或所属运行已变化")
}
fn review_required() -> ApiError {
    ApiError::new("REVIEW_REQUIRED", "须重新审阅整份补丁并取得一次性审批票")
}
fn pending() -> ApiError {
    ApiError::new("OUTCOME_UNKNOWN", "操作已受理或结果未确认，请按原键查询")
}
fn changed() -> ApiError {
    ApiError::new("PATCH_CHANGED", "补丁原件、前像或审批代次已变化")
}

#[derive(Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DirectProof {
    actor: String,
    direct_turn_id: String,
    run_id: String,
    slot_epoch: i64,
    grant_op_id: String,
    grant_epoch: String,
    root: String,
    directory_identity: String,
    sha256: String,
    manifest_sha256: String,
    revision: String,
    changed_paths: Vec<String>,
    scope: artifacts::Scope,
}
struct Source {
    root: String,
    identity: String,
    epoch: String,
    anchor: Option<i64>,
    cancel: i64,
    direct: Option<DirectProof>,
}
fn source(conn: &Connection, actor: &str, key: &Key) -> ApiResult<Source> {
    if let Some(group) = &key.group {
        let (root,identity,anchor,cancel):(Option<String>,Option<String>,i64,i64)=conn.query_row(
            "SELECT g.workspace_dir,g.workspace_identity,m.seq,t.cancel_epoch FROM swarm_groups g
            JOIN swarm_group_turns t ON t.group_id=g.id
            JOIN swarm_turn_runs r ON r.turn_id=t.id AND r.run_id=?3
            JOIN swarm_group_messages m ON m.turn_id=t.id AND m.group_id=g.id AND m.run_id=r.run_id AND m.msg_kind='progress'
            WHERE g.status='active' AND g.id=?1 AND t.id=?2",params![group,key.turn,key.run],
            |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?.ok_or_else(review::unavailable)?;
        Ok(Source {
            root: root.ok_or_else(revoked)?,
            identity: identity.ok_or_else(revoked)?,
            epoch: artifacts::binding_epoch(conn, group)?,
            anchor: Some(anchor),
            cancel,
            direct: None,
        })
    } else {
        let (raw,seal,cancel,slot):(String,String,i64,i64)=conn.query_row(
            "SELECT a.proof_json,a.seal_sha,t.cancel_epoch,r.slot_epoch FROM swarm_direct_turns t
            JOIN swarm_assets a ON a.turn_id=t.id AND a.id=?3 AND a.run_id=?3 AND a.kind='direct_patch' AND a.state NOT IN ('removed','collecting','unknown')
            JOIN swarm_turn_runs r ON r.turn_id=t.id AND r.run_id=a.run_id
            WHERE t.id=?1 AND t.actor_id=?2 AND a.relative_key='.swarmbot-workspaces/'||a.run_id",
            params![key.turn,actor,key.run],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?.ok_or_else(review::unavailable)?;
        let proof: DirectProof = snapshot_json(&raw)?;
        if proof.actor != actor
            || proof.direct_turn_id != key.turn
            || proof.run_id != key.run
            || proof.slot_epoch != slot
            || proof.manifest_sha256 != seal
        {
            return Err(review::unavailable());
        }
        Ok(Source {
            root: proof.root.clone(),
            identity: proof.directory_identity.clone(),
            epoch: proof.grant_epoch.clone(),
            anchor: None,
            cancel,
            direct: Some(proof),
        })
    }
}

pub(super) fn direct_read_proof(conn:&Connection,data:&Path,actor:&str,turn:&str,run:&str) -> ApiResult<DirectReadProof> {
    let key=Key{group:None,turn:turn.into(),run:run.into()};
    let src=source(conn,actor,&key)?;
    let ws=Workspace::open_existing(Path::new(&src.root),data).map_err(failure)?;
    // A sealed private file is not a grant: recheck its live direct-turn authorization.
    let scope=scope(conn,data,actor,&key,&src,&ws)?;
    let p=src.direct.ok_or_else(revoked)?;
    Ok(DirectReadProof {root:p.root,identity:p.directory_identity,epoch:p.grant_epoch,sha:p.sha256,manifest:p.manifest_sha256,revision:p.revision,paths:scope.paths,policy:scope.policy})
}

pub(crate) struct DirectReadProof {
    pub root:String,
    pub identity:String,
    pub epoch:String,
    pub sha:String,
    pub manifest:String,
    pub revision:String,
    pub paths:Vec<String>,
    pub policy:crate::workspace::WorkspacePolicy,
}

fn scope(
    conn: &Connection,
    data: &Path,
    actor: &str,
    key: &Key,
    src: &Source,
    ws: &Workspace,
) -> ApiResult<artifacts::Scope> {
    if src.identity != ws.directory_identity() {
        return Err(revoked());
    }
    if conn.query_row("SELECT EXISTS(SELECT 1 FROM swarm_audit_logs WHERE action='patch.discard' AND target_type='run' AND target_id=?1 AND outcome='ok')",[&key.run],|r|r.get::<_,bool>(0))? {return Err(revoked());}
    match (&key.group, &src.direct) {
        (Some(group), None) => {
            if conn.query_row("SELECT EXISTS(SELECT 1 FROM swarm_turn_dispatches WHERE turn_id=? AND dispatch_state NOT IN ('settled','cancelled'))",[&key.turn],|r|r.get::<_,bool>(0))? {return Err(revoked());}
            artifacts::patch_scope(conn, data, group, &key.turn, &key.run, ws)
        }
        (None, Some(p)) => {
            let authorized=conn.query_row("SELECT EXISTS(SELECT 1 FROM swarm_direct_turns t
                JOIN swarm_turn_runs r ON r.turn_id=t.id
                JOIN swarm_turn_dispatches d ON d.id=r.dispatch_id AND d.turn_id=t.id
                JOIN swarm_slots s ON s.id=r.slot_id AND s.dispatch_id=d.id AND s.turn_id=t.id AND s.epoch=r.slot_epoch AND s.current_run_id=r.run_id
                JOIN swarm_trees b ON b.root_run_id=r.root_run_id AND b.root_run_id=s.root_run_id AND b.turn_id=t.id
                JOIN swarm_ops g ON g.id=?4 AND g.op='rootGrant' AND g.actor=t.actor_id AND g.state='done'
                WHERE t.id=?1 AND t.actor_id=?2 AND r.run_id=?3 AND t.stop_id IS NULL AND b.stop_op_id IS NULL
                AND t.status IN ('completed','partial','failed') AND d.dispatch_state='settled' AND d.phase='member' AND d.receipt_id=r.run_id
                AND json_extract(r.terminal_receipt_json,'$.outputRef')=r.run_id
                AND json_extract(r.drain_receipt_json,'$.verdict')='tree_exited'
                AND json_extract(t.config_json,'$.grantOpId')=g.id AND CAST(json_extract(t.config_json,'$.grantEpoch') AS TEXT)=?5
                AND json_extract(g.result_json,'$.actor')=t.actor_id AND json_extract(g.result_json,'$.active')=1
                AND CAST(json_extract(g.result_json,'$.grantEpoch') AS TEXT)=?5 AND json_extract(g.result_json,'$.directoryIdentity')=?6
                AND json_extract(g.result_json,'$.root')=?7 AND json(json_extract(t.config_json,'$.workspaceScope'))=json(?8)
                AND json(json_extract(g.result_json,'$.workspaceScope'))=json(?8)
                AND NOT EXISTS(SELECT 1 FROM swarm_turn_dispatches x WHERE x.turn_id=t.id AND x.dispatch_state NOT IN ('settled','cancelled')))",
                params![key.turn,actor,key.run,p.grant_op_id,p.grant_epoch,p.directory_identity,p.root,json!(&p.scope).to_string()],|r|r.get::<_,bool>(0))?;
            if !authorized {
                return Err(revoked());
            }
            let bot: String = conn.query_row(
                "SELECT bot_id FROM swarm_turn_runs WHERE run_id=?",
                [&key.run],
                |r| r.get(0),
            )?;
            let v5_bot: Option<(String, Option<i64>)> = conn
                .query_row(
                    "SELECT config_json, retired_ms FROM swarm_bots WHERE id=?1",
                    [&bot],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let mut scope = p.scope.clone();
            if let Some((cfg_raw, retired_ms)) = v5_bot {
                if retired_ms.is_some() {
                    return Err(revoked());
                }
                let cfg: Value = snapshot_json(&cfg_raw)?;
                let mode = cfg["permissionMode"].as_str().unwrap_or("chat");
                let seatbelt = cfg["seatbeltProfile"].as_str().unwrap_or("workspace_write");
                let permitted_v5 = cfg["enabled"] == true
                    && matches!(mode, "agent" | "full")
                    && (seatbelt == "workspace_write" || (mode == "full" && seatbelt == "off"));
                if !permitted_v5 {
                    return Err(revoked());
                }
                let max_tokens = cfg["maxTotalTokens"].as_u64();
                scope.policy.max_total_tokens = scope
                    .policy
                    .max_total_tokens
                    .into_iter()
                    .chain(max_tokens)
                    .min();
            } else {
                let bots = crate::admin::load_details(data)?;
                let bot = bots
                    .get(&bot)
                    .filter(|d| {
                        matches!(d.permission_mode.as_str(), "agent" | "full")
                            && d.seatbelt_profile.as_deref() == Some("workspace_write")
                    })
                    .ok_or_else(revoked)?;
                scope.policy.max_total_tokens = scope
                    .policy
                    .max_total_tokens
                    .into_iter()
                    .chain(bot.max_total_tokens)
                    .min();
            }
            if !scope.paths.is_empty()
                && !p
                    .changed_paths
                    .iter()
                    .all(|cp| scope.paths.iter().any(|sp| sp == cp))
            {
                return Err(revoked());
            }
            Ok(scope)
        }
        _ => Err(revoked()),
    }
}

struct ApplyRow {
    id: String,
    status: String,
    sha: String,
    seq: i64,
    digest: Option<String>,
    granted: bool,
    epoch: i64,
}
fn ledger(conn: &Connection, actor: &str, key: &Key) -> ApiResult<Option<ApplyRow>> {
    Ok(conn.query_row("SELECT id,status,expected_sha256,apply_seq,review_digest,publish_granted,captured_epoch FROM swarm_patch_applies
        WHERE turn_id=?1 AND actor_id=?2 AND client_apply_id=?3 AND patch_ref=?3",params![key.turn,actor,key.run],
        |r|Ok(ApplyRow {id:r.get(0)?,status:r.get(1)?,sha:r.get(2)?,seq:r.get(3)?,digest:r.get(4)?,granted:r.get(5)?,epoch:r.get(6)?})).optional()?)
}
fn next_seq(row: Option<&ApplyRow>) -> ApiResult<i64> {
    match row {
        None => Ok(1),
        Some(r) if r.status == "rejected" => r.seq.checked_add(1).ok_or_else(changed),
        _ => Err(pending()),
    }
}

struct Call<'a> {
    key: &'a Key,
    actor: &'a str,
    request: &'a str,
}
impl Call<'_> {
    fn audit(
        &self,
        tx: &rusqlite::Transaction<'_>,
        action: &str,
        outcome: &str,
        code: Option<&str>,
        summary: Value,
    ) -> ApiResult<()> {
        insert_audit_tx(
            tx,
            &AuditEntry {
                actor_source: "desktop",
                actor_user: self.actor,
                request_id: self.request,
                action,
                target_type: "run",
                target_id: Some(&self.key.run),
                outcome,
                error_code: code,
                summary,
            },
        )
    }
    fn update_view(&self, tx: &rusqlite::Transaction<'_>) -> ApiResult<()> {
        if let Some(group) = &self.key.group {
            bump_group_revision_tx(tx, group, now_ms())?;
        } else {
            tx.execute("UPDATE swarm_direct_turns SET revision=revision+1,updated_ms=?3 WHERE id=?1 AND actor_id=?2",params![self.key.turn,self.actor,now_ms()])?;
        }
        Ok(())
    }
}
fn immediate(st: &mut Storage) -> ApiResult<rusqlite::Transaction<'_>> {
    Ok(st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?)
}
fn lock(storage: &Mutex<Storage>) -> std::sync::MutexGuard<'_, Storage> {
    storage.lock().expect("storage mutex poisoned")
}
fn context(src: &Source, key: &Key, actor: &str, scope: &artifacts::Scope, seq: i64) -> Vec<u8> {
    json!([
        key,
        actor,
        src.anchor,
        src.epoch,
        src.root,
        src.identity,
        src.cancel,
        scope,
        src.direct,
        seq
    ])
    .to_string()
    .into_bytes()
}

fn remember(
    tx: &rusqlite::Transaction<'_>,
    key: &Key,
    src: &Source,
    ws: &Workspace,
    paths: &[String],
    sha: &str,
) -> ApiResult<()> {
    let Some(anchor) = src.anchor else {
        return Ok(());
    };
    let target = json!(paths).to_string();
    let binding = ws.binding_id();
    tx.execute("INSERT INTO swarm_export_previews(patch_id,turn_id,anchor,root,identity,binding,target,sha256,generated)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,1) ON CONFLICT(patch_id) DO NOTHING",
        params![key.run,key.turn,anchor,src.root,src.identity,binding,target,sha])?;
    let same:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM swarm_export_previews WHERE patch_id=?1 AND turn_id=?2 AND anchor=?3 AND root=?4
        AND identity=?5 AND binding=?6 AND target=?7 AND sha256=?8 AND generated=1)",
        params![key.run,key.turn,anchor,src.root,src.identity,binding,target,sha],|r|r.get(0))?;
    if !same {
        return Err(changed());
    }
    let reference = format!("{}:{}", src.epoch, key.run);
    if tx.execute("UPDATE swarm_group_messages SET patch_ref=?1 WHERE seq=?2 AND turn_id=?3 AND group_id=?4 AND run_id=?5 AND msg_kind='progress'
        AND (patch_ref IS NULL OR patch_ref=?1 OR patch_ref=?5)",params![reference,anchor,key.turn,key.group,key.run])?!=1{return Err(changed());}
    Ok(())
}

fn prepare(
    conn: &Connection,
    ws: &Workspace,
    key: &Key,
    src: &Source,
    scope: &artifacts::Scope,
    actor: &str,
    seq: i64,
) -> ApiResult<PreparedReview> {
    let review_paths = if let Some(p) = &src.direct {
        &p.changed_paths
    } else {
        &scope.paths
    };
    let plan = ws
        .prepare_review(
            &key.run,
            &src.epoch,
            review_paths,
            &scope.policy,
            &context(src, key, actor, scope, seq),
        )
        .map_err(failure)?;
    if let Some(p) = &src.direct {
        if plan.report.sha256.as_deref() != Some(&p.sha256)
            || plan.report.changed_paths != p.changed_paths
            || plan.revision != p.revision
            || plan.manifest_sha != p.manifest_sha256
        {
            return Err(changed());
        }
    } else if !artifacts::has_seal(
        conn,
        &key.run,
        &plan.manifest_sha,
        plan.report.sha256.as_deref().ok_or_else(changed)?,
    )? {
        return Err(ApiError::new("ARTIFACT_INVALID", "补丁缺少相符的持久封存"));
    }
    Ok(plan)
}

pub(crate) fn handle(
    storage: &Mutex<Storage>,
    data: &Path,
    actor: &str,
    request: &str,
    body: Value,
) -> ApiResult<Value> {
    let req: Request = serde_json::from_value(body).map_err(|_| bad())?;
    let key = req.key()?;
    let seq = req.seq()?;
    let call = Call {
        key: &key,
        actor,
        request,
    };
    let conn = readonly_connection(data)?;
    let src = source(&conn, actor, &key)?;
    let row = ledger(&conn, actor, &key)?;
    if let Some(row) = &row {
        if req.sha256.as_ref().is_some_and(|s| *s != row.sha) {
            return Err(changed());
        }
    }
    let response = |state: &str, seq: Option<i64>, deduplicated: bool| {
        json!({"ok":true,"runId":key.run,"patchId":key.run,
        "publication":state,"applySeq":seq.map(|n|n.to_string()),"deduplicated":deduplicated})
    };
    if matches!(req.action, Operation::Status) {
        if let Some(row) = row {
            if seq.is_some_and(|s| s != row.seq) {
                return Ok(
                    json!({"ok":true,"runId":key.run,"patchId":key.run,"publication":"notRecorded","currentApplySeq":row.seq.to_string(),"applySeq":req.apply_seq}),
                );
            }
            return Ok(response(&row.status, Some(row.seq), false));
        }
        return Ok(response("notRecorded", None, false));
    }
    let map_key = (actor.to_owned(), key.run.clone());
    if matches!(req.action, Operation::Discard) {
        let mut st = lock(storage);
        let matched = st.review_tickets.0.get(&map_key).is_some_and(|t| {
            t.key == key && Some(&t.id) == req.review_id.as_ref() && t.issued.elapsed() < TTL
        });
        if req.reject_batch == Some(true) {
            let tx = immediate(&mut st)?;
            source(&tx, actor, &key)?;
            if ledger(&tx, actor, &key)?.is_some_and(|r| r.status != "rejected") {
                return Err(pending());
            }
            let discarded:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM swarm_audit_logs WHERE target_type='run' AND target_id=?1 AND action='patch.discard' AND outcome='ok')",[&key.run],|r|r.get(0))?;
            if !discarded {
                if !matched {
                    if req.review_id.is_some() || req.patch_id.as_deref() != Some(&key.run) {
                        return Err(review_required());
                    }
                    let anchored: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM swarm_turn_runs r
                         JOIN swarm_turn_dispatches d ON d.id=r.dispatch_id AND d.turn_id=r.turn_id AND d.receipt_id=r.run_id
                         WHERE r.run_id=?1 AND r.turn_id=?2 AND d.phase='member' AND d.dispatch_state='settled'
                         AND json_extract(r.terminal_receipt_json,'$.outputRef')=r.run_id AND json_extract(r.drain_receipt_json,'$.verdict')='tree_exited')",
                        params![key.run,key.turn], |r| r.get(0))?;
                    if !anchored { return Err(review_required()); }
                }
                call.audit(
                    &tx,
                    "patch.discard",
                    "ok",
                    None,
                    json!({"patchId":key.run,"rejectBatch":true}),
                )?;
                call.update_view(&tx)?;
            }
            tx.commit()?;
        }
        if matched || req.reject_batch == Some(true) {
            st.review_tickets.0.remove(&map_key);
        }
        return Ok(
            json!({"ok":true,"runId":key.run,"discarded":matched||req.reject_batch==Some(true)}),
        );
    }
    if matches!(req.action, Operation::Confirm) {
        if let Some(row) = &row {
            if row.status == "applied" {
                if seq.is_some_and(|n| n != row.seq) {
                    return Err(changed());
                }
                return Ok(response("applied", Some(row.seq), true));
            }
            if row.status != "rejected" {
                return Err(pending());
            }
        }
        if req.review_id.is_none() || seq.is_none() {
            return Err(review_required());
        }
    }
    let ws = Workspace::open_existing(Path::new(&src.root), data).map_err(failure)?;
    if ws.directory_identity() != src.identity {
        return Err(revoked());
    }
    if matches!(req.action, Operation::Preview) {
        let visible:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM swarm_turn_runs WHERE run_id=?1 AND turn_id=?2
            AND json_extract(terminal_receipt_json,'$.outputRef')=run_id AND json_extract(drain_receipt_json,'$.verdict')='tree_exited')",
            params![key.run,key.turn],|r|r.get(0))?;
        if !visible {
            return Err(review::unavailable());
        }
        let (preview, revision) = ws.review_preview(&key.run, &src.epoch).map_err(failure)?;
        let value = json!({"ok":true,"runId":key.run,"patchId":key.run,"revision":revision,"sha256":preview.report.sha256,
            "report":preview.report,"patch":preview.patch,"canApply":false});
        if serde_json::to_vec(&value).map_or(true, |b| b.len() > 500 * 1024) {
            return Err(ApiError::new("RESPONSE_TOO_LARGE", "请分块浏览补丁原件"));
        }
        return Ok(value);
    }
    let scope_now = scope(&conn, data, actor, &key, &src, &ws)?;
    let n = next_seq(row.as_ref())?;
    if ws.has_pending().map_err(failure)? {
        return Err(pending());
    }
    if matches!(req.action, Operation::Prepare) {
        let plan = prepare(&conn, &ws, &key, &src, &scope_now, actor, n)?;
        if req.revision.as_deref() != Some(&plan.revision) {
            return Err(changed());
        }
        let sha = plan.report.sha256.as_deref().ok_or_else(changed)?;
        let mut st = lock(storage);
        st.review_tickets.0.retain(|_, t| t.issued.elapsed() < TTL);
        if st.review_tickets.0.len() >= 32 && !st.review_tickets.0.contains_key(&map_key) {
            return Err(ApiError::new("BUSY", "审批票达到上限"));
        }
        let tx = immediate(&mut st)?;
        let current = source(&tx, actor, &key)?;
        if context(&src, &key, actor, &scope_now, n)
            != context(
                &current,
                &key,
                actor,
                &scope(&tx, data, actor, &key, &current, &ws)?,
                n,
            )
            || next_seq(ledger(&tx, actor, &key)?.as_ref())? != n
        {
            return Err(changed());
        }
        artifacts::check_root(&tx, &src.identity)?;
        remember(&tx, &key, &src, &ws, &scope_now.paths, sha)?;
        call.audit(
            &tx,
            "patch.prepare",
            "ok",
            None,
            json!({"patchId":key.run,"applySeq":n.to_string()}),
        )?;
        tx.commit()?;
        let id = new_uuid();
        st.review_tickets.0.insert(
            map_key,
            Ticket {
                id: id.clone(),
                issued: Instant::now(),
                key: key.clone(),
                seq: n,
                digest: plan.digest,
                sha: sha.into(),
                revision: plan.revision.clone(),
            },
        );
        return Ok(
            json!({"ok":true,"runId":key.run,"patchId":key.run,"sha256":sha,"revision":plan.revision,
            "changedPaths":plan.report.changed_paths,"originalStatus":plan.report.status,"canApply":true,"reviewId":id,"expiresInMs":300000,"applySeq":n.to_string()}),
        );
    }
    let sha = req.sha256.as_deref().ok_or_else(bad)?;
    if seq != Some(n) {
        return Err(changed());
    }
    let (attempt, ticket_revision) = {
        let mut st = lock(storage);
        let ticket = st
            .review_tickets
            .0
            .get(&map_key)
            .filter(|t| {
                Some(&t.id) == req.review_id.as_ref()
                    && t.issued.elapsed() < TTL
                    && t.key == key
                    && t.seq == n
                    && t.sha == sha
            })
            .ok_or_else(review_required)?;
        let digest = ticket.digest.clone();
        let revision = ticket.revision.clone();
        st.review_tickets.0.remove(&map_key);
        let tx = immediate(&mut st)?;
        let current = source(&tx, actor, &key)?;
        let current_scope = scope(&tx, data, actor, &key, &current, &ws)?;
        if context(&src, &key, actor, &scope_now, n)
            != context(&current, &key, actor, &current_scope, n)
        {
            return Err(changed());
        }
        artifacts::check_root(&tx, &src.identity)?;
        let row = ledger(&tx, actor, &key)?;
        if next_seq(row.as_ref())? != n {
            return Err(changed());
        }
        let id = if let Some(row) = row {
            if row.sha != sha {
                return Err(changed());
            }
            if tx.execute("UPDATE swarm_patch_applies SET status='starting',apply_seq=?1,review_digest=?2,publish_granted=0,captured_epoch=?3,error_code=NULL,updated_at_ms=?4
                WHERE id=?5 AND turn_id=?6 AND actor_id=?7 AND client_apply_id=?8 AND patch_ref=?8 AND apply_seq=?9 AND status='rejected'
                  AND expected_sha256=?10 AND review_digest IS ?11 AND publish_granted=?12 AND captured_epoch=?13",
                params![n,digest,src.cancel,now_ms(),row.id,key.turn,actor,key.run,row.seq,sha,row.digest,row.granted,row.epoch])?!=1{return Err(changed());}
            row.id
        } else {
            let id = new_uuid();
            if tx.execute("INSERT INTO swarm_patch_applies(id,turn_id,patch_ref,actor_id,client_apply_id,expected_sha256,status,captured_epoch,updated_at_ms,apply_seq,review_digest,publish_granted)
                VALUES(?1,?2,?3,?4,?3,?5,'starting',?6,?7,?8,?9,0)",params![id,key.turn,key.run,actor,sha,src.cancel,now_ms(),n,digest])?!=1{return Err(changed());}
            id
        };
        call.audit(
            &tx,
            "patch.confirm",
            "accepted",
            None,
            json!({"applyId":id,"applySeq":n.to_string()}),
        )?;
        tx.commit()?;
        (
            ApplyAttempt {
                apply_id: id,
                apply_seq: n,
                review_digest: digest,
            },
            revision,
        )
    };
    let fence = RootFence::default();
    let permit = || -> ApiResult<()> {
        let mut st = lock(storage);
        let tx = immediate(&mut st)?;
        let current = source(&tx, actor, &key)?;
        let current_scope = scope(&tx, data, actor, &key, &current, &ws)?;
        if context(&src, &key, actor, &scope_now, n)
            != context(&current, &key, actor, &current_scope, n)
        {
            return Err(changed());
        }
        artifacts::check_root_except(&tx, &src.identity, Some(&attempt.apply_id))?;
        if tx.execute("UPDATE swarm_patch_applies SET publish_granted=1,updated_at_ms=?1 WHERE turn_id=?2 AND actor_id=?3 AND client_apply_id=?4
            AND patch_ref=?4 AND id=?5 AND apply_seq=?6 AND review_digest=?7 AND expected_sha256=?8 AND captured_epoch=?9
            AND status='starting' AND publish_granted=0",params![now_ms(),key.turn,actor,key.run,attempt.apply_id,n,attempt.review_digest,sha,src.cancel])?!=1{return Err(changed());}
        call.audit(
            &tx,
            "patch.publishPermit",
            "ok",
            None,
            json!({"applyId":attempt.apply_id,"applySeq":n.to_string()}),
        )?;
        tx.commit()?;
        Ok(())
    };
    let result = prepare(&conn, &ws, &key, &src, &scope_now, actor, n).and_then(|plan| {
        if plan.digest != attempt.review_digest
            || plan.revision != ticket_revision
            || plan.report.sha256.as_deref() != Some(sha)
        {
            return Err(changed());
        }
        ws.publish_review(plan, &fence, &attempt, || {
            permit().map_err(|e| WorkspaceError {
                code: e.code,
                message: e.message,
            })
        })
        .map_err(failure)
    });
    let (status, code) = match &result {
        Ok(_) => ("applied", None),
        Err(e)
            if fence.is_drained()
                && !matches!(
                    e.code,
                    "WORKSPACE_UNKNOWN" | "STORAGE_UNAVAILABLE" | "STORAGE_BUSY"
                ) =>
        {
            ("rejected", Some(e.code))
        }
        Err(e) => ("unknown", Some(e.code)),
    };
    settle(
        &mut lock(storage),
        &call,
        &attempt,
        sha,
        src.cancel,
        ("starting", status),
        code,
    )
    .map_err(|_| pending())?;
    result.map(|_| response("applied", Some(n), false))
}

fn settle(
    st: &mut Storage,
    call: &Call<'_>,
    a: &ApplyAttempt,
    sha: &str,
    epoch: i64,
    transition: (&str, &str),
    code: Option<&str>,
) -> ApiResult<()> {
    let (old,status) = transition;
    let tx = immediate(st)?;
    let row = ledger(&tx, call.actor, call.key)?.ok_or_else(changed)?;
    if (status=="applied"&&!row.granted)|| tx.execute("UPDATE swarm_patch_applies SET status=?1,error_code=?2,updated_at_ms=?3
       WHERE turn_id=?4 AND actor_id=?5 AND client_apply_id=?6 AND patch_ref=?6 AND id=?7 AND apply_seq=?8 AND review_digest=?9
         AND expected_sha256=?10 AND captured_epoch=?11 AND status=?12 AND publish_granted=?13",
       params![status,code,now_ms(),call.key.turn,call.actor,call.key.run,a.apply_id,a.apply_seq,a.review_digest,sha,epoch,old,row.granted])?!=1{return Err(changed());}
    call.audit(
        &tx,
        "patch.settle",
        match status {
            "applied" => "ok",
            "rejected" => "denied",
            _ => "unknown",
        },
        code,
        json!({"applyId":a.apply_id,"applySeq":a.apply_seq.to_string()}),
    )?;
    call.update_view(&tx)?;
    tx.commit()?;
    Ok(())
}

pub(super) fn reconcile(st: &mut Storage) -> ApiResult<()> {
    let rows=st.conn.prepare("SELECT a.id,a.turn_id,a.actor_id,a.client_apply_id,a.patch_ref,a.apply_seq,a.review_digest,a.expected_sha256,
        a.captured_epoch,a.status,a.publish_granted,t.group_id,COALESCE(e.root,json_extract(s.proof_json,'$.root')),
        COALESCE(e.identity,json_extract(s.proof_json,'$.directoryIdentity')),e.binding
        FROM swarm_patch_applies a LEFT JOIN swarm_export_previews e ON e.turn_id=a.turn_id AND e.patch_id=a.patch_ref AND e.sha256=a.expected_sha256
        LEFT JOIN swarm_group_turns t ON t.id=e.turn_id
        LEFT JOIN swarm_assets s ON s.turn_id=a.turn_id AND s.id=a.patch_ref AND s.run_id=a.patch_ref AND s.kind='direct_patch'
           AND json_extract(s.proof_json,'$.actor')=a.actor_id AND json_extract(s.proof_json,'$.sha256')=a.expected_sha256
        LEFT JOIN swarm_direct_turns d ON d.id=s.turn_id AND d.actor_id=a.actor_id
        WHERE a.apply_seq>0 AND a.status IN ('starting','unknown') AND (s.id IS NULL OR d.id IS NOT NULL)")?
        .query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,i64>(5)?,
            r.get::<_,Option<String>>(6)?,r.get::<_,String>(7)?,r.get::<_,i64>(8)?,r.get::<_,String>(9)?,r.get::<_,bool>(10)?,
            r.get::<_,Option<String>>(11)?,r.get::<_,Option<String>>(12)?,r.get::<_,Option<String>>(13)?,r.get::<_,Option<String>>(14)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (
        id,
        turn,
        actor,
        client,
        run,
        seq,
        digest,
        sha,
        epoch,
        old,
        granted,
        group,
        root,
        identity,
        binding,
    ) in rows
    {
        let Some(digest) = digest.filter(|d| valid_sha(d)) else {
            continue;
        };
        if client != run {
            continue;
        }
        let attempt = ApplyAttempt {
            apply_id: id.clone(),
            apply_seq: seq,
            review_digest: digest,
        };
        let mut status = "unknown";
        if let (Some(root), Some(identity)) = (root, identity) {
            if let Ok(ws) = Workspace::open_existing(Path::new(&root), &st.data_dir) {
                if ws.directory_identity() == identity
                    && binding.is_none_or(|b| b == ws.binding_id())
                {
                    match ws.reconcile_review(&run, &sha, Some(&attempt)) {
                        Ok(Some(_)) if granted => status = "applied",
                        Ok(None)
                            if !granted
                                && old == "starting"
                                && ws.has_pending().is_ok_and(|v| !v) =>
                        {
                            status = "rejected"
                        }
                        _ => (),
                    }
                }
            }
        }
        if status == old {
            continue;
        }
        let key = Key { group, turn, run };
        let call = Call {
            key: &key,
            actor: &actor,
            request: &id,
        };
        settle(
            st,
            &call,
            &attempt,
            &sha,
            epoch,
            (&old, status),
            if status == "unknown" {
                Some("WORKSPACE_UNKNOWN")
            } else {
                None
            },
        )?;
    }
    Ok(())
}
