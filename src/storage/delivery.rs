//! Exports are new host-named files. The separate WorkspacePatch op uses only the original grant.
use super::*;
use crate::workspace::{
    PublishMode, RootFence, Workspace, WorkspaceError, WorkspacePolicy, WorkspaceStatus,
};
use serde::Deserialize;
use std::os::unix::fs::MetadataExt;
mod review_apply;
pub(super) use review_apply::ReviewTickets;
pub(crate) use review_apply::{handle as handle_review_patch, DirectReadProof};

pub(crate) fn direct_read_proof(conn:&Connection,data:&Path,actor:&str,turn:&str,run:&str) -> ApiResult<DirectReadProof> {
    review_apply::direct_read_proof(conn,data,actor,turn,run)
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Action {
    Preview {
        group_id: Option<String>,
        turn_id: Option<String>,
        direct_turn_id: Option<String>,
        run_id: Option<String>,
    },
    Confirm {
        group_id: Option<String>,
        turn_id: Option<String>,
        direct_turn_id: Option<String>,
        run_id: Option<String>,
        patch_id: String,
        sha256: String,
        confirm: bool,
    },
}
fn failure(e: WorkspaceError) -> ApiError {
    ApiError::new(e.code, e.message)
}
fn invalid() -> ApiError {
    ApiError::new("STALE_PREVIEW", "工作区或补丁已变化，请重新绑定并预览。")
}

fn settle(st: &mut Storage, patch: &str) -> ApiResult<()> {
    let tx = st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (turn, group, actor, request): (String, String, String, String) = tx.query_row(
        "SELECT a.turn_id,t.group_id,a.actor_id,a.id FROM swarm_patch_applies a
         JOIN swarm_group_turns t ON t.id=a.turn_id
         WHERE a.patch_ref=?1 AND a.apply_seq=0 AND a.status IN ('starting','unknown')",
        [patch],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    tx.execute(
        "UPDATE swarm_patch_applies SET status='applied',updated_at_ms=?2 WHERE id=?1",
        params![request, now_ms()],
    )?;
    insert_audit_tx(
        &tx,
        &AuditEntry {
            actor_source: "desktop",
            actor_user: &actor,
            request_id: &request,
            action: "turn.export",
            target_type: "turn",
            target_id: Some(&turn),
            outcome: "ok",
            error_code: None,
            summary: json!({"patchId":patch}),
        },
    )?;
    bump_group_revision_tx(&tx, &group, now_ms())?;
    tx.commit()?;
    Ok(())
}

pub(super) fn reconcile(st: &mut Storage) -> ApiResult<()> {
    let pending = st.conn.prepare("SELECT e.patch_id,e.root,e.identity,e.binding,e.target,e.sha256
        FROM swarm_patch_applies a JOIN swarm_export_previews e ON e.patch_id=a.patch_ref AND e.turn_id=a.turn_id
        WHERE a.apply_seq=0 AND a.status IN ('starting','unknown') AND a.expected_sha256=e.sha256")?
        .query_map([],|r|Ok([r.get::<_,String>(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?]))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for [patch, root, identity, binding, target, sha] in pending {
        let proven = Workspace::open(Path::new(&root), &st.data_dir).is_ok_and(|ws| {
            ws.directory_identity() == identity
                && ws.binding_id() == binding
                && ws.reconcile_review(&patch, &sha, None).is_ok_and(|p| {
                    p.is_some_and(|p| {
                        p.patch_id.as_ref() == Some(&patch)
                            && p.sha256.as_ref() == Some(&sha)
                            && if target.starts_with('[') {
                                serde_json::from_str::<Vec<String>>(&target).is_ok_and(|paths| {
                                    !p.changed_paths.is_empty()
                                        && p.changed_paths.iter().all(|p| paths.contains(p))
                                })
                            } else {
                                p.changed_paths == [target]
                            }
                    })
                })
        });
        if proven {
            settle(st, &patch)?;
        } else {
            st.conn.execute("UPDATE swarm_patch_applies SET status='unknown',updated_at_ms=?2 WHERE patch_ref=?1 AND status='starting' AND apply_seq=0",params![patch,now_ms()])?;
        }
    }
    let direct_pending = st
        .conn
        .prepare(
            "SELECT a.id, a.turn_id, a.actor_id, s.id, s.seal_sha, s.proof_json
             FROM swarm_patch_applies a
             JOIN swarm_assets s ON s.id=a.patch_ref AND s.turn_id=a.turn_id AND s.kind='direct_export'
             WHERE a.apply_seq=0 AND a.status IN ('starting','unknown') AND a.expected_sha256=s.seal_sha",
        )?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (req_id, turn_id, actor, patch_id, sha, proof_raw) in direct_pending {
        let proof: Value = serde_json::from_str(&proof_raw).unwrap_or(Value::Null);
        let root = proof["root"].as_str().unwrap_or("");
        let identity = proof["directoryIdentity"].as_str().unwrap_or("");
        let binding = proof["binding"].as_str().unwrap_or("");
        let target = proof["target"].as_str().unwrap_or("");
        let proven = !root.is_empty()
            && Workspace::open(Path::new(root), &st.data_dir).is_ok_and(|ws| {
                ws.directory_identity() == identity
                    && ws.binding_id() == binding
                    && ws.reconcile_review(&patch_id, &sha, None).is_ok_and(|p| {
                        p.is_some_and(|p| {
                            p.patch_id.as_ref() == Some(&patch_id)
                                && p.sha256.as_ref() == Some(&sha)
                                && p.changed_paths == [target]
                        })
                    })
            });
        let tx = st
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if proven {
            tx.execute(
                "UPDATE swarm_patch_applies SET status='applied', updated_at_ms=?2 WHERE id=?1",
                params![req_id, now_ms()],
            )?;
            tx.execute(
                "UPDATE swarm_assets SET state='applied', updated_ms=?2 WHERE id=?1",
                params![patch_id, now_ms()],
            )?;
            insert_audit_tx(
                &tx,
                &AuditEntry {
                    actor_source: "desktop",
                    actor_user: &actor,
                    request_id: &req_id,
                    action: "turn.export",
                    target_type: "direct_turn",
                    target_id: Some(&turn_id),
                    outcome: "ok",
                    error_code: None,
                    summary: json!({"patchId": patch_id}),
                },
            )?;
        } else {
            tx.execute(
                "UPDATE swarm_patch_applies SET status='unknown', updated_at_ms=?2 WHERE id=?1 AND status='starting'",
                params![req_id, now_ms()],
            )?;
        }
        tx.commit()?;
    }
    review_apply::reconcile(st)
}

pub fn handle(
    storage: &std::sync::Mutex<Storage>,
    data_dir: &Path,
    actor: &str,
    request_id: &str,
    body: Value,
) -> ApiResult<Value> {
    let conn = readonly_connection(data_dir)?;
    let writer = || storage.lock().expect("storage mutex poisoned");
    let action: Action = serde_json::from_value(body)
        .map_err(|_| ApiError::new("INVALID_REQUEST", "交付请求无效。"))?;
    let (group_opt, turn_opt, direct_opt, run) = match &action {
        Action::Preview {
            group_id,
            turn_id,
            direct_turn_id,
            run_id,
        }
        | Action::Confirm {
            group_id,
            turn_id,
            direct_turn_id,
            run_id,
            ..
        } => (group_id, turn_id, direct_turn_id, run_id),
    };
    let (group, turn) = match (group_opt, turn_opt, direct_opt) {
        (Some(g), Some(t), None) => (g, t),
        (None, None, Some(dt)) => {
            return handle_direct_delivery(storage, data_dir, actor, request_id, dt, run.as_deref(), &action);
        }
        _ => return Err(ApiError::new("INVALID_REQUEST", "交付请求须指定 groupId+turnId 或 directTurnId。")),
    };
    let epoch = artifacts::binding_epoch(&conn, group)?;
    let (root,identity,seq,patch):(Option<String>,Option<String>,i64,Option<String>)=conn.query_row(
        "SELECT g.workspace_dir,g.workspace_identity,t.user_message_seq,m.patch_ref
         FROM swarm_groups g JOIN swarm_group_turns t ON t.group_id=g.id
         JOIN swarm_group_messages m ON m.seq=t.user_message_seq AND m.group_id=g.id AND m.turn_id=t.id
         WHERE g.id=?1 AND g.status='active' AND t.id=?2 AND t.status IN ('completed','partial')
         AND NOT EXISTS(SELECT 1 FROM swarm_turn_dispatches d WHERE d.turn_id=t.id AND d.dispatch_state NOT IN ('settled','cancelled'))",
         params![group,turn],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))
    ).optional()?.ok_or_else(||ApiError::new("STATE_CONFLICT","只能交付已收口且有结果的轮次。"))?;
    let (anchor, patch, target, generated) = if let Some(run) = run {
        let (card,previous,generated,order):(i64,Option<String>,Option<String>,i64)=conn.query_row(
            "SELECT m.seq,m.patch_ref,json_extract(r.terminal_receipt_json,'$.outputRef'),d.plan_order FROM swarm_group_messages m
             JOIN swarm_turn_runs r ON r.run_id=m.run_id AND r.turn_id=m.turn_id
             JOIN swarm_turn_dispatches d ON d.id=r.dispatch_id AND d.turn_id=m.turn_id
             WHERE m.group_id=?1 AND m.turn_id=?2 AND m.run_id=?3 AND d.phase='member'
               AND d.receipt_id=r.run_id AND d.dispatch_state='settled'
               AND json_extract(r.terminal_receipt_json,'$.status')='completed'
               AND json_extract(r.drain_receipt_json,'$.verdict')='tree_exited'
             ORDER BY m.seq DESC LIMIT 1",params![group,turn,run],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?))
        ).optional()?.ok_or_else(invalid)?;
        let name = if generated.is_some() {
            format!("SwarmBot-{seq}-result-{order}.md")
        } else {
            format!("SwarmBot-{seq}-{card}.md")
        };
        (card, previous, name, generated)
    } else {
        (seq, patch, format!("SwarmBot-{seq}.md"), None)
    };
    if let Action::Confirm {
        patch_id,
        sha256,
        confirm: true,
        ..
    } = &action
    {
        let original: Option<String> = conn
            .query_row(
                "SELECT e.root FROM swarm_patch_applies a
          JOIN swarm_export_previews e ON a.turn_id=e.turn_id AND e.patch_id=a.patch_ref
          WHERE a.turn_id=?1 AND a.actor_id=?2 AND a.client_apply_id=?3 AND a.status='applied'
          AND a.expected_sha256=?4 AND e.anchor=?5 AND e.target=?6 AND a.apply_seq=0",
                params![turn, actor, patch_id, sha256, anchor, target],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(original) = original {
            return Ok(
                json!({"ok":true,"deduplicated":true,"path":Path::new(&original).join(&target)}),
            );
        }
    }
    let dir = root.ok_or_else(|| ApiError::new("NO_WORKSPACE", "请先在群管理中绑定交付目录。"))?;
    let root = validate_data_dir(Path::new(&dir))?;
    let full = root.join(&target);
    let ws = Workspace::open(&root, data_dir).map_err(failure)?;
    artifacts::check_root(&conn, &ws.directory_identity())?;
    let info = fs::metadata(&root).map_err(|_| invalid())?;
    if identity.as_deref() != Some(ws.directory_identity().as_str())
        || identity != Some(format!("dev-ino:v1:{}:{}", info.dev(), info.ino()))
    {
        return Err(invalid());
    }
    if !matches!(fs::symlink_metadata(&full),Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
        return Err(ApiError::new(
            "DESTINATION_EXISTS",
            "交付文件已存在或不可检查。不会覆盖，请先到目录中核对。",
        ));
    }
    let policy = WorkspacePolicy {
        write_scope_globs: vec![target.clone()],
        ..Default::default()
    };
    let fence = RootFence::default();
    let remember = |id: &str, sha: &str, member: bool| -> ApiResult<()> {
        let mut st = writer();
        let tx = st
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if artifacts::binding_epoch(&tx, group)? != epoch {
            return Err(invalid());
        }
        tx.execute("INSERT INTO swarm_export_previews(patch_id,turn_id,anchor,root,identity,binding,target,sha256,generated)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9) ON CONFLICT(patch_id) DO NOTHING",
            params![id,turn,anchor,dir,identity,ws.binding_id(),target,sha,member])?;
        tx.execute(
            "UPDATE swarm_group_messages SET patch_ref=?1 WHERE seq=?2 AND turn_id=?3",
            params![format!("{epoch}:{id}"), anchor, turn],
        )?;
        tx.commit()?;
        Ok(())
    };
    match &action {
        Action::Preview { .. } => {
            if let Some(id) = generated {
                let preview = ws.preview(&id).map_err(failure)?;
                if !preview.can_apply || preview.report.changed_paths != [target.as_str()] {
                    return Err(invalid());
                }
                remember(
                    &id,
                    preview.report.sha256.as_deref().ok_or_else(invalid)?,
                    true,
                )?;
                return Ok(
                    json!({"ok":true,"runId":run,"patchId":id,"sha256":preview.report.sha256,"path":full,"patch":preview.patch}),
                );
            }
            let mut markdown = format!("# SwarmBot · 第 {seq} 轮\n\n");
            let mut stmt=conn.prepare("SELECT sender_name,content_md,sender_model FROM swarm_group_messages WHERE turn_id=?1 AND group_id=?2 AND (?3 IS NULL OR seq IN (?4,?5)) ORDER BY seq")?;
            let mut rows = stmt.query(params![turn, group, run, seq, anchor])?;
            while let Some(row) = rows.next()? {
                let mut name: String = row.get(0)?;
                let content: String = row.get(1)?;
                if let Some(model) = recorded_model(row.get(2)?) {
                    name.push_str(" · ");
                    name.push_str(&model);
                }
                markdown.push_str(&format!("## {name}\n\n{content}\n\n"));
                if markdown.len() > 128 * 1024 {
                    return Err(ApiError::new(
                        "RESPONSE_TOO_LARGE",
                        "交付内容超过 128 KiB，请分轮整理。",
                    ));
                }
            }
            let draft = ws
                .begin_new(
                    &fence,
                    policy,
                    PublishMode::PatchOnly,
                    &target,
                    &new_uuid(),
                    markdown.as_bytes(),
                )
                .map_err(failure)?;
            let report = draft.finish().map_err(failure)?;
            let id = report.patch_id.ok_or_else(invalid)?;
            let preview = ws.preview(&id).map_err(failure)?;
            if !preview.can_apply {
                return Err(invalid());
            }
            remember(
                &id,
                preview.report.sha256.as_deref().ok_or_else(invalid)?,
                false,
            )?;
            Ok(
                json!({"ok":true,"runId":run,"patchId":id,"sha256":preview.report.sha256,"path":full,"patch":preview.patch}),
            )
        }
        Action::Confirm {
            patch_id,
            sha256,
            confirm,
            ..
        } => {
            let preview_ref = format!("{epoch}:{patch_id}");
            if !confirm || patch.as_ref() != Some(&preview_ref) {
                return Err(invalid());
            }
            {
                let mut st = writer();
                let tx = st
                    .conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)?;
                if artifacts::binding_epoch(&tx, group)? != epoch {
                    return Err(invalid());
                }
                artifacts::check_root(&tx, &ws.directory_identity())?;
                let n=tx.execute("INSERT INTO swarm_patch_applies(id,turn_id,patch_ref,actor_id,client_apply_id,expected_sha256,status,captured_epoch,updated_at_ms)
                    SELECT ?1,t.id,e.patch_id,?2,e.patch_id,e.sha256,'starting',t.cancel_epoch,?3
                    FROM swarm_export_previews e JOIN swarm_group_turns t ON t.id=e.turn_id
                    JOIN swarm_groups g ON g.id=t.group_id JOIN swarm_group_messages m ON m.seq=e.anchor AND m.turn_id=t.id
                    WHERE g.id=?4 AND g.status='active' AND g.workspace_dir=e.root AND g.workspace_identity=e.identity
                    AND m.patch_ref=?5 AND e.turn_id=?6 AND e.patch_id=?7 AND e.sha256=?8 AND e.binding=?9 AND e.target=?10
                    ON CONFLICT(turn_id,actor_id,client_apply_id) DO UPDATE SET id=excluded.id,status='starting',captured_epoch=excluded.captured_epoch,error_code=NULL,updated_at_ms=excluded.updated_at_ms
                    WHERE swarm_patch_applies.status='rejected' AND swarm_patch_applies.apply_seq=0 AND swarm_patch_applies.expected_sha256=excluded.expected_sha256",
                    params![request_id,actor,now_ms(),group,preview_ref,turn,patch_id,sha256,ws.binding_id(),target])?;
                if n != 1 {
                    return Err(invalid());
                }
                insert_audit_tx(
                    &tx,
                    &AuditEntry {
                        actor_source: "desktop",
                        actor_user: actor,
                        request_id,
                        action: "turn.export",
                        target_type: "turn",
                        target_id: Some(turn),
                        outcome: "accepted",
                        error_code: None,
                        summary: json!({"patchId":patch_id}),
                    },
                )?;
                bump_group_revision_tx(&tx, group, now_ms())?;
                tx.commit()?;
            }
            let report = match ws.apply(&fence, patch_id, sha256, true, &policy) {
                Ok(report) => report,
                Err(err) => {
                    let status = if fence.is_drained() && err.code != "WORKSPACE_UNKNOWN" {
                        "rejected"
                    } else {
                        "unknown"
                    };
                    let mut st = storage.lock().expect("storage mutex poisoned");
                    let tx = st
                        .conn
                        .transaction_with_behavior(TransactionBehavior::Immediate)?;
                    tx.execute("UPDATE swarm_patch_applies SET status=?1,error_code=?2,updated_at_ms=?3 WHERE id=?4 AND status='starting'",params![status,err.code,now_ms(),request_id])?;
                    insert_audit_tx(
                        &tx,
                        &AuditEntry {
                            actor_source: "desktop",
                            actor_user: actor,
                            request_id,
                            action: "turn.export",
                            target_type: "turn",
                            target_id: Some(turn),
                            outcome: if status == "rejected" {
                                "denied"
                            } else {
                                "unknown"
                            },
                            error_code: Some(err.code),
                            summary: json!({"patchId":patch_id}),
                        },
                    )?;
                    bump_group_revision_tx(&tx, group, now_ms())?;
                    tx.commit()?;
                    return Err(failure(err));
                }
            };
            if !fence.is_drained() || report.status != WorkspaceStatus::Merged {
                return Err(ApiError::new(
                    "DELIVERY_NOT_CONFIRMED",
                    "写入未确认，请核对目录。",
                ));
            }
            settle(&mut writer(), patch_id).map_err(|_| {
                ApiError::new("AUDIT_FAILED", "文件已写入，审计未确认，请核对目录。")
            })?;
            Ok(json!({"ok":true,"path":full}))
        }
    }
}

fn handle_direct_delivery(
    storage: &std::sync::Mutex<Storage>,
    data_dir: &Path,
    actor: &str,
    request_id: &str,
    direct_turn_id: &str,
    run: Option<&str>,
    action: &Action,
) -> ApiResult<Value> {
    let conn = readonly_connection(data_dir)?;
    let (input_raw, cfg_raw, cancel_epoch): (String, String, i64) = conn
        .query_row(
            "SELECT input_json, config_json, cancel_epoch FROM swarm_direct_turns
             WHERE id=?1 AND actor_id=?2 AND status IN ('completed','partial')
               AND NOT EXISTS(SELECT 1 FROM swarm_turn_dispatches d WHERE d.turn_id=swarm_direct_turns.id AND d.dispatch_state NOT IN ('settled','cancelled'))",
            params![direct_turn_id, actor],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or_else(|| ApiError::new("STATE_CONFLICT", "只能交付已收口且有结果的独立轮次。"))?;
    let cfg: Value = snapshot_json(&cfg_raw)?;
    let grant_op_id = cfg
        .get("grantOpId")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new("NO_WORKSPACE", "该独立轮次未绑定授权交付目录。"))?;
    let grant_raw: String = conn
        .query_row(
            "SELECT result_json FROM swarm_ops WHERE id=?1 AND actor=?2 AND op='rootGrant' AND state='done'",
            params![grant_op_id, actor],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| ApiError::new("NO_WORKSPACE", "工作根授权不存在或已撤销。"))?;
    let grant: Value = snapshot_json(&grant_raw)?;
    if grant["active"] != true {
        return Err(invalid());
    }
    let dir_str = grant["root"].as_str().ok_or_else(invalid)?;
    let identity = grant["directoryIdentity"].as_str().ok_or_else(invalid)?;
    let root = validate_data_dir(Path::new(dir_str))?;
    let info = fs::metadata(&root).map_err(|_| invalid())?;
    let ws = Workspace::open(&root, data_dir).map_err(failure)?;
    artifacts::check_root(&conn, &ws.directory_identity())?;
    if identity != ws.directory_identity()
        || identity != format!("dev-ino:v1:{}:{}", info.dev(), info.ino())
    {
        return Err(invalid());
    }
    let short_turn: String = direct_turn_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(12)
        .collect();
    let target = if let Some(rid) = run {
        let short_run: String = rid.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
        format!("SwarmBot-direct-{short_turn}-{short_run}.md")
    } else {
        format!("SwarmBot-direct-{short_turn}.md")
    };
    let full = root.join(&target);

    if let Action::Confirm {
        patch_id,
        sha256,
        confirm: true,
        ..
    } = action
    {
        let existing: Option<String> = conn
            .query_row(
                "SELECT json_extract(s.proof_json,'$.root') FROM swarm_patch_applies a
                 JOIN swarm_assets s ON s.id=a.patch_ref AND s.turn_id=a.turn_id AND s.kind='direct_export'
                 WHERE a.turn_id=?1 AND a.actor_id=?2 AND a.client_apply_id=?3 AND a.status='applied'
                   AND a.expected_sha256=?4 AND a.apply_seq=0 AND json_extract(s.proof_json,'$.target')=?5",
                params![direct_turn_id, actor, patch_id, sha256, target],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(orig) = existing {
            return Ok(json!({"ok": true, "deduplicated": true, "path": Path::new(&orig).join(&target)}));
        }
    }

    if !matches!(fs::symlink_metadata(&full), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
        return Err(ApiError::new(
            "DESTINATION_EXISTS",
            "交付文件已存在或不可检查。不会覆盖，请先到目录中核对。",
        ));
    }

    let policy = WorkspacePolicy {
        write_scope_globs: vec![target.clone()],
        ..Default::default()
    };
    let fence = RootFence::default();
    match action {
        Action::Preview { .. } => {
            let input: Value = snapshot_json(&input_raw)?;
            let task = input.get("task").and_then(Value::as_str).unwrap_or("");
            let mut markdown = format!("# SwarmBot 直派交付 · {direct_turn_id}\n\n## 任务\n\n{task}\n\n");
            let mut stmt = conn.prepare(
                "SELECT r.bot_id, json_extract(r.terminal_receipt_json,'$.summary')
                 FROM swarm_turn_runs r
                 WHERE r.turn_id=?1 AND (?2 IS NULL OR r.run_id=?2)
                   AND json_extract(r.terminal_receipt_json,'$.status')='completed'
                   AND EXISTS(SELECT 1 FROM swarm_turn_dispatches d WHERE d.turn_id=r.turn_id AND d.receipt_id=r.run_id)
                 ORDER BY r.created_at_ms, r.run_id",
            )?;
            let mut rows = stmt.query(params![direct_turn_id, run])?;
            let mut seen = false;
            while let Some(row) = rows.next()? {
                seen = true;
                let bot_id: String = row.get(0)?;
                let sum: Option<String> = row.get(1)?;
                if let Some(text) = sum {
                    markdown.push_str(&format!("## {bot_id}\n\n{text}\n\n"));
                }
                if markdown.len() > 128 * 1024 {
                    return Err(ApiError::new("RESPONSE_TOO_LARGE", "交付内容超过 128 KiB。"));
                }
            }
            if run.is_some() && !seen {
                return Err(invalid());
            }
            let draft = ws
                .begin_new(&fence, policy, PublishMode::PatchOnly, &target, &new_uuid(), markdown.as_bytes())
                .map_err(failure)?;
            let report = draft.finish().map_err(failure)?;
            let id = report.patch_id.ok_or_else(invalid)?;
            let preview = ws.preview(&id).map_err(failure)?;
            if !preview.can_apply {
                return Err(invalid());
            }
            let sha = preview.report.sha256.as_deref().ok_or_else(invalid)?;
            let proof = json!({
                "actor": actor,
                "directTurnId": direct_turn_id,
                "root": dir_str,
                "directoryIdentity": identity,
                "binding": ws.binding_id(),
                "target": target,
                "sha256": sha,
            });
            let mut st = storage.lock().expect("storage mutex poisoned");
            let tx = st.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "INSERT INTO swarm_assets(id,run_id,turn_id,kind,relative_key,seal_sha,state,proof_json,updated_ms)
                 VALUES(?1,?2,?3,'direct_export',?4,?5,'sealed',?6,?7)
                 ON CONFLICT(id) DO UPDATE SET seal_sha=excluded.seal_sha,proof_json=excluded.proof_json,updated_ms=excluded.updated_ms",
                params![id, run, direct_turn_id, format!("direct-export/{id}"), sha, proof.to_string(), now_ms()],
            )?;
            tx.commit()?;
            Ok(json!({
                "ok": true,
                "directTurnId": direct_turn_id,
                "runId": run,
                "patchId": id,
                "sha256": sha,
                "path": full,
                "patch": preview.patch,
            }))
        }
        Action::Confirm {
            patch_id,
            sha256,
            confirm,
            ..
        } => {
            if !confirm {
                return Err(invalid());
            }
            {
                let mut st = storage.lock().expect("storage mutex poisoned");
                let tx = st.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                artifacts::check_root(&tx, &ws.directory_identity())?;
                let proof_raw: String = tx
                    .query_row(
                        "SELECT proof_json FROM swarm_assets WHERE id=?1 AND turn_id=?2 AND kind='direct_export' AND state='sealed' AND seal_sha=?3",
                        params![patch_id, direct_turn_id, sha256],
                        |r| r.get(0),
                    )
                    .optional()?
                    .ok_or_else(invalid)?;
                let proof: Value = snapshot_json(&proof_raw)?;
                if proof["actor"].as_str() != Some(actor)
                    || proof["root"].as_str() != Some(dir_str)
                    || proof["directoryIdentity"].as_str() != Some(identity)
                    || proof["binding"].as_str() != Some(ws.binding_id().as_str())
                    || proof["target"].as_str() != Some(target.as_str())
                {
                    return Err(invalid());
                }
                let n = tx.execute(
                    "INSERT INTO swarm_patch_applies(id,turn_id,patch_ref,actor_id,client_apply_id,expected_sha256,status,captured_epoch,updated_at_ms)
                     VALUES(?1,?2,?3,?4,?3,?5,'starting',?6,?7)
                     ON CONFLICT(turn_id,actor_id,client_apply_id) DO UPDATE SET id=excluded.id,status='starting',captured_epoch=excluded.captured_epoch,error_code=NULL,updated_at_ms=excluded.updated_at_ms
                    WHERE swarm_patch_applies.status='rejected' AND swarm_patch_applies.apply_seq=0 AND swarm_patch_applies.expected_sha256=excluded.expected_sha256",
                    params![request_id, direct_turn_id, patch_id, actor, sha256, cancel_epoch, now_ms()],
                )?;
                if n != 1 {
                    return Err(invalid());
                }
                insert_audit_tx(
                    &tx,
                    &AuditEntry {
                        actor_source: "desktop",
                        actor_user: actor,
                        request_id,
                        action: "turn.export",
                        target_type: "direct_turn",
                        target_id: Some(direct_turn_id),
                        outcome: "accepted",
                        error_code: None,
                        summary: json!({"patchId": patch_id}),
                    },
                )?;
                tx.commit()?;
            }
            let report = match ws.apply(&fence, patch_id, sha256, true, &policy) {
                Ok(report) => report,
                Err(err) => {
                    let status = if fence.is_drained() && err.code != "WORKSPACE_UNKNOWN" {
                        "rejected"
                    } else {
                        "unknown"
                    };
                    let mut st = storage.lock().expect("storage mutex poisoned");
                    let tx = st
                        .conn
                        .transaction_with_behavior(TransactionBehavior::Immediate)?;
                    tx.execute(
                        "UPDATE swarm_patch_applies SET status=?1, error_code=?2, updated_at_ms=?3 WHERE id=?4 AND status='starting'",
                        params![status, err.code, now_ms(), request_id],
                    )?;
                    insert_audit_tx(
                        &tx,
                        &AuditEntry {
                            actor_source: "desktop",
                            actor_user: actor,
                            request_id,
                            action: "turn.export",
                            target_type: "direct_turn",
                            target_id: Some(direct_turn_id),
                            outcome: if status == "rejected" { "denied" } else { "unknown" },
                            error_code: Some(err.code),
                            summary: json!({"patchId": patch_id}),
                        },
                    )?;
                    tx.commit()?;
                    return Err(failure(err));
                }
            };
            if !fence.is_drained() || report.status != WorkspaceStatus::Merged {
                return Err(ApiError::new("DELIVERY_NOT_CONFIRMED", "写入未确认，请核对目录。"));
            }
            let mut st = storage.lock().expect("storage mutex poisoned");
            let tx = st.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "UPDATE swarm_patch_applies SET status='applied', updated_at_ms=?2 WHERE id=?1",
                params![request_id, now_ms()],
            )?;
            tx.execute(
                "UPDATE swarm_assets SET state='applied', updated_ms=?2 WHERE id=?1",
                params![patch_id, now_ms()],
            )?;
            insert_audit_tx(
                &tx,
                &AuditEntry {
                    actor_source: "desktop",
                    actor_user: actor,
                    request_id,
                    action: "turn.export",
                    target_type: "direct_turn",
                    target_id: Some(direct_turn_id),
                    outcome: "ok",
                    error_code: None,
                    summary: json!({"patchId": patch_id}),
                },
            )?;
            tx.commit()?;
            Ok(json!({ "ok": true, "path": full }))
        }
    }
}
