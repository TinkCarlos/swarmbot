//! Direct, Delegate, Test, and Bot/Run Management operations (API-27).
use super::*;
use crate::workspace::{PublishMode, RootFence, WorkspacePolicy};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) struct ActiveDirectRun {
    pub turn_id: String,
    pub root_run_id: String,
    pub ancestors: Vec<String>,
    pub cancel: Arc<AtomicBool>,
    pub fence: RootFence,
}

type TurnOverlaySlot = (
    Arc<crate::workspace::cow_sandbox::TurnStagingOverlay>,
    PublishMode,
);

#[derive(Default)]
pub(crate) struct DirectRegistry {
    runs: Mutex<HashMap<String, ActiveDirectRun>>,
    turn_overlays: Mutex<HashMap<String, TurnOverlaySlot>>,
}

impl DirectRegistry {
    pub fn set_turn_overlay(
        &self,
        turn_id: String,
        overlay: Arc<crate::workspace::cow_sandbox::TurnStagingOverlay>,
        mode: PublishMode,
    ) {
        self.turn_overlays
            .lock()
            .expect("turn overlays poisoned")
            .insert(turn_id, (overlay, mode));
    }

    pub fn get_turn_overlay(&self, turn_id: &str) -> Option<TurnOverlaySlot> {
        self.turn_overlays
            .lock()
            .expect("turn overlays poisoned")
            .get(turn_id)
            .cloned()
    }

    pub fn clear_turn_overlay(&self, turn_id: &str) {
        self.turn_overlays
            .lock()
            .expect("turn overlays poisoned")
            .remove(turn_id);
    }

    pub fn insert(&self, run_id: String, entry: ActiveDirectRun) {
        let mut map = self.runs.lock().expect("direct runs poisoned");
        if entry.ancestors.iter().any(|anc| {
            map.get(anc)
                .is_some_and(|p| p.cancel.load(Ordering::SeqCst) || p.fence.is_stopped())
        }) {
            entry.fence.stop();
            entry.cancel.store(true, Ordering::SeqCst);
        }
        map.insert(run_id, entry);
    }

    pub fn ancestors_for(&self, parent_run_id: Option<&str>) -> Vec<String> {
        let Some(pid) = parent_run_id else {
            return Vec::new();
        };
        let map = self.runs.lock().expect("direct runs poisoned");
        let mut out = map.get(pid).map(|e| e.ancestors.clone()).unwrap_or_default();
        out.push(pid.to_owned());
        out
    }

    pub fn rebind_ancestor(&self, old_run_id: &str, new_run_id: &str) {
        let mut map = self.runs.lock().expect("direct runs poisoned");
        for entry in map.values_mut() {
            for anc in &mut entry.ancestors {
                if anc == old_run_id {
                    *anc = new_run_id.to_owned();
                }
            }
        }
    }

    pub fn remove(&self, run_id: &str) {
        self.runs.lock().expect("direct runs poisoned").remove(run_id);
    }

    pub fn stop_turn(&self, turn_id: &str) -> Vec<String> {
        let map = self.runs.lock().expect("direct runs poisoned");
        let mut stopped = Vec::new();
        for (rid, entry) in map.iter() {
            if entry.turn_id == turn_id {
                entry.fence.stop();
                entry.cancel.store(true, Ordering::SeqCst);
                stopped.push(rid.clone());
            }
        }
        stopped
    }

    pub fn stop_roots(&self, roots: &HashSet<String>) -> Vec<String> {
        let map = self.runs.lock().expect("direct runs poisoned");
        let mut stopped = Vec::new();
        for (rid, entry) in map.iter() {
            if roots.contains(&entry.root_run_id) {
                entry.fence.stop();
                entry.cancel.store(true, Ordering::SeqCst);
                stopped.push(rid.clone());
            }
        }
        stopped
    }

    pub fn stop_run(&self, run_id: &str) -> bool {
        let map = self.runs.lock().expect("direct runs poisoned");
        let Some(entry) = map.get(run_id) else {
            return false;
        };
        entry.fence.stop();
        entry.cancel.store(true, Ordering::SeqCst);
        // Cascade one-way to active descendants without affecting parents or siblings.
        for child in map.values() {
            if child.ancestors.iter().any(|a| a == run_id) {
                child.fence.stop();
                child.cancel.store(true, Ordering::SeqCst);
            }
        }
        true
    }

    pub fn stop_all(&self) {
        let map = self.runs.lock().expect("direct runs poisoned");
        for entry in map.values() {
            entry.fence.stop();
            entry.cancel.store(true, Ordering::SeqCst);
        }
    }

    pub fn active_count(&self) -> usize {
        self.runs.lock().expect("direct runs poisoned").len()
    }
}

