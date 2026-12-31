//! Workbench execution writes the same turn/slot/message ledger as the UDS review readers.
use super::*;
use crate::attachments::Attachment;
use crate::protocol::{DrainReceipt, RunReceipt};
use crate::workspace::{PublishMode, WorkspaceReport, WorkspaceStatus};
use crate::PROTOCOL_VERSION;

pub(crate) const MODE: &str = "workbench.v2";

pub(super) fn audit(
    tx: &Transaction<'_>,
    action: &str,
    kind: &str,
    id: &str,
    summary: Value,
) -> Result<()> {
    let entry = new_uuid();
    tx.execute("INSERT INTO swarm_audit_logs(id,at_ms,actor_source,actor_user,request_id,action,target_type,target_id,outcome,summary_json)
         VALUES(?1,?2,'desktop',?3,?1,?4,?5,?6,'ok',?7)",params![entry,now_ms(),actor(),action,kind,id,summary.to_string()])?;
    Ok(())
}

pub(super) fn actor() -> String {
    format!("uid:{}", unsafe { libc::geteuid() })
}

pub(super) fn bump(tx: &Transaction<'_>, group: &str) -> Result<()> {
    tx.execute(
        "UPDATE swarm_groups SET revision=revision+1,updated_at_ms=?2 WHERE id=?1",
        params![group, now_ms()],
    )?;
    Ok(())
}

pub(super) struct GroupTurn {
    pub id: String,
    pub group: String,
    pub root: String,
}

impl GroupTurn {
    pub fn begin(
        tx: &Transaction<'_>,
        session: &Session,
        intent: &str,
        digest: &str,
        attachments: &[Attachment],
        turn: &run::Turn,
    ) -> Result<Self> {
        let g = &session.target_id;
        let key = Self {
            id: new_uuid(),
            group: g.clone(),
            root: new_uuid(),
        };
        let now = now_ms();
        let text = field(session.messages.last().ok_or("缺少消息")?, "text")?;
        let (root, identity): (Option<String>, Option<String>) = tx.query_row("SELECT workspace_dir,workspace_identity FROM swarm_groups WHERE id=?1 AND status='active'", [g], |r| Ok((r.get(0)?,r.get(1)?)))?;
        let scope = if let Some(paths) = turn.workspace_paths() {
            if root.as_deref() != Some(session.workspace.as_str())
                || identity.as_deref() != Some(turn.bound_identity().as_str())
            {
                return Err("群目录与本会话的授权目录不一致".into());
            }
            Some(json!({"paths":paths,"policy":turn.policy()}))
        } else {
            None
        };
        let epoch = if identity.is_some() {
            Some(crate::storage::artifacts::binding_epoch(tx, g)?)
        } else {
            None
        };
        let mut grants = std::collections::BTreeMap::new();
        if turn.dispatch_v4 {
            for id in turn.team_ids() {
                let grant: i64 = tx.query_row(
                    "SELECT grant_epoch FROM swarm_bots WHERE id=?1 AND retired_ms IS NULL",
                    [id.as_str().unwrap()],
                    |r| r.get(0),
                )?;
                grants.insert(id.as_str().unwrap(), grant);
            }
        }
        let mut cfg = json!({"dispatchV4":turn.dispatch_v4,"grants":grants,
            "executionV4":turn.execution_v4, "greetingStrategy":turn.greeting,
            "unscopedPolicy":if turn.execution_v4 && scope.is_none(){Some(turn.policy())}else{None},
            "mode":MODE,"sessionId":session.id,"bindingEpoch":epoch,"directoryIdentity":identity,
            "groupEngineV2":turn.group_engine_v2,"nativeSessionV4":turn.native_session_v4,"contextV4":turn.context_v4,
            "publishMode":if turn.publish_mode() == PublishMode::PatchOnly { "patch_only" } else { "auto" },
            "artifacts":{"scope":scope},"team":turn.team_ids()});
        if turn.execution_v5 {
            cfg["executionV5"] = json!(true);
            if let Some(acc) = &turn.acceptance {
                cfg["acceptance"] = serde_json::to_value(acc)?;
            }
        }
        crate::attachments::bind_turn_attachments(tx, &key.id, Some(g), attachments)
            .map_err(|e| e.message)?;
        tx.execute("INSERT INTO swarm_group_messages(id,group_id,turn_id,sender_type,sender_name,msg_kind,content_md,attachments_json,created_at_ms)
            VALUES(?1,?2,?3,'user','我','chat',?4,?5,?6)",params![new_uuid(),g,key.id,text,json!(attachments).to_string(),now])?;
        let seq = tx.last_insert_rowid();
        if turn.social_v4() {
            tx.execute("UPDATE swarm_group_messages SET telemetry_json=json_object('routeMode','social_rollcall') WHERE seq=?1",[seq])?;
        }
        tx.execute("INSERT INTO swarm_group_turns(id,group_id,execution_id,actor_id,client_message_id,request_sha256,source,trigger_mode,input_snapshot_json,config_snapshot_json,user_message_seq,status,started_at_ms,updated_at_ms)
            VALUES(?1,?2,?3,?4,?5,?6,'desktop',?7,?8,?9,?10,'running',?11,?11)",params![key.id,g,new_uuid(),actor(),intent,digest,if turn.is_direct() {"mention"} else {"coordinator"},json!({"text":text,"attachments":attachments,"intentId":session.last_intent}).to_string(),cfg.to_string(),seq,now])?;
        tx.execute("INSERT INTO swarm_trees(root_run_id,turn_id,session_id,project_id,started_ms,run_count,gc_state)
            VALUES(?1,?2,?3,?4,?5,0,'live')",params![key.root,key.id,session.id,session.project_id.as_deref().unwrap_or_default(),now])?;
        bump(tx, g)?;
        Ok(key)
    }
}

pub(super) struct DirectTurn {
    pub id: String,
    pub root: String,
    pub grant_op_id: Option<String>,
    pub grant_epoch: Option<String>,
    pub scope_val: Option<Value>,
    pub directory_identity: Option<String>,
}

impl DirectTurn {
    pub fn begin(
        tx: &Transaction<'_>,
        session: &Session,
        intent: &str,
        digest: &str,
        attachments: &[Attachment],
        turn: &run::Turn,
    ) -> Result<Self> {
        let id = format!("d:{}", new_uuid());
        crate::attachments::bind_turn_attachments(tx, &id, None, attachments)
            .map_err(|e| e.message)?;
        let root = new_uuid();
        let op_id = new_uuid();
        let actor_id = actor();
        let now = now_ms();
        let text = field(session.messages.last().ok_or("缺少消息")?, "text")?;
        let project_id = session
            .project_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("__unattributed__");
        let (grant_op_id, grant_epoch, scope_val, directory_identity) =
            if !session.workspace.is_empty() {
                if let Some(raw_id) = &session.workspace_identity {
                    let scope = crate::storage::artifacts::Scope {
                        paths: turn
                            .workspace_paths()
                            .unwrap_or_default()
                            .into_iter()
                            .map(str::to_owned)
                            .collect(),
                        policy: turn.policy().clone(),
                    };
                    let sv = serde_json::to_value(scope)?;
                    let full_identity = format!("dev-ino:v1:{raw_id}");
                    let g_id = new_uuid();
                    let grant_json = json!({
                        "actor": actor_id,
                        "active": true,
                        "grantEpoch": "1",
                        "directoryIdentity": full_identity,
                        "root": session.workspace,
                        "workspaceScope": sv,
                    });
                    tx.execute(
                        "INSERT INTO swarm_ops(id,actor,scope,op,intent,digest,state,target_id,result_json,updated_ms)
                         VALUES(?1,?2,'direct','rootGrant',?1,?3,'done',?1,?4,?5)",
                        params![
                            g_id,
                            actor_id,
                            sha256_hex(grant_json.to_string().as_bytes()),
                            grant_json.to_string(),
                            now
                        ],
                    )?;
                    (Some(g_id), Some("1".to_owned()), Some(sv), Some(raw_id.clone()))
                } else {
                    (None, None, None, None)
                }
            } else {
                (None, None, None, None)
            };
        let mut input_json = json!({ "task": text, "hostRef": session.id });
        if !attachments.is_empty() {
            input_json["attachments"] = json!(attachments);
        }
        let mut config_json = json!({
            "executionV5": turn.execution_v5,
            "botId": session.target_id,
            "grantOpId": grant_op_id,
            "grantEpoch": grant_epoch,
            "workspaceScope": scope_val,
        });
        if turn.execution_v5 {
            if let Some(acc) = &turn.acceptance {
                config_json["acceptance"] = serde_json::to_value(acc)?;
            }
        }
        tx.execute(
            "INSERT INTO swarm_direct_turns(id,actor_id,operation_id,session_id,kind,project_id,input_json,config_json,status,cancel_epoch,revision,started_ms,updated_ms)
             VALUES(?1,?2,?3,?4,'direct',?5,?6,?7,'running',0,1,?8,?8)",
            params![
                id,
                actor_id,
                op_id,
                session.id,
                project_id,
                input_json.to_string(),
                config_json.to_string(),
                now
            ],
        )?;
        tx.execute(
            "INSERT INTO swarm_trees(root_run_id,turn_id,session_id,project_id,started_ms,run_count,gc_state,cancel_epoch)
             VALUES(?1,?2,?3,?4,?5,0,'live',0)",
            params![root, id, session.id, project_id, now],
        )?;
        let reply = json!({
            "directTurnId": id,
            "operationId": op_id,
            "kind": "direct",
            "status": "running",
            "rootRunId": root,
        });
        tx.execute(
            "INSERT INTO swarm_ops(id,actor,scope,op,intent,digest,state,target_id,result_json,updated_ms)
             VALUES(?1,?2,'direct','direct',?3,?4,'accepted',?5,?6,?7)",
            params![new_uuid(), actor_id, intent, digest, id, reply.to_string(), now],
        )?;
        Ok(Self {
            id,
            root,
            grant_op_id,
            grant_epoch,
            scope_val,
            directory_identity,
        })
    }
}

pub(super) struct DirectSeal<'a> {
    pub root: &'a Path,
    pub identity: &'a str,
    pub grant_op_id: &'a str,
    pub grant_epoch: &'a str,
    pub scope_val: &'a Value,
}

#[derive(Clone)]
pub(super) struct Attempt {
    // Captured before business validation so CLI and budget failures retain measured metrics.
    pub observation: std::sync::OnceLock<run::Observation>,
    pub id: String,
    pub turn: String,
    pub root: String,
    pub group: Option<String>,
    pub execution: String,
    pub dispatch: String,
    pub slot: String,
    pub epoch: i64,
    pub started: i64,
    pub parent_run: Option<String>,
    pub parent_slot: Option<String>,
    pub task_key: String,
    pub root_identity: Option<String>,
}

pub(super) struct OpenAttempt<'a> {
    pub turn_id: &'a str,
    pub group_id: Option<&'a str>,
    pub root_run_id: Option<&'a str>,
    pub parent_run_id: Option<&'a str>,
    pub parent_slot_id: Option<&'a str>,
    pub bot: &'a Value,
    pub task: &'a str,
    pub phase: &'a str,
    pub model_key: Option<&'a str>,
    pub root_identity: Option<&'a str>,
    pub max_epochs: i64,
}

pub(super) fn dispatch_enabled(conn: &Connection, turn: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_group_turns WHERE id=?1
        AND json_extract(config_snapshot_json,'$.dispatchV4') IS 1)",
        [turn],
        |r| r.get(0),
    )?)
}

pub(super) fn check_dispatch_grants(conn: &Connection, turn: &str) -> Result<()> {
    let (group, epoch, allowed): (String, Option<String>, bool) = conn.query_row(
        "SELECT t.group_id,json_extract(t.config_snapshot_json,'$.bindingEpoch'),
           t.status='running' AND t.stop_id IS NULL AND g.status='active'
           AND g.workspace_identity IS json_extract(t.config_snapshot_json,'$.directoryIdentity')
           AND NOT EXISTS(SELECT 1 FROM json_each(t.config_snapshot_json,'$.grants') v
             LEFT JOIN swarm_bots b ON b.id=v.key AND b.retired_ms IS NULL
             WHERE b.grant_epoch IS NOT v.value
                OR (g.coordinator_bot_id<>v.key AND NOT EXISTS(
                   SELECT 1 FROM swarm_group_members gm WHERE gm.group_id=t.group_id AND gm.bot_id=v.key)))
           AND NOT EXISTS(SELECT 1 FROM swarm_settings WHERE id=1 AND json_extract(prefs_json,'$.pluginEnabled') IS 0)
         FROM swarm_group_turns t JOIN swarm_groups g ON g.id=t.group_id WHERE t.id=?1",
         [turn],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    if !allowed
        || (epoch.is_some()
            && Some(crate::storage::artifacts::binding_epoch(conn, &group)?) != epoch)
    {
        return Err("POLICY_REVOKED: 群绑定、权限或轮次已变化".into());
    }
    Ok(())
}

// CLI products can share credentials (for example Codex and Pi). Without a
// verifiable account boundary, reserve against the same local pool.
pub(super) fn account(bot: &Value) -> &str {
    if bot["agent"] == "direct" {
        bot["providerId"].as_str().unwrap_or("")
    } else {
        ""
    }
}

pub(crate) fn check_turn_usage(
    conn: &Connection,
    turn: &str,
    current: Option<&Value>,
    budget: Option<u64>,
) -> Result<u64> {
    let mut statement=conn.prepare(
            "SELECT json_extract(e.payload_json,'$.telemetry.usage') FROM swarm_turn_runs r
              JOIN swarm_events e ON e.run_id=r.run_id AND e.kind='finished' WHERE r.turn_id=?1
             UNION ALL SELECT json_extract(telemetry_json,'$.routingUsage') FROM swarm_group_messages
              WHERE turn_id=?1 AND sender_type='user' AND json_type(telemetry_json,'$.routingUsage') IS NOT NULL")?;
    let mut used = 0u64;
    let mut account = |usage: &Value| -> Result<()> {
        if let Some(n) = usage["totalTokens"]
            .as_u64()
            .filter(|_| usage["partial"] != true)
        {
            used = used.checked_add(n).ok_or("BUDGET_EXCEEDED: 计量溢出")?;
        } else if budget.is_some() {
            return Err("BUDGET_EXCEEDED: 无法核实完整用量".into());
        }
        Ok(())
    };
    for row in statement.query_map([turn], |r| r.get::<_, Option<String>>(0))? {
        account(&serde_json::from_str(row?.as_deref().unwrap_or("null"))?)?;
    }
    if let Some(usage) = current {
        account(usage)?;
    }
    if budget.is_some_and(|limit| used > limit) {
        return Err("BUDGET_EXCEEDED: 本轮实际用量超过工作区预算".into());
    }
    Ok(used)
}

fn reserve_account(tx: &Transaction<'_>, bot: &Value, prefs: &Value, turn: &str) -> Result<()> {
    let limit = prefs["maxConcurrentPerAccount"].as_i64().unwrap_or(50);
    let budget = prefs["maxAccountTokens"].as_i64().unwrap_or(0);
    if limit == 50 && budget == 0 {
        return Ok(());
    }
    let pool = account(bot);
    let (active, reserved, missing): (i64, i64, i64) = tx.query_row(
        "SELECT count(*),coalesce(sum(l.tokens_reserved),0),count(*)-count(l.tokens_reserved)
         FROM swarm_leases l JOIN swarm_slots s ON l.slot_id=s.id
         WHERE coalesce(json_extract(s.policy_json,'$.bot.providerId'),'')=?1",
        [pool],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if active >= limit {
        return Err("BUSY: 同账号并发上限".into());
    }
    if budget > 0 {
        let cap = bot["maxTotalTokens"]
            .as_i64()
            .filter(|v| *v > 0)
            .ok_or("BUDGET_EXCEEDED: 账号预算需要可核实的成员 Token 上限")?;
        let (used, unknown): (i64, bool) = tx.query_row(
            "SELECT coalesce(sum(json_extract(e.payload_json,'$.telemetry.usage.totalTokens')),0),
              count(*)!=count(json_extract(e.payload_json,'$.telemetry.usage.totalTokens')) OR
              coalesce(max(json_extract(e.payload_json,'$.telemetry.usage.partial')),0)
             FROM swarm_turn_runs r JOIN swarm_slots s ON s.id=r.slot_id
             JOIN swarm_events e ON e.run_id=r.run_id AND e.kind='finished'
             WHERE r.turn_id=?1 AND coalesce(json_extract(s.policy_json,'$.bot.providerId'),'')=?2",
            params![turn, pool],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if unknown || missing > 0 || used.saturating_add(reserved).saturating_add(cap) > budget {
            return Err("BUDGET_EXCEEDED: 本轮同账号已用量与在途预留超过预算或无法核实".into());
        }
    }
    Ok(())
}

impl Attempt {
    pub fn begin(&self, tx: &Transaction<'_>, bot: &Value) -> Result<()> {
        let id = field(bot, "id")?;
        let name = field(bot, "name")?;
        let engine = bot["agent"].as_str().unwrap_or("unknown");
        let prefs_raw: Option<String> = tx
            .query_row("SELECT prefs_json FROM swarm_settings WHERE id=1", [], |r| r.get(0))
            .optional()?;
        let prefs: Value = prefs_raw
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or(Value::Null);
        if self.group.is_some() && dispatch_enabled(tx, &self.turn)? {
            check_dispatch_grants(tx, &self.turn)?;
        }
        if prefs["dispatchV4"] == true
            || (self.group.is_some() && dispatch_enabled(tx, &self.turn)?)
        {
            reserve_account(tx, bot, &prefs, &self.turn)?;
        }
        let lim_global = prefs["maxConcurrentGlobal"].as_i64().unwrap_or(10);
        let lim_engine = prefs["maxConcurrentPerEngine"].as_i64().unwrap_or(6);
        let lim_bot = prefs["maxConcurrentPerBot"].as_i64().unwrap_or(5);
        let active_leases: i64 =
            tx.query_row("SELECT COUNT(*) FROM swarm_leases", [], |r| r.get(0))?;
        if active_leases >= 50 || active_leases >= lim_global {
            return Err(format!("BUSY: 全局活跃租约已达上限（{} / {}）", active_leases, lim_global.min(50)).into());
        }
        let active_engine: i64 = tx.query_row(
            "SELECT COUNT(*) FROM swarm_leases WHERE engine=?1",
            [engine],
            |r| r.get(0),
        )?;
        if active_engine >= lim_engine {
            return Err(format!("BUSY: 引擎 {engine} 并发已达上限 {lim_engine}").into());
        }
        let active_bot: i64 = tx.query_row(
            "SELECT COUNT(*) FROM swarm_leases WHERE bot_id=?1",
            [id],
            |r| r.get(0),
        )?;
        if active_bot >= lim_bot {
            return Err(format!("BUSY: Bot {id} 并发已达上限 {lim_bot}").into());
        }
        let parent_run = self.parent_run.as_deref();
        tx.execute(
            "INSERT INTO swarm_turn_runs(run_id,turn_id,dispatch_id,root_run_id,parent_run_id,slot_id,slot_epoch,bot_id,created_at_ms,fusion_v5,handoff_revision,last_activity_ms)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,1,0,?9)",
            params![
                self.id,
                self.turn,
                self.dispatch,
                self.root,
                parent_run,
                self.slot,
                self.epoch,
                id,
                self.started
            ],
        )?;
        let engine = bot["agent"].as_str().unwrap_or("unknown");
        let model_key = bot["model"].as_str().unwrap_or("default");
        let tokens_reserved = bot["maxTotalTokens"].as_i64();
        tx.execute(
            "INSERT INTO swarm_leases(run_id,slot_id,epoch,engine,bot_id,model_key,task_key,root_identity,tokens_reserved,phase)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,'released')",
            params![
                self.id,
                self.slot,
                self.epoch,
                engine,
                id,
                model_key,
                self.task_key,
                self.root_identity,
                tokens_reserved
            ],
        )?;
        tx.execute(
            "UPDATE swarm_trees SET run_count=run_count+1 WHERE root_run_id=?1 AND turn_id=?2",
            params![self.root, self.turn],
        )?;
        if let Some(group) = &self.group {
            tx.execute(
                "INSERT INTO swarm_group_messages(id,group_id,turn_id,sender_type,sender_bot_id,sender_name,sender_agent,sender_model,msg_kind,run_id,root_run_id,slot_id,slot_epoch,created_at_ms)
                 VALUES(?1,?2,?3,'member',?4,?5,?6,?7,'progress',?8,?9,?10,?11,?12)",
                params![
                    new_uuid(),
                    group,
                    self.turn,
                    id,
                    name,
                    bot["agent"].as_str(),
                    bot["model"].as_str(),
                    self.id,
                    self.root,
                    self.slot,
                    self.epoch,
                    self.started
                ],
            )?;
            bump(tx, group)?;
        } else {
            tx.execute(
                "UPDATE swarm_direct_turns SET revision=revision+1,updated_ms=?2 WHERE id=?1",
                params![self.turn, self.started],
            )?;
        }
        self.event(tx, 1, "started", json!({"status":"running"}))?;
        Ok(())
    }

    pub fn open(
        tx: &Transaction<'_>,
        key: &GroupTurn,
        bot: &Value,
        task: &str,
        phase: &str,
        assignment: Option<&Value>,
    ) -> Result<Self> {
        Self::open_task(
            tx,
            OpenAttempt {
                turn_id: &key.id,
                group_id: Some(&key.group),
                root_run_id: Some(&key.root),
                parent_run_id: None,
                parent_slot_id: None,
                bot,
                task,
                phase,
                model_key: bot["model"].as_str(),
                root_identity: None,
                max_epochs: 4,
            },
            assignment,
        )
    }

    pub fn open_ext(tx: &Transaction<'_>, opts: OpenAttempt<'_>) -> Result<Self> {
        Self::open_task(tx, opts, None)
    }

    pub(super) fn open_task(
        tx: &Transaction<'_>,
        opts: OpenAttempt<'_>,
        assignment: Option<&Value>,
    ) -> Result<Self> {
        let (execution, order): (String, i64) = if opts.group_id.is_some() {
            tx.query_row(
                "SELECT execution_id,(SELECT count(*) FROM swarm_turn_dispatches WHERE turn_id=t.id)
                 FROM swarm_group_turns t WHERE t.id=?1 AND t.stop_id IS NULL AND t.status IN ('pending','planning','running')",
                [opts.turn_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
        } else {
            tx.query_row(
                "SELECT operation_id,(SELECT count(*) FROM swarm_turn_dispatches WHERE turn_id=t.id)
                 FROM swarm_direct_turns t WHERE t.id=?1 AND t.stop_id IS NULL AND t.status IN ('pending','planning','running')",
                [opts.turn_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
        };
        let run_id = if order == 0 {
            opts.root_run_id.map(str::to_owned).unwrap_or_else(new_uuid)
        } else {
            new_uuid()
        };
        let root_id = opts
            .root_run_id
            .map(str::to_owned)
            .unwrap_or_else(|| run_id.clone());
        let mut policy: Value = serde_json::from_str(&slot_policy(tx, opts.bot, opts.task)?)?;
        if let Some(a) = assignment {
            policy["assignment"] = a.clone();
        }
        let v4 = opts.group_id.is_some() && dispatch_enabled(tx, opts.turn_id)?;
        let task_key = if v4 {
            let (cfg, request): (String, String) = tx.query_row(
                "SELECT config_snapshot_json,request_sha256 FROM swarm_group_turns WHERE id=?1",
                [opts.turn_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let key = sha256_hex(&serde_json::to_vec(&(
                opts.turn_id,
                opts.phase,
                opts.parent_slot_id,
                &request,
                &cfg,
                &policy,
            ))?);
            policy["taskKey"] = json!(key);
            key
        } else {
            sha256_hex(opts.task.as_bytes())
        };
        let (branch_key, plan_item_id) = match opts.phase {
            "planner" => ("lead:planner".to_owned(), None),
            "summary" => ("lead:summary".to_owned(), None),
            _ => {
                let m = if v4 {
                    format!("m:{task_key}")
                } else {
                    format!("m:{}", new_uuid())
                };
                (m.clone(), Some(m))
            }
        };
        // Without an explicit parent only a planner root is a parent; sibling members stay siblings.
        let parent_run_ref = opts.parent_run_id.unwrap_or(&root_id);
        let parent_slot_of_run: Option<String> = tx
            .query_row(
                "SELECT r.slot_id FROM swarm_turn_runs r JOIN swarm_slots s ON s.id=r.slot_id
                 WHERE r.run_id=?1 AND (?2=0 OR s.branch_key='lead:planner')",
                params![parent_run_ref, opts.parent_run_id.is_none() as i64],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        let parent_run = opts.parent_run_id.map(str::to_owned).or_else(|| {
            parent_slot_of_run.as_ref().map(|_| root_id.clone())
        });
        let parent_slot = opts.parent_slot_id.map(str::to_owned).or(parent_slot_of_run);
        let started = now_ms();
        let dispatch_id = new_uuid();
        let slot_id = new_uuid();
        let recovery_json = json!({
            "maxEpochs": opts.max_epochs.max(1),
            "triedBots": [field(opts.bot, "id")?],
            "failureFingerprints": [],
        })
        .to_string();
        let run = Self {
            observation: Default::default(),
            id: run_id,
            turn: opts.turn_id.to_owned(),
            root: root_id,
            group: opts.group_id.map(str::to_owned),
            execution,
            dispatch: dispatch_id,
            slot: slot_id,
            epoch: 1,
            started,
            parent_run,
            parent_slot: parent_slot.clone(),
            task_key,
            root_identity: opts.root_identity.map(str::to_owned),
        };
        tx.execute(
            "INSERT INTO swarm_turn_dispatches(id,turn_id,plan_order,phase,plan_item_id,root_bot_id,model_key,dispatch_state,observed_epoch,receipt_id,updated_at_ms)
             VALUES(?1,?2,?3,?4,?5,?6,?7,'accepted',0,?8,?9)",
            params![
                run.dispatch,
                run.turn,
                order,
                opts.phase,
                plan_item_id,
                field(opts.bot, "id")?,
                opts.model_key,
                run.id,
                run.started
            ],
        )?;
        tx.execute(
            "INSERT INTO swarm_slots(id,turn_id,dispatch_id,branch_key,root_run_id,parent_slot_id,epoch,current_run_id,phase,policy_json,recovery_json,updated_ms)
             VALUES(?1,?2,?3,?4,?5,?6,1,?7,'active',?8,?9,?10)",
            params![
                run.slot,
                run.turn,
                run.dispatch,
                branch_key,
                run.root,
                parent_slot,
                run.id,
                policy.to_string(),
                recovery_json,
                run.started
            ],
        )?;
        if let Some(parent_slot) = &run.parent_slot {
            tx.execute(
                "INSERT OR IGNORE INTO swarm_relations(src,kind,dst,epoch,payload_json) VALUES(?1,'depends',?2,?3,'{}')",
                params![run.slot, parent_slot, run.epoch],
            )?;
        }
        run.begin(tx, opts.bot)?;
        Ok(run)
    }

    pub fn open_fallback(
        &self,
        tx: &Transaction<'_>,
        new_bot: &Value,
        task: &str,
        reason: &str,
    ) -> Result<Self> {
        let now = now_ms();
        let (phase, current_epoch, raw_rec): (String, i64, String) = tx.query_row(
            "SELECT phase, epoch, recovery_json FROM swarm_slots WHERE id=?1 AND current_run_id=?2",
            params![self.slot, self.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let mut rec: Value = serde_json::from_str(&raw_rec).unwrap_or_else(|_| json!({"maxEpochs": 4}));
        let max_epochs = rec["maxEpochs"].as_i64().unwrap_or(4);
        let next_epoch = current_epoch.checked_add(1).ok_or("槽代次耗尽")?;
        if next_epoch > max_epochs {
            return Err(format!("已达槽代次上限 {max_epochs}").into());
        }
        if let Some(arr) = rec.get_mut("triedBots").and_then(Value::as_array_mut) {
            arr.push(json!(field(new_bot, "id")?));
        } else {
            rec["triedBots"] = json!([field(new_bot, "id")?]);
        }
        let next = Self {
            observation: Default::default(),
            id: new_uuid(),
            turn: self.turn.clone(),
            root: self.root.clone(),
            group: self.group.clone(),
            execution: self.execution.clone(),
            dispatch: self.dispatch.clone(),
            slot: self.slot.clone(),
            epoch: next_epoch,
            started: now,
            parent_run: self.parent_run.clone(),
            parent_slot: self.parent_slot.clone(),
            task_key: self.task_key.clone(),
            root_identity: self.root_identity.clone(),
        };
        if tx.execute(
            "UPDATE swarm_slots SET current_run_id=?2,epoch=?3,phase='active',policy_json=?4,recovery_json=?5,updated_ms=?6
             WHERE id=?1 AND current_run_id=?7 AND phase='closed' AND epoch=?3-1",
            params![
                next.slot,
                next.id,
                next.epoch,
                slot_policy(tx, new_bot, task)?,
                rec.to_string(),
                now,
                self.id
            ],
        )? != 1
        {
            return Err("槽代次已变化".into());
        }
        tx.execute(
            "UPDATE swarm_turn_dispatches SET receipt_id=?2,model_key=?3,dispatch_state='accepted',updated_at_ms=?4 WHERE id=?1",
            params![next.dispatch, next.id, new_bot["model"].as_str(), now],
        )?;
        next.begin(tx, new_bot)?;
        let rel_payload = json!({"fromBot": phase, "reason": reason}).to_string();
        tx.execute(
            "INSERT OR IGNORE INTO swarm_relations(src,kind,dst,epoch,payload_json) VALUES(?1,'supersedes',?2,?3,?4)",
            params![next.id, self.id, next.epoch, rel_payload],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO swarm_relations(src,kind,dst,epoch,payload_json) VALUES(?1,'replaces',?2,?3,?4)",
            params![next.id, self.id, next.epoch, rel_payload],
        )?;
        audit(
            tx,
            "dispatch.recovery.auto_fallback",
            "run",
            &self.id,
            json!({"turnId": next.turn, "runId": next.id, "epoch": next.epoch, "botId": field(new_bot, "id")?}),
        )?;
        Ok(next)
    }

    pub fn event(&self, tx: &Transaction<'_>, seq: i64, kind: &str, payload: Value) -> Result<()> {
        tx.execute(
            "INSERT INTO swarm_events(root_run_id,run_id,run_seq,kind,at_ms,payload_json) VALUES(?1,?2,?3,?4,?5,?6)",
            params![self.root, self.id, seq, kind, now_ms(), payload.to_string()],
        )?;
        Ok(())
    }

    pub fn seal(
        &self,
        tx: &Transaction<'_>,
        report: &WorkspaceReport,
        manifest: Option<&str>,
    ) -> Result<()> {
        if let Some(manifest) = manifest {
            let proof = json!({"manifestSha256":manifest,"sha256":report.sha256,"originalStatus":report.status});
            tx.execute("INSERT INTO swarm_assets(id,run_id,turn_id,kind,relative_key,seal_sha,state,proof_json,updated_ms)
                VALUES(?1,?1,?2,'workspace_patch',?3,?4,'sealed',?5,?6)
                ON CONFLICT(id) DO UPDATE SET seal_sha=excluded.seal_sha,proof_json=excluded.proof_json,updated_ms=excluded.updated_ms",
                params![self.id,self.turn,format!(".swarmbot-workspaces/{}",self.id),manifest,proof.to_string(),now_ms()])?;
            audit(tx, "artifact.sealed", "run", &self.id, proof)?;
        } else if report.status == WorkspaceStatus::NoChanges {
            audit(tx, "artifact.noChanges", "run", &self.id, json!({}))?;
        }
        Ok(())
    }

    pub fn seal_direct(
        &self,
        tx: &Transaction<'_>,
        report: &WorkspaceReport,
        manifest: Option<&str>,
        direct: DirectSeal<'_>,
    ) -> Result<()> {
        if let Some(manifest) = manifest {
            let sha = report.sha256.as_deref().unwrap_or("");
            let revision = crate::workspace::review::revision(direct.grant_epoch, manifest, sha);
            let proof = json!({
                "actor": actor(),
                "directTurnId": self.turn,
                "runId": self.id,
                "slotEpoch": self.epoch,
                "grantOpId": direct.grant_op_id,
                "grantEpoch": direct.grant_epoch,
                "root": direct.root,
                "directoryIdentity": direct.identity,
                "sha256": sha,
                "manifestSha256": manifest,
                "revision": revision,
                "changedPaths": report.changed_paths,
                "scope": direct.scope_val,
            });
            tx.execute("INSERT INTO swarm_assets(id,run_id,turn_id,kind,relative_key,seal_sha,state,proof_json,updated_ms)
                VALUES(?1,?1,?2,'direct_patch',?3,?4,'sealed',?5,?6)
                ON CONFLICT(id) DO UPDATE SET seal_sha=excluded.seal_sha,proof_json=excluded.proof_json,updated_ms=excluded.updated_ms",
                params![self.id,self.turn,format!(".swarmbot-workspaces/{}",self.id),manifest,proof.to_string(),now_ms()])?;
            audit(tx, "artifact.sealed", "run", &self.id, json!({"manifestSha256":manifest,"sha256":sha,"directTurnId":self.turn}))?;
        } else if report.status == WorkspaceStatus::NoChanges {
            audit(tx, "artifact.noChanges", "run", &self.id, json!({}))?;
        }
        Ok(())
    }

    pub fn finish(
        &self,
        tx: &Transaction<'_>,
        result: &Result<run::CallResult>,
        drained: bool,
    ) -> Result<Value> {
        let stop: Option<String> = if self.group.is_some() {
            tx.query_row(
                "SELECT stop_id FROM swarm_group_turns WHERE id=?1",
                [&self.turn],
                |r| r.get(0),
            )?
        } else {
            tx.query_row(
                "SELECT stop_id FROM swarm_direct_turns WHERE id=?1",
                [&self.turn],
                |r| r.get(0),
            )?
        };
        let (text, report, counts, diffs, path_verification) = match result {
            Ok(r) => (
                r.text.clone(),
                r.report.as_ref(),
                r.counts,
                r.diffs.as_ref(),
                r.path_verification.as_ref(),
            ),
            Err(e) => (e.to_string(), None, None, None, None),
        };
        let strict = self.group.is_some() && dispatch_enabled(tx, &self.turn)?;
        let execution = self.group.is_some() && tx.query_row(
            "SELECT json_extract(config_snapshot_json,'$.executionV4') IS 1 FROM swarm_group_turns WHERE id=?1",
            [&self.turn],|r|r.get::<_,bool>(0))?;
        let execution_v5 = self.group.is_some() && tx.query_row(
            "SELECT json_type(config_snapshot_json,'$.executionV5') IS 'true' FROM swarm_group_turns WHERE id=?1",
            [&self.turn],|r|r.get::<_,bool>(0))?;
        let uncertain = (strict || execution)
            && result.as_ref().err().is_some_and(|e| {
                let s = e.to_string();
                [
                    "OUTCOME_UNKNOWN",
                    "WORKSPACE_UNKNOWN",
                    "NATIVE_SESSION_UNCERTAIN",
                ]
                .iter()
                .any(|k| s.starts_with(k))
            });
        let uncertain = uncertain || (strict && result.is_ok() && run::dispatch::unknown(&text));
        let invalid_success = strict
            && result.is_ok()
            && (run::dispatch::rejected(&text)
                || path_verification.is_some_and(|check|
                    check["claimedUnmodified"].as_array().is_some_and(|v|!v.is_empty()))
                || (self.epoch > 1
                    && (run::is_pass(&text)
                        || text.trim().is_empty()
                        || report.is_some_and(|r| r.status == WorkspaceStatus::NoChanges))));
        let status = if !drained
            || uncertain
            || report.is_some_and(|r| r.status == WorkspaceStatus::Unknown)
        {
            "unknown"
        } else if stop.is_some() {
            "cancelled"
        } else if result.is_err()
            || invalid_success
            || report.is_some_and(|r| {
                r.status == WorkspaceStatus::GateFailed
                    || (strict
                        && matches!(
                            r.status,
                            WorkspaceStatus::Conflict | WorkspaceStatus::Stopped
                        ))
            })
        {
            "failed"
        } else {
            "completed"
        };
        let status = if status == "completed"
            && report.is_some_and(|r| r.status == WorkspaceStatus::Skipped && r.patch_id.is_some())
            && (execution || execution_v5)
            && result.as_ref().is_ok_and(|r|r.staged)
        {
            "staged"
        } else {
            status
        };
        let now = now_ms();
        let patch = report.and_then(|r| r.patch_id.as_ref());
        let receipt = RunReceipt {
            v: PROTOCOL_VERSION,
            execution_id: self.execution.clone(),
            dispatch_id: self.dispatch.clone(),
            run_id: self.id.clone(),
            attempt_epoch: 0,
            status: status.into(),
            reason_code: if status=="unknown" {
                "OUTCOME_UNKNOWN"
            } else if status=="failed" || result.is_err() {
                "WORKBENCH_FAILED"
            } else {
                "WORKBENCH_DONE"
            }
            .into(),
            exit_code: None,
            finished_at_ms: now,
            summary: Some(text.clone()),
            output_ref: patch.cloned(),
        };
        let drain = if drained {
            Some(DrainReceipt {
                v: PROTOCOL_VERSION,
                execution_id: self.execution.clone(),
                run_id: self.id.clone(),
                attempt_epoch: 0,
                stop_id: stop,
                verdict: "tree_exited".into(),
                observed_at_ms: now,
                owner_boot_id: crate::os_proc::boot_id()?,
            })
        } else {
            None
        };
        let mut telemetry = json!({"durationMs":now.saturating_sub(self.started)});
        if let Some(extra) = self.observation.get().map(|o| &o.metrics) {
            if let (Some(t_map), Some(e_map)) = (telemetry.as_object_mut(), extra.as_object()) {
                for (k, v) in e_map {
                    if k != "traceV5" { t_map.insert(k.clone(), v.clone()); }
                }
            }
        }
        if strict {
            let action = if status=="unknown" {
                "unknown".to_owned()
            } else if !matches!(status, "completed" | "staged") {
                "failed".to_owned()
            } else if report.is_some_and(|r| !r.changed_paths.is_empty()) {
                "modify".to_owned()
            } else {
                tx.query_row("SELECT CASE WHEN json_extract(policy_json,'$.assignment.greeting') IS 1
                    THEN 'greeting' WHEN json_extract(policy_json,'$.assignment.review') IS 1
                    THEN 'review' ELSE 'read' END FROM swarm_slots WHERE id=?1",
                    [&self.slot], |r|r.get::<_,String>(0))?
            };
            telemetry["action"] = json!(action);
            telemetry["taskKey"] = json!(self.task_key);
        }
        let original = report.map(|r| r.status);
        let merge = match original {
            Some(WorkspaceStatus::Merged) => Some("merged"),
            Some(WorkspaceStatus::Skipped) => Some("skipped"),
            Some(WorkspaceStatus::Conflict) => Some("conflict"),
            Some(WorkspaceStatus::GateFailed) => Some("gate_failed"),
            _ => None,
        };
        let result_status = if strict && !matches!(status, "staged" | "completed") {
            status
        } else { merge.unwrap_or(status) };
        let mut detail = json!({"turnId":self.turn,"runId":self.id,"rootRunId":self.root,"status":result_status});
        if strict {
            detail["activity"] = activity::summary(&telemetry);
        }
        if let Some(report) = report {
            detail["changedPaths"] = json!(report.changed_paths);
            telemetry["changedPaths"] = json!(report.changed_paths);
        }
        if let Some(patch) = patch {
            detail["patchId"] = json!(patch);
        }
        if let Some((a, r)) = counts {
            detail["counts"] = json!({"added":a,"removed":r});
            telemetry["counts"] = json!({"added":a,"removed":r});
        }
        if let Some(d) = diffs.filter(|d| !d.is_empty()) {
            detail["diffs"] = json!(d);
            telemetry["diffs"] = json!(d);
        }
        if let Some(pv) = path_verification {
            detail["pathVerification"] = pv.clone();
            telemetry["pathVerification"] = pv.clone();
        }
        let dispatch_state = match status {
            "unknown" => "unknown",
            "cancelled" => "cancelled",
            _ => "settled",
        };
        tx.execute("UPDATE swarm_turn_runs SET terminal_receipt_json=?2,drain_receipt_json=?3,last_activity_ms=?4,through_source_seq=through_source_seq+1 WHERE run_id=?1 AND terminal_receipt_json IS NULL",
            params![self.id,json!(receipt).to_string(),drain.map(|d| json!(d).to_string()),now])?;
        tx.execute("UPDATE swarm_turn_dispatches SET dispatch_state=?3,updated_at_ms=?4 WHERE id=?1 AND receipt_id=?2",
            params![self.dispatch,self.id,dispatch_state,now])?;
        tx.execute(
            "UPDATE swarm_slots SET phase=CASE WHEN phase='replacing' AND ?3='closed' THEN 'replacing' ELSE ?3 END,updated_ms=?4 WHERE id=?1 AND current_run_id=?2",
            params![
                self.slot,
                self.id,
                if drained { "closed" } else { "closing" },
                now
            ],
        )?;
        if drained {
            tx.execute("DELETE FROM swarm_leases WHERE run_id=?1", [&self.id])?;
        } else {
            tx.execute("UPDATE swarm_leases SET phase='unknown' WHERE run_id=?1", [&self.id])?;
        }
        if self.group.is_some() {
            // A member that sat the turn out must not leave the raw marker in persisted history.
            let stored = if result.is_ok() && run::is_pass(&text) { "未参与：判断这条消息不需要我回复" } else { text.as_str() };
            tx.execute("UPDATE swarm_group_messages SET content_md=?2,merge_status=?3,patch_ref=?4,telemetry_json=?5 WHERE run_id=?1 AND msg_kind='progress'",
                params![self.id,stored,merge,patch,telemetry.to_string()])?;
            bump(tx, self.group.as_deref().unwrap())?;
        } else {
            tx.execute("UPDATE swarm_direct_turns SET revision=revision+1,updated_ms=?2 WHERE id=?1", params![self.turn, now])?;
        }
        let next_seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(run_seq), 0) + 1 FROM swarm_events WHERE run_id=?1",
            [&self.id],
            |r| r.get(0),
        )?;
        // Keep detailed measurements out of chat history, live activity and future prompts.
        let mut finished = json!({"status":status,"telemetry":telemetry});
        if let Some(trace) = self.observation.get().and_then(|o| o.metrics.get("traceV5")) {
            // A RunEvents page admits at most 256 KiB including its per-event allowance.
            let available = (256usize * 1024).saturating_sub(finished.to_string().len() + 320);
            if trace.to_string().len() <= available {
                finished["telemetry"]["traceV5"] = trace.clone();
            } else if available >= 80 {
                finished["telemetry"]["traceV5"] = json!({"granularity":"unavailable","partial":true});
            }
        }
        self.event(tx, next_seq, "finished", finished)?;
        Ok(detail)
    }
}

pub(crate) fn is_turn(conn: &Connection, group: &str, turn: &str) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM swarm_group_turns t JOIN swarm_groups g ON g.id=t.group_id AND g.status='active'
        WHERE t.id=?1 AND g.id=?2 AND json_extract(t.config_snapshot_json,'$.mode')=?3)",params![turn,group,MODE],|r|r.get(0))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct ReplaceRequest {
    pub group_id: String,
    pub turn_id: String,
    pub run_id: String,
    pub bot_id: Option<String>,
    pub new_bot_id: Option<String>,
    pub expected_slot_epoch: Option<i64>,
    pub revised_task: Option<String>,
}

impl ReplaceRequest {
    pub(crate) fn validate(&self) -> crate::storage::ApiResult<()> {
        let valid = |id: &str| {
            !id.trim().is_empty() && id.len() <= 128 && !id.chars().any(char::is_control)
        };
        if ![&self.group_id, &self.turn_id, &self.run_id]
            .into_iter()
            .all(|v| valid(v))
            || [&self.bot_id, &self.new_bot_id]
                .into_iter()
                .flatten()
                .any(|id| !config::valid_id(id))
            || matches!((&self.bot_id,&self.new_bot_id),(Some(a),Some(b)) if a != b)
            || self
                .expected_slot_epoch
                .is_some_and(|n| !(1..=1000).contains(&n))
            || self.revised_task.as_ref().is_some_and(|t| {
                t.trim().is_empty() || t.encode_utf16().count() > 16384 || t.contains('\0')
            })
            || (self.bot_id.is_none()
                && self.new_bot_id.is_none()
                && self.expected_slot_epoch.is_none())
        {
            return Err(crate::storage::ApiError::new(
                "INVALID_REQUEST",
                "替换目标、代次或任务无效",
            ));
        }
        Ok(())
    }
}

pub(super) struct Retry {
    pub group: GroupTurn,
    pub attempt: Attempt,
    pub session: String,
    pub config: Value,
    pub input: Value,
    pub bot: Value,
    pub task: String,
}

pub(super) fn no_escalation(prior: &Value, next: &Value, same_agent: bool) -> bool {
    let perm_rank = |mode: Option<&str>| match mode {
        Some("chat") => Some(0u8),
        Some("plan") => Some(1),
        Some("ask") => Some(2),
        Some("agent") => Some(3),
        Some("full") => Some(4),
        _ => None,
    };
    let sb_rank = |sb: Option<&str>| match sb {
        Some("read_only") => Some(0u8),
        None | Some("workspace_write") => Some(1),
        Some("off") => Some(2),
        _ => None,
    };
    let ok_perm = matches!(
        (
            perm_rank(prior["permissionMode"].as_str()),
            perm_rank(next["permissionMode"].as_str())
        ),
        (Some(p), Some(n)) if n <= p
    );
    let ok_sb = matches!(
        (
            sb_rank(prior["seatbeltProfile"].as_str()),
            sb_rank(next["seatbeltProfile"].as_str())
        ),
        (Some(p), Some(n)) if n <= p
    );
    next["enabled"] == true
        && (!same_agent || prior["agent"] == next["agent"])
        && (next["agent"] != "direct" || (prior["agent"] == "direct" && prior["providerId"] == next["providerId"]))
        && ok_perm
        && ok_sb
        && prior["maxTotalTokens"]
            .as_u64()
            .is_none_or(|budget| next["maxTotalTokens"].as_u64().is_some_and(|n| n <= budget))
}

fn downgrade(prior: &Value, next: &Value) -> bool {
    no_escalation(prior, next, true)
}

// Keep task-level restrictions even when the same Bot has broader global grants.
pub(super) fn require_replaceable_turn(conn: &Connection, turn: &str) -> Result<()> {
    let gated: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_group_turns t,
         json_each(t.config_snapshot_json,'$.artifacts.scope.policy.objective_gates') g
         WHERE t.id=?1 AND json_type(g.value,'$.CommandExit')='object')",
        [turn], |r| r.get(0))?;
    if gated {
        return Err("整轮验证任务不能单独换代，请按原授权重新发送".into());
    }
    Ok(())
}

pub(super) fn constrain_replacement(old: &Value, next: &mut Value) -> Result<()> {
    if old["assignment"]["greeting"] == true {
        return Err("问候槽不能改派为工程任务，请重新发送问候".into());
    }
    if old["assignment"]["controlled"] == true {
        return Err("受控修改不可换代为工具执行，请核对后重新授权".into());
    }
    if old["assignment"]["job"].is_object() {
        let writing = old["assignment"]["job"]["writePaths"]
            .as_array()
            .is_none_or(|p| !p.is_empty());
        let writable = matches!(next["permissionMode"].as_str(), Some("agent" | "full"));
        if writing && !writable {
            return Err("POLICY_REVOKED: 写任务换代必须保留实际写入能力".into());
        }
        if !writing && writable {
            next["permissionMode"] = json!("plan");
        }
    }
    if let Some(frozen) = old["bot"]["allowedPeerIds"].as_array() {
        if !matches!(next["agent"].as_str(), Some("direct" | "dsh")) {
            let allowed = match next["allowedPeerIds"].as_array() {
                Some(current) => current
                    .iter()
                    .filter(|id| frozen.contains(id))
                    .cloned()
                    .collect(),
                None if matches!(next["permissionMode"].as_str(), Some("agent" | "full")) => {
                    frozen.clone()
                }
                None => vec![],
            };
            next["allowedPeerIds"] = Value::Array(allowed);
        }
    }
    Ok(())
}

pub(super) fn verify_retry_inputs(root: &Path, group: &str, assignment: &Value) -> Result<()> {
    let Some(inputs) = assignment["inputs"].as_object().filter(|m| !m.is_empty()) else {
        return Ok(());
    };
    let binding = crate::workspace::review::current_binding(root, group)?;
    let paths: Vec<_> = inputs.keys().cloned().collect();
    for (path, bytes) in crate::workspace::review::prepare_workspace_scope(root, &binding, &paths)?
    {
        if json!(bytes.as_deref().map(sha256_hex)) != inputs[&path] {
            return Err(format!("STALE: 重试输入已变化 {path}").into());
        }
    }
    Ok(())
}

pub(super) fn retry(tx: &Transaction<'_>, state: &State, q: &ReplaceRequest) -> Result<Retry> {
    let g = state
        .groups
        .iter()
        .find(|g| g.id == q.group_id)
        .ok_or("群不可用")?;
    let mut stmt = tx.prepare("SELECT t.execution_id,t.config_snapshot_json,t.input_snapshot_json,s.id,s.epoch,r.root_run_id,d.id,r.bot_id,s.policy_json,s.recovery_json,r.parent_run_id,s.parent_slot_id
        FROM swarm_group_turns t JOIN swarm_turn_runs r ON r.turn_id=t.id AND r.run_id=?3
        JOIN swarm_turn_dispatches d ON d.turn_id=t.id AND d.id=r.dispatch_id AND d.receipt_id=r.run_id
        JOIN swarm_slots s ON s.id=r.slot_id AND s.turn_id=t.id AND s.current_run_id=r.run_id AND s.epoch=r.slot_epoch
        WHERE t.id=?1 AND t.group_id=?2 AND t.actor_id=?4 AND t.stop_id IS NULL AND t.status IN ('failed','partial')
        AND d.phase='member' AND d.dispatch_state='settled' AND s.phase='closed'
        AND json_extract(r.terminal_receipt_json,'$.status')='failed' AND json_extract(r.drain_receipt_json,'$.verdict')='tree_exited'
        AND json_extract(t.config_snapshot_json,'$.mode')=?5")?;
    let mut rows = stmt.query(params![q.turn_id, q.group_id, q.run_id, actor(), MODE])?;
    let row = rows.next()?.ok_or("仅可替换当前已出清的失败成员槽")?;
    let rec_raw: String = row.get(9)?;
    if serde_json::from_str::<Value>(&rec_raw).is_ok_and(|v| v["circuitBreakerOpen"] == true) {
        return Err("CIRCUIT_BREAKER_OPEN: 该槽已触发连续同因熔断，禁止替换重试".into());
    }
    let epoch: i64 = row.get(4)?;
    if q.expected_slot_epoch.is_some_and(|e| e != epoch) {
        return Err("槽代次已变化".into());
    }
    let old_bot: String = row.get(7)?;
    let next = q
        .new_bot_id
        .as_ref()
        .or(q.bot_id.as_ref())
        .unwrap_or(&old_bot);
    super::run::check_circuit_breaker(tx, next)?;
    let mut effective = state.enabled(next)?.clone();
    let mut config: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
    let policy: Value = serde_json::from_str(&row.get::<_, String>(8)?)?;
    if config["dispatchV4"] == true {
        require_replaceable_turn(tx, &q.turn_id)?;
        if policy["assignment"]["job"]["dependsOn"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
        {
            return Err("STALE: 已结束轮次的前驱快照不可重放，请按原分工重新发起".into());
        }
        constrain_replacement(&policy, &mut effective)?;
        if let Some(paths) = policy["assignment"]["job"]["writePaths"].as_array() {
            if !paths.is_empty() && config.pointer("/artifacts/scope/paths").is_some() {
                config["artifacts"]["scope"]["paths"] = json!(paths);
            }
        }
        config["retryAssignment"] = policy["assignment"].clone();
    }
    let bot = &effective;
    let session = field(&config, "sessionId")?.to_owned();
    if !(g.owner_id == *next || g.member_ids.contains(next))
        || !config["team"]
            .as_array()
            .is_some_and(|v| v.contains(&bot["id"]))
        || !downgrade(&policy["bot"], bot)
    {
        return Err("POLICY_REVOKED: 替换不得扩大权限，且须保留冻结群成员资格".into());
    }
    if let Some(epoch) = config["bindingEpoch"].as_str() {
        if crate::storage::artifacts::binding_epoch(tx, &q.group_id)? != epoch {
            return Err("POLICY_REVOKED: 项目绑定已变化".into());
        }
    }
    let root: String = row.get(5)?;
    let group = GroupTurn {
        id: q.turn_id.clone(),
        group: q.group_id.clone(),
        root: root.clone(),
    };
    let attempt = Attempt {
        observation: Default::default(),
        id: new_uuid(),
        turn: q.turn_id.clone(),
        root: root.clone(),
        group: Some(q.group_id.clone()),
        execution: row.get(0)?,
        dispatch: row.get(6)?,
        slot: row.get(3)?,
        epoch: epoch.checked_add(1).ok_or("槽代次耗尽")?,
        started: now_ms(),
        parent_run: row.get(10)?,
        parent_slot: row.get(11)?,
        task_key: sha256_hex(&serde_json::to_vec(&(
            &q.turn_id,
            &policy["taskKey"],
            bot,
            &q.revised_task,
            epoch,
        ))?),
        root_identity: config["directoryIdentity"].as_str().map(str::to_owned),
    };
    Ok(Retry {
        group,
        attempt,
        session,
        config,
        input: serde_json::from_str(&row.get::<_, String>(2)?)?,
        bot: bot.clone(),
        task: q
            .revised_task
            .clone()
            .unwrap_or(field(&policy, "task")?.to_owned()),
    })
}

impl Retry {
    pub fn begin(&self, tx: &Transaction<'_>, old: &str) -> Result<Value> {
        let a = &self.attempt;
        let bot = field(&self.bot, "id")?;
        let now = now_ms();
        let max_epochs: i64 = tx
            .query_row(
                "SELECT COALESCE(json_extract(recovery_json,'$.maxEpochs'),4) FROM swarm_slots WHERE id=?1",
                [&a.slot],
                |r| r.get(0),
            )
            .unwrap_or(4);
        if a.epoch > max_epochs {
            return Err(format!("已达槽代次上限 {max_epochs}").into());
        }
        let mut policy: Value = serde_json::from_str(&slot_policy(tx, &self.bot, &self.task)?)?;
        if self.config["dispatchV4"] == true {
            policy["assignment"] = self.config["retryAssignment"].clone();
            policy["taskKey"] = json!(a.task_key);
        }
        if tx.execute("UPDATE swarm_slots SET current_run_id=?2,epoch=?3,phase='active',policy_json=?4,updated_ms=?5 WHERE id=?1 AND current_run_id=?6 AND phase='closed' AND epoch=?3-1",
            params![a.slot,a.id,a.epoch,policy.to_string(),now,old])? != 1 { return Err("槽代次已变化".into()); }
        tx.execute("UPDATE swarm_turn_dispatches SET receipt_id=?2,model_key=?3,dispatch_state='accepted',updated_at_ms=?4 WHERE id=?1",params![a.dispatch,a.id,self.bot["model"].as_str(),now])?;
        tx.execute("UPDATE swarm_group_turns SET status='running',finished_at_ms=NULL,updated_at_ms=?2 WHERE id=?1",params![a.turn,now])?;
        tx.execute(
            "UPDATE swarm_trees SET finished_ms=NULL WHERE root_run_id=?1",
            [&a.root],
        )?;
        a.begin(tx, &self.bot)?;
        tx.execute("INSERT OR IGNORE INTO swarm_relations(src,kind,dst,epoch,payload_json) VALUES(?1,'supersedes',?2,?3,'{}')",params![a.id,old,a.epoch])?;
        tx.execute("INSERT INTO swarm_relations(src,kind,dst,epoch,payload_json) VALUES(?1,'replaces',?2,?3,'{}')",params![a.id,old,a.epoch])?;
        audit(
            tx,
            "dispatch.recovery.manual",
            "run",
            old,
            json!({"turnId":a.turn,"runId":a.id,"replacementBotId":bot}),
        )?;
        Ok(
            json!({"turnId":a.turn,"dispatchId":a.dispatch,"slotId":a.slot,"slotEpoch":a.epoch,"runId":a.id,"rootRunId":a.root}),
        )
    }
}

pub(crate) fn failure_reports(
    conn: &Connection,
    group: &str,
    turn: &str,
) -> crate::storage::ApiResult<Vec<crate::storage::recovery::FailureReport>> {
    let mut stmt=conn.prepare("SELECT r.run_id,d.id,r.bot_id,r.slot_id,r.slot_epoch,COALESCE(json_extract(r.terminal_receipt_json,'$.reasonCode'),'WORKBENCH_FAILED'),
        s.current_run_id=r.run_id AND s.phase='closed' AND t.status IN ('failed','partial') AND t.stop_id IS NULL
        AND json_extract(s.policy_json,'$.assignment.greeting') IS NOT 1
        AND json_extract(s.policy_json,'$.assignment.controlled') IS NOT 1
        AND NOT EXISTS (SELECT 1 FROM json_each(t.config_snapshot_json,'$.artifacts.scope.policy.objective_gates') g
            WHERE json_type(g.value,'$.CommandExit')='object')
        AND coalesce(json_array_length(s.policy_json,'$.assignment.job.dependsOn'),0)=0
        FROM swarm_turn_runs r JOIN swarm_group_turns t ON t.id=r.turn_id
        JOIN swarm_turn_dispatches d ON d.id=r.dispatch_id AND d.turn_id=t.id JOIN swarm_slots s ON s.id=r.slot_id
        WHERE t.group_id=?1 AND t.id=?2 AND json_extract(r.terminal_receipt_json,'$.status')='failed' ORDER BY d.plan_order,r.slot_epoch")?;
    let rows = stmt
        .query_map(params![group, turn], |r| {
            let current: bool = r.get(6)?;
            let bot: String = r.get(2)?;
            Ok(crate::storage::recovery::FailureReport {
                run_id: r.get(0)?,
                dispatch_id: r.get(1)?,
                bot_id: bot.clone(),
                slot_id: r.get(3)?,
                slot_epoch: r.get(4)?,
                classification: if current {
                    "recoverable"
                } else {
                    "non_recoverable"
                },
                reason: r.get(5)?,
                completed_steps: 0,
                touched_files: vec![],
                suggested_action: if current {
                    "可为已出清的当前槽重新执行"
                } else {
                    "查看历史失败"
                },
                replacement_candidates: if current { vec![bot] } else { vec![] },
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub(super) fn slot_policy(tx: &Transaction<'_>, bot: &Value, task: &str) -> Result<String> {
    let epoch: i64 = tx.query_row(
        "SELECT grant_epoch FROM swarm_bots WHERE id=?1 AND retired_ms IS NULL",
        [field(bot, "id")?],
        |r| r.get(0),
    )?;
    Ok(json!({"bot":bot,"task":task,"grantEpoch":epoch}).to_string())
}

pub(super) fn recover(tx: &Transaction<'_>, now: i64) -> Result<()> {
    tx.execute("UPDATE swarm_groups SET revision=revision+1,updated_at_ms=?2 WHERE id IN (SELECT group_id FROM swarm_group_turns WHERE json_extract(config_snapshot_json,'$.mode')=?1 AND status IN ('running','stopping'))",params![MODE,now])?;
    tx.execute(
        "UPDATE swarm_group_messages SET content_md=replace(content_md,?2,?3)
         WHERE msg_kind='progress' AND merge_status='skipped' AND instr(content_md,?2)>0
           AND turn_id IN (SELECT id FROM swarm_group_turns
             WHERE json_extract(config_snapshot_json,'$.mode')=?1 AND status IN ('running','stopping'))",
        params![MODE, STAGED_PENDING_TAG, "[CoW · interrupted] 运行中断，发布结果待核验，保留阶段补丁："],
    )?;
    tx.execute(
        "UPDATE swarm_turn_runs AS r SET terminal_receipt_json=json_set(terminal_receipt_json,
        '$.status','unknown','$.reasonCode','OUTCOME_UNKNOWN','$.summary',m.content_md)
        FROM swarm_group_messages m WHERE m.run_id=r.run_id AND m.msg_kind='progress'
        AND json_extract(r.terminal_receipt_json,'$.status')='staged'
        AND r.turn_id IN (SELECT id FROM swarm_group_turns WHERE status IN ('running','stopping'))",
        [],
    )?;
    tx.execute("UPDATE swarm_events AS e SET payload_json=json_set(payload_json,'$.status','unknown')
        FROM swarm_turn_runs r WHERE e.run_id=r.run_id AND e.kind='finished'
        AND json_extract(e.payload_json,'$.status')='staged' AND json_extract(r.terminal_receipt_json,'$.status')='unknown'",[])?;
    tx.execute("UPDATE swarm_group_turns SET status='waiting_user',error_code='OUTCOME_UNKNOWN',updated_at_ms=?2 WHERE json_extract(config_snapshot_json,'$.mode')=?1 AND status IN ('running','stopping')",params![MODE,now])?;
    tx.execute("UPDATE swarm_turn_dispatches SET dispatch_state='unknown',updated_at_ms=?2 WHERE dispatch_state='accepted' AND turn_id IN (SELECT id FROM swarm_group_turns WHERE json_extract(config_snapshot_json,'$.mode')=?1 AND status='waiting_user')",params![MODE,now])?;
    tx.execute("UPDATE swarm_slots SET phase='closing',updated_ms=?2 WHERE phase IN ('active','replacing') AND turn_id IN (SELECT id FROM swarm_group_turns WHERE json_extract(config_snapshot_json,'$.mode')=?1 AND status='waiting_user')",params![MODE,now])?;

    tx.execute("UPDATE swarm_direct_turns SET status='waiting_user',revision=revision+1,updated_ms=?1 WHERE status IN ('pending','planning','running','stopping')",params![now])?;
    tx.execute("UPDATE swarm_turn_dispatches SET dispatch_state='unknown',updated_at_ms=?1 WHERE dispatch_state='accepted' AND turn_id IN (SELECT id FROM swarm_direct_turns WHERE status='waiting_user')",params![now])?;
    tx.execute("UPDATE swarm_slots SET phase='closing',updated_ms=?1 WHERE phase IN ('active','replacing') AND turn_id IN (SELECT id FROM swarm_direct_turns WHERE status='waiting_user')",params![now])?;
    tx.execute("UPDATE swarm_ops SET state='unknown',updated_ms=?1 WHERE scope='direct' AND state IN ('accepted','running')",params![now])?;
    tx.execute(
        "DELETE FROM swarm_leases WHERE run_id IN (
            SELECT r.run_id FROM swarm_turn_runs r
            LEFT JOIN swarm_group_turns gt ON gt.id=r.turn_id
            LEFT JOIN swarm_direct_turns dt ON dt.id=r.turn_id
            WHERE (gt.id IS NULL AND dt.id IS NULL)
               OR (gt.id IS NOT NULL AND json_extract(gt.config_snapshot_json,'$.mode')=?1)
               OR dt.id IS NOT NULL
        )",
        params![MODE],
    )?;
    Ok(())
}

pub(super) fn mark_stop(tx: &Transaction<'_>, turn: &str) -> Result<()> {
    let now = now_ms();
    let candidate = new_uuid();
    if turn.starts_with("d:") {
        let changed = tx.execute(
            "UPDATE swarm_direct_turns SET stop_id=?2,cancel_epoch=cancel_epoch+1,status='stopping',revision=revision+1,updated_ms=?3
             WHERE id=?1 AND status='running' AND stop_id IS NULL",
            params![turn, candidate, now],
        )?;
        if changed == 1 {
            tx.execute(
                "UPDATE swarm_trees SET stop_op_id=?2,cancel_epoch=cancel_epoch+1 WHERE turn_id=?1",
                params![turn, candidate],
            )?;
            tx.execute(
                "UPDATE swarm_slots SET phase='closing',cancel_epoch=cancel_epoch+1,updated_ms=?2 WHERE turn_id=?1 AND phase='active'",
                params![turn, now],
            )?;
        }
        return Ok(());
    }
    let changed = tx.execute("UPDATE swarm_group_turns SET stop_id=?2,cancel_epoch=cancel_epoch+1,status='stopping',updated_at_ms=?3
        WHERE id=?1 AND status='running' AND stop_id IS NULL",params![turn,candidate,now])?;
    if changed == 1 {
        tx.execute(
            "UPDATE swarm_trees SET stop_op_id=?2,cancel_epoch=cancel_epoch+1 WHERE turn_id=?1",
            params![turn, candidate],
        )?;
        tx.execute("UPDATE swarm_slots SET phase='closing',cancel_epoch=cancel_epoch+1,updated_ms=?2 WHERE turn_id=?1 AND phase='active'",params![turn,now])?;
        let group: String = tx.query_row(
            "SELECT group_id FROM swarm_group_turns WHERE id=?1",
            [turn],
            |r| r.get(0),
        )?;
        bump(tx, &group)?;
    }
    Ok(())
}

pub(super) fn snapshot_groups(
    tx: &Transaction<'_>,
    state: &State,
    views: &mut Value,
) -> Result<()> {
    let mut rows = tx.prepare("SELECT id,workspace_identity,revision,
        (SELECT id FROM swarm_group_turns WHERE group_id=g.id AND status IN ('pending','planning','running','verifying','recovering','waiting_user','stopping') ORDER BY started_at_ms DESC,id DESC LIMIT 1)
        FROM swarm_groups g WHERE status='active'")?;
    let mut meta = rows.query_map([], |r| Ok((
        r.get::<_,String>(0)?, (r.get::<_,Option<String>>(1)?, r.get::<_,i64>(2)?, r.get::<_,Option<String>>(3)?),
    )))?.collect::<rusqlite::Result<HashMap<_,_>>>()?;
    for (g, v) in state
        .groups
        .iter()
        .zip(views.as_array_mut().ok_or("群快照无效")?)
    {
        let (identity, revision, active) = meta.remove(&g.id).ok_or("群聊已不可用")?;
        v["revision"] = json!(revision.to_string());
        if let Some(identity) = identity {
            v["binding"] = json!({"groupId":g.id,"directoryIdentity":identity,"bindingEpoch":crate::storage::artifacts::binding_epoch(tx,&g.id)?});
        }
        if let Some(project) = state
            .projects
            .iter()
            .find(|p| Some(&p.id) == g.project_id.as_ref())
        {
            v["project"] = json!(project);
        }
        if let Some(id) = active {
            v["activeTurnId"] = json!(id);
        }
    }
    Ok(())
}

pub(super) fn finish_turn(tx: &Transaction<'_>, id: &str, failed: bool) -> Result<&'static str> {
    if id.starts_with("d:") {
        let (stopped, active_slot, swapped_slot, uncertain, failed_run, succeeded): (bool, bool, bool, bool, bool, bool) = tx.query_row(
            "SELECT stop_id IS NOT NULL,
             EXISTS(SELECT 1 FROM swarm_slots s WHERE s.turn_id=t.id AND s.phase IN ('active','replacing')),
             EXISTS(SELECT 1 FROM swarm_slots s WHERE s.turn_id=t.id AND s.epoch > 1),
             EXISTS(SELECT 1 FROM swarm_turn_dispatches d WHERE d.turn_id=t.id AND d.dispatch_state NOT IN ('settled','cancelled')),
             EXISTS(SELECT 1 FROM swarm_turn_dispatches d JOIN swarm_turn_runs r ON r.run_id=d.receipt_id WHERE d.turn_id=t.id AND json_extract(r.terminal_receipt_json,'$.status')='failed'),
             EXISTS(SELECT 1 FROM swarm_turn_dispatches d JOIN swarm_turn_runs r ON r.run_id=d.receipt_id WHERE d.turn_id=t.id AND d.phase='member' AND json_extract(r.terminal_receipt_json,'$.status')='completed')
             FROM swarm_direct_turns t WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )?;
        if !stopped && active_slot {
            return Ok("running");
        }
        let effective_failed = failed_run || (failed && !(swapped_slot && succeeded));
        let now = now_ms();
        let status = if uncertain {
            "waiting_user"
        } else if stopped {
            "stopped"
        } else if effective_failed && succeeded {
            "partial"
        } else if effective_failed {
            "failed"
        } else {
            "completed"
        };
        tx.execute(
            "UPDATE swarm_direct_turns SET status=?2,revision=revision+1,updated_ms=?3,finished_ms=CASE WHEN ?4 THEN NULL ELSE ?3 END WHERE id=?1",
            params![id, status, now, uncertain],
        )?;
        if !uncertain {
            tx.execute(
                "UPDATE swarm_trees SET finished_ms=?2 WHERE turn_id=?1 AND finished_ms IS NULL",
                params![id, now],
            )?;
            let op_state = if stopped || status == "failed" { "failed" } else { "done" };
            tx.execute(
                "UPDATE swarm_ops SET state=?2,updated_ms=?3 WHERE scope='direct' AND target_id=?1 AND state IN ('accepted','running')",
                params![id, op_state, now],
            )?;
        }
        return Ok(status);
    }
    let (group, stopped, active_slot, swapped_slot, uncertain, failed_run, succeeded): (String,bool,bool,bool,bool,bool,bool) = tx.query_row(
        "SELECT group_id,stop_id IS NOT NULL,
         EXISTS(SELECT 1 FROM swarm_slots s WHERE s.turn_id=t.id AND s.phase IN ('active','replacing')),
         EXISTS(SELECT 1 FROM swarm_slots s WHERE s.turn_id=t.id AND s.epoch > 1),
         EXISTS(SELECT 1 FROM swarm_turn_dispatches d LEFT JOIN swarm_turn_runs ur ON ur.run_id=d.receipt_id
           WHERE d.turn_id=t.id AND (d.dispatch_state NOT IN ('settled','cancelled')
            OR json_extract(ur.terminal_receipt_json,'$.status') IN ('unknown','staged'))),
         EXISTS(SELECT 1 FROM swarm_turn_dispatches d JOIN swarm_turn_runs r ON r.run_id=d.receipt_id WHERE d.turn_id=t.id AND json_extract(r.terminal_receipt_json,'$.status')='failed'),
         EXISTS(SELECT 1 FROM swarm_turn_dispatches d JOIN swarm_turn_runs r ON r.run_id=d.receipt_id WHERE d.turn_id=t.id AND d.phase='member' AND json_extract(r.terminal_receipt_json,'$.status')='completed')
         FROM swarm_group_turns t WHERE id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?)))?;
    if !stopped && active_slot {
        return Ok("running");
    }
    let rejected: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_group_messages
        WHERE turn_id=?1 AND merge_status IN ('conflict','gate_failed'))",
        [id],
        |r| r.get(0),
    )?;
    let strict = dispatch_enabled(tx, id)?;
    let unpublished = strict && tx.query_row("SELECT EXISTS(
        SELECT 1 FROM swarm_group_messages m JOIN swarm_group_turns t ON m.turn_id=t.id
        WHERE m.turn_id=?1 AND m.merge_status='skipped' AND json_extract(t.config_snapshot_json,'$.publishMode')='auto'
         AND EXISTS(SELECT 1 FROM swarm_slots s WHERE s.id=m.slot_id AND json_type(s.policy_json,'$.assignment.job')='object'))",
         [id], |r|r.get::<_,bool>(0))?;
    let unfinished = strict && tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_group_turns t, json_each(t.config_snapshot_json,'$.tasks') j
            WHERE t.id=?1 AND NOT EXISTS(SELECT 1 FROM swarm_slots s
               JOIN swarm_turn_runs r ON r.run_id=s.current_run_id
               WHERE s.turn_id=t.id AND s.phase='closed'
                 AND json_extract(s.policy_json,'$.assignment.job.id')=json_extract(j.value,'$.id')
                 AND json_extract(r.terminal_receipt_json,'$.status')='completed'
                 AND json_extract(r.drain_receipt_json,'$.verdict')='tree_exited')
            AND NOT EXISTS(SELECT 1 FROM json_each(t.config_snapshot_json,'$.reused') v
                 WHERE v.value=json_extract(j.value,'$.id')))",[id],|r|r.get::<_,bool>(0))?;
    let unverified = strict && tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_group_turns t, json_each(t.config_snapshot_json,'$.artifacts.scope.policy.objective_gates') g
         WHERE t.id=?1 AND json_type(g.value,'$.CommandExit')='object'
         AND NOT EXISTS(SELECT 1 FROM swarm_group_messages m WHERE m.turn_id=t.id AND m.group_id=t.group_id
            AND m.sender_type='system' AND m.msg_kind='system' AND m.sender_name='宿主验证'
            AND json_extract(m.telemetry_json,'$.verification.command')=json_extract(g.value,'$.CommandExit.gate_id')
            AND json_extract(m.telemetry_json,'$.verification.status')='passed'
            AND json_extract(m.telemetry_json,'$.verification.exitCode') IS 0))",
        [id],|r|r.get::<_,bool>(0))?;
    let uncertain = uncertain || (unverified && tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_group_messages WHERE turn_id=?1 AND sender_type='system'
           AND msg_kind='error' AND sender_name='宿主验证'
           AND json_extract(telemetry_json,'$.verification.status')='unknown')",
        [id],|r|r.get::<_,bool>(0))?);
    let effective_failed = unverified || unfinished
        || rejected
        || unpublished
        || failed_run
        || (failed && (strict || !(swapped_slot && succeeded)));
    let now = now_ms();
    let status = if uncertain {
        "waiting_user"
    } else if stopped {
        "stopped"
    } else if effective_failed && succeeded {
        "partial"
    } else if effective_failed {
        "failed"
    } else {
        "completed"
    };
    tx.execute("UPDATE swarm_group_turns SET status=?2,updated_at_ms=?3,finished_at_ms=CASE WHEN ?4 THEN NULL ELSE ?3 END WHERE id=?1",params![id,status,now,uncertain])?;
    if !uncertain {
        tx.execute(
            "UPDATE swarm_trees SET finished_ms=?2 WHERE turn_id=?1",
            params![id, now],
        )?;
    }
    bump(tx, &group)?;
    Ok(status)
}

pub(super) const STAGED_PENDING_TAG: &str = "[CoW · staged] 已合入本轮暂存层（待轮末原子发布）：";

pub(super) fn finalize_staged_turn_runs(
    tx: &Transaction<'_>,
    group_id: &str,
    turn_id: &str,
    run_ids: &[String],
    report: &WorkspaceReport,
    commit_err: Option<&str>,
) -> Result<()> {
    if run_ids.is_empty() {
        if commit_err.is_none() && report.status == WorkspaceStatus::GateFailed {
            let suffix = format!(
                "\n[CoW · turn_gate_failed] 轮末契约门禁拦截（真实工作区保持未改）：{}",
                report.reason.as_deref().unwrap_or("门禁未通过")
            );
            tx.execute(
                "UPDATE swarm_group_messages AS m
                    SET merge_status='gate_failed', content_md=m.content_md || ?2
                  WHERE m.turn_id=?1 AND m.msg_kind='progress' AND m.merge_status IS NULL
                    AND m.content_md != '未参与：判断这条消息不需要我回复'
                    AND EXISTS (
                        SELECT 1 FROM swarm_slots s
                         WHERE s.id=m.slot_id
                           AND json_extract(s.policy_json,'$.bot.permissionMode') IN ('agent','full')
                           AND COALESCE(json_array_length(s.policy_json,'$.assignment.job.writePaths'),1) > 0
                    )",
                params![turn_id, suffix],
            )?;
            tx.execute(
                "UPDATE swarm_turn_runs AS r
                    SET terminal_receipt_json=json_set(r.terminal_receipt_json,
                        '$.summary',m.content_md,'$.status','failed','$.reasonCode','WORKSPACE_NOT_PUBLISHED')
                   FROM swarm_group_messages m
                  WHERE m.turn_id=?1 AND r.turn_id=m.turn_id AND r.run_id=m.run_id
                    AND m.msg_kind='progress' AND m.merge_status='gate_failed'
                    AND json_extract(r.terminal_receipt_json,'$.status')='completed'",
                [turn_id],
            )?;
            tx.execute(
                "UPDATE swarm_events AS e
                    SET payload_json=json_set(e.payload_json,'$.status','failed','$.telemetry.publication','gate_failed')
                   FROM swarm_group_messages m
                  WHERE e.kind='finished' AND m.turn_id=?1 AND m.run_id=e.run_id
                    AND m.msg_kind='progress' AND m.merge_status='gate_failed'
                    AND json_extract(e.payload_json,'$.status')='completed'",
                [turn_id],
            )?;
            bump(tx, group_id)?;
        }
        return Ok(());
    }
    let (new_merge_status, replacement_tag, extra_suffix) = if let Some(err_msg) = commit_err {
        (
            "conflict",
            "[CoW · skipped (.patch)] 轮末合回失败，保留阶段独立补丁：",
            format!("\n[CoW · turn_commit_failed] 轮末原子合回未写入真实工作区：{err_msg}"),
        )
    } else {
        match report.status {
            WorkspaceStatus::Merged => (
                "merged",
                "[CoW · merged] 已随本轮暂存层原子合回：",
                String::new(),
            ),
            WorkspaceStatus::Conflict => (
                "conflict",
                "[CoW · skipped (.patch)] 轮末冲突未合入，保留阶段独立补丁：",
                format!(
                    "\n[CoW · turn_conflict] 轮末原子合回冲突（真实工作区保持未改），补丁 {}：{}",
                    report.patch_id.as_deref().unwrap_or("-"),
                    report.conflicting_paths.join(", ")
                ),
            ),
            WorkspaceStatus::GateFailed => (
                "gate_failed",
                "[CoW · skipped (.patch)] 轮末门禁拦截，保留阶段独立补丁：",
                format!(
                    "\n[CoW · turn_gate_failed] 轮末契约门禁拦截（真实工作区保持未改）：{}",
                    report.reason.as_deref().unwrap_or("门禁未通过")
                ),
            ),
            WorkspaceStatus::Stopped => (
                "skipped",
                "[CoW · skipped (.patch)] 轮次已停止（未写入真实工作区，保留独立补丁）：",
                String::new(),
            ),
            WorkspaceStatus::NoChanges => (
                "skipped",
                "[CoW · skipped (.patch)] 轮末净变更为零（保留阶段独立补丁）：",
                String::new(),
            ),
            WorkspaceStatus::Skipped => (
                "skipped",
                "[CoW · skipped (.patch)] 本轮未发布，保留阶段独立补丁：",
                format!(
                    "\n[CoW · skipped] {}",
                    report.reason.as_deref().unwrap_or("阶段未通过")
                ),
            ),
            _ => (
                "skipped",
                "[CoW · skipped (.patch)] 轮末结果待核验（保留阶段独立补丁）：",
                format!(
                    "\n[CoW · unknown] 结果待核验：{}",
                    report.reason.as_deref().unwrap_or("未确认")
                ),
            ),
        }
    };
    let merged = commit_err.is_none() && report.status == WorkspaceStatus::Merged;
    let net_paths = json!(report.changed_paths).to_string();
    for rid in run_ids {
        if merged && tx.execute(
            "UPDATE swarm_group_messages SET merge_status='skipped', content_md=replace(content_md,?3,?4)
             WHERE turn_id=?1 AND run_id=?2 AND msg_kind='progress'
             AND NOT EXISTS (SELECT 1 FROM json_each(telemetry_json, '$.changedPaths') p
                             JOIN json_each(?5) n ON p.value=n.value)",
            params![turn_id, rid, STAGED_PENDING_TAG, "[CoW · skipped (.patch)] 本次改动已在轮内撤回，保留阶段补丁：", net_paths],
        )? != 0 {
            continue;
        }
        tx.execute(
            "UPDATE swarm_group_messages
             SET merge_status=?3, content_md=replace(content_md, ?4, ?5) || ?6
             WHERE turn_id=?1 AND run_id=?2 AND msg_kind='progress'",
            params![
                turn_id,
                rid,
                new_merge_status,
                STAGED_PENDING_TAG,
                replacement_tag,
                extra_suffix
            ],
        )?;
        if merged {
            tx.execute(
                "UPDATE swarm_assets
                 SET proof_json=json_set(proof_json, '$.originalStatus', 'merged'), updated_ms=?2
                 WHERE id=?1 AND kind='workspace_patch' AND json_valid(proof_json)",
                params![rid, now_ms()],
            )?;
        }
    }
    // Staged edits are provisional until the aggregate publish finishes.
    // Keep the raw model usage, but make every terminal view reflect its outcome.
    tx.execute("UPDATE swarm_turn_runs AS r SET terminal_receipt_json=json_set(r.terminal_receipt_json,
        '$.summary',m.content_md,'$.status',CASE m.merge_status WHEN 'merged' THEN 'completed'
          ELSE CASE WHEN ?3 THEN 'unknown' WHEN ?2 THEN 'cancelled' ELSE 'failed' END END,
        '$.reasonCode',CASE WHEN ?3 THEN 'OUTCOME_UNKNOWN' WHEN m.merge_status='merged'
          THEN 'WORKBENCH_DONE' ELSE 'WORKSPACE_NOT_PUBLISHED' END)
        FROM swarm_group_messages m
        WHERE m.turn_id=?1 AND r.turn_id=m.turn_id AND r.run_id=m.run_id AND m.msg_kind='progress'
        AND m.patch_ref IS NOT NULL
        AND json_extract(r.terminal_receipt_json,'$.status')='staged'",
        params![turn_id,report.status==WorkspaceStatus::Stopped,report.status==WorkspaceStatus::Unknown])?;
    tx.execute("UPDATE swarm_group_messages AS m SET telemetry_json=json_set(
        m.telemetry_json,'$.action',CASE json_extract(r.terminal_receipt_json,'$.status')
        WHEN 'unknown' THEN 'unknown' ELSE 'failed' END)
        FROM swarm_turn_runs r WHERE m.run_id=r.run_id AND m.turn_id=?1 AND m.msg_kind='progress'
        AND m.patch_ref IS NOT NULL AND json_extract(r.terminal_receipt_json,'$.status') IN ('failed','unknown','cancelled')",
        [turn_id])?;
    if report.status==WorkspaceStatus::Unknown {
        tx.execute("UPDATE swarm_turn_dispatches SET dispatch_state='unknown',updated_at_ms=?2
            WHERE turn_id=?1 AND receipt_id IN (SELECT run_id FROM swarm_turn_runs
            WHERE turn_id=?1 AND json_extract(terminal_receipt_json,'$.status')='unknown')",
            params![turn_id,now_ms()])?;
    }
    tx.execute("UPDATE swarm_events AS e SET payload_json=json_set(e.payload_json,'$.status',
        json_extract(r.terminal_receipt_json,'$.status'),'$.telemetry.publication',m.merge_status,
        '$.telemetry.action',CASE json_extract(r.terminal_receipt_json,'$.status')
            WHEN 'completed' THEN 'modify' WHEN 'unknown' THEN 'unknown' ELSE 'failed' END)
        FROM swarm_turn_runs r JOIN swarm_group_messages m ON m.run_id=r.run_id AND m.msg_kind='progress'
        WHERE e.kind='finished' AND r.turn_id=?1 AND r.run_id=e.run_id AND m.patch_ref IS NOT NULL
        AND json_extract(e.payload_json,'$.status')='staged' ",[turn_id])?;
    bump(tx, group_id)?;
    Ok(())
}

pub(super) fn append_group_system_message(
    tx: &Transaction<'_>,
    group_id: &str,
    turn_id: &str,
    msg_kind: &str,
    sender_name: &str,
    content: &str,
    telemetry: Option<Value>,
) -> Result<()> {
    let kind = match msg_kind {
        "error" => "error",
        _ => "system",
    };
    let tid = if turn_id.trim().is_empty() {
        "system"
    } else {
        turn_id
    };
    let tele_str = telemetry.map(|v| v.to_string());
    tx.execute(
        "INSERT INTO swarm_group_messages(id,group_id,turn_id,sender_type,sender_name,msg_kind,content_md,telemetry_json,created_at_ms)
         VALUES(?1,?2,?3,'system',?4,?5,?6,?7,?8)",
        params![new_uuid(), group_id, tid, sender_name, kind, content, tele_str, now_ms()],
    )?;
    bump(tx, group_id)?;
    Ok(())
}

pub(super) fn persist_group_activity(
    tx: &Transaction<'_>,
    group_id: &str,
    turn_id: &str,
    activity_snapshot: &Value,
) -> Result<()> {
    let Some(live_map) = activity_snapshot.as_object() else {
        return Ok(());
    };
    for (run_id, data) in live_map {
        let mut summary = data.clone();
        if let Some(map) = summary.as_object_mut() {
            map.remove("phase");
            map.remove("name");
            map.remove("status");
        }
        let existing: Option<Option<String>> = tx
            .query_row(
                "SELECT telemetry_json FROM swarm_group_messages WHERE group_id=?1 AND turn_id=?2 AND run_id=?3 AND msg_kind='progress'",
                params![group_id, turn_id, run_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw_opt) = existing else {
            continue;
        };
        let mut tele: Value = raw_opt
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({}));
        if !tele.is_object() {
            tele = json!({});
        }
        tele["activity"] = summary;
        tx.execute(
            "UPDATE swarm_group_messages SET telemetry_json=?4 WHERE group_id=?1 AND turn_id=?2 AND run_id=?3 AND msg_kind='progress'",
            params![group_id, turn_id, run_id, tele.to_string()],
        )?;
    }
    Ok(())
}

fn build_preview_value(seq: i64, role: &str, name: &str, text: &str, at: i64) -> Value {
    json!({
        "seq": seq,
        "role": role,
        "name": name.chars().take(100).collect::<String>(),
        "text": text.chars().take(240).collect::<String>(),
        "at": at,
    })
}

struct GroupMsgRow {
    seq: i64,
    id: String,
    turn_id: String,
    sender_type: String,
    sender_bot_id: Option<String>,
    sender_name: String,
    sender_agent: Option<String>,
    sender_model: Option<String>,
    msg_kind: String,
    content_md: String,
    attachments_json: String,
    run_id: Option<String>,
    root_run_id: Option<String>,
    slot_epoch: Option<i64>,
    merge_status: Option<String>,
    patch_ref: Option<String>,
    telemetry_raw: Option<String>,
    created_at_ms: i64,
    receipt_raw: Option<String>,
    turn_status: Option<String>,
}

const GROUP_MSG_SELECT: &str =
    "SELECT m.seq,
            m.id,
            m.turn_id,
            m.sender_type,
            m.sender_bot_id,
            m.sender_name,
            m.sender_agent,
            m.sender_model,
            m.msg_kind,
            m.content_md,
            m.attachments_json,
            m.run_id,
            m.root_run_id,
            m.slot_epoch,
            m.merge_status,
            m.patch_ref,
            m.telemetry_json,
            m.created_at_ms,
            r.terminal_receipt_json,
            t.status
     FROM swarm_group_messages m
     LEFT JOIN swarm_turn_runs r ON r.turn_id=m.turn_id AND r.run_id=m.run_id
     LEFT JOIN swarm_group_turns t ON t.id=m.turn_id";

fn map_group_msg_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<GroupMsgRow> {
    Ok(GroupMsgRow {
        seq: r.get(0)?,
        id: r.get(1)?,
        turn_id: r.get(2)?,
        sender_type: r.get(3)?,
        sender_bot_id: r.get(4)?,
        sender_name: r.get(5)?,
        sender_agent: r.get(6)?,
        sender_model: r.get(7)?,
        msg_kind: r.get(8)?,
        content_md: r.get(9)?,
        attachments_json: r.get(10)?,
        run_id: r.get(11)?,
        root_run_id: r.get(12)?,
        slot_epoch: r.get(13)?,
        merge_status: r.get(14)?,
        patch_ref: r.get(15)?,
        telemetry_raw: r.get(16)?,
        created_at_ms: r.get(17)?,
        receipt_raw: r.get(18)?,
        turn_status: r.get(19)?,
    })
}

fn project_group_msg_row(row: &GroupMsgRow, messages: &mut Vec<Value>) {
    let seq = row.seq;
    let tele: Value = row
        .telemetry_raw
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| json!({}));
    let real_turn = (!row.turn_id.is_empty()
        && !matches!(row.turn_id.as_str(), "legacy-migration" | "system"))
    .then_some(row.turn_id.as_str());
    if row.sender_type == "user" {
        let mut item = json!({
            "seq": seq,
            "role": "user",
            "name": row.sender_name,
            "text": row.content_md,
            "at": row.created_at_ms,
        });
        if let Some(tid) = real_turn {
            item["turnId"] = json!(tid);
        }
        if tele["routeMode"] == "social_rollcall" {
            item["routeMode"] = tele["routeMode"].clone();
        }
        for key in ["routingUsage","routingTraceV5"] {
            if let Some(v) = tele.get(key) {
                item[key] = v.clone();
            }
        }
        if let Ok(atts) = serde_json::from_str::<Value>(&row.attachments_json) {
            if atts.as_array().is_some_and(|a| !a.is_empty()) {
                item["attachments"] = atts;
            }
        }
        messages.push(item);
        return;
    }
    if row.msg_kind == "progress" {
        let progress_label = if row.slot_epoch.unwrap_or(1) > 1 {
            format!("自动备援重试 (ep.{})", row.slot_epoch.unwrap_or(2))
        } else {
            "正在执行".to_owned()
        };
        let receipt: Option<Value> = row
            .receipt_raw
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok());
        let Some(rcpt) = receipt else {
            let p_status = match row.turn_status.as_deref() {
                Some("stopped") => "stopped",
                Some("waiting_user") => "unknown",
                _ => "running",
            };
            let mut prog = json!({
                "seq": seq,
                "role": "system",
                "name": row.sender_name,
                "text": progress_label,
                "at": row.created_at_ms,
                "status": p_status,
            });
            if let Some(tid) = real_turn {
                prog["turnId"] = json!(tid);
            }
            if let Some(rid) = &row.run_id {
                prog["runId"] = json!(rid);
            }
            messages.push(prog);
            return;
        };
        let rcpt_status = rcpt["status"].as_str().unwrap_or("completed");
        let finished_at = rcpt["finishedAtMs"].as_i64().unwrap_or(row.created_at_ms);
        let detail_status = match rcpt_status {
            "unknown" | "cancelled" => rcpt_status,
            "failed" if row.merge_status.as_deref()==Some("skipped") => "failed",
            _ => row.merge_status.as_deref().unwrap_or(rcpt_status),
        };
        let is_passed =
            rcpt_status == "completed" && row.content_md == "未参与：判断这条消息不需要我回复";
        let mut prog = json!({
            "seq": seq,
            "role": "system",
            "name": row.sender_name,
            "text": if is_passed { row.content_md.as_str() } else { progress_label.as_str() },
            "at": row.created_at_ms,
            "status": if is_passed { "passed" } else { detail_status },
        });
        if let Some(tid) = real_turn {
            prog["turnId"] = json!(tid);
        }
        if let Some(rid) = &row.run_id {
            prog["runId"] = json!(rid);
        }
        if let Some(patch) = &row.patch_ref {
            prog["patchId"] = json!(patch);
        }
        if let Some(counts) = tele.get("counts") {
            prog["counts"] = counts.clone();
        }
        if let Some(paths) = tele.get("changedPaths") {
            prog["changedPaths"] = paths.clone();
        }
        if let Some(act) = tele.get("activity") {
            let mut patched = act.clone();
            if patched.is_object()
                && patched.get("durationMs").is_none_or(Value::is_null)
                && finished_at >= row.created_at_ms
            {
                patched["durationMs"] = json!((finished_at - row.created_at_ms) as u64);
            }
            prog["activity"] = patched;
        }
        messages.push(prog);
        if is_passed {
            return;
        }
        if rcpt_status == "completed" && row.merge_status.as_deref() != Some("gate_failed") {
            let mut reply = json!({
                "seq": seq,
                "role": "assistant",
                "name": row.sender_name,
                "text": row.content_md,
                "at": finished_at,
                "status": detail_status,
            });
            if let Some(tid) = real_turn {
                reply["turnId"] = json!(tid);
            }
            if let Some(rid) = &row.run_id {
                reply["runId"] = json!(rid);
            }
            if let Some(root) = &row.root_run_id {
                reply["rootRunId"] = json!(root);
            }
            if let Some(patch) = &row.patch_ref {
                reply["patchId"] = json!(patch);
            }
            if let Some(counts) = tele.get("counts") {
                reply["counts"] = counts.clone();
            }
            if let Some(paths) = tele.get("changedPaths") {
                reply["changedPaths"] = paths.clone();
            }
            if let Some(bot_id) = &row.sender_bot_id {
                reply["botId"] = json!(bot_id);
            }
            if tele.get("executionLevel").is_some() {
                let mut act = activity::summary(&tele);
                if act.get("durationMs").is_none_or(Value::is_null)
                    && finished_at >= row.created_at_ms {
                    act["durationMs"] = json!((finished_at - row.created_at_ms) as u64);
                }
                reply["activity"] = act;
                if let Some(action) = tele.get("action") {
                    reply["action"] = action.clone();
                }
            }
            for key in [
                "routeMode",
                "standbyBotIds",
                "executionLevel",
                "executionStrategy",
            ] {
                if let Some(value) = tele.get(key) {
                    reply[key] = value.clone();
                }
            }
            if let Some(diffs) = tele.get("diffs") {
                reply["diffs"] = diffs.clone();
            }
            if let Some(pv) = tele.get("pathVerification") {
                reply["pathVerification"] = pv.clone();
            }
            messages.push(reply);
        } else if matches!(rcpt_status,"failed"|"unknown"|"cancelled") || row.merge_status.as_deref() == Some("gate_failed") {
            let mut err_item = json!({
                "seq": seq,
                "role": "error",
                "name": row.sender_name,
                "text": row.content_md,
                "at": finished_at,
                "status": detail_status,
            });
            if let Some(tid) = real_turn {
                err_item["turnId"] = json!(tid);
            }
            if let Some(rid) = &row.run_id {
                err_item["runId"] = json!(rid);
            }
            if let Some(root) = &row.root_run_id {
                err_item["rootRunId"] = json!(root);
            }
            if let Some(bid) = &row.sender_bot_id {
                err_item["botId"] = json!(bid);
            }
            if let Some(ag) = &row.sender_agent {
                err_item["agent"] = json!(ag);
            }
            if let Some(md) = &row.sender_model {
                err_item["model"] = json!(md);
            }
            if let Some(patch) = &row.patch_ref {
                err_item["patchId"] = json!(patch);
            }
            if let Some(counts) = tele.get("counts") {
                err_item["counts"] = counts.clone();
            }
            if let Some(paths) = tele.get("changedPaths") {
                err_item["changedPaths"] = paths.clone();
            }
            err_item["action"] = json!(if rcpt_status=="unknown" {"unknown"} else {"failed"});
            if rcpt_status=="unknown" {
                err_item["text"]=json!(format!("结果待核验，禁止自动重派。\n{}",row.content_md));
            }
            for key in ["diffs","pathVerification"] {
                if let Some(v) = tele.get(key) { err_item[key] = v.clone(); }
            }
            messages.push(err_item);
        }
        return;
    }
    let role = tele["legacyRole"].as_str().unwrap_or(match row.msg_kind.as_str() {
        "error" => "error",
        "system" => "system",
        _ => "assistant",
    });
    let mut item = json!({
        "seq": seq,
        "role": role,
        "name": row.sender_name,
        "text": row.content_md,
        "at": row.created_at_ms,
    });
    if let Some(tid) = real_turn {
        item["turnId"] = json!(tid);
    }
    if let Some(rid) = &row.run_id {
        item["runId"] = json!(rid);
    }
    if let Some(root) = &row.root_run_id {
        item["rootRunId"] = json!(root);
    }
    if let Some(patch) = &row.patch_ref {
        item["patchId"] = json!(patch);
    }
    if let Some(id) = &row.sender_bot_id {
        item["botId"] = json!(id);
    }
    if tele["routeMode"]=="reused" {
        item["action"] = json!("reuse");
    }
    if tele["notice"] == true || row.content_md == "没有成员认领，可 @ 指定成员" {
        item["notice"] = json!(true);
    }
    if let Some(st) = tele.get("status") {
        item["status"] = st.clone();
    }
    if let Some(counts) = tele.get("counts") {
        item["counts"] = counts.clone();
    }
    if let Some(paths) = tele.get("changedPaths") {
        item["changedPaths"] = paths.clone();
    }
    if let Some(act) = tele.get("activity") {
        item["activity"] = act.clone();
    }
    for k in [
        "executionLevel",
        "executionStrategy",
        "usage",
        "routeMode",
        "action",
        "verification",
        "routeTier",
        "standbyBotIds",
        "standbyBotNames",
        "stalledCircuitBroken",
        "diffs",
        "pathVerification",
    ] {
        if let Some(v) = tele.get(k) {
            item[k] = v.clone();
        }
    }
    messages.push(item);
}

pub(super) fn latest_group_summary(
    conn: &Connection,
    group_id: &str,
) -> Result<(Option<i64>, Option<Value>)> {
    let has_legacy: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_group_messages WHERE group_id=?1 AND id LIKE 'legacy:%')",
        [group_id],
        |r| r.get(0),
    )?;
    if has_legacy {
        let (_, latest_seq, last_preview) = load_group_messages(conn, group_id)?;
        return Ok((latest_seq, last_preview));
    }
    let query = format!("{GROUP_MSG_SELECT} WHERE m.group_id=?1 ORDER BY m.seq DESC LIMIT 1");
    let row = conn.query_row(&query, [group_id], map_group_msg_row).optional()?;
    let Some(row) = row else {
        return Ok((None, None));
    };
    let mut projected = Vec::with_capacity(2);
    project_group_msg_row(&row, &mut projected);
    let preview = projected.last().map(|last| {
        build_preview_value(
            row.seq,
            last["role"].as_str().unwrap_or("system"),
            last["name"].as_str().unwrap_or(""),
            last["text"].as_str().unwrap_or(""),
            last["at"].as_i64().unwrap_or(0),
        )
    });
    Ok((Some(row.seq), preview))
}

/// Desktop-only projection. Keep the progress and receipt for a single seq on the same page.
pub(super) fn read_group_page(data: &Path, mut body: Value) -> crate::storage::ApiResult<Value> {
    use crate::storage::{history::Page, ApiError};
    let invalid = || ApiError::new("INVALID_REQUEST", "群聊历史分页参数无效。");
    let obj = body.as_object_mut().ok_or_else(invalid)?;
    obj.remove("view");
    let file = obj.remove("diffIndex");
    let q: Page = serde_json::from_value(body).map_err(|_| invalid())?;
    let limit = q.limit.unwrap_or(50);
    if !(1..=100).contains(&limit) || q.run_id.is_some() {
        return Err(invalid());
    }
    let positive = |s: &str| {
        s.parse::<i64>()
            .ok()
            .filter(|n| *n > 0 && n.to_string() == s)
            .ok_or_else(invalid)
    };
    let (predicate, boundary, order) = match (&q.before_seq, &q.after_seq, &q.seq) {
        (None, None, None) => ("m.seq > ?2", 0, "DESC"),
        (Some(s), None, None) => ("m.seq < ?2", positive(s)?, "DESC"),
        (None, Some(s), None) => ("m.seq > ?2", positive(s)?, "ASC"),
        (None, None, Some(s)) => ("m.seq = ?2", positive(s)?, "DESC"),
        _ => return Err(invalid()),
    };
    let conn = crate::storage::readonly_connection(data)?;
    let tx = conn.unchecked_transaction()?;
    let missing = || ApiError::new("NOT_FOUND", "未找到工作台群聊或消息。");
    let (_, prefs) = load_prefs(&tx).map_err(|_| missing())?;
    let project = prefs.group_projects.get(&q.group_id);
    let visible: HashSet<_> = prefs.projects.iter().filter(|p| !p.removed).map(|p| &p.id).collect();
    let mut sessions = tx.prepare(
        "SELECT project_id FROM swarm_host_sessions WHERE owner='workbench'
         AND json_extract(roster_sha,'$.kind')='group' AND json_extract(roster_sha,'$.targetId')=?1
         AND COALESCE(json_extract(roster_sha,'$.hidden'),0)=0",
    )?;
    let projects = sessions.query_map([&q.group_id], |r| r.get::<_,Option<String>>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !prefs.group_ids.contains(&q.group_id)
        || project.is_some_and(|id| !visible.contains(id))
        || !projects.iter().any(|id| id.as_ref().is_none_or(|id| visible.contains(id)))
    {
        return Err(missing());
    }
    let revision: i64 = tx.query_row(
        "SELECT revision FROM swarm_groups WHERE id=?1 AND status='active'",
        [&q.group_id], |r| r.get(0),
    ).optional()?.ok_or_else(missing)?;
    // Legacy rows were imported after live rows. Match full-history fork ordering,
    // using the sequence as the tie-breaker and opaque cursor in both orders.
    let imported: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_group_messages WHERE id >= 'legacy:' AND id < 'legacy;' AND group_id=?1)",
        [&q.group_id], |r| r.get(0),
    )?;
    let query = if imported && q.seq.is_none() {
        let cmp = if q.before_seq.is_some() { "<" } else { ">" };
        format!("{GROUP_MSG_SELECT} WHERE m.group_id=?1 AND (?2=0 OR
            (m.created_at_ms,m.seq) {cmp} (SELECT created_at_ms,seq FROM swarm_group_messages WHERE group_id=?1 AND seq=?2))
            ORDER BY m.created_at_ms {order},m.seq {order} LIMIT ?3")
    } else {
        format!("{GROUP_MSG_SELECT} WHERE m.group_id=?1 AND {predicate} ORDER BY m.seq {order} LIMIT ?3")
    };
    let mut stmt = tx.prepare(&query)?;
    let rows = stmt.query_map(params![q.group_id, boundary, limit + 1], map_group_msg_row)?;
    let mut groups = Vec::new();
    let mut bytes = 0;
    let mut truncated = false;
    let mut cursor = None;
    let budget = crate::MAX_RESPONSE_BYTES - 2048;
    for row in rows {
        if groups.len() == limit {
            truncated = true;
            break;
        }
        let row = row?;
        let mut messages = Vec::with_capacity(2);
        project_group_msg_row(&row, &mut messages);
        if let Some(index) = &file {
            let i = index.as_u64().filter(|_| q.seq.is_some()).ok_or_else(invalid)?;
            let diff = messages.iter().find_map(|m| m["diffs"].get(i as usize)).ok_or_else(missing)?;
            return Ok(json!({"diff":diff}));
        }
        for m in &mut messages {
            m["seq"] = json!(row.seq.to_string());
        }
        let mut size = serde_json::to_vec(&messages).map_err(|_| invalid())?.len();
        if size > budget && groups.is_empty() {
            // Very large patches stay accessible file by file without widening the response frame.
            for msg in &mut messages {
                if let Some(diffs) = msg.get_mut("diffs").and_then(Value::as_array_mut) {
                    for d in diffs {
                        if let Some(obj) = d.as_object_mut() {
                            obj.remove("unifiedDiff");
                        }
                    }
                }
            }
            size = serde_json::to_vec(&messages).map_err(|_| invalid())?.len();
        }
        if !groups.is_empty() && bytes + size > budget {
            truncated = true;
            break;
        }
        bytes += size;
        cursor = Some(row.seq.to_string());
        groups.push(messages);
    }
    if file.is_some() || (q.seq.is_some() && groups.is_empty()) {
        return Err(missing());
    }
    if order == "DESC" {
        groups.reverse();
    }
    let items: Vec<_> = groups.into_iter().flatten().collect();
    Ok(json!({"items":items, "revision":revision.to_string(), "truncated":truncated,
        "nextCursor":cursor.filter(|_| truncated)}))
}