fn check_plugin_enabled(conn: &Connection) -> std::result::Result<(), String> {
    let raw: Option<String> = conn
        .query_row("SELECT prefs_json FROM swarm_settings WHERE id=1", [], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some(s) = raw {
        if let Ok(v) = serde_json::from_str::<Value>(&s) {
            if v.get("pluginEnabled") == Some(&json!(false)) {
                return Err("EXECUTION_DISABLED: 协作总开关已关闭".into());
            }
        }
    }
    Ok(())
}

fn load_v5_bot(conn: &Connection, id: &str) -> std::result::Result<Value, String> {
    let raw: Option<(String, Option<i64>)> = conn
        .query_row(
            "SELECT config_json, retired_ms FROM swarm_bots WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let (cfg, retired) = raw.ok_or_else(|| format!("Bot {id} 不存在"))?;
    if retired.is_some() {
        return Err(format!("Bot {id} 已停用或删除"));
    }
    let bot: Value = serde_json::from_str(&cfg).map_err(|e| e.to_string())?;
    if bot["enabled"] != true {
        return Err(format!("Bot {id} 已停用"));
    }
    Ok(bot)
}

fn normalize_scope(raw: Option<&Value>) -> std::result::Result<Value, String> {
    if let Some(val) = raw.filter(|v| !v.is_null()) {
        let parsed: crate::storage::artifacts::Scope = serde_json::from_value(val.clone())
            .map_err(|e| format!("INVALID_WORKSPACE_PLAN: workspaceScope 无效：{e}"))?;
        parsed.policy.validate().map_err(|e| e.to_string())?;
        return serde_json::to_value(parsed).map_err(|e| e.to_string());
    }
    let default_scope = crate::storage::artifacts::Scope {
        paths: Vec::new(),
        policy: WorkspacePolicy {
            write_scope_globs: vec!["**".into()],
            ..WorkspacePolicy::default()
        },
    };
    serde_json::to_value(default_scope).map_err(|e| e.to_string())
}

fn validate_direct_workspace(
    tx: &Transaction<'_>,
    actor: &str,
    grant_op_id: Option<&str>,
    grant_epoch: Option<&str>,
    root_override: Option<&str>,
    scope_override: Option<&Value>,
) -> std::result::Result<Option<(String, String, String, Value)>, String> {
    if let Some(gid) = grant_op_id {
        let (res_raw, state): (String, String) = tx
            .query_row(
                "SELECT result_json, state FROM swarm_ops WHERE id=?1 AND actor=?2 AND op='rootGrant'",
                params![gid, actor],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "POLICY_REVOKED: 工作根授权引用无效".to_owned())?;
        if state != "done" {
            return Err("POLICY_REVOKED: 工作根授权未生效".into());
        }
        let grant: Value = serde_json::from_str(&res_raw).map_err(|e| e.to_string())?;
        if grant["active"] != true || grant["actor"].as_str() != Some(actor) {
            return Err("POLICY_REVOKED: 工作根授权已撤销".into());
        }
        let cur_epoch = grant["grantEpoch"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| grant["grantEpoch"].as_i64().map(|n| n.to_string()))
            .unwrap_or_else(|| "1".into());
        if let Some(exp) = grant_epoch {
            if exp != cur_epoch {
                return Err("POLICY_REVOKED: 工作根授权代次已变化".into());
            }
        }
        let root = grant["root"]
            .as_str()
            .ok_or("POLICY_REVOKED: 授权缺少工作根")?
            .to_owned();
        let expected_id = grant["directoryIdentity"]
            .as_str()
            .ok_or("POLICY_REVOKED: 授权缺少目录身份")?
            .to_owned();
        let live_id = format!("dev-ino:v1:{}", directory_identity(Path::new(&root)).map_err(|e| e.to_string())?);
        if live_id != expected_id {
            return Err("POLICY_REVOKED: 授权工作区目录身份已变化".into());
        }
        let scope_val = normalize_scope(grant.get("workspaceScope"))?;
        return Ok(Some((gid.to_owned(), cur_epoch, root, scope_val)));
    }
    if let Some(root) = root_override {
        let p = Path::new(root);
        let id_tag = directory_identity(p).map_err(|e| e.to_string())?;
        let identity = format!("dev-ino:v1:{id_tag}");
        let scope_val = normalize_scope(scope_override)?;
        let op_id = new_uuid();
        let grant_json = json!({
            "actor": actor,
            "active": true,
            "grantEpoch": "1",
            "directoryIdentity": identity,
            "root": root,
            "workspaceScope": scope_val,
        });
        tx.execute(
            "INSERT INTO swarm_ops(id,actor,scope,op,intent,digest,state,target_id,result_json,updated_ms)
             VALUES(?1,?2,'direct','rootGrant',?1,?3,'done',?1,?4,?5)",
            params![op_id, actor, sha256_hex(grant_json.to_string().as_bytes()), grant_json.to_string(), now_ms()],
        )
        .map_err(|e| e.to_string())?;
        return Ok(Some((op_id, "1".into(), root.to_owned(), scope_val)));
    }
    Ok(None)
}

pub(crate) fn enter_collaboration(
    storage: &Mutex<Storage>,
    actor: &str,
    body: &Value,
) -> std::result::Result<Value, String> {
    let active = body.get("active").and_then(Value::as_bool).unwrap_or(true);
    let mode = body
        .get("mode")
        .or_else(|| body.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("direct");
    if !matches!(mode, "direct" | "test" | "delegate") {
        return Err("INVALID_REQUEST: mode 仅支持 direct、test 或 delegate".into());
    }
    let host_ref = body
        .get("hostRef")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if mode == "delegate" && host_ref.is_none() {
        return Err("INVALID_REQUEST: delegate 模式必须提供可验证的 hostRef".into());
    }
    if let Some(hr) = host_ref {
        if hr.len() > 128 || hr.chars().any(char::is_control) {
            return Err("INVALID_REQUEST: hostRef 无效".into());
        }
    }

    let mut st = storage.lock().expect("storage mutex poisoned");
    let tx = st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let now = now_ms();

    if !active {
        if let Some(hr) = host_ref {
            tx.execute(
                "UPDATE swarm_host_sessions SET context_epoch=context_epoch+1 WHERE owner=?1 AND host_ref=?2",
                params![actor, hr],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        return Ok(json!({ "active": false, "mode": mode, "hostRef": host_ref }));
    }

    let project_ref = body
        .get("projectRef")
        .or_else(|| body.get("projectId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some(hr) = host_ref {
        let title = body.get("title").and_then(Value::as_str);
        tx.execute(
            "INSERT INTO swarm_host_sessions(id,owner,host_ref,title,project_id,seq,roster_sha,context_epoch)
             VALUES(?1,?2,?3,?4,?5,?6,?7,1)
             ON CONFLICT(owner,host_ref) DO UPDATE SET
               title=COALESCE(excluded.title, swarm_host_sessions.title),
               project_id=COALESCE(excluded.project_id, swarm_host_sessions.project_id),
               seq=excluded.seq,
               context_epoch=swarm_host_sessions.context_epoch+1",
            params![format!("host:{actor}:{hr}"), actor, hr, title, project_ref, now, mode],
        )
        .map_err(|e| e.to_string())?;
    }

    let mut grant_ref = None;
    let mut grant_epoch = None;
    if let Some(root) = body
        .get("workspace")
        .or_else(|| body.get("rootPath"))
        .and_then(Value::as_str)
    {
        let p = Path::new(root);
        let id_tag = directory_identity(p).map_err(|e| e.to_string())?;
        if let Some(exp) = body.get("workspaceIdentity").and_then(Value::as_str) {
            if exp != id_tag && exp != format!("dev-ino:v1:{id_tag}") {
                return Err("目录身份已变化，请重新选择".into());
            }
        }
        let scope_val = normalize_scope(body.get("workspaceScope"))?;
        let op_id = new_uuid();
        let identity = format!("dev-ino:v1:{id_tag}");
        let grant_json = json!({
            "actor": actor,
            "active": true,
            "grantEpoch": "1",
            "directoryIdentity": identity,
            "root": root,
            "workspaceScope": scope_val,
        });
        tx.execute(
            "INSERT INTO swarm_ops(id,actor,scope,op,intent,digest,state,target_id,result_json,updated_ms)
             VALUES(?1,?2,'direct','rootGrant',?1,?3,'done',?1,?4,?5)",
            params![op_id, actor, sha256_hex(grant_json.to_string().as_bytes()), grant_json.to_string(), now],
        )
        .map_err(|e| e.to_string())?;
        grant_ref = Some(op_id);
        grant_epoch = Some("1".to_owned());
    }

    let rev: i64 = tx
        .query_row("SELECT revision FROM swarm_settings WHERE id=1", [], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or(1);
    tx.commit().map_err(|e| e.to_string())?;

    let scope_ref = format!("collab:{mode}:{}", host_ref.unwrap_or("standalone"));
    Ok(json!({
        "active": true,
        "scopeRef": scope_ref,
        "mode": mode,
        "hostRef": host_ref,
        "projectId": project_ref,
        "rootGrantRef": grant_ref,
        "grantEpoch": grant_epoch,
        "configRevision": rev.to_string(),
    }))
}

pub(crate) fn direct_submit(
    storage: &Arc<Mutex<Storage>>,
    paths: Option<&Arc<Paths>>,
    registry: &Arc<DirectRegistry>,
    actor: &str,
    body: &Value,
    intent: &str,
    kind: &str,
) -> std::result::Result<Value, String> {
    let paths = paths.ok_or_else(|| "协作工作台未配置执行节点，无法启动任务".to_owned())?;
    let task = field(body, "task").map_err(|e| e.to_string())?.to_owned();
    let bot_id = if kind == "delegate" {
        field(body, "controllerRef")
            .or_else(|_| field(body, "botId"))
            .map_err(|e| e.to_string())?
            .to_owned()
    } else {
        field(body, "botId").map_err(|e| e.to_string())?.to_owned()
    };
    let host_ref = body
        .get("hostRef")
        .or_else(|| body.get("sessionId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    if kind == "delegate" && host_ref.as_deref().is_none_or(|s| s.trim().is_empty()) {
        return Err("INVALID_REQUEST: DelegateSubmit 必须绑定可验证的 hostRef".into());
    }
    let allowed_bot_ids: Option<Vec<String>> = body
        .get("allowedBotIds")
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()
        .map_err(|e| e.to_string())?;
    if kind == "delegate" && allowed_bot_ids.as_ref().is_none_or(Vec::is_empty) {
        return Err("INVALID_REQUEST: DelegateSubmit 必须指定 allowedBotIds".into());
    }
    let profile_keys: Option<Vec<Value>> = body
        .get("profileKeys")
        .or_else(|| body.get("models"))
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()
        .map_err(|e| e.to_string())?;
    if let Some(pks) = &profile_keys {
        if !(2..=5).contains(&pks.len()) {
            return Err("INVALID_REQUEST: profileKeys 比较档位须为 2–5 项".into());
        }
    }

    let digest = sha256_hex(
        &serde_json::to_vec(&(actor, kind, &bot_id, &task, &host_ref, &profile_keys, &allowed_bot_ids))
            .map_err(|e| e.to_string())?,
    );

    let mut st = storage.lock().expect("storage mutex poisoned");
    let tx = st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;

    if let Some((old_digest, old_res)) = tx
        .query_row(
            "SELECT digest, result_json FROM swarm_ops WHERE actor=?1 AND scope='direct' AND op=?2 AND intent=?3",
            params![actor, kind, intent],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?
    {
        if old_digest != digest {
            return Err("IDEMPOTENCY_CONFLICT: intentId 已用于其他直派请求".into());
        }
        if let Some(res) = old_res {
            tx.commit().map_err(|e| e.to_string())?;
            return serde_json::from_str(&res).map_err(|e| e.to_string());
        }
    }

    check_plugin_enabled(&tx)?;
    if let (Some(hr), "delegate") = (&host_ref, kind) {
        let valid_host: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM swarm_host_sessions WHERE owner=?1 AND host_ref=?2)",
                params![actor, hr],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if !valid_host {
            return Err("DENIED: delegate hostRef 未通过 EnterCollaboration 验证".into());
        }
    }

    let mut bot = load_v5_bot(&tx, &bot_id)?;
    run::check_circuit_breaker(&tx, &bot_id).map_err(|e| e.to_string())?;
    if let Some(allowed) = &allowed_bot_ids {
        let configured = bot.get("allowedPeerIds").and_then(Value::as_array).cloned();
        let open_by_default = matches!(bot["permissionMode"].as_str(), Some("agent" | "full"));
        let mut peers = Vec::new();
        for aid in allowed {
            let _ = load_v5_bot(&tx, aid)?;
            let permitted = configured.as_ref().map_or(open_by_default, |cfg| {
                cfg.iter().any(|v| v.as_str() == Some(aid.as_str()))
            });
            if aid != &bot_id && permitted && !peers.contains(aid) {
                peers.push(aid.clone());
            }
        }
        // A model-only recipient can answer the host but cannot delegate to other members.
        if matches!(bot["agent"].as_str(), Some("direct" | "dsh")) {
            if kind == "delegate" && allowed.iter().any(|id| id != &bot_id) {
                return Err("INVALID_REQUEST: 该 Bot 仅接收当前任务，不支持继续委派".into());
            }
        } else {
            bot["allowedPeerIds"] = json!(peers);
        }
    }

    let grant_ref = body.get("rootGrantRef").and_then(Value::as_str);
    let grant_epoch_req = body.get("grantEpoch").and_then(Value::as_str);
    let root_override = body
        .get("cwd")
        .or_else(|| body.get("workspace"))
        .and_then(Value::as_str);
    let scope_override = body.get("workspaceScope");
    let grant_info = validate_direct_workspace(
        &tx,
        actor,
        grant_ref,
        grant_epoch_req,
        root_override,
        scope_override,
    )?;

    let bots_to_run: Vec<Value> = if let Some(pks) = &profile_keys {
        resolve_bot_profiles(&bot, pks)?
    } else {
        vec![bot.clone()]
    };

    let needs_cow = bots_to_run
        .iter()
        .any(|b| matches!(b["permissionMode"].as_str(), Some("agent" | "full")));
    if needs_cow && grant_info.is_none() {
        return Err(
            "ZEROGROKD_REQUIRED: agent 与 full 模式直派必须具备有效 rootGrantRef 或授权工作目录".into(),
        );
    }

    let direct_turn_id = format!("d:{}", new_uuid());
    let operation_id = new_uuid();
    let now = now_ms();
    let project_id = body
        .get("projectId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("__unattributed__")
        .to_owned();

    let (cwd, workspace_identity, grant_op_id, grant_epoch, scope_val) =
        if let Some((gop, gep, root_str, sv)) = grant_info {
            let id_tag = directory_identity(Path::new(&root_str)).map_err(|e| e.to_string())?;
            (PathBuf::from(root_str), Some(id_tag), Some(gop), Some(gep), Some(sv))
        } else {
            let clean = direct_turn_id.replace(':', "-");
            let ws_dir = paths.root.join(format!("workspace-{clean}"));
            match fs::DirBuilder::new().mode(0o700).create(&ws_dir) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e.to_string()),
                _ => (),
            }
            (ws_dir, None, None, None, None)
        };

    let input_json = json!({
        "task": task,
        "contextRefs": body.get("contextRefs"),
        "hostRef": host_ref,
        "profileKeys": profile_keys,
    });
    let observe = tx.query_row(
        "SELECT json_type(prefs_json,'$.executionV5') IS 'true' FROM swarm_settings WHERE id=1",
        [], |r|r.get::<_,bool>(0)).optional().map_err(|e| e.to_string())?.unwrap_or(false);
    let config_json = json!({
        "executionV5": observe,
        "botId": bot_id,
        "grantOpId": grant_op_id,
        "grantEpoch": grant_epoch,
        "workspaceScope": scope_val,
        "allowedBotIds": allowed_bot_ids,
    });

    tx.execute(
        "INSERT INTO swarm_direct_turns(id,actor_id,operation_id,session_id,kind,project_id,input_json,config_json,status,cancel_epoch,revision,started_ms,updated_ms)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'running',0,1,?9,?9)",
        params![
            direct_turn_id,
            actor,
            operation_id,
            host_ref,
            kind,
            project_id,
            input_json.to_string(),
            config_json.to_string(),
            now
        ],
    )
    .map_err(|e| e.to_string())?;

    let root_run_id = new_uuid();
    tx.execute(
        "INSERT INTO swarm_trees(root_run_id,turn_id,session_id,project_id,started_ms,run_count,gc_state,cancel_epoch)
         VALUES(?1,?2,?3,?4,?5,0,'live',0)",
        params![root_run_id, direct_turn_id, host_ref, project_id, now],
    )
    .map_err(|e| e.to_string())?;

    let mut attempts = Vec::with_capacity(bots_to_run.len());
    for b in bots_to_run.iter() {
        let a = ledger::Attempt::open_ext(
            &tx,
            ledger::OpenAttempt {
                turn_id: &direct_turn_id,
                group_id: None,
                root_run_id: Some(&root_run_id),
                parent_run_id: None,
                parent_slot_id: None,
                bot: b,
                task: &task,
                phase: "member",
                model_key: b["model"].as_str(),
                root_identity: workspace_identity.as_deref(),
                max_epochs: 4,
            },
        )
        .map_err(|e| e.to_string())?;
        attempts.push((a, b.clone()));
    }

    let run_ids: Vec<String> = attempts.iter().map(|(a, _)| a.id.clone()).collect();
    let reply = json!({
        "directTurnId": direct_turn_id,
        "operationId": operation_id,
        "kind": kind,
        "status": "running",
        "rootRunId": root_run_id,
        "runId": run_ids[0],
        "runIds": run_ids,
        "slotId": attempts[0].0.slot,
        "slotEpoch": attempts[0].0.epoch,
    });
    tx.execute(
        "INSERT INTO swarm_ops(id,actor,scope,op,intent,digest,state,target_id,result_json,updated_ms)
         VALUES(?1,?2,'direct',?3,?4,?5,'accepted',?6,?7,?8)",
        params![new_uuid(), actor, kind, intent, digest, direct_turn_id, reply.to_string(), now],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    drop(st);

    let publish_mode = if bots_to_run.len() > 1 || grant_op_id.is_some() {
        PublishMode::PatchOnly
    } else {
        PublishMode::Auto
    };

    for (attempt, b) in &attempts {
        // Each branch owns its cancel flag and fence so stopping/hot-swapping one never kills siblings.
        let cancel = Arc::new(AtomicBool::new(false));
        let fence = RootFence::default();
        registry.insert(
            attempt.id.clone(),
            ActiveDirectRun {
                turn_id: direct_turn_id.clone(),
                root_run_id: root_run_id.clone(),
                ancestors: Vec::new(),
                cancel: Arc::clone(&cancel),
                fence: fence.clone(),
            },
        );
        let s_arc = Arc::clone(storage);
        let p_arc = Arc::clone(paths);
        let reg = Arc::clone(registry);
        let att = attempt.clone();
        let bot_val = b.clone();
        let cwd_c = cwd.clone();
        let wid = workspace_identity.clone();
        let task_c = task.clone();
        let cancel_c = Arc::clone(&cancel);
        let fence_c = fence.clone();
        let gop = grant_op_id.clone();
        let gep = grant_epoch.clone();
        let sv = scope_val.clone();
        let dt_id = direct_turn_id.clone();
        let r_id = root_run_id.clone();
        let is_cmp = bots_to_run.len() > 1;
        let actor_c = actor.to_owned();
        let intent_c = intent.to_owned();
        let kind_c = kind.to_owned();
        let total_branches = attempts.len();

        thread::spawn(move || {
            let mut drained = true;
            let res = run::execute_single_attempt(
                &s_arc,
                &p_arc,
                &cwd_c,
                wid.as_deref(),
                &bot_val,
                &task_c,
                "[]",
                &att,
                publish_mode,
                &cancel_c,
                &fence_c,
                &mut drained,
                1,
                peer::DEFAULT_PEER_DEPTH,
                &[bot_val["id"].as_str().unwrap_or("").to_owned()],
                gop.as_deref(),
                gep.as_deref(),
                sv.as_ref(),
                Some(&reg),
                None,
            );
            let _ = run::ledger_write(&s_arc, |tx| att.finish(tx, &res, drained));
            reg.remove(&att.id);

            if let Err(ref e) = res {
                let err_str = e.to_string();
                let tripped = run::record_failure_fingerprint(&s_arc, &att, &err_str);
                if !tripped
                    && !is_cmp
                    && att.epoch == 1
                    && drained
                    && !cancel_c.load(Ordering::SeqCst)
                    && run::is_recoverable_error(&err_str)
                {
                    if let Some(fb_bot) = pick_direct_fallback(&s_arc, &bot_val) {
                        if let Ok(next_att) = run::ledger_write(&s_arc, |tx| {
                            run::check_circuit_breaker(tx, fb_bot["id"].as_str().unwrap_or_default())?;
                            att.open_fallback(tx, &fb_bot, &task_c, &err_str)
                        }) {
                            reg.insert(
                                next_att.id.clone(),
                                ActiveDirectRun {
                                    turn_id: dt_id.clone(),
                                    root_run_id: r_id.clone(),
                                    ancestors: Vec::new(),
                                    cancel: Arc::clone(&cancel_c),
                                    fence: fence_c.clone(),
                                },
                            );
                            let mut fb_drained = true;
                            let fb_res = run::execute_single_attempt(
                                &s_arc,
                                &p_arc,
                                &cwd_c,
                                wid.as_deref(),
                                &fb_bot,
                                &task_c,
                                "[]",
                                &next_att,
                                publish_mode,
                                &cancel_c,
                                &fence_c,
                                &mut fb_drained,
                                1,
                                peer::DEFAULT_PEER_DEPTH,
                                &[fb_bot["id"].as_str().unwrap_or("").to_owned()],
                                gop.as_deref(),
                                gep.as_deref(),
                                sv.as_ref(),
                                Some(&reg),
                                None,
                            );
                            let _ = run::ledger_write(&s_arc, |tx| {
                                next_att.finish(tx, &fb_res, fb_drained)
                            });
                            reg.remove(&next_att.id);
                            if let Err(ref fb_err) = fb_res {
                                let _ = run::record_failure_fingerprint(&s_arc, &next_att, &fb_err.to_string());
                            }
                        }
                    }
                }
            }

            // Settle the direct turn once all branches have finished.
            let _ = settle_direct_turn(&s_arc, &dt_id, &r_id, &actor_c, &kind_c, &intent_c, total_branches);
        });
    }

    if let Some(wait_ms) = body.get("waitMs").and_then(Value::as_u64) {
        if wait_ms > 0 {
            let capped = wait_ms.min(150_000);
            let deadline = Instant::now() + Duration::from_millis(capped);
            while Instant::now() < deadline {
                if let Ok(conn) = crate::storage::readonly_connection(&paths.root) {
                    if let Ok(Some(st_val)) = conn
                        .query_row(
                            "SELECT status FROM swarm_direct_turns WHERE id=?1",
                            [&direct_turn_id],
                            |r| r.get::<_, String>(0),
                        )
                        .optional()
                    {
                        if matches!(st_val.as_str(), "completed" | "partial" | "failed" | "stopped" | "waiting_user") {
                            return direct_snapshot(&conn, actor, &json!({ "directTurnId": direct_turn_id }));
                        }
                    }
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
    }

    Ok(reply)
}

fn pick_direct_fallback(storage: &Mutex<Storage>, failed_bot: &Value) -> Option<Value> {
    let fb_ids = failed_bot.get("fallbackBotIds")?.as_array()?;
    let st = storage.lock().expect("storage mutex poisoned");
    for id in fb_ids.iter().filter_map(Value::as_str) {
        if id == failed_bot["id"].as_str().unwrap_or("") {
            continue;
        }
        if let Ok(cand) = load_v5_bot(&st.conn, id) {
            if ledger::no_escalation(failed_bot, &cand, false) {
                return Some(cand);
            }
        }
    }
    None
}

fn settle_direct_turn(
    storage: &Mutex<Storage>,
    turn_id: &str,
    root_run_id: &str,
    actor: &str,
    kind: &str,
    intent: &str,
    _total_branches: usize,
) -> Result<()> {
    run::ledger_write(storage, |tx| {
        let pending: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM swarm_slots s WHERE s.turn_id=?1 AND (s.phase IN ('waiting','active','replacing')
                OR (s.phase='closing' AND NOT EXISTS(SELECT 1 FROM swarm_turn_runs r WHERE r.run_id=s.current_run_id AND r.terminal_receipt_json IS NOT NULL))))",
            [turn_id],
            |r| r.get(0),
        )?;
        if pending {
            return Ok(());
        }
        let (stopped, failed, succeeded, unknown): (bool, bool, bool, bool) = tx.query_row(
            "SELECT stop_id IS NOT NULL,
                    EXISTS(SELECT 1 FROM swarm_turn_dispatches d JOIN swarm_turn_runs r ON r.run_id=d.receipt_id WHERE d.turn_id=?1 AND json_extract(r.terminal_receipt_json,'$.status')='failed'),
                    EXISTS(SELECT 1 FROM swarm_turn_dispatches d JOIN swarm_turn_runs r ON r.run_id=d.receipt_id WHERE d.turn_id=?1 AND json_extract(r.terminal_receipt_json,'$.status')='completed'),
                    EXISTS(SELECT 1 FROM swarm_slots s LEFT JOIN swarm_turn_runs r ON r.run_id=s.current_run_id WHERE s.turn_id=?1 AND (s.phase='closing' OR json_extract(r.terminal_receipt_json,'$.status')='unknown'))
             FROM swarm_direct_turns WHERE id=?1",
            [turn_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        let now = now_ms();
        if unknown {
            // A branch did not drain or its workspace outcome is unknown: do not claim a terminal result.
            tx.execute(
                "UPDATE swarm_direct_turns SET status='waiting_user', updated_ms=?2, revision=revision+1 WHERE id=?1",
                params![turn_id, now],
            )?;
            tx.execute(
                "UPDATE swarm_ops SET state='unknown', updated_ms=?4 WHERE actor=?1 AND scope='direct' AND op=?2 AND intent=?3",
                params![actor, kind, intent, now],
            )?;
            sync_bot_session_status(tx, turn_id, "waiting_user", now);
            return Ok(());
        }
        let status = if stopped {
            "stopped"
        } else if failed && succeeded {
            "partial"
        } else if failed {
            "failed"
        } else {
            "completed"
        };
        tx.execute(
            "UPDATE swarm_direct_turns SET status=?2, finished_ms=?3, updated_ms=?3, revision=revision+1 WHERE id=?1",
            params![turn_id, status, now],
        )?;
        tx.execute(
            "UPDATE swarm_trees SET finished_ms=?2 WHERE root_run_id=?1 AND finished_ms IS NULL",
            params![root_run_id, now],
        )?;
        let op_state = if stopped || (failed && !succeeded) { "failed" } else { "done" };
        tx.execute(
            "UPDATE swarm_ops SET state=?4, updated_ms=?5 WHERE actor=?1 AND scope='direct' AND op=?2 AND intent=?3",
            params![actor, kind, intent, op_state, now],
        )?;
        sync_bot_session_status(tx, turn_id, status, now);
        Ok(())
    })
}

pub(super) fn settle_direct_turn_by_id(
    storage: &Mutex<Storage>,
    turn_id: &str,
    root_run_id: &str,
) -> Result<()> {
    let info: Option<(String, String, String)> = {
        let st = storage.lock().expect("storage mutex poisoned");
        st.conn
            .query_row(
                "SELECT d.actor_id, d.kind, COALESCE(o.intent, d.operation_id)
                 FROM swarm_direct_turns d
                 LEFT JOIN swarm_ops o ON o.actor=d.actor_id AND o.scope='direct' AND o.op=d.kind AND o.target_id=d.id
                 WHERE d.id=?1",
                [turn_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
    };
    if let Some((actor, kind, intent)) = info {
        settle_direct_turn(storage, turn_id, root_run_id, &actor, &kind, &intent, 0)?;
    }
    Ok(())
}

fn resolve_bot_profiles(bot: &Value, keys: &[Value]) -> std::result::Result<Vec<Value>, String> {
    let mut available = vec![json!({
        "agent": bot["agent"],
        "model": bot.get("model"),
        "contextWindow": bot.get("contextWindow"),
        "reasoningEffort": bot.get("reasoningEffort"),
        "speedMode": bot.get("speedMode"),
    })];
    if let Some(extras) = bot.get("extraModels").and_then(Value::as_array) {
        available.extend(extras.iter().cloned());
    }
    let mut out = Vec::with_capacity(keys.len());
    let mut seen = BTreeSet::new();
    for k in keys {
        let matched = available
            .iter()
            .find(|p| {
                k.as_str().is_some_and(|s| {
                    p["model"].as_str() == Some(s) || p["agent"].as_str() == Some(s)
                }) || *p == k
            })
            .ok_or("INVALID_REQUEST: 所选比较档位不在 Bot 配置中")?;
        let mut cloned = bot.clone();
        if let Some(map) = cloned.as_object_mut() {
            for field in ["agent", "model", "contextWindow", "reasoningEffort", "speedMode"] {
                if let Some(v) = matched.get(field).filter(|v| !v.is_null()) {
                    map.insert(field.to_owned(), v.clone());
                } else if field != "agent" {
                    map.remove(field);
                }
            }
        }
        let dk = format!(
            "{}:{}:{}:{}:{}",
            cloned["agent"].as_str().unwrap_or(""),
            cloned["model"].as_str().unwrap_or("default"),
            cloned["contextWindow"].as_str().unwrap_or(""),
            cloned["reasoningEffort"].as_str().unwrap_or(""),
            cloned["speedMode"].as_str().unwrap_or("")
        );
        if !seen.insert(dk) {
            return Err("INVALID_REQUEST: 比较档位不能重复".into());
        }
        out.push(cloned);
    }
    Ok(out)
}

pub(crate) fn direct_history(
    conn: &Connection,
    actor: &str,
    body: &Value,
) -> std::result::Result<Value, String> {
    let host_ref = body.get("hostRef").and_then(Value::as_str);
    let limit = body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 100) as i64;
    let before = body.get("before").and_then(Value::as_str);
    let mut stmt = conn
        .prepare(
            "SELECT id, operation_id, session_id, kind, project_id, input_json, status, revision, started_ms, updated_ms, finished_ms
             FROM swarm_direct_turns
             WHERE actor_id=?1
               AND (?2 IS NULL OR session_id=?2)
               AND (?3 IS NULL OR id<?3)
             ORDER BY started_ms DESC, id DESC LIMIT ?4",
        )
        .map_err(|e| e.to_string())?;
    let items: Vec<Value> = stmt
        .query_map(params![actor, host_ref, before, limit + 1], |r| {
            let input_str: String = r.get(5)?;
            let input: Value = serde_json::from_str(&input_str).unwrap_or(Value::Null);
            Ok(json!({
                "directTurnId": r.get::<_, String>(0)?,
                "operationId": r.get::<_, String>(1)?,
                "hostRef": r.get::<_, Option<String>>(2)?,
                "kind": r.get::<_, String>(3)?,
                "projectId": r.get::<_, String>(4)?,
                "task": input.get("task"),
                "status": r.get::<_, String>(6)?,
                "revision": r.get::<_, i64>(7)?.to_string(),
                "startedMs": r.get::<_, i64>(8)?,
                "updatedMs": r.get::<_, i64>(9)?,
                "finishedMs": r.get::<_, Option<i64>>(10)?,
            }))
        })
        .map_err(|e| e.to_string())?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| e.to_string())?;
    let mut out = items;
    let next_cursor = if out.len() as i64 > limit {
        out.pop();
        out.last()
            .and_then(|v| v["directTurnId"].as_str())
            .map(str::to_owned)
    } else {
        None
    };
    Ok(json!({ "items": out, "nextCursor": next_cursor }))
}

struct DirectTurnRow {
    op_id: String,
    sess_id: Option<String>,
    kind: String,
    project_id: String,
    input_raw: String,
    cfg_raw: String,
    status: String,
    cancel_epoch: i64,
    stop_id: Option<String>,
    rev: i64,
    started: i64,
    updated: i64,
    finished: Option<i64>,
}

pub(crate) fn direct_snapshot(
    conn: &Connection,
    actor: &str,
    body: &Value,
) -> std::result::Result<Value, String> {
    let turn_id = field(body, "directTurnId").map_err(|e| e.to_string())?;
    let row: Option<DirectTurnRow> = conn
        .query_row(
            "SELECT operation_id, session_id, kind, project_id, input_json, config_json, status, cancel_epoch, stop_id, revision, started_ms, updated_ms, finished_ms
             FROM swarm_direct_turns WHERE id=?1 AND actor_id=?2",
            params![turn_id, actor],
            |r| {
                Ok(DirectTurnRow {
                    op_id: r.get(0)?,
                    sess_id: r.get(1)?,
                    kind: r.get(2)?,
                    project_id: r.get(3)?,
                    input_raw: r.get(4)?,
                    cfg_raw: r.get(5)?,
                    status: r.get(6)?,
                    cancel_epoch: r.get(7)?,
                    stop_id: r.get(8)?,
                    rev: r.get(9)?,
                    started: r.get(10)?,
                    updated: r.get(11)?,
                    finished: r.get(12)?,
                })
            },
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let DirectTurnRow {
        op_id,
        sess_id,
        kind,
        project_id,
        input_raw,
        cfg_raw,
        status,
        cancel_epoch,
        stop_id,
        rev,
        started,
        updated,
        finished,
    } = row.ok_or_else(|| "NOT_FOUND: 直派轮次不存在或无权访问".to_owned())?;
    let input: Value = serde_json::from_str(&input_raw).unwrap_or(Value::Null);
    let config: Value = serde_json::from_str(&cfg_raw).unwrap_or(Value::Null);

    let mut d_stmt = conn
        .prepare("SELECT id, plan_order, phase, plan_item_id, root_bot_id, model_key, dispatch_state, receipt_id, updated_at_ms FROM swarm_turn_dispatches WHERE turn_id=?1 ORDER BY plan_order")
        .map_err(|e| e.to_string())?;
    let dispatches: Vec<Value> = d_stmt
        .query_map([turn_id], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "planOrder": r.get::<_, i64>(1)?,
                "phase": r.get::<_, String>(2)?,
                "planItemId": r.get::<_, Option<String>>(3)?,
                "rootBotId": r.get::<_, String>(4)?,
                "modelKey": r.get::<_, Option<String>>(5)?,
                "dispatchState": r.get::<_, String>(6)?,
                "receiptId": r.get::<_, Option<String>>(7)?,
                "updatedAtMs": r.get::<_, i64>(8)?,
            }))
        })
        .map_err(|e| e.to_string())?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| e.to_string())?;

    let mut r_stmt = conn
        .prepare(
            "SELECT r.run_id, r.dispatch_id, r.root_run_id, r.parent_run_id, r.slot_id, r.slot_epoch, r.bot_id,
                    r.terminal_receipt_json, r.drain_receipt_json, r.latest_handoff_json, r.handoff_revision,
                    s.branch_key, s.phase, s.current_run_id = r.run_id,
                    (SELECT json_extract(e.payload_json, '$.telemetry') FROM swarm_events e
                     WHERE e.run_id=r.run_id AND e.root_run_id=r.root_run_id AND e.kind='finished'
                     ORDER BY e.run_seq DESC LIMIT 1)
             FROM swarm_turn_runs r
             LEFT JOIN swarm_slots s ON s.id = r.slot_id
             WHERE r.turn_id=?1 ORDER BY r.created_at_ms, r.run_id",
        )
        .map_err(|e| e.to_string())?;
    let mut runs = Vec::new();
    let mut nodes = Vec::new();
    let mut failure_reports = Vec::new();
    let r_rows = r_stmt
        .query_map([turn_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<i64>>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, i64>(10)?,
                r.get::<_, Option<String>>(11)?,
                r.get::<_, Option<String>>(12)?,
                r.get::<_, Option<bool>>(13)?,
                r.get::<_, Option<String>>(14)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    for row in r_rows {
        let (rid, did, root_id, pid, sid, epoch, bot_id, term_s, drain_s, handoff_s, hrev, bkey, sphase, cur, metrics) =
            row.map_err(|e| e.to_string())?;
        let term: Option<Value> = term_s.as_deref().and_then(|s| serde_json::from_str(s).ok());
        let drain: Option<Value> = drain_s.as_deref().and_then(|s| serde_json::from_str(s).ok());
        let handoff: Option<Value> = handoff_s.as_deref().and_then(|s| serde_json::from_str(s).ok());
        let r_status = term
            .as_ref()
            .and_then(|t| t["status"].as_str())
            .unwrap_or("running")
            .to_owned();
        if r_status == "failed" {
            failure_reports.push(json!({
                "runId": rid,
                "dispatchId": did,
                "botId": bot_id,
                "slotId": sid,
                "slotEpoch": epoch,
                "classification": if cur == Some(true) && sphase.as_deref() == Some("closed") && stop_id.is_none() { "recoverable" } else { "non_recoverable" },
                "reason": term.as_ref().and_then(|t| t["reasonCode"].as_str()).unwrap_or("WORKBENCH_FAILED"),
                "summary": term.as_ref().and_then(|t| t["summary"].as_str()),
            }));
        }
        runs.push(json!({
            "runId": rid,
            "dispatchId": did,
            "rootRunId": root_id,
            "parentRunId": pid,
            "slotId": sid,
            "slotEpoch": epoch,
            "botId": bot_id,
            "branchKey": bkey,
            "status": r_status,
            "terminalReceipt": term,
            "drainReceipt": drain,
            "handoff": handoff,
            "handoffRevision": hrev,
        }));
        let telemetry = metrics.as_deref().map(serde_json::from_str::<Value>).transpose()
            .map_err(|_| "运行统计不可读".to_owned())?;
        nodes.push(json!({
            "telemetry": telemetry,
            "runId": rid,
            "parentRunId": pid,
            "slotId": sid,
            "slotEpoch": epoch,
            "botId": bot_id,
            "branchKey": bkey,
            "status": r_status,
            "current": cur.unwrap_or(false),
        }));
    }

    Ok(json!({
        "turn": {
            "directTurnId": turn_id,
            "operationId": op_id,
            "hostRef": sess_id,
            "kind": kind,
            "projectId": project_id,
            "task": input.get("task"),
            "status": status,
            "cancelEpoch": cancel_epoch,
            "stopId": stop_id,
            "revision": rev.to_string(),
            "startedMs": started,
            "updatedMs": updated,
            "finishedMs": finished,
            "hasRootGrant": config.get("grantOpId").is_some_and(|v| !v.is_null()),
        },
        "dispatches": dispatches,
        "runs": runs,
        "nodes": nodes,
        "failureReports": failure_reports,
    }))
}

pub(crate) fn stop_direct(
    storage: &Mutex<Storage>,
    registry: &DirectRegistry,
    actor: &str,
    body: &Value,
) -> std::result::Result<Value, String> {
    let turn_id = field(body, "directTurnId").map_err(|e| e.to_string())?;
    let cancelled_runs = registry.stop_turn(turn_id);
    let mut st = storage.lock().expect("storage mutex poisoned");
    let tx = st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let now = now_ms();
    let candidate = new_uuid();
    let exists: Option<(String, Option<String>, i64, i64)> = tx
        .query_row(
            "SELECT status, stop_id, cancel_epoch, revision FROM swarm_direct_turns WHERE id=?1 AND actor_id=?2",
            params![turn_id, actor],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let (cur_status, cur_stop, cur_epoch, cur_rev) =
        exists.ok_or_else(|| "NOT_FOUND: 直派轮次不存在".to_owned())?;
    if !matches!(cur_status.as_str(), "completed" | "partial" | "failed" | "stopped")
        && cur_stop.is_none()
    {
        let next_status = if cancelled_runs.is_empty() { "stopped" } else { "stopping" };
        tx.execute(
            "UPDATE swarm_direct_turns SET stop_id=?2, cancel_epoch=cancel_epoch+1, status=?3, revision=revision+1, updated_ms=?4,
             finished_ms=CASE WHEN ?3='stopped' THEN ?4 ELSE finished_ms END WHERE id=?1 AND actor_id=?5",
            params![turn_id, candidate, next_status, now, actor],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE swarm_trees SET stop_op_id=?2, cancel_epoch=cancel_epoch+1 WHERE turn_id=?1",
            params![turn_id, candidate],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE swarm_slots SET phase='closing', cancel_epoch=cancel_epoch+1, updated_ms=?2 WHERE turn_id=?1 AND phase IN ('waiting','active')",
            params![turn_id, now],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE swarm_turn_dispatches SET dispatch_state='cancelled', updated_at_ms=?2 WHERE turn_id=?1 AND dispatch_state='queued'",
            params![turn_id, now],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        return Ok(json!({
            "directTurnId": turn_id,
            "status": next_status,
            "stopId": candidate,
            "cancelEpoch": cur_epoch + 1,
            "revision": (cur_rev + 1).to_string(),
            "cancelledRunIds": cancelled_runs,
        }));
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(json!({
        "directTurnId": turn_id,
        "status": cur_status,
        "stopId": cur_stop,
        "cancelEpoch": cur_epoch,
        "revision": cur_rev.to_string(),
        "alreadyTerminal": matches!(cur_status.as_str(), "completed" | "partial" | "failed" | "stopped"),
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StopSelectionReq {
    kind: String,
    #[serde(default)]
    r#ref: Option<String>,
    #[serde(default)]
    selection_digest: Option<String>,
    #[serde(default)]
    confirm: Option<bool>,
}

pub(crate) fn stop_selection(
    storage: &Mutex<Storage>,
    registry: &DirectRegistry,
    coord_stop_fn: impl Fn(&HashSet<String>) -> Vec<String>,
    actor: &str,
    body: Value,
) -> std::result::Result<Value, String> {
    let req: StopSelectionReq =
        serde_json::from_value(body).map_err(|e| format!("INVALID_REQUEST: StopSelection 参数无效：{e}"))?;
    if !matches!(req.kind.as_str(), "session" | "project" | "all") {
        return Err("INVALID_REQUEST: kind 仅支持 session、project 或 all".into());
    }
    if matches!(req.kind.as_str(), "session" | "project") && req.r#ref.as_deref().is_none_or(|s| s.trim().is_empty()) {
        return Err("INVALID_REQUEST: session/project 停止必须指定 ref".into());
    }

    let mut st = storage.lock().expect("storage mutex poisoned");
    let tx = st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let now = now_ms();

    let matching_roots = |tx: &Transaction<'_>| -> std::result::Result<(Vec<String>, i64), String> {
        let mut stmt = tx
            .prepare(
                "SELECT root_run_id, run_count FROM swarm_trees
                 WHERE finished_ms IS NULL
                   AND (?1 = 'all' OR (?1 = 'session' AND session_id = ?2) OR (?1 = 'project' AND project_id = ?2))
                 ORDER BY root_run_id",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![req.kind, req.r#ref], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(|e| e.to_string())?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| e.to_string())?;
        let roots: Vec<String> = rows.iter().map(|(r, _)| r.clone()).collect();
        let node_count: i64 = rows.iter().map(|(_, c)| *c).sum();
        Ok((roots, node_count))
    };

    if req.confirm != Some(true) {
        let (roots, node_count) = matching_roots(&tx)?;
        let digest = sha256_hex(
            &serde_json::to_vec(&(&actor, &req.kind, &req.r#ref, &roots)).map_err(|e| e.to_string())?,
        );
        let payload = json!({
            "kind": req.kind,
            "ref": req.r#ref,
            "roots": roots,
            "nodeCount": node_count,
        });
        tx.execute(
            "INSERT INTO swarm_ops(id,actor,scope,op,intent,digest,state,target_id,result_json,updated_ms)
             VALUES(?1,?2,'stop_selection','StopSelection',?3,?3,'accepted',?3,?4,?5)
             ON CONFLICT(actor,scope,op,intent) DO UPDATE SET result_json=excluded.result_json,state='accepted',updated_ms=excluded.updated_ms",
            params![new_uuid(), actor, digest, payload.to_string(), now],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        return Ok(json!({
            "confirmed": false,
            "selectionDigest": digest,
            "kind": req.kind,
            "ref": req.r#ref,
            "roots": roots,
            "nodeCount": node_count,
            "activeCount": roots.len(),
        }));
    }

    let sel_digest = req
        .selection_digest
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or("INVALID_REQUEST: 确认批停必须提供服务端签发的 selectionDigest")?;

    let row: Option<(String, String)> = tx
        .query_row(
            "SELECT state, result_json FROM swarm_ops
             WHERE actor=?1 AND scope='stop_selection' AND op='StopSelection' AND intent=?2",
            params![actor, sel_digest],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let (op_state, raw_payload) =
        row.ok_or_else(|| "STALE: selectionDigest 无效或不存在，请重新获取清单".to_owned())?;
    let frozen: Value = serde_json::from_str(&raw_payload).map_err(|e| e.to_string())?;
    if frozen["kind"].as_str() != Some(&req.kind) || frozen.get("ref").and_then(Value::as_str) != req.r#ref.as_deref() {
        return Err("STALE: StopSelection 参数与 selectionDigest 不匹配".into());
    }
    let frozen_roots: Vec<String> = serde_json::from_value(frozen["roots"].clone()).map_err(|e| e.to_string())?;
    if op_state == "done" {
        tx.commit().map_err(|e| e.to_string())?;
        return Ok(json!({
            "confirmed": true,
            "deduplicated": true,
            "selectionDigest": sel_digest,
            "roots": frozen_roots,
        }));
    }

    // Check if new independent roots appeared since digest was issued (do not silently absorb them).
    let (live_roots, _) = matching_roots(&tx)?;
    let frozen_set: HashSet<String> = frozen_roots.iter().cloned().collect();
    if live_roots.iter().any(|r| !frozen_set.contains(r)) {
        return Err("STALE: 出现新的未列入清单的运行，请重新核对 selectionDigest".into());
    }

    let stop_id = new_uuid();
    let mut cancelled_run_ids = Vec::new();
    let mut already_terminal = Vec::new();
    for root in &frozen_roots {
        let finished: Option<i64> = tx
            .query_row(
                "SELECT finished_ms FROM swarm_trees WHERE root_run_id=?1",
                [root],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .flatten();
        if finished.is_some() {
            already_terminal.push(root.clone());
            continue;
        }
        tx.execute(
            "UPDATE swarm_trees SET stop_op_id=?2, cancel_epoch=cancel_epoch+1 WHERE root_run_id=?1",
            params![root, stop_id],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE swarm_slots SET phase='closing', cancel_epoch=cancel_epoch+1, updated_ms=?2 WHERE root_run_id=?1 AND phase IN ('waiting','active')",
            params![root, now],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE swarm_direct_turns SET stop_id=COALESCE(stop_id,?2), cancel_epoch=cancel_epoch+1,
             status=CASE WHEN status IN ('completed','partial','failed','stopped') THEN status ELSE 'stopping' END, updated_ms=?3
             WHERE id IN (SELECT turn_id FROM swarm_trees WHERE root_run_id=?1)",
            params![root, stop_id, now],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE swarm_group_turns SET stop_id=COALESCE(stop_id,?2), cancel_epoch=cancel_epoch+1,
             status=CASE WHEN status IN ('completed','partial','failed','stopped') THEN status ELSE 'stopping' END, updated_at_ms=?3
             WHERE id IN (SELECT turn_id FROM swarm_trees WHERE root_run_id=?1)",
            params![root, stop_id, now],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.execute(
        "UPDATE swarm_ops SET state='done', updated_ms=?3 WHERE actor=?1 AND scope='stop_selection' AND op='StopSelection' AND intent=?2",
        params![actor, sel_digest, now],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    drop(st);

    cancelled_run_ids.extend(coord_stop_fn(&frozen_set));
    cancelled_run_ids.extend(registry.stop_roots(&frozen_set));

    Ok(json!({
        "confirmed": true,
        "selectionDigest": sel_digest,
        "stopId": stop_id,
        "alreadyTerminal": already_terminal,
        "cancelledRunIds": cancelled_run_ids,
        "pending": frozen_roots,
        "unknown": Vec::<String>::new(),
        "warnings": Vec::<String>::new(),
    }))
}

pub(crate) fn list_bots(conn: &Connection, body: &Value) -> std::result::Result<Value, String> {
    let include_disabled = body
        .get("includeDisabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let prefs_raw: Option<String> = conn
        .query_row("SELECT prefs_json FROM swarm_settings WHERE id=1", [], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    let (plugin_enabled, settings_error): (bool, Option<String>) = match prefs_raw {
        Some(s) => match serde_json::from_str::<Value>(&s) {
            Ok(v) => (v.get("pluginEnabled").and_then(Value::as_bool).unwrap_or(true), None),
            Err(e) => (false, Some(format!("settings_unavailable: {e}"))),
        },
        None => (true, None),
    };
    let mut stmt = conn
        .prepare("SELECT config_json FROM swarm_bots WHERE retired_ms IS NULL ORDER BY changed_ms ASC, id ASC")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    let mut bots = Vec::new();
    for r in rows {
        let raw = r.map_err(|e| e.to_string())?;
        let mut bot: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        let enabled = bot["enabled"] == true;
        let effective = plugin_enabled && enabled;
        if !include_disabled && !effective {
            continue;
        }
        bot["effectiveEnabled"] = json!(effective);
        bot["pluginEnabled"] = json!(plugin_enabled);
        bots.push(bot);
    }
    Ok(json!({
        "bots": bots,
        "pluginEnabled": plugin_enabled,
        "settingsError": settings_error,
    }))
}

pub(crate) fn get_bot_runs(conn: &Connection, body: &Value) -> std::result::Result<Value, String> {
    for key in ["botId", "runId", "projectId", "rootRunId"] {
        if body.get(key).is_some_and(|v| v.as_str().is_none_or(|s| s.trim().is_empty())) {
            return Err(format!("INVALID_REQUEST: 无效的 {key}"));
        }
    }
    let bot_id = body.get("botId").and_then(Value::as_str);
    let run_id = body.get("runId").and_then(Value::as_str);
    let project_id = body.get("projectId").and_then(Value::as_str);
    let root_run_id = body.get("rootRunId").and_then(Value::as_str);
    let limit = body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200) as i64;
    let include_children = body
        .get("includeChildren")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let after_event_id = body.get("afterEventId").and_then(Value::as_i64).unwrap_or(0);

    let conv_session = root_run_id.and_then(|r| r.strip_prefix("conv:"));
    let phys_root = if conv_session.is_some() { None } else { root_run_id };

    let mut t_stmt = conn
        .prepare(
            "SELECT root_run_id, turn_id, session_id, project_id, started_ms, finished_ms, run_count, gc_state
             FROM swarm_trees
             WHERE (?1 IS NULL OR ?1 = '__all__' OR project_id = ?1)
               AND (?2 IS NULL OR root_run_id = ?2)
               AND (?3 IS NULL OR session_id = ?3)
             ORDER BY started_ms DESC, root_run_id DESC LIMIT ?4",
        )
        .map_err(|e| e.to_string())?;
    let trees: Vec<Value> = t_stmt
        .query_map(params![project_id, phys_root, conv_session, limit], |r| {
            Ok(json!({
                "rootRunId": r.get::<_, String>(0)?,
                "turnId": r.get::<_, String>(1)?,
                "sessionId": r.get::<_, Option<String>>(2)?,
                "projectId": r.get::<_, String>(3)?,
                "startedMs": r.get::<_, i64>(4)?,
                "finishedMs": r.get::<_, Option<i64>>(5)?,
                "runCount": r.get::<_, i64>(6)?,
                "gcState": r.get::<_, String>(7)?,
            }))
        })
        .map_err(|e| e.to_string())?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| e.to_string())?;

    let mut r_stmt = conn
        .prepare(
            "SELECT r.run_id, r.turn_id, r.dispatch_id, r.root_run_id, r.parent_run_id, r.slot_id, r.slot_epoch, r.bot_id,
                    r.terminal_receipt_json, r.drain_receipt_json, r.latest_handoff_json, r.created_at_ms, t.project_id
             FROM swarm_turn_runs r
             LEFT JOIN swarm_trees t ON t.root_run_id = r.root_run_id
             WHERE (?1 IS NULL OR r.bot_id = ?1)
               AND (?2 IS NULL OR r.run_id = ?2 OR (?3 = 1 AND r.parent_run_id = ?2))
               AND (?4 IS NULL OR ?4 = '__all__' OR t.project_id = ?4)
               AND (?5 IS NULL OR r.root_run_id = ?5)
               AND (?6 IS NULL OR t.session_id = ?6)
             ORDER BY r.created_at_ms DESC, r.run_id DESC LIMIT ?7",
        )
        .map_err(|e| e.to_string())?;
    let runs: Vec<Value> = r_stmt
        .query_map(
            params![bot_id, run_id, i64::from(include_children), project_id, phys_root, conv_session, limit],
            |r| {
                let term_raw: Option<String> = r.get(8)?;
                let drain_raw: Option<String> = r.get(9)?;
                let handoff_raw: Option<String> = r.get(10)?;
                let term: Option<Value> = term_raw.as_deref().and_then(|s| serde_json::from_str(s).ok());
                let drain: Option<Value> = drain_raw.as_deref().and_then(|s| serde_json::from_str(s).ok());
                let handoff: Option<Value> = handoff_raw.as_deref().and_then(|s| serde_json::from_str(s).ok());
                Ok(json!({
                    "runId": r.get::<_, String>(0)?,
                    "turnId": r.get::<_, String>(1)?,
                    "dispatchId": r.get::<_, String>(2)?,
                    "rootRunId": r.get::<_, String>(3)?,
                    "parentRunId": r.get::<_, Option<String>>(4)?,
                    "slotId": r.get::<_, Option<String>>(5)?,
                    "slotEpoch": r.get::<_, Option<i64>>(6)?,
                    "botId": r.get::<_, String>(7)?,
                    "status": term.as_ref().and_then(|t| t["status"].as_str()).unwrap_or("running"),
                    "terminalReceipt": term,
                    "drainReceipt": drain,
                    "handoff": handoff,
                    "createdAtMs": r.get::<_, i64>(11)?,
                    "projectId": r.get::<_, Option<String>>(12)?,
                }))
            },
        )
        .map_err(|e| e.to_string())?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| e.to_string())?;

    let mut by_project: BTreeMap<String, (usize, usize, usize, usize, i64)> = BTreeMap::new();
    for t in &trees {
        let pid = t["projectId"].as_str().unwrap_or("__unattributed__").to_owned();
        let entry = by_project.entry(pid).or_insert((0, 0, 0, 0, 0));
        entry.3 += 1;
        if t["finishedMs"].is_null() {
            entry.0 += 1;
        }
        entry.4 = entry.4.max(t["startedMs"].as_i64().unwrap_or(0));
    }
    for r in &runs {
        let pid = r["projectId"].as_str().unwrap_or("__unattributed__").to_owned();
        let entry = by_project.entry(pid).or_insert((0, 0, 0, 0, 0));
        entry.1 += 1;
        if matches!(r["status"].as_str(), Some("failed" | "timeout" | "denied")) {
            entry.2 += 1;
        }
    }
    let projects: Vec<Value> = by_project
        .into_iter()
        .map(|(pid, (active_trees, run_cnt, errs, total_trees, last_at))| {
            json!({
                "projectId": pid,
                "activeTrees": active_trees,
                "runs": run_cnt,
                "errors": errs,
                "totalTrees": total_trees,
                "lastActivityMs": last_at,
            })
        })
        .collect();

    let mut events = Vec::new();
    if let Some(rid) = run_id {
        let mut e_stmt = conn
            .prepare("SELECT e.id, e.run_id, e.run_seq, e.kind, e.at_ms, e.payload_json
                FROM swarm_events e JOIN swarm_turn_runs r ON r.run_id=e.run_id AND r.root_run_id=e.root_run_id
                LEFT JOIN swarm_trees t ON t.root_run_id=r.root_run_id
                WHERE e.run_id=?1 AND e.id>?2 AND (?3 IS NULL OR r.bot_id=?3)
                  AND (?4 IS NULL OR ?4='__all__' OR t.project_id=?4)
                  AND (?5 IS NULL OR r.root_run_id=?5) AND (?6 IS NULL OR t.session_id=?6)
                ORDER BY e.id LIMIT 200")
            .map_err(|e| e.to_string())?;
        events = e_stmt
            .query_map(params![rid, after_event_id, bot_id, project_id, phys_root, conv_session], |r| {
                let payload: Value = serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or(Value::Null);
                Ok(json!({
                    "eventId": r.get::<_, i64>(0)?,
                    "runId": r.get::<_, String>(1)?,
                    "seq": r.get::<_, i64>(2)?,
                    "kind": r.get::<_, String>(3)?,
                    "atMs": r.get::<_, i64>(4)?,
                    "payload": payload,
                }))
            })
            .map_err(|e| e.to_string())?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| e.to_string())?;
    }

    Ok(json!({
        "projects": projects,
        "trees": trees,
        "runs": runs,
        "events": events,
    }))
}

pub(crate) fn hot_swap_slot_internal(
    storage: &Arc<Mutex<Storage>>,
    paths: &Arc<Paths>,
    registry: Option<&Arc<DirectRegistry>>,
    body: Value,
    from_peer: bool,
) -> std::result::Result<Value, String> {
    hot_swap_slot_step(storage, paths, registry, body, from_peer, false)
}

fn hot_swap_slot_step(
    storage: &Arc<Mutex<Storage>>,
    paths: &Arc<Paths>,
    registry: Option<&Arc<DirectRegistry>>,
    body: Value,
    from_peer: bool,
    resuming_replacing: bool,
) -> std::result::Result<Value, String> {
    let slot_id_req = body.get("slotId").and_then(Value::as_str);
    let run_id_req = body.get("runId").and_then(Value::as_str);
    if slot_id_req.is_none() && run_id_req.is_none() {
        return Err("INVALID_REQUEST: HotSwapSlot 需要 slotId 或 runId".into());
    }
    if let Some(ps) = body.get("progressSummary").and_then(Value::as_str) {
        if ps.trim().is_empty() || ps.encode_utf16().count() > 3000 {
            return Err("INVALID_REQUEST: progressSummary 须为 1–3000 字符".into());
        }
    }
    if let Some(reason) = body.get("reason").and_then(Value::as_str) {
        if reason.encode_utf16().count() > 400 {
            return Err("INVALID_REQUEST: reason 最多 400 字符".into());
        }
    }
    let expected_epoch = body.get("expectedEpoch").and_then(Value::as_i64);
    let expected_run = body.get("expectedRunId").and_then(Value::as_str);

    let mut st = storage.lock().expect("storage mutex poisoned");
    let tx = st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;

    struct SlotRow {
        slot_id: String,
        turn_id: String,
        dispatch_id: String,
        root_run_id: String,
        parent_slot_id: Option<String>,
        epoch: i64,
        old_run_id: String,
        phase: String,
        rec_raw: String,
    }
    let row: Option<SlotRow> = tx
        .query_row(
            "SELECT s.id, s.turn_id, s.dispatch_id, s.root_run_id, s.parent_slot_id, s.epoch, s.current_run_id, s.phase, s.recovery_json
             FROM swarm_slots s
             WHERE (?1 IS NULL OR s.id = ?1)
               AND (?2 IS NULL OR s.current_run_id = ?2)",
            params![slot_id_req, run_id_req],
            |r| {
                Ok(SlotRow {
                    slot_id: r.get(0)?,
                    turn_id: r.get(1)?,
                    dispatch_id: r.get(2)?,
                    root_run_id: r.get(3)?,
                    parent_slot_id: r.get(4)?,
                    epoch: r.get(5)?,
                    old_run_id: r.get(6)?,
                    phase: r.get(7)?,
                    rec_raw: r.get(8)?,
                })
            },
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let SlotRow {
        slot_id,
        turn_id,
        dispatch_id,
        root_run_id,
        parent_slot_id,
        epoch,
        old_run_id,
        phase,
        rec_raw,
    } = row.ok_or_else(|| "NOT_FOUND: 未找到匹配的当前槽或运行".to_owned())?;
    if expected_epoch.is_some_and(|e| e != epoch) {
        return Err("STALE: 槽代次已变化".into());
    }
    if expected_run.is_some_and(|r| r != old_run_id) {
        return Err("STALE: 当前运行已变化".into());
    }
    if resuming_replacing {
        if phase != "replacing" {
            return Err("STATE_CONFLICT: 槽状态已变化，无法继续换代".into());
        }
    } else if !matches!(phase.as_str(), "active" | "closed") {
        return Err("STATE_CONFLICT: 当前槽处于不可换代状态".into());
    }
    let rec: Value = serde_json::from_str(&rec_raw).unwrap_or_else(|_| json!({"maxEpochs": 4}));
    if rec["circuitBreakerOpen"] == true {
        return Err("CIRCUIT_BREAKER_OPEN: 该槽已触发连续同因熔断，禁止继续换代".into());
    }
    let max_epochs = rec["maxEpochs"].as_i64().unwrap_or(4);
    let next_epoch = epoch + 1;
    if next_epoch > max_epochs {
        return Err(format!("STATE_CONFLICT: 已达最大代次上限 {max_epochs}"));
    }

    let (old_bot_id, old_parent_run, policy_raw): (String, Option<String>, String) = tx
        .query_row(
            "SELECT r.bot_id, r.parent_run_id, s.policy_json
             FROM swarm_turn_runs r JOIN swarm_slots s ON s.id=r.slot_id
             WHERE r.run_id=?1",
            [&old_run_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|e| e.to_string())?;
    let old_policy: Value = serde_json::from_str(&policy_raw).unwrap_or(Value::Null);
    let strict = ledger::dispatch_enabled(&tx, &turn_id).map_err(|e| e.to_string())?;
    if strict {
        ledger::require_replaceable_turn(&tx, &turn_id).map_err(|e|e.to_string())?;
        if expected_run.is_none() && expected_epoch.is_none() && run_id_req.is_none() {
            return Err("STALE: 换代必须指定原运行或代次".into());
        }
        if phase != "active" {
            let safe:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM swarm_turn_runs r JOIN swarm_turn_dispatches d ON d.receipt_id=r.run_id
                WHERE r.run_id=?1 AND d.dispatch_state='settled' AND json_extract(r.terminal_receipt_json,'$.status')='failed'
                AND json_extract(r.drain_receipt_json,'$.verdict')='tree_exited')",
                [&old_run_id],|r|r.get(0)).map_err(|e|e.to_string())?;
            if !safe {
                return Err("STATE_CONFLICT: 已成功或未确认出清的任务禁止重复派发".into());
            }
        }
        if old_policy["assignment"]["job"]["dependsOn"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
        {
            return Err("STALE: 依赖任务须在原调度器内核验快照，不能单独换代".into());
        }
    }
    let new_bot_id = body
        .get("newBotId")
        .and_then(Value::as_str)
        .unwrap_or(&old_bot_id);
    run::check_circuit_breaker(&tx, new_bot_id).map_err(|e| e.to_string())?;
    let mut new_bot = load_v5_bot(&tx, new_bot_id)?;
    ledger::constrain_replacement(&old_policy, &mut new_bot).map_err(|e| e.to_string())?;
    if let Some(old_bot) = old_policy.get("bot") {
        if !ledger::no_escalation(old_bot, &new_bot, false) {
            return Err("POLICY_REVOKED: 换代不得扩大权限或预算".into());
        }
    }
    if strict {
        let in_team:bool=tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM swarm_group_turns t, json_each(t.config_snapshot_json,'$.team') j
              WHERE t.id=?1 AND j.value=?2)",params![turn_id,new_bot_id],|r|r.get(0)).map_err(|e|e.to_string())?;
        if !in_team {
            return Err("POLICY_REVOKED: 替换成员不在原轮次名单".into());
        }
    }
    if let Some(parent) = old_parent_run.as_deref() {
        let parent_id:String=tx.query_row(
            "SELECT r.bot_id FROM swarm_turn_runs r JOIN swarm_slots s ON s.current_run_id=r.run_id
              WHERE r.run_id=?1 AND r.turn_id=?2 AND s.phase='active' AND r.terminal_receipt_json IS NULL",
            params![parent,turn_id],|r|r.get(0)).map_err(|_|"POLICY_REVOKED: 上级任务已结束")?;
        let caller = load_v5_bot(&tx, &parent_id)?;
        let parent_policy: String = tx
            .query_row(
                "SELECT s.policy_json FROM swarm_slots s WHERE s.current_run_id=?1",
                [parent],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let frozen: Value = serde_json::from_str(&parent_policy).map_err(|e| e.to_string())?;
        let allows = |v: &Value| {
            v["allowedPeerIds"].as_array().map_or(
                matches!(v["permissionMode"].as_str(), Some("agent" | "full")),
                |ids| ids.iter().any(|v| v == new_bot_id),
            )
        };
        let allowed = allows(&caller)
            && allows(&frozen["bot"])
            && ledger::no_escalation(&frozen["bot"], &new_bot, false);
        let cycle:bool=tx.query_row(
            "WITH RECURSIVE chain(id) AS (SELECT ?1 UNION SELECT r.parent_run_id FROM chain c
               JOIN swarm_turn_runs r ON c.id=r.run_id WHERE r.parent_run_id IS NOT NULL)
             SELECT EXISTS(SELECT 1 FROM chain JOIN swarm_turn_runs r ON r.run_id=chain.id WHERE r.bot_id=?2)",
             params![parent,new_bot_id],|r|r.get(0)).map_err(|e|e.to_string())?;
        if !allowed || cycle || !ledger::no_escalation(&caller, &new_bot, false) {
            return Err("POLICY_REVOKED: 新成员不符合父级白名单、权限或调用链约束".into());
        }
    }
    let mut task = body
        .get("revisedTask")
        .and_then(Value::as_str)
        .or_else(|| old_policy["task"].as_str())
        .unwrap_or("")
        .to_owned();
    if let Some(ps) = body.get("progressSummary").and_then(Value::as_str) {
        task = format!("{task}\n\n[交接进度]\n{ps}");
    }

    let is_direct = turn_id.starts_with("d:");
    let needs_cow = matches!(new_bot["permissionMode"].as_str(), Some("agent" | "full"));
    let (group_id, execution_id, cwd, workspace_identity, grant_op_id, grant_epoch, scope_val) = if is_direct {
        let (d_actor, d_op_id, d_cfg_raw): (String, String, String) = tx
            .query_row(
                "SELECT actor_id, operation_id, config_json FROM swarm_direct_turns WHERE id=?1",
                [&turn_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(|e| e.to_string())?;
        let d_cfg: Value = serde_json::from_str(&d_cfg_raw).unwrap_or(Value::Null);
        let gop = d_cfg.get("grantOpId").and_then(Value::as_str).map(str::to_owned);
        let gep = d_cfg.get("grantEpoch").and_then(Value::as_str).map(str::to_owned);
        let sv = d_cfg.get("workspaceScope").cloned();
        if let Some(ref gid) = gop {
            let grant_raw: String = tx
                .query_row(
                    "SELECT result_json FROM swarm_ops WHERE id=?1 AND actor=?2 AND op='rootGrant' AND state='done'",
                    params![gid, d_actor],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "POLICY_REVOKED: 工作根授权已撤销".to_owned())?;
            let grant: Value = serde_json::from_str(&grant_raw).map_err(|e| e.to_string())?;
            if grant["active"] != true {
                return Err("POLICY_REVOKED: 工作根授权已撤销".into());
            }
            let root_str = grant["root"]
                .as_str()
                .ok_or("POLICY_REVOKED: 授权缺少工作根")?;
            let id_tag = directory_identity(Path::new(root_str)).map_err(|e| e.to_string())?;
            let live_id = format!("dev-ino:v1:{id_tag}");
            if grant["directoryIdentity"].as_str() != Some(live_id.as_str()) {
                return Err("POLICY_REVOKED: 授权工作区目录身份已变化".into());
            }
            (None, d_op_id, PathBuf::from(root_str), Some(id_tag), gop, gep, sv)
        } else {
            if needs_cow {
                return Err("ZEROGROKD_REQUIRED: agent 与 full 模式换代必须具备有效工作根授权".into());
            }
            let clean = turn_id.replace(':', "-");
            let ws_dir = paths.root.join(format!("workspace-{clean}"));
            match fs::DirBuilder::new().mode(0o700).create(&ws_dir) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e.to_string()),
                _ => (),
            }
            (None, d_op_id, ws_dir, None, None, None, None)
        }
    } else {
        let (gid, eid, root_opt, id_opt, cfg_raw): (String, String, Option<String>, Option<String>, String) = tx
            .query_row(
                "SELECT t.group_id, t.execution_id, g.workspace_dir, g.workspace_identity, t.config_snapshot_json
                 FROM swarm_group_turns t JOIN swarm_groups g ON g.id=t.group_id
                 WHERE t.id=?1",
                [&turn_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .map_err(|e| e.to_string())?;
        let cfg: Value = serde_json::from_str(&cfg_raw).unwrap_or(Value::Null);
        if strict {
            let latest:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM swarm_group_turns t JOIN swarm_host_sessions s
                   ON s.owner='workbench' AND s.host_ref=json_extract(t.config_snapshot_json,'$.sessionId')
                 JOIN swarm_ops o ON o.actor='desktop' AND o.scope='workbench'
                    AND o.intent=json_extract(s.roster_sha,'$.lastIntent')
                 WHERE t.id=?1 AND ((o.op='send' AND o.intent=json_extract(t.input_snapshot_json,'$.intentId'))
                     OR (o.op='replaceRun' AND json_extract(o.result_json,'$.turnId')=t.id)))",
                [&turn_id],|r|r.get(0)).map_err(|e|e.to_string())?;
            if !latest{return Err("STALE: 该槽已不是会话的当前请求".into());}
            ledger::verify_retry_inputs(&paths.root,&gid,&old_policy["assignment"]).map_err(|e|e.to_string())?;
        }
        let mut sv = cfg.pointer("/artifacts/scope").cloned().filter(|v| !v.is_null());
        if strict && needs_cow {
            let assigned=old_policy["assignment"]["job"]["writePaths"].as_array()
                .filter(|v|!v.is_empty()).ok_or("POLICY_REVOKED: 不能扩大原任务的写入范围")?;
            let frozen=sv.as_mut().ok_or("POLICY_REVOKED: 替换写入任务缺少原冻结范围")?;
            frozen["paths"]=json!(assigned);
        }
        if let Some(root_str) = root_opt {
            let id_tag = directory_identity(Path::new(&root_str)).map_err(|e| e.to_string())?;
            let live_id = format!("dev-ino:v1:{id_tag}");
            if id_opt.as_deref() != Some(live_id.as_str()) {
                return Err("POLICY_REVOKED: 群工作区目录身份已变化".into());
            }
            (Some(gid), eid, PathBuf::from(root_str), Some(id_tag), None, None, sv)
        } else {
            if needs_cow {
                return Err("ZEROGROKD_REQUIRED: agent 与 full 模式换代必须绑定有效群工作区".into());
            }
            let clean = turn_id.replace(':', "-");
            let ws_dir = paths.root.join(format!("workspace-{clean}"));
            match fs::DirBuilder::new().mode(0o700).create(&ws_dir) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e.to_string()),
                _ => (),
            }
            (Some(gid), eid, ws_dir, None, None, None, sv)
        }
    };

    let stop_col = if is_direct {
        "SELECT stop_id IS NOT NULL FROM swarm_direct_turns WHERE id=?1"
    } else {
        "SELECT stop_id IS NOT NULL FROM swarm_group_turns WHERE id=?1"
    };
    if tx.query_row(stop_col, [&turn_id], |r| r.get::<_, bool>(0)).map_err(|e| e.to_string())? {
        return Err("STATE_CONFLICT: 轮次已停止，不能换代".into());
    }

    // An active predecessor must be stopped and drained first, otherwise its lease/workspace
    // would overlap the successor. Mark the slot 'replacing' before stopping so Event::Finished
    // cannot settle the turn terminally in the window between old-run drain and epoch-2 commit.
    if phase == "active" {
        if let Some(reg) = registry {
            let now = now_ms();
            if tx
                .execute(
                    "UPDATE swarm_slots SET phase='replacing', updated_ms=?2 WHERE id=?1 AND current_run_id=?3 AND epoch=?4 AND phase='active'",
                    params![slot_id, now, old_run_id, epoch],
                )
                .map_err(|e| e.to_string())?
                != 1
            {
                return Err("STATE_CONFLICT: 槽状态竞争，请刷新".into());
            }
            if !reg.stop_run(&old_run_id) {
                return Err("STATE_CONFLICT: 活跃运行尚未注册或正在退出，请稍后重试".into());
            }
            tx.commit().map_err(|e| e.to_string())?;
            drop(st);
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                let pending_receipt = crate::storage::readonly_connection(&paths.root)
                    .map_err(|e| e.message)?
                    .query_row(
                        "SELECT terminal_receipt_json IS NULL FROM swarm_turn_runs WHERE run_id=?1",
                        [&old_run_id],
                        |r| r.get::<_, bool>(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?
                    .unwrap_or(false);
                if !pending_receipt {
                    break;
                }
                if Instant::now() >= deadline {
                    let _ = run::ledger_write(storage, |tx| {
                        tx.execute(
                            "UPDATE swarm_slots SET phase='closing', updated_ms=?3 WHERE id=?1 AND current_run_id=?2 AND phase='replacing'",
                            params![slot_id, old_run_id, now_ms()],
                        )?;
                        Ok(())
                    });
                    return Err("STATE_CONFLICT: 旧运行尚未退出，请稍后重试".into());
                }
                thread::sleep(Duration::from_millis(20));
            }
            // Pin the retry to the run we just drained so a concurrent swap is not swapped twice.
            let mut pinned = body.clone();
            pinned["expectedRunId"] = Value::String(old_run_id.clone());
            let resumed = hot_swap_slot_step(storage, paths, registry, pinned, from_peer, true);
            if resumed.is_err() {
                let _ = run::ledger_write(storage, |tx| {
                    tx.execute(
                        "UPDATE swarm_slots SET phase='closed', updated_ms=?3 WHERE id=?1 AND current_run_id=?2 AND phase='replacing'",
                        params![slot_id, old_run_id, now_ms()],
                    )?;
                    if !is_direct {
                        settle_group_turn_if_idle(tx, &turn_id, group_id.as_deref(), true)?;
                    }
                    Ok(())
                });
                if is_direct {
                    let _ = settle_direct_turn_by_id(storage, &turn_id, &root_run_id);
                }
            }
            return resumed;
        }
    }

    // Two-step CAS: active/closed/replacing -> replacing
    let now = now_ms();
    if tx
        .execute(
            "UPDATE swarm_slots SET phase='replacing', updated_ms=?2 WHERE id=?1 AND current_run_id=?3 AND epoch=?4 AND phase IN ('active','closed','replacing')",
            params![slot_id, now, old_run_id, epoch],
        )
        .map_err(|e| e.to_string())?
        != 1
    {
        return Err("STATE_CONFLICT: 槽状态竞争，请刷新".into());
    }

    let new_run_id = new_uuid();
    let mut new_policy = ledger::slot_policy(&tx, &new_bot, &task).map_err(|e| e.to_string())?;
    let mut task_key = sha256_hex(task.as_bytes());
    if strict {
        task_key = sha256_hex(
            &serde_json::to_vec(&(&turn_id, &old_policy["taskKey"], &new_policy, epoch))
                .map_err(|e| e.to_string())?,
        );
        let mut policy: Value = serde_json::from_str(&new_policy).map_err(|e| e.to_string())?;
        policy["taskKey"] = json!(task_key);
        policy["assignment"] = old_policy["assignment"].clone();
        new_policy = policy.to_string();
    }
    tx.execute(
        "UPDATE swarm_slots SET current_run_id=?2, epoch=?3, phase='active', policy_json=?4, updated_ms=?5
         WHERE id=?1 AND current_run_id=?6 AND epoch=?7 AND phase='replacing'",
        params![slot_id, new_run_id, next_epoch, new_policy, now, old_run_id, epoch],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "UPDATE swarm_turn_dispatches SET receipt_id=?2, model_key=?3, dispatch_state='accepted', updated_at_ms=?4 WHERE id=?1",
        params![dispatch_id, new_run_id, new_bot["model"].as_str(), now],
    )
    .map_err(|e| e.to_string())?;
    let attempt = ledger::Attempt {
        observation: Default::default(),
        id: new_run_id.clone(),
        turn: turn_id.clone(),
        root: root_run_id.clone(),
        group: group_id.clone(),
        execution: execution_id,
        dispatch: dispatch_id.clone(),
        slot: slot_id.clone(),
        epoch: next_epoch,
        started: now,
        parent_run: old_parent_run,
        parent_slot: parent_slot_id,
        task_key,
        root_identity: workspace_identity.as_ref().map(|id| format!("dev-ino:v1:{id}")),
    };
    if strict {
        tx.execute(
            "UPDATE swarm_group_turns SET status='running',finished_at_ms=NULL WHERE id=?1
            AND status IN ('failed','partial') AND stop_id IS NULL",
            [&turn_id],
        )
        .map_err(|e| e.to_string())?;
    }
    attempt.begin(&tx, &new_bot).map_err(|e| e.to_string())?;
    tx.execute(
        "INSERT INTO swarm_relations(src,kind,dst,epoch,payload_json) VALUES(?1,'supersedes',?2,?3,?4)",
        params![new_run_id, old_run_id, next_epoch, json!({"reason": body.get("reason"), "fromPeer": from_peer}).to_string()],
    )
    .map_err(|e| e.to_string())?;
    // Rebind active direct child runs to the successor run.
    tx.execute(
        "UPDATE swarm_turn_runs SET parent_run_id=?2 WHERE parent_run_id=?1 AND terminal_receipt_json IS NULL",
        params![old_run_id, new_run_id],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "UPDATE swarm_trees SET finished_ms=NULL WHERE root_run_id=?1",
        [&root_run_id],
    )
    .map_err(|e| e.to_string())?;
    // The successor revives a turn that may already have settled terminally.
    if let Some(gid) = &group_id {
        tx.execute(
            "UPDATE swarm_group_turns SET status='running', finished_at_ms=NULL, updated_at_ms=?2 WHERE id=?1",
            params![turn_id, now],
        )
        .map_err(|e| e.to_string())?;
        if let Ok(mut state) = load_state(&tx) {
            if let Some(s) = state
                .sessions
                .iter_mut()
                .find(|s| s.kind == "group" && s.target_id == *gid)
            {
                s.status = "running".into();
                s.updated_at = now;
                if let Some(intent) = s.last_intent.clone() {
                    let _ = tx.execute(
                        "UPDATE swarm_ops SET state='accepted', updated_ms=?2 WHERE actor='desktop' AND scope='workbench' AND op IN ('send','replaceRun') AND intent=?1 AND state IN ('done','failed','unknown')",
                        params![intent, now],
                    );
                }
                let _ = save_state(&tx, &state, now);
            }
        }
        ledger::bump(&tx, gid).map_err(|e| e.to_string())?;
    } else {
        tx.execute(
            "UPDATE swarm_direct_turns SET status='running', finished_ms=NULL, revision=revision+1, updated_ms=?2 WHERE id=?1",
            params![turn_id, now],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE swarm_ops SET state='accepted', updated_ms=?2 WHERE scope='direct' AND target_id=?1 AND state IN ('done','failed','unknown')",
            params![turn_id, now],
        )
        .map_err(|e| e.to_string())?;
        if let Ok(mut state) = load_state(&tx) {
            if let Some(s) = state.sessions.iter_mut().find(|s| {
                s.kind == "bot"
                    && s.messages
                        .iter()
                        .rev()
                        .find_map(|m| m.get("turnId").and_then(Value::as_str))
                        == Some(turn_id.as_str())
            }) {
                s.status = "running".into();
                s.updated_at = now;
                if let Some(intent) = s.last_intent.clone() {
                    let _ = tx.execute(
                        "UPDATE swarm_ops SET state='accepted', updated_ms=?2 WHERE actor='desktop' AND scope='workbench' AND op IN ('send','replaceRun') AND intent=?1 AND state IN ('done','failed','unknown')",
                        params![intent, now],
                    );
                }
                let _ = save_state(&tx, &state, now);
            }
        }
    }

    let cancel = Arc::new(AtomicBool::new(false));
    let fence = RootFence::default();
    // Register before commit so a concurrent turn-level stop immediately observes the successor.
    if let Some(reg) = registry {
        reg.rebind_ancestor(&old_run_id, &new_run_id);
        let ancestors = reg.ancestors_for(attempt.parent_run.as_deref());
        reg.insert(
            new_run_id.clone(),
            ActiveDirectRun {
                turn_id: turn_id.clone(),
                root_run_id: root_run_id.clone(),
                ancestors,
                cancel: Arc::clone(&cancel),
                fence: fence.clone(),
            },
        );
    }
    if let Err(e) = tx.commit() {
        if let Some(reg) = registry {
            reg.remove(&new_run_id);
        }
        return Err(e.to_string());
    }
    drop(st);

    if let Some(reg) = registry {
        reg.stop_run(&old_run_id);
    }
    let s_arc = Arc::clone(storage);
    let p_arc = Arc::clone(paths);
    let reg_opt = registry.cloned();
    let publish_mode = if scope_val.is_some() || !is_direct {
        PublishMode::PatchOnly
    } else {
        PublishMode::Auto
    };
    let dt_id = turn_id.clone();
    let r_id = root_run_id.clone();
    let swap_bot = new_bot.clone();
    thread::spawn(move || {
        let _reg_guard = reg_opt.clone().map(|reg| {
            struct Guard(Arc<DirectRegistry>, String);
            impl Drop for Guard {
                fn drop(&mut self) {
                    self.0.remove(&self.1);
                }
            }
            Guard(reg, attempt.id.clone())
        });
        let inherited_overlay = reg_opt
            .as_ref()
            .and_then(|r| r.get_turn_overlay(&attempt.turn));
        let effective_pm = inherited_overlay
            .as_ref()
            .map_or(publish_mode, |(_, pm)| {
                if publish_mode == PublishMode::PatchOnly {
                    PublishMode::PatchOnly
                } else {
                    *pm
                }
            });
        let overlay_arc = inherited_overlay.map(|(ovl, _)| ovl);
        let mut drained = true;
        let res = run::execute_single_attempt(
            &s_arc,
            &p_arc,
            &cwd,
            workspace_identity.as_deref(),
            &swap_bot,
            &task,
            "[]",
            &attempt,
            effective_pm,
            &cancel,
            &fence,
            &mut drained,
            1,
            peer::DEFAULT_PEER_DEPTH,
            &[swap_bot["id"].as_str().unwrap_or("").to_owned()],
            grant_op_id.as_deref(),
            grant_epoch.as_deref(),
            scope_val.as_ref(),
            reg_opt.as_ref(),
            overlay_arc.as_ref(),
        );
        let res = if strict {
            run::dispatch::settle_children(&s_arc, &attempt, res)
        } else {
            res
        };
        // Closing the last group slot and settling its intent must be atomic.
        // Otherwise a new send can become last_intent between the two writes.
        let settled = run::ledger_write(&s_arc, |tx| {
            attempt.finish(tx, &res, drained)?;
            if !is_direct {
                settle_group_turn_if_idle(tx, &dt_id, group_id.as_deref(), res.is_err())?;
            }
            Ok(())
        });
        drop(_reg_guard);
        if let Err(e) = settled {
            eprintln!("replacement settlement failed: {e}");
        } else if is_direct {
            let _ = settle_direct_turn_by_id(&s_arc, &dt_id, &r_id);
        }
    });

    Ok(json!({
        "slotId": slot_id,
        "oldRunId": old_run_id,
        "newRunId": new_run_id,
        "oldEpoch": epoch,
        "newEpoch": next_epoch,
    }))
}

fn sync_session_status(
    tx: &Transaction<'_>,
    mut predicate: impl FnMut(&Session) -> bool,
    status: &str,
    ts: i64,
) {
    if let Ok(mut state) = load_state(tx) {
        if let Some(s) = state.sessions.iter_mut().find(|s| predicate(s)) {
            s.status = match status {
                "stopped" => "stopped",
                "waiting_user" => "unknown",
                "failed" | "partial" => "failed",
                _ => "done",
            }
            .into();
            s.updated_at = ts;
            if let Some(intent) = s.last_intent.clone() {
                let op_state = if status == "waiting_user" {
                    "unknown"
                } else if matches!(status, "stopped" | "failed" | "partial") {
                    "failed"
                } else {
                    "done"
                };
                let _ = tx.execute(
                    "UPDATE swarm_ops SET state=?2, updated_ms=?3 WHERE actor='desktop' AND scope='workbench' AND op IN ('send','replaceRun') AND intent=?1 AND state IN ('accepted','running')",
                    params![intent, op_state, ts],
                );
            }
            let _ = save_state(tx, &state, ts);
        }
    }
}

fn sync_bot_session_status(tx: &Transaction<'_>, turn_id: &str, status: &str, ts: i64) {
    sync_session_status(
        tx,
        |s| {
            s.kind == "bot"
                && s.messages
                    .iter()
                    .rev()
                    .find_map(|m| m.get("turnId").and_then(Value::as_str))
                    == Some(turn_id)
        },
        status,
        ts,
    );
}

fn settle_group_turn_if_idle(
    tx: &Transaction<'_>,
    turn_id: &str,
    group_id: Option<&str>,
    failed: bool,
) -> Result<()> {
    let pending: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_slots WHERE turn_id=?1 AND phase IN ('waiting','active','replacing'))",
        [turn_id],
        |r| r.get(0),
    )?;
    if pending {
        return Ok(());
    }
    let status = ledger::finish_turn(tx, turn_id, failed)?;
    sync_session_status(
        tx,
        |s| s.kind == "group" && s.target_id.as_str() == group_id.unwrap_or(""),
        status,
        now_ms(),
    );
    Ok(())
}

pub(crate) fn cancel_bot_run(
    storage: &Mutex<Storage>,
    registry: &DirectRegistry,
    coord_stop_fn: impl Fn(&HashSet<String>) -> Vec<String>,
    actor: &str,
    body: &Value,
) -> std::result::Result<Value, String> {
    let run_id = body.get("runId").and_then(Value::as_str);
    let cascade = body.get("cascade").and_then(Value::as_bool).unwrap_or(false);
    let all = body.get("all").and_then(Value::as_bool).unwrap_or(false);
    let project_id = body.get("projectId").and_then(Value::as_str);
    if all && run_id.is_some() {
        return Err("INVALID_REQUEST: 不能同时指定 runId 与 all=true".into());
    }
    if !all && run_id.is_none() {
        return Err("INVALID_REQUEST: 请指定 runId 或 all=true".into());
    }
    if all {
        return stop_selection(
            storage,
            registry,
            coord_stop_fn,
            actor,
            json!({
                "kind": if project_id.is_some() { "project" } else { "all" },
                "ref": project_id,
                "confirm": true,
                "selectionDigest": body.get("selectionDigest"),
            }),
        );
    }
    let rid = run_id.unwrap();
    let conn = crate::storage::readonly_connection(&storage.lock().unwrap().data_dir)
        .map_err(|e| e.message)?;
    let root_id: String = conn
        .query_row(
            "SELECT root_run_id FROM swarm_turn_runs WHERE run_id=?1",
            [rid],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "NOT_FOUND: 运行不存在".to_owned())?;
    drop(conn);

    let mut cancelled = Vec::new();
    if cascade {
        let mut set = HashSet::new();
        set.insert(root_id.clone());
        cancelled.extend(coord_stop_fn(&set));
        cancelled.extend(registry.stop_roots(&set));
        let mut st = storage.lock().expect("storage mutex poisoned");
        let tx = st
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let now = now_ms();
        let stop_id = new_uuid();
        tx.execute(
            "UPDATE swarm_trees SET stop_op_id=COALESCE(stop_op_id,?2), cancel_epoch=cancel_epoch+1 WHERE root_run_id=?1",
            params![root_id, stop_id],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE swarm_slots SET phase='closing', cancel_epoch=cancel_epoch+1, updated_ms=?2 WHERE root_run_id=?1 AND phase IN ('waiting','active')",
            params![root_id, now],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    } else if registry.stop_run(rid) {
        cancelled.push(rid.to_owned());
    }

    Ok(json!({
        "runId": rid,
        "rootRunId": root_id,
        "cascade": cascade,
        "cancelledRunIds": cancelled,
        "alreadyTerminal": cancelled.is_empty(),
    }))
}

pub(crate) fn open_bot_manager(conn: &Connection, body: &Value) -> std::result::Result<Value, String> {
    let view = body.get("view").and_then(Value::as_str).unwrap_or("bots");
    if !matches!(view, "bots" | "runs" | "health" | "live") {
        return Err("INVALID_REQUEST: view 仅支持 bots、runs、health 或 live".into());
    }
    let bots_res = list_bots(conn, &json!({ "includeDisabled": true }))?;
    let bots = bots_res["bots"].as_array().cloned().unwrap_or_default();
    let enabled_count = bots.iter().filter(|b| b["enabled"] == true).count();
    let effective_count = bots.iter().filter(|b| b["effectiveEnabled"] == true).count();
    let active_build: String = conn
        .query_row("SELECT active_build FROM swarm_settings WHERE id=1", [], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| "swarmbot-v5".into());
    Ok(json!({
        "view": view,
        "botsCount": bots.len(),
        "managerPayload": {
            "bots": bots,
            "enabledCount": enabled_count,
            "effectiveEnabledCount": effective_count,
            "pluginEnabled": bots_res["pluginEnabled"],
            "settingsError": bots_res["settingsError"],
            "buildId": active_build,
            "uiBuildId": active_build,
            "loadedAt": now_ms(),
        },
        "summary": format!("view={view}, bots={}, effective={effective_count}", bots.len()),
    }))
}