pub(super) fn load_group_messages(
    conn: &Connection,
    group_id: &str,
) -> Result<(Vec<Value>, Option<i64>, Option<Value>)> {
    let query = format!("{GROUP_MSG_SELECT} WHERE m.group_id=?1 ORDER BY m.seq ASC");
    let mut stmt = conn.prepare(&query)?;
    let mut rows: Vec<GroupMsgRow> = stmt
        .query_map([group_id], map_group_msg_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let latest_seq = rows.iter().map(|r| r.seq).max();
    if rows.iter().any(|r| r.id.starts_with("legacy:")) {
        rows.sort_by_key(|r| r.created_at_ms);
    }
    let mut messages = Vec::with_capacity(rows.len() * 2);
    for row in &rows {
        project_group_msg_row(row, &mut messages);
    }
    let last_preview = match (latest_seq, messages.last()) {
        (Some(seq), Some(last)) => Some(build_preview_value(
            last["seq"].as_i64().unwrap_or(seq),
            last["role"].as_str().unwrap_or("system"),
            last["name"].as_str().unwrap_or(""),
            last["text"].as_str().unwrap_or(""),
            last["at"].as_i64().unwrap_or(0),
        )),
        _ => None,
    };
    Ok((messages, latest_seq, last_preview))
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum HistorySource {
    Legacy,
    Fork,
}

pub(super) fn reconcile_group_messages(
    source: HistorySource,
    tx: &Transaction<'_>,
    session_id: &str,
    group_id: &str,
    legacy_messages: &[Value],
) -> Result<usize> {
    let mut inserted = 0usize;
    let runs_with_bubble: HashSet<&str> = legacy_messages
        .iter()
        .filter(|m| matches!(m["role"].as_str(), Some("assistant" | "error")))
        .filter_map(|m| m["runId"].as_str().filter(|s| !s.is_empty()))
        .collect();
    let mut system_run_meta: HashMap<&str, Value> = HashMap::new();
    for m in legacy_messages {
        if m["role"] == "system" {
            if let Some(rid) = m["runId"].as_str().filter(|s| !s.is_empty()) {
                let mut meta = json!({});
                for k in ["activity", "counts", "changedPaths"] {
                    if let Some(v) = m.get(k) {
                        meta[k] = v.clone();
                    }
                }
                system_run_meta.insert(rid, meta);
            }
        }
    }
    for (idx, m) in legacy_messages.iter().enumerate() {
        if m["settleOnly"] == true {
            continue;
        }
        let role = m["role"].as_str().unwrap_or("system");
        let name = m["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("系统");
        let text = m["text"].as_str().unwrap_or("");
        let at = m["at"].as_i64().unwrap_or_else(now_ms);
        let turn_opt = m["turnId"].as_str().filter(|s| !s.is_empty());
        let run_opt = m["runId"].as_str().filter(|s| !s.is_empty());

        if let Some(rid) = run_opt {
            let existing: Option<(i64, String, Option<String>)> = tx
                .query_row(
                    "SELECT seq, content_md, telemetry_json FROM swarm_group_messages WHERE group_id=?1 AND run_id=?2 ORDER BY seq DESC LIMIT 1",
                    params![group_id, rid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if let Some((seq, old_content, old_tele)) = existing {
                if m.get("activity").is_some()
                    || m.get("counts").is_some()
                    || m.get("changedPaths").is_some()
                {
                    let mut tele: Value = old_tele
                        .as_deref()
                        .and_then(|s| serde_json::from_str(s).ok())
                        .unwrap_or_else(|| json!({}));
                    if !tele.is_object() {
                        tele = json!({});
                    }
                    for k in ["activity", "counts", "changedPaths"] {
                        if tele.get(k).is_none() {
                            if let Some(v) = m.get(k) {
                                tele[k] = v.clone();
                            }
                        }
                    }
                    tx.execute(
                        "UPDATE swarm_group_messages SET telemetry_json=?2 WHERE seq=?1",
                        params![seq, tele.to_string()],
                    )?;
                }
                if matches!(role, "assistant" | "error")
                    && old_content.trim().is_empty()
                    && !text.is_empty()
                {
                    tx.execute(
                        "UPDATE swarm_group_messages SET content_md=?2 WHERE seq=?1",
                        params![seq, text],
                    )?;
                }
                continue;
            }
            if role == "system" && runs_with_bubble.contains(rid) {
                continue;
            }
        } else if role == "user" {
            if let Some(tid) = turn_opt {
                let exists: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM swarm_group_messages WHERE group_id=?1 AND turn_id=?2 AND sender_type='user')",
                    params![group_id, tid],
                    |r| r.get(0),
                )?;
                if exists {
                    continue;
                }
            }
        }

        let (sender_type, msg_kind) = match role {
            "user" => ("user", "chat"),
            "assistant" => ("member", "chat"),
            "error" => ("system", "error"),
            _ => ("system", "system"),
        };
        let tid = turn_opt.unwrap_or("legacy-migration");
        let already_same = source == HistorySource::Legacy && tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM swarm_group_messages WHERE group_id=?1 AND turn_id=?2 AND sender_type=?3 AND sender_name=?4 AND content_md=?5 AND created_at_ms=?6)",
            params![group_id, tid, sender_type, name, text, at],
            |r| r.get::<_,bool>(0),
        )?;
        if already_same {
            continue;
        }
        let fp = sha256_hex(format!("{session_id}:{idx}:{role}:{name}:{at}:{text}").as_bytes());
        let prefix = match source {
            HistorySource::Fork => "fork",
            HistorySource::Legacy => "legacy",
        };
        let msg_id = format!("{prefix}:{session_id}:{idx}:{}", &fp[..16]);
        let mut tele = json!({"legacyRole": role});
        if m["notice"] == true {
            tele["notice"] = json!(true);
        }
        for k in ["status", "activity", "counts", "changedPaths", "diffs", "pathVerification",
            "routeMode", "standbyBotIds", "standbyBotNames", "routeTier", "stalledCircuitBroken"] {
            if let Some(v) = m.get(k) {
                tele[k] = v.clone();
            } else if let Some(rid) = run_opt {
                if let Some(meta) = system_run_meta.get(rid) {
                    if let Some(v) = meta.get(k) {
                        tele[k] = v.clone();
                    }
                }
            }
        }
        let attachments_json = m
            .get("attachments")
            .filter(|v| v.is_array())
            .map(Value::to_string)
            .unwrap_or_else(|| "[]".to_owned());
        inserted += tx.execute(
            "INSERT OR IGNORE INTO swarm_group_messages(id,group_id,turn_id,sender_type,sender_bot_id,sender_name,sender_agent,sender_model,msg_kind,content_md,attachments_json,run_id,root_run_id,patch_ref,telemetry_json,created_at_ms)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
            params![
                msg_id,
                group_id,
                tid,
                sender_type,
                m["botId"].as_str(),
                name,
                m["agent"].as_str(),
                m["model"].as_str(),
                msg_kind,
                text,
                attachments_json,
                run_opt,
                m["rootRunId"].as_str(),
                m["patchId"].as_str(),
                tele.to_string(),
                at
            ],
        )?;
    }
    Ok(inserted)
}
