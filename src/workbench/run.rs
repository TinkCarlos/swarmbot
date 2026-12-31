use super::*;
pub(super) mod acceptance;
mod budget;
pub(crate) mod evidence;
pub(super) mod native;
mod context;
mod execution;
mod verification;
pub(super) use execution::Greeting;
pub(super) mod dispatch;
use std::collections::BTreeMap;
use crate::workspace::cow_sandbox::{
    ApfsCowSandbox, ContextAttachmentEntry, ContextPatchEntry, SandboxChange, SandboxContextSpec,
    SerialMergeQueue, TurnStagingOverlay,
};
use crate::workspace::review::ScopePreimages;
use crate::workspace::{PublishMode, RootFence, WorkspacePolicy, WorkspaceReport, WorkspaceStatus};

#[derive(Clone)]
pub(super) struct Observation {
    pub metrics: Value,
    failure_key: Option<String>,
}

pub(super) struct CallResult {
    pub text: String,
    pub report: Option<WorkspaceReport>,
    pub staged: bool,
    pub counts: Option<(usize, usize)>,
    pub diffs: Option<Vec<Value>>,
    pub path_verification: Option<Value>,
}

#[derive(Clone, Copy, Default)]
struct CallExecMode<'a> {
    social_lightweight: bool,
    staging: Option<&'a Arc<TurnStagingOverlay>>,
    v3_diff_and_verify: bool,
    assignment: Option<&'a dispatch::Prepared>,
}

struct TurnOverlayRegGuard<'a> {
    reg: Option<&'a direct::DirectRegistry>,
    turn_id: String,
}

impl Drop for TurnOverlayRegGuard<'_> {
    fn drop(&mut self) {
        if let Some(reg) = self.reg {
            reg.clear_turn_overlay(&self.turn_id);
        }
    }
}

pub(super) struct SendOptions {
    pub policy: Option<Value>,
    pub publish_mode: PublishMode,
    pub scope: Option<ScopePreimages>,
    pub attachments: Vec<crate::attachments::Attachment>,
    pub comparison: Option<Value>,
    pub peer_max_depth: Option<usize>,
    pub fallback_bots: Vec<Value>,
    pub direct_runs: Option<Arc<direct::DirectRegistry>>,
    pub group_engine_v2: bool,
    pub native_session_v4: bool,
    pub context_v4: bool,
    pub dispatch_v4: bool,
    pub execution_v4: bool,
    pub execution_v5: bool,
    pub greeting: Greeting,
    pub task_plan: Option<Value>,
    pub frozen_acceptance: Option<Value>,
    pub retrying: bool,
}

impl Default for SendOptions {
    fn default() -> Self {
        Self {
            policy: None,
            publish_mode: PublishMode::Auto,
            scope: None,
            attachments: Vec::new(),
            comparison: None,
            peer_max_depth: None,
            fallback_bots: Vec::new(),
            direct_runs: None,
            group_engine_v2: true,
            native_session_v4: false,
            context_v4: false,
            dispatch_v4: false,
            execution_v4: false,
            execution_v5: false,
            greeting: Greeting::default(),
            task_plan: None,
            frozen_acceptance: None,
            retrying: false,
        }
    }
}

pub(super) fn ledger_write<T>(
    storage: &Mutex<Storage>,
    op: impl FnOnce(&Transaction<'_>) -> Result<T>,
) -> Result<T> {
    let mut st = storage.lock().expect("storage mutex poisoned");
    let tx = st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let out = op(&tx)?;
    tx.commit()?;
    Ok(out)
}
use std::collections::BTreeSet;
use std::{
    io::Read,
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub struct Turn {
    pub(super) activity: activity::Live,
    paths: Arc<Paths>,
    cwd: PathBuf,
    directory: fs::File,
    workspace_identity: Option<String>,
    policy: WorkspacePolicy,
    publish_mode: PublishMode,
    scope: Option<ScopePreimages>,
    pub(super) group: Option<ledger::GroupTurn>,
    pub(super) direct_turn: Option<ledger::DirectTurn>,
    pub(super) replacement: Option<(ledger::Attempt, Value, String)>,
    id: String,
    scope_key: String,
    all_messages: Vec<Value>,
    raw_user_query: String,
    turn_attachments: Vec<crate::attachments::Attachment>,
    owner: Value,
    members: Vec<Value>,
    direct: Vec<usize>,
    comparison: Option<(String, Vec<Value>)>,
    fallback_bots: Vec<Value>,
    peer_max_depth: usize,
    pub(super) group_engine_v2: bool,
    pub(super) native_session_v4: bool,
    pub(super) context_v4: bool,
    pub(super) dispatch_v4: bool,
    pub(super) execution_v4: bool,
    pub(super) execution_v5: bool,
    pub(super) greeting: Greeting,
    pub(super) acceptance: Option<acceptance::Spec>,
    pub(super) preverified: Mutex<Option<verification::Preverified>>,
    tasks: Option<Vec<dispatch::Job>>,
    context: context::Projection,
    pub(super) pending: native::Pending,
    project_id: Option<String>,
    direct_runs: Option<Arc<direct::DirectRegistry>>,
    pub cancel: Arc<AtomicBool>,
    pub fence: RootFence,
}

const PASS: &str = "[PASS]";

pub(super) fn is_pass(text: &str) -> bool {
    text.trim()
        .trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | '。' | '.') || c.is_whitespace())
        .eq_ignore_ascii_case(PASS)
}

pub(crate) fn mentions(text: &str, team: &[Value]) -> Result<Vec<usize>> {
    let mut targets = Vec::new();
    for (i, _) in text.match_indices('@') {
        if text[..i].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let rest = &text[i + 1..];
        let mut best = 0;
        let mut hits = Vec::new();
        let mut id_hit = None;
        for (index, bot) in team.iter().enumerate() {
            for key in ["id", "name"] {
                let alias = field(bot, key)?;
                let Some(tail) = rest.strip_prefix(alias) else {
                    continue;
                };
                if tail.starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
                    continue;
                }
                if alias.len() > best {
                    best = alias.len();
                    hits.clear();
                    id_hit = None;
                }
                if alias.len() == best && key == "id" {
                    id_hit = Some(index)
                }
                if alias.len() == best && !hits.contains(&index) {
                    hits.push(index)
                }
            }
        }
        if let Some(id) = id_hit {
            hits = vec![id]
        }
        match hits.as_slice() {
            [idx] => {
                if !targets.contains(idx) {
                    targets.push(*idx)
                }
            }
            // Emails, @scope/pkg and other non-member @ text stay plain text (CASE-48).
            [] => continue,
            _ => return Err("@ 名称有歧义，请使用唯一 ID".into()),
        }
    }
    Ok(targets)
}

impl Turn {
    pub(super) fn claim(
        state: &State,
        id: &str,
        paths: Arc<Paths>,
        profile: Option<&Value>,
        options: SendOptions,
    ) -> Result<Self> {
        let s = state
            .sessions
            .iter()
            .find(|s| s.id == id)
            .ok_or("会话不存在")?;
        let target = &s.target_id;
        let mut members = vec![];
        let mut direct = vec![];
        let mut owner = match s.kind.as_str() {
            "solo" if config::solo(target) => {
                let now = now_ms().to_string();
                json!({"id":target,"name":target,"agent":target,"permissionMode":"chat","enabled":true,"routingPrompt":"只读问答","createdAt":now,"updatedAt":now})
            }
            "bot" => state.enabled(target)?.clone(),
            "group" => {
                let g = state
                    .groups
                    .iter()
                    .find(|g| g.id == *target)
                    .ok_or("群不存在")?;
                // Legacy groups keep their former coordinator as an ordinary member.
                let mut ids: Vec<&String> = Vec::new();
                for id in std::iter::once(&g.owner_id).chain(&g.member_ids) {
                    if !id.is_empty() && !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                if ids.is_empty() {
                    return Err("请先邀请成员".into());
                }
                for id in ids {
                    members.push(
                        state
                            .bots
                            .iter()
                            .find(|b| b["id"] == *id)
                            .ok_or("成员不存在")?
                            .clone(),
                    );
                }
                direct = mentions(
                    field(s.messages.last().ok_or("缺少消息")?, "text")?,
                    &members,
                )?;
                if direct.iter().any(|i| members[*i]["enabled"] != true) {
                    return Err("指定成员已停用".into());
                }
                if direct.is_empty() && !members.iter().any(|b| b["enabled"] == true) {
                    return Err("群内没有已启用的成员".into());
                }
                // Placeholder speaker: group turns have no coordinator and never call it.
                json!({"id":"","name":"群聊","agent":"","permissionMode":"chat","enabled":true,"routingPrompt":""})
            }
            _ => return Err("会话类型无效".into()),
        };
        if s.kind == "solo" {
            if let Some(selected) = &s.solo_profile {
                owner
                    .as_object_mut()
                    .ok_or("工具配置无效")?
                    .extend(selected.as_object().ok_or("工具参数无效")?.clone());
            }
        } else if let Some(profile) = profile {
            if s.kind != "bot"
                || !owner["extraModels"]
                    .as_array()
                    .is_some_and(|all| all.contains(profile))
            {
                return Err("所选模型已变化，请重新选择".into());
            }
            let map = owner.as_object_mut().ok_or("Bot 配置无效")?;
            for k in [
                "agent",
                "model",
                "reasoningEffort",
                "contextWindow",
                "speedMode",
            ] {
                if let Some(v) = profile.get(k) {
                    map.insert(k.to_owned(), v.clone());
                } else {
                    map.remove(k);
                }
            }
        }

        let policy: WorkspacePolicy = if let Some(raw_policy) = options.policy {
            let p: WorkspacePolicy =
                serde_json::from_value(raw_policy).map_err(|e| format!("工作区策略无效：{e}"))?;
            p.validate().map_err(|e| e.to_string())?;
            p
        } else {
            WorkspacePolicy {
                write_scope_globs: vec!["**".into()],
                ..WorkspacePolicy::default()
            }
        };

        let is_writable = |mode: Option<&str>| matches!(mode, Some("agent" | "full"));
        let last_msg_text = s
            .messages
            .last()
            .and_then(|m| m["text"].as_str())
            .unwrap_or("");
        let is_social_rollcall = s.kind == "group"
            && options.group_engine_v2
            && router::detect_social_rollcall(
                last_msg_text,
                !options.attachments.is_empty(),
                options.comparison.as_ref().is_some_and(|v| !v.is_null()),
                !direct.is_empty(),
            );
        let host_only = s.kind == "group"
            && options.execution_v4
            && options.group_engine_v2
            && options.comparison.is_none()
            && options.task_plan.is_none()
            && options.attachments.is_empty()
            && direct.is_empty()
            && execution::host_query(last_msg_text);
        let needs_bound_cow = !is_social_rollcall
            && !host_only
            && (is_writable(owner["permissionMode"].as_str())
                || if direct.is_empty() {
                    members
                        .iter()
                        .any(|b| b["enabled"] == true && is_writable(b["permissionMode"].as_str()))
                } else {
                    direct.iter().any(|i| {
                        is_writable(members.get(*i).unwrap_or(&owner)["permissionMode"].as_str())
                    })
                });
        if needs_bound_cow && (s.workspace.is_empty() || s.workspace_identity.is_none()) {
            return Err(
                "ZEROGROKD_REQUIRED: agent 与 full 模式必须绑定有效 APFS 工作区，禁止无沙箱裸写".into(),
            );
        }

        let comparison = if let Some(cmp) = options.comparison.as_ref().filter(|v| !v.is_null()) {
            let bot_id = field(cmp, "botId")?.to_owned();
            let raw_profiles = cmp
                .get("profiles")
                .and_then(Value::as_array)
                .ok_or("comparison.profiles 必须为数组")?;
            if !(2..=5).contains(&raw_profiles.len()) {
                return Err("单 Bot 比较须选择 2–5 个模型档位".into());
            }
            let target_bot = if owner["id"] == bot_id {
                owner.clone()
            } else {
                members
                    .iter()
                    .find(|b| b["id"] == bot_id && b["enabled"] == true)
                    .cloned()
                    .ok_or("比较目标 Bot 不存在或已停用")?
            };
            let mut available = vec![json!({
                "agent": target_bot["agent"],
                "model": target_bot.get("model"),
                "contextWindow": target_bot.get("contextWindow"),
                "reasoningEffort": target_bot.get("reasoningEffort"),
                "speedMode": target_bot.get("speedMode"),
            })];
            if let Some(extras) = target_bot.get("extraModels").and_then(Value::as_array) {
                available.extend(extras.iter().cloned());
            }
            let mut resolved = Vec::with_capacity(raw_profiles.len());
            let mut seen_keys = std::collections::HashSet::new();
            for p in raw_profiles {
                let matched = available
                    .iter()
                    .find(|cand| {
                        p.as_str().is_some_and(|s| {
                            cand["model"].as_str() == Some(s) || cand["agent"].as_str() == Some(s)
                        }) || *cand == p
                    })
                    .ok_or("所选比较档位不在目标 Bot 配置中")?;
                let mut cloned = target_bot.clone();
                if let Some(map) = cloned.as_object_mut() {
                    for k in ["agent", "model", "contextWindow", "reasoningEffort", "speedMode"] {
                        if let Some(v) = matched.get(k).filter(|v| !v.is_null()) {
                            map.insert(k.to_owned(), v.clone());
                        } else if k != "agent" {
                            map.remove(k);
                        }
                    }
                }
                let dedup_key = format!(
                    "{}:{}:{}:{}:{}",
                    cloned["agent"].as_str().unwrap_or(""),
                    cloned["model"].as_str().unwrap_or("default"),
                    cloned["contextWindow"].as_str().unwrap_or(""),
                    cloned["reasoningEffort"].as_str().unwrap_or(""),
                    cloned["speedMode"].as_str().unwrap_or("")
                );
                if !seen_keys.insert(dedup_key) {
                    return Err("比较档位不能重复".into());
                }
                resolved.push(cloned);
            }
            Some((bot_id, resolved))
        } else {
            None
        };
        let publish_mode = if comparison.is_some() {
            PublishMode::PatchOnly
        } else {
            options.publish_mode
        };
        let fallback_bots = if options.fallback_bots.is_empty() {
            state.bots.clone()
        } else {
            options.fallback_bots
        };
        let peer_max_depth = options
            .peer_max_depth
            .unwrap_or(peer::DEFAULT_PEER_DEPTH)
            .clamp(1, peer::MAX_PEER_DEPTH);

        let cwd = paths.cwd(s)?;
        let directory = fs::File::open(&cwd)?;
        let m = directory.metadata()?;
        if let Some(expected) = &s.workspace_identity {
            if *expected != format!("{}:{}", m.dev(), m.ino()) {
                return Err("目录身份已变化".into());
            }
        }

        // Retain full chronological history (no 64 KiB truncation wall); strip display-only activity.
        let mut all_messages: Vec<Value> = s
            .messages
            .iter()
            .cloned()
            .map(|mut m| {
                if let Some(map) = m.as_object_mut() {
                    map.remove("activity");
                    map.remove("routingTraceV5");
                }
                m
            })
            .collect();
        let raw_user_query = all_messages
            .last()
            .and_then(|m| m["text"].as_str())
            .unwrap_or("")
            .to_owned();
        let context_v4 = options.context_v4 && matches!(s.kind.as_str(), "group" | "bot");
        if !context_v4 && !options.attachments.is_empty() {
            let last = all_messages.last_mut().ok_or("缺少消息")?;
            last["text"] = json!(crate::attachments::task_text(
                field(last, "text")?,
                &options.attachments
            ));
        }
        let scope_key = if s.kind == "group" {
            format!("group:{}", s.target_id)
        } else {
            format!("session:{id}")
        };
        let mut turn = Self {
            execution_v5: options.execution_v5,
            execution_v4: options.execution_v4
                && options.dispatch_v4
                && options.group_engine_v2
                && s.kind == "group",
            greeting: options.greeting,
            acceptance: None,
            preverified: Mutex::new(None),
            dispatch_v4: options.dispatch_v4 && options.group_engine_v2 && s.kind == "group",
            tasks: None,
            activity: activity::Live::default(),
            paths,
            cwd,
            directory,
            workspace_identity: s.workspace_identity.clone(),
            policy,
            publish_mode,
            scope: options.scope,
            group: None,
            direct_turn: None,
            replacement: None,
            id: id.to_owned(),
            scope_key,
            all_messages,
            raw_user_query,
            turn_attachments: options.attachments,
            owner,
            members,
            direct,
            comparison,
            fallback_bots,
            peer_max_depth,
            group_engine_v2: options.group_engine_v2,
            native_session_v4: options.native_session_v4,
            context_v4,
            context: context::Projection::default(),
            pending: native::Pending::default(),
            project_id: s.project_id.clone(),
            direct_runs: options.direct_runs,
            cancel: Arc::new(AtomicBool::new(false)),
            fence: RootFence::default(),
        };
        // The desktop composer already carries the exact text on retry. Use
        // the same typed decoder for an explicit inline plan and the UDS field.
        let inline_plan = if s.kind == "group" && !options.retrying {
            dispatch::inline_plan(&turn.raw_user_query)?
        } else {
            None
        };
        if inline_plan.is_some() && options.task_plan.is_some() {
            return Err("禁止同时指定两份任务计划".into());
        }
        if turn.execution_v4 && crate::attachments::may_contain_credentials(&turn.raw_user_query) {
            return Err("GATE_FAILED: 任务可能包含凭据，未发送".into());
        }
        if let Some(raw) = options.task_plan.or(inline_plan) {
            if !turn.dispatch_v4 || turn.comparison.is_some() || is_social_rollcall {
                return Err("INVALID_REQUEST: taskPlan 仅支持启用 dispatchV4 的群聊任务".into());
            }
            turn.tasks = Some(dispatch::explicit(&mut turn, raw)?);
        }
        turn.acceptance = match options.frozen_acceptance {
            Some(raw) if turn.execution_v5 && !raw.is_null() => Some(
                serde_json::from_value(raw)
                    .map_err(|e| format!("冻结验收规格无效：{e}"))?,
            ),
            _ => acceptance::Spec::extract(&turn)?,
        };
        turn.synthesize_v5_verification()?;
        turn.prepare_verification()?;
        Ok(turn)
    }

    pub(super) fn targets_only(&self, expected: &str) -> bool {
        self.comparison.is_none() && matches!(self.direct.as_slice(), [i] if self.members[*i]["id"] == expected)
    }

    pub(super) fn participating_bot_ids(&self) -> Vec<String> {
        let mut out = BTreeSet::new();
        if let Some(id) = self.owner["id"].as_str().filter(|id| !id.is_empty()) {
            out.insert(id.to_owned());
        }
        for b in &self.members {
            if let Some(id) = b["id"].as_str() {
                out.insert(id.to_owned());
            }
        }
        if let Some((_, profs)) = &self.comparison {
            for b in profs {
                if let Some(id) = b["id"].as_str() {
                    out.insert(id.to_owned());
                }
            }
        }
        out.into_iter().collect()
    }

    pub(super) fn workspace_paths(&self) -> Option<Vec<&str>> {
        self.scope
            .as_ref()
            .map(|s| s.iter().map(|(p, _)| p.as_str()).collect())
    }
    pub(super) fn policy(&self) -> &WorkspacePolicy {
        &self.policy
    }
    pub(super) fn publish_mode(&self) -> PublishMode {
        self.publish_mode
    }
    pub(super) fn bound_identity(&self) -> String {
        format!(
            "dev-ino:v1:{}",
            self.workspace_identity.as_deref().unwrap_or_default()
        )
    }
    pub(super) fn team_ids(&self) -> Vec<&Value> {
        std::iter::once(&self.owner)
            .chain(&self.members)
            .map(|b| &b["id"])
            .filter(|id| id.as_str().is_some_and(|s| !s.is_empty()))
            .collect()
    }
    pub(super) fn is_direct(&self) -> bool {
        !self.direct.is_empty()
    }

    pub fn execute(
        &self,
        storage: &Arc<Mutex<Storage>>,
        events: &mpsc::Sender<Event>,
    ) -> (Vec<Value>, bool) {
        let mut results = vec![];
        let result = if let Some((attempt, bot, task)) = &self.replacement {
            self.tracked_call(
                storage,
                events,
                bot,
                task,
                "member",
                Some(attempt.clone()),
                CallExecMode {
                    v3_diff_and_verify: self.group_engine_v2,
                    ..CallExecMode::default()
                },
            )
            .map(|m| results.push(m))
        } else {
            // A partially failed group turn still settles; the flag lets the ledger mark it partial.
            match self.route(storage, &mut results, events) {
                Ok(true) => return (results, true),
                Ok(false) if self.execution_v4 && self.policy.max_total_tokens.is_some() => {
                    self.metered_tokens(storage, None).map(drop)
                }
                other => other.map(drop),
            }
        };
        if let Err(e) = result {
            let mut err_msg = msg("error", "系统", &e.to_string());
            if self.group.is_none() {
                err_msg["agent"] = self.owner["agent"].clone();
                err_msg["model"] = self.owner["model"].clone();
                err_msg["botId"] = self.owner["id"].clone();
                if self.direct_turn.is_some() {
                    err_msg["botUpdatedAt"] = self.owner["updatedAt"].clone();
                }
            }
            if let Some(dt) = &self.direct_turn {
                err_msg["turnId"] = json!(dt.id);
                err_msg["rootRunId"] = json!(dt.root);
            }
            results.push(err_msg);
            return (results, true);
        }
        (results, false)
    }

    fn route(
        &self,
        storage: &Arc<Mutex<Storage>>,
        results: &mut Vec<Value>,
        events: &mpsc::Sender<Event>,
    ) -> Result<bool> {
        if self.verification_only() {
            self.verified_policy(storage, None)?;
            return Ok(false);
        }
        if let Some(reply) = self.host_reply() {
            self.verified_policy(storage, None)?;
            results.push(reply);
            return Ok(false);
        }
        if let Some(reply) = self.host_attachment_reply(storage) {
            self.verified_policy(storage, None)?;
            results.push(reply);
            return Ok(false);
        }
        let owner = &self.owner;
        let default_mode = CallExecMode::default();
        if self.members.is_empty() && self.direct.is_empty() {
            if let Some((cmp_id, profiles)) = &self.comparison {
                if owner["id"] == *cmp_id {
                    let mut failed = false;
                    thread::scope(|scope| {
                        let handles: Vec<_> = profiles
                            .iter()
                            .map(|bot| {
                                let handle = thread::Builder::new().spawn_scoped(scope, move || {
                                    self.tracked_call(
                                        storage,
                                        events,
                                        bot,
                                        "回答最后一条用户消息",
                                        "member",
                                        None,
                                        default_mode,
                                    )
                                });
                                (bot, handle)
                            })
                            .collect();
                        for (bot, handle) in handles {
                            let bname = bot["name"].as_str().unwrap_or("成员");
                            let outcome: Result<Value> = handle
                                .map_err(Into::into)
                                .and_then(|h| h.join().map_err(|_| "比较线程异常")?);
                            match outcome {
                                Ok(message) => {
                                    failed |= message["role"] == "error";
                                    results.push(message);
                                }
                                Err(e) => {
                                    failed = true;
                                    let mut err_msg = msg("error", bname, &e.to_string());
                                    if let Some(dt) = &self.direct_turn {
                                        err_msg["turnId"] = json!(dt.id);
                                        err_msg["rootRunId"] = json!(dt.root);
                                    }
                                    results.push(err_msg);
                                }
                            }
                        }
                    });
                    if failed {
                        return Err("部分比较分支执行失败".into());
                    }
                    return Ok(false);
                }
            }
            let reply = self.tracked_call(
                storage,
                events,
                owner,
                "回答最后一条用户消息",
                "member",
                None,
                default_mode,
            )?;
            let failed = reply["role"] == "error";
            results.push(reply);
            return Ok(failed);
        }

        let cmp_target = self
            .comparison
            .as_ref()
            .filter(|_| self.direct.is_empty())
            .map(|(id, _)| id.as_str());
        let att_labels: Vec<&str> = self.turn_attachments.iter().map(|a| a.label()).collect();
        let scope_paths = self.workspace_paths();
        let router_usage = std::cell::Cell::new(None);
        // The optional paid classifier does not hold a member lease. If the
        // account is capped, keep routing local and reserve only real jobs.
        let local_only = self.dispatch_v4
            && storage
                .lock()
                .expect("storage mutex poisoned")
                .conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM swarm_settings WHERE id=1 AND (
                coalesce(json_extract(prefs_json,'$.maxAccountTokens'),0)>0 OR
                coalesce(json_extract(prefs_json,'$.maxConcurrentPerAccount'),50)<50))",
                    [],
                    |r| r.get::<_, bool>(0),
                )?;
        let route_context = router::RouteContext {
            session_id: &self.id,
            query: &self.raw_user_query,
            members: &self.members,
            direct_mentions: &self.direct,
            comparison_bot_id: cmp_target,
            attachment_labels: &att_labels,
            scope_paths: scope_paths.as_deref(),
            group_engine_v2: self.group_engine_v2,
            // Explicit DAGs, named work and exact file gates need no paid classifier.
            worker: (!(self.dispatch_v4
                && (local_only
                    || self.tasks.is_some()
                    || !self.policy.objective_gates.is_empty()
                    || !router::assigned_members(
                        &self.raw_user_query,
                        &self.members,
                        &self.direct,
                    )
                    .is_empty()
                    || (self.execution_v5
                        && router::deterministic_v5_confident(&router::RouteContext {
                            session_id: &self.id,
                            query: &self.raw_user_query,
                            members: &self.members,
                            direct_mentions: &self.direct,
                            comparison_bot_id: cmp_target,
                            attachment_labels: &att_labels,
                            scope_paths: scope_paths.as_deref(),
                            group_engine_v2: self.group_engine_v2,
                            worker: None,
                        })))))
            .then_some(router::RouterWorker {
                paths: &self.paths,
                cancel: &self.cancel,
                receipt: &router_usage,
                observe: self.execution_v5,
            }),
        };
        let mut plan = router::plan_group_route(&route_context);
        if self.execution_v4
            && matches!(plan.mode, router::RouteMode::SocialRollcall { .. })
            && !self.social_v4()
        {
            plan = router::plan_group_route(&router::RouteContext {
                worker: None,
                ..route_context
            });
        }
        // A paid routing attempt is separate from any member's budget, even on fallback.
        if let (Some(group), Some(usage)) = (&self.group, router_usage.take()) {
            ledger_write(storage, |tx| {
                tx.execute(
                    "UPDATE swarm_group_messages SET telemetry_json=json_set(json_patch(COALESCE(telemetry_json,'{}'),?1),
                       '$.routingUsage',json_extract(?1,'$.routingUsage'))
                     WHERE turn_id=?2 AND group_id=?3 AND sender_type='user'",
                    params![usage.to_string(), group.id, group.group],
                )?;
                Ok(())
            })?;
        }
        if self.dispatch_v4
            && self.comparison.is_none()
            && !matches!(plan.mode, router::RouteMode::SocialRollcall { .. })
        {
            return self.dispatch_tasks(storage, results, events, &plan);
        }
        let is_writable_auto = |b: &Value| {
            matches!(b["permissionMode"].as_str(), Some("agent" | "full"))
                && publication_mode(b, self.publish_mode) == PublishMode::Auto
        };
        let has_writer = |idx: &usize| is_writable_auto(&self.members[*idx]);
        let needs_overlay = self.group_engine_v2
            && match &plan.mode {
                router::RouteMode::SocialRollcall { .. } => false,
                router::RouteMode::Direct { targets } => {
                    targets.iter().copied().filter(has_writer).take(2).count() == 2
                }
                router::RouteMode::FocusedTask {
                    primary,
                    reviewers,
                    fallback_candidates,
                } => {
                    (!reviewers.is_empty() || !fallback_candidates.is_empty())
                        && std::iter::once(primary)
                            .chain(reviewers)
                            .chain(fallback_candidates)
                            .any(has_writer)
                }
                router::RouteMode::StagedDag { stages, .. } => {
                    let mut writers = stages.iter().flatten().filter(|i| has_writer(i));
                    writers.next().is_some() && (stages.len() > 1 || writers.next().is_some())
                }
            };
        let staging = if needs_overlay {
            let turn_key = &self.group.as_ref().ok_or("缺少群轮次")?.id;
            let expected = self
                .workspace_identity
                .as_deref()
                .ok_or("ZEROGROKD_REQUIRED: agent 与 full 模式必须绑定有效工作区")?;
            let overlay = Arc::new(
                TurnStagingOverlay::create(&self.paths.root, &self.cwd, expected, turn_key)
                    .map_err(|e| format!("{}: {}", e.code, e.message))?
                    .with_frozen_scope(self.scope.clone()),
            );
            if let Some(reg) = &self.direct_runs {
                reg.set_turn_overlay(turn_key.clone(), Arc::clone(&overlay), self.publish_mode);
            }
            Some(overlay)
        } else {
            None
        };
        let _overlay_guard =
            self.group
                .as_ref()
                .filter(|_| staging.is_some())
                .map(|g| TurnOverlayRegGuard {
                    reg: self.direct_runs.as_deref(),
                    turn_id: g.id.clone(),
                });

        match &plan.mode {
            router::RouteMode::SocialRollcall { speakers, standby } => {
                if speakers.is_empty() {
                    return Err("群内没有已启用的成员".into());
                }
                if self.execution_v4
                    && self.greeting == Greeting::Preset
                    && speakers
                        .iter()
                        .any(|&i| !self.members[i]["presetGreeting"].is_string())
                {
                    return Err("预设问候未配齐，请为发言成员配置自我介绍或切换策略".into());
                }
                let social_task = "这是一条群聊寒暄/点名消息。请以你的角色身份简短自然地打招呼，并一句话介绍你能帮团队做什么（控制在 2 句话、80 字以内，不要调用任何工具，不要输出代码或 [PASS]）。";
                let social_mode = CallExecMode {
                    assignment: None,
                    social_lightweight: true,
                    staging: None,
                    v3_diff_and_verify: false,
                };
                let mut failed = 0usize;
                thread::scope(|scope| {
                    let handles: Vec<_> = speakers
                        .iter()
                        .map(|&idx| {
                            let bot = &self.members[idx];
                            let handle = thread::Builder::new().spawn_scoped(scope, move || {
                                self.tracked_call(
                                    storage,
                                    events,
                                    bot,
                                    social_task,
                                    "member",
                                    None,
                                    social_mode,
                                )
                            });
                            (bot, handle)
                        })
                        .collect();
                    for (bot, handle) in handles {
                        let name = bot["name"].as_str().unwrap_or("成员");
                        let outcome: Result<Value> = handle
                            .map_err(Into::into)
                            .and_then(|h| h.join().map_err(|_| "成员线程异常")?);
                        match outcome {
                            Ok(message) => results.push(message),
                            Err(e) => {
                                failed += 1;
                                if self.group.is_none() {
                                    results.push(msg("error", name, &e.to_string()));
                                }
                            }
                        }
                    }
                });
                if failed == speakers.len() {
                    return Err("成员执行全部失败".into());
                }
                if !standby.is_empty() {
                    let sb_ids: Vec<&str> = standby
                        .iter()
                        .filter_map(|&i| self.members[i]["id"].as_str())
                        .collect();
                    let sb_names: Vec<&str> = standby
                        .iter()
                        .filter_map(|&i| self.members[i]["name"].as_str())
                        .collect();
                    let mut notice = msg(
                        "system",
                        "群聊",
                        &format!(
                            "其余 {} 位成员（{}）待命中，可 @ 点名补充",
                            sb_names.len(),
                            sb_names.join("、")
                        ),
                    );
                    notice["notice"] = json!(true);
                    notice["routeMode"] = json!("social_rollcall");
                    notice["routeTier"] = json!(plan.tier);
                    notice["standbyBotIds"] = json!(sb_ids);
                    notice["standbyBotNames"] = json!(sb_names);
                    results.push(notice);
                }
                Ok(failed > 0)
            }
            router::RouteMode::Direct { targets } => {
                let mut jobs: Vec<Value> = Vec::new();
                for &idx in targets {
                    let bot = self.members.get(idx).unwrap_or(owner);
                    if let Some((cmp_id, profiles)) = &self.comparison {
                        if bot["id"] == *cmp_id {
                            jobs.extend(profiles.iter().cloned());
                            continue;
                        }
                    }
                    jobs.push(bot.clone());
                }
                if jobs.is_empty() {
                    return Err("群内没有已启用的成员".into());
                }
                if let Some(overlay) = &staging {
                    overlay.begin_stage(jobs.len() > 1)?;
                }
                let task = if cmp_target.is_some() {
                    "回答最后一条用户消息".to_string()
                } else if self.group_engine_v2 {
                    "用户直接 @ 你，请回答最后一条消息。若涉及代码或文件变更，请按「### 目标 / ### 经过与原因 / ### 文件修改目的 / ### 验证结果」简明汇报（切勿粘贴长篇原始 Diff，宿主将以 0 Token 自动拼接精确 Myers Diff）。".to_string()
                } else {
                    "用户直接 @ 你，请回答最后一条消息".to_string()
                };
                let exec_mode = CallExecMode {
                    assignment: None,
                    social_lightweight: false,
                    staging: staging.as_ref(),
                    v3_diff_and_verify: self.group_engine_v2,
                };
                let mut failed = 0usize;
                thread::scope(|scope| {
                    let handles: Vec<_> = jobs
                        .iter()
                        .map(|bot| {
                            let task = &task;
                            let handle = thread::Builder::new().spawn_scoped(scope, move || {
                                self.tracked_call(storage, events, bot, task, "member", None, exec_mode)
                            });
                            (bot, handle)
                        })
                        .collect();
                    for (bot, handle) in handles {
                        let name = bot["name"].as_str().unwrap_or("成员");
                        let outcome: Result<Value> = handle
                            .map_err(Into::into)
                            .and_then(|h| h.join().map_err(|_| "成员线程异常")?);
                        match outcome {
                            Ok(message) => results.push(message),
                            Err(e) => {
                                failed += 1;
                                if self.group.is_none() {
                                    results.push(msg("error", name, &e.to_string()));
                                }
                            }
                        }
                    }
                });
                if let Some(st) = &staging {
                    if !self.commit_turn_staging(storage, st, results, failed > 0)? {
                        failed += 1;
                    }
                }
                if failed >= jobs.len() && results.iter().all(|m| m["turnCommitError"] != true) {
                    return Err("成员执行全部失败".into());
                }
                Ok(failed > 0)
            }
            router::RouteMode::FocusedTask {
                primary,
                reviewers,
                fallback_candidates,
            } => {
                let mut queue = std::collections::VecDeque::from([vec![*primary]]);
                let mut fb_iter = fallback_candidates.iter().copied();
                let mut reviewers_pending = reviewers.clone();
                let failed = self.run_staged_plan(
                    storage,
                    events,
                    results,
                    &plan,
                    &mut queue,
                    staging.as_ref(),
                    |made_progress, q| {
                        if made_progress {
                            if !reviewers_pending.is_empty() {
                                q.push_back(std::mem::take(&mut reviewers_pending));
                            }
                        } else if let Some(next_fb) = fb_iter.next() {
                            q.push_back(vec![next_fb]);
                        }
                    },
                )?;
                let replies: Vec<_> = results.iter()
                    .filter(|m| m["role"] == "assistant" && m["runId"].is_string())
                    .collect();
                if let (Some(group), [reply]) = (&self.group, replies.as_slice()) {
                        let run = field(reply, "runId")?;
                        ledger_write(storage, |tx| {
                            tx.execute(
                                "UPDATE swarm_group_messages
                                 SET telemetry_json=json_set(telemetry_json,'$.routeMode','focused_task')
                                 WHERE group_id=?1 AND turn_id=?2 AND run_id=?3 AND msg_kind='progress'",
                                params![group.group, group.id, run],
                            )?;
                            Ok(())
                        })?;
                }
                Ok(failed)
            }
            router::RouteMode::StagedDag { stages, .. } => {
                if stages.is_empty() || stages.iter().all(Vec::is_empty) {
                    return Err("群内没有已启用的成员".into());
                }
                let mut queue: std::collections::VecDeque<Vec<usize>> =
                    stages.iter().cloned().collect();
                self.run_staged_plan(
                    storage,
                    events,
                    results,
                    &plan,
                    &mut queue,
                    staging.as_ref(),
                    |_, _| (),
                )
            }
        }
    }

    fn register_attempt(&self, attempt: &ledger::Attempt) -> (Arc<AtomicBool>, RootFence) {
        if let Some(reg) = &self.direct_runs {
            // Each branch owns its cancel flag and fence so stopping/hot-swapping one never kills siblings.
            let cancel = Arc::new(AtomicBool::new(false));
            let fence = RootFence::default();
            let ancestors = reg.ancestors_for(attempt.parent_run.as_deref());
            reg.insert(
                attempt.id.clone(),
                direct::ActiveDirectRun {
                    turn_id: attempt.turn.clone(),
                    root_run_id: attempt.root.clone(),
                    ancestors,
                    cancel: Arc::clone(&cancel),
                    fence: fence.clone(),
                },
            );
            if self.cancel.load(Ordering::SeqCst) || self.fence.is_stopped() {
                fence.stop();
                cancel.store(true, Ordering::SeqCst);
            }
            (cancel, fence)
        } else {
            (Arc::clone(&self.cancel), self.fence.clone())
        }
    }

    fn open_registered(
        &self,
        storage: &Mutex<Storage>,
        open: impl FnOnce(&Transaction<'_>) -> Result<ledger::Attempt>,
    ) -> Result<(ledger::Attempt, Arc<AtomicBool>, RootFence)> {
        let mut inserted_id = None;
        let res = ledger_write(storage, |tx| {
            let a = open(tx)?;
            let (cancel, fence) = self.register_attempt(&a);
            inserted_id = Some(a.id.clone());
            Ok((a, cancel, fence))
        });
        if res.is_err() {
            if let (Some(reg), Some(rid)) = (&self.direct_runs, inserted_id) {
                reg.remove(&rid);
            }
        }
        res
    }

    #[allow(clippy::too_many_arguments)]
    fn run_staged_plan<F>(
        &self,
        storage: &Arc<Mutex<Storage>>,
        events: &mpsc::Sender<Event>,
        results: &mut Vec<Value>,
        plan: &router::RoutePlan,
        queue: &mut std::collections::VecDeque<Vec<usize>>,
        staging: Option<&Arc<TurnStagingOverlay>>,
        mut on_stage_done: F,
    ) -> Result<bool>
    where
        F: FnMut(bool, &mut std::collections::VecDeque<Vec<usize>>),
    {
        let roster: Vec<_> = self
            .members
            .iter()
            .filter(|b| b["enabled"] == true)
            .map(|b| json!({"id":b["id"],"name":b["name"],"routingPrompt":b["routingPrompt"]}))
            .collect();
        let exec_mode = CallExecMode {
            assignment: None,
            social_lightweight: false,
            staging,
            v3_diff_and_verify: self.group_engine_v2 && !plan.legacy_rollback,
        };
        let mut total_jobs = 0usize;
        let mut total_failed = 0usize;
        let mut total_replied = 0usize;
        let mut unresolved_failure = false;
        let mut consecutive_stalls = 0usize;
        let mut circuit_broken = false;
        let mut handoffs: Vec<String> = Vec::new();
        let mut stage_no = 0usize;

        while let Some(stage_indices) = queue.pop_front() {
            if stage_indices.is_empty() {
                continue;
            }
            if self.cancel.load(Ordering::SeqCst) || self.fence.is_stopped() {
                break;
            }
            if let Some(overlay) = staging {
                if let Err(e) = overlay.begin_stage(stage_indices.len() > 1) {
                    self.commit_turn_staging(storage, overlay, results, true)?;
                    return Err(e.into());
                }
            }
            let failures_before = total_failed;
            stage_no += 1;
            let mut task = if plan.legacy_rollback {
                format!(
                    "这是一条群聊消息，群里所有成员都能看到。群成员及职责：{}。先判断最后一条用户消息是否需要你回复：与你的职责相关或明确问到你时，只回复你负责的部分，不要重复其他成员职责范围内的内容；与你无关或其他成员更合适时，只输出 {PASS}，不要输出任何其他文字。",
                    json!(roster)
                )
            } else if self.context_v4 && !matches!(plan.mode, router::RouteMode::StagedDag{self_triage:true,..}) {
                format!("按职责处理本轮任务，完全无关时只回 {PASS}。改动按「目标 / 经过与原因 / 文件修改目的 / 验证结果」汇报，Diff 由宿主附上。")
            } else {
                format!(
                    "这是一条群聊消息，群里所有成员都能看到。群成员及职责：{}。先判断最后一条用户消息是否需要你回复：与你的职责相关或明确问到你时，只处理并回复你负责的部分，不要重复其他成员职责范围内的内容；若涉及代码或文件变更，请按「### 目标 / ### 经过与原因 / ### 文件修改目的 / ### 验证结果」简明汇报（切勿粘贴长篇原始 Diff，宿主将以 0 Token 自动拼接精确 Myers Diff）；与你完全无关或其他成员更合适时，只输出 {PASS}，不要输出任何其他文字。",
                    json!(roster)
                )
            };
            if stage_no > 1 && !handoffs.is_empty() {
                task.push_str("\n\n[本轮前序阶段已完成交接 · Prior Stage Handoff]\n");
                for h in &handoffs {
                    task.push_str(h);
                    task.push('\n');
                }
            }

            let stage_bots: Vec<Value> = stage_indices
                .iter()
                .map(|&idx| self.members[idx].clone())
                .collect();
            total_jobs += stage_bots.len();
            let mut stage_progress = 0usize;
            let mut stop_dispatch = false;

            thread::scope(|scope| {
                let handles: Vec<_> = stage_bots
                    .iter()
                    .map(|bot| {
                        let task = &task;
                        let handle = thread::Builder::new().spawn_scoped(scope, move || {
                            self.tracked_call(storage, events, bot, task, "member", None, exec_mode)
                        });
                        (bot, handle)
                    })
                    .collect();
                for (bot, handle) in handles {
                    let name = bot["name"].as_str().unwrap_or("成员");
                    let outcome: Result<Value> = handle
                        .map_err(Into::into)
                        .and_then(|h| h.join().map_err(|_| "成员线程异常")?);
                    match outcome {
                        Ok(mut message) if is_pass(message["text"].as_str().unwrap_or("")) => {
                            message["role"] = json!("system");
                            message["text"] = json!("未参与：判断这条消息不需要我回复");
                            message["status"] = json!("passed");
                            message["settleOnly"] = json!(true);
                            results.push(message);
                        }
                        Ok(message) => {
                            total_replied += 1;
                            let status = message["status"].as_str().unwrap_or("completed");
                            let text = message["text"].as_str().unwrap_or("");
                            let has_bad_merge = matches!(
                                status,
                                "conflict" | "gate_failed" | "failed" | "cancelled" | "unknown"
                            );
                            if status == "unknown" {
                                stop_dispatch = true;
                                total_failed += 1;
                            }
                            if !has_bad_merge && !text.trim().is_empty() {
                                stage_progress += 1;
                                let changed: Vec<&str> = message
                                    .get("changedPaths")
                                    .and_then(Value::as_array)
                                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                                    .unwrap_or_default();
                                let clean = text
                                    .split("\n<details>")
                                    .next()
                                    .unwrap_or(text)
                                    .split("\n\n[CoW ·")
                                    .next()
                                    .unwrap_or(text)
                                    .replace('\n', " ");
                                let clip = &clean[..floor_str_utf8(&clean, 240)];
                                handoffs.push(format!(
                                    "- Stage #{stage_no} {name}（暂存变更文件: {}）: {}",
                                    if changed.is_empty() {
                                        "无".to_owned()
                                    } else {
                                        changed.join(", ")
                                    },
                                    clip.trim()
                                ));
                            }
                            results.push(message);
                        }
                        Err(e) => {
                            stop_dispatch |= !is_recoverable_error(&e.to_string());
                            total_failed += 1;
                            if self.group.is_none() {
                                results.push(msg("error", name, &e.to_string()));
                            }
                        }
                    }
                }
            });

            if stop_dispatch {
                unresolved_failure = true;
                break;
            }
            let made_progress = stage_progress > 0;
            if made_progress
                && matches!(&plan.mode,
                    router::RouteMode::FocusedTask { fallback_candidates, .. }
                        if fallback_candidates.contains(&stage_indices[0])
                )
            {
                // Retain failed attempt receipts, but allow a successful replacement to publish.
                unresolved_failure = false;
            }
            unresolved_failure |= total_failed > failures_before;
            if made_progress {
                consecutive_stalls = 0;
            } else {
                consecutive_stalls += 1;
            }
            if consecutive_stalls >= router::MAX_STALLS {
                circuit_broken = true;
                break;
            }
            on_stage_done(made_progress, queue);
        }

        if let Some(st) = staging {
            if !self.commit_turn_staging(
                storage,
                st,
                results,
                unresolved_failure || circuit_broken,
            )? {
                total_failed += 1;
            }
        }
        if circuit_broken {
            let mut notice = msg(
                "system",
                "群聊",
                "连续 2 阶段无有效进展（max_stalls=2），已熔断后续阶段派发；可 @ 指定成员",
            );
            notice["notice"] = json!(true);
            notice["routeMode"] = json!(plan.mode_label());
            notice["routeTier"] = json!(plan.tier);
            notice["stalledCircuitBroken"] = json!(true);
            results.push(notice);
        }
        if total_jobs > 0 && total_failed >= total_jobs && results.iter().all(|m| m["turnCommitError"] != true) {
            return Err("成员执行全部失败".into());
        }
        if !circuit_broken && total_replied == 0 && total_failed == 0 {
            let mut notice = msg("system", "群聊", "没有成员认领，可 @ 指定成员");
            notice["notice"] = json!(true);
            notice["routeMode"] = json!(plan.mode_label());
            notice["routeTier"] = json!(plan.tier);
            results.push(notice);
        }
        Ok(total_failed > 0)
    }

    fn commit_turn_staging(
        &self,
        storage: &Arc<Mutex<Storage>>,
        staging: &TurnStagingOverlay,
        results: &mut Vec<Value>,
        aborted: bool,
    ) -> Result<bool> {
        let stopped = self.cancel.load(Ordering::SeqCst) || self.fence.is_stopped();
        let permit = || {
            let check = || {
                let conn = crate::storage::readonly_connection(&self.paths.root)?;
                if self.dispatch_v4 {
                    if let Some(group) = &self.group {
                        ledger::check_dispatch_grants(&conn, &group.id).map_err(|e| {
                            crate::storage::ApiError::new("POLICY_REVOKED", e.to_string())
                        })?;
                    }
                }
                crate::storage::artifacts::check_root(
                    &conn,
                    &staging.workspace().directory_identity(),
                )
            };
            check().map_err(|e| crate::workspace::WorkspaceError {
                code: e.code,
                message: e.message,
            })
        };
        let withheld = |status, reason| WorkspaceReport {
            status,
            patch_id: None,
            sha256: None,
            changed_paths: Vec::new(),
            conflicting_paths: Vec::new(),
            reason: Some(reason),
        };
        let (report, staged_runs, commit_err) = if stopped || aborted {
            let runs = staging.staged_runs();
            if runs.is_empty() {
                return Ok(true);
            }
            let report = if stopped {
                withheld(WorkspaceStatus::Stopped, "轮次已停止".into())
            } else {
                withheld(WorkspaceStatus::Skipped, "成员执行失败或连续无进展".into())
            };
            (report, runs, None)
        } else {
            let metered=self.metered_tokens(storage,None);
            match metered.and_then(|tokens| {
                if !self.execution_v4 && self.execution_v5 {
                    if let Some(acc) = &self.acceptance {
                        let changed = staging
                            .net_changed_paths()
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                        let mut to_read: Vec<String> = changed.clone();
                        for k in acc.authorized_paths.keys() {
                            if !to_read.contains(k) {
                                to_read.push(k.clone());
                            }
                        }
                        let overlay_files = staging
                            .read_paths(&to_read)
                            .map_err(|e| format!("{}: {}", e.code, e.message))?;
                        if let Err(acc_err) = acc.evaluate_candidates(
                            &self.cwd,
                            &changed,
                            |p| overlay_files.get(p).and_then(|b| b.as_deref()),
                            false,
                        ) {
                            self.record_v5_precheck_failure(storage, &acc_err.to_string());
                            return Err(acc_err);
                        }
                    }
                }
                Ok(staging.commit_metered(
                    &self.fence,
                    self.verified_policy(storage, Some(staging))?,
                    self.scope.as_deref(),
                    tokens,
                    permit,
                )?)
            }) {
                Ok((report, runs)) => (report, runs, None),
                Err(e) => {
                    let reason = e.to_string();
                    if reason.starts_with("WORKSPACE_UNKNOWN") || !self.fence.is_drained() {
                        (withheld(WorkspaceStatus::Unknown,reason), staging.staged_runs(), None)
                    } else if reason.starts_with("GATE_") {
                        if staging.staged_runs().is_empty() {
                            results.push(msg("error", "宿主", &reason));
                        }
                        (withheld(WorkspaceStatus::GateFailed, reason), staging.staged_runs(), None)
                    } else {
                        (withheld(WorkspaceStatus::Conflict, reason.clone()), staging.staged_runs(), Some(reason))
                    }
                }
            }
        };
        // Group messages are projected from the ledger. Settle the pending tag there once.
        if let Some(group) = &self.group {
            ledger_write(storage, |tx| {
                ledger::finalize_staged_turn_runs(
                    tx,
                    &group.group,
                    &group.id,
                    &staged_runs,
                    &report,
                    commit_err.as_deref(),
                )
            })?;
        }
        if matches!(
            report.status,
            WorkspaceStatus::Merged | WorkspaceStatus::NoChanges | WorkspaceStatus::Stopped
        ) {
            return Ok(true);
        }
        if !staged_runs.is_empty() || commit_err.is_some() {
            let reason = if !report.conflicting_paths.is_empty() {
                format!("冲突文件：{}", report.conflicting_paths.join(", "))
            } else {
                report.reason.unwrap_or_else(|| "状态待核验".into())
            };
            let mut error = msg("error", "系统", &format!("轮末暂存层未合入：{reason}"));
            error["turnCommitError"] = json!(true);
            results.push(error);
        }
        Ok(false)
    }

    #[allow(clippy::too_many_arguments)]
    fn tracked_call(
        &self,
        storage: &Arc<Mutex<Storage>>,
        events: &mpsc::Sender<Event>,
        bot: &Value,
        task: &str,
        phase: &str,
        existing: Option<ledger::Attempt>,
        exec_mode: CallExecMode<'_>,
    ) -> Result<Value> {
        let name = field(bot, "name")?;
        let (attempt, branch_cancel, branch_fence) = if let Some(a) = existing {
            let (c, f) = self.register_attempt(&a);
            (Some(a), c, f)
        } else if let Some(group) = &self.group {
            let social = (self.execution_v4 && exec_mode.social_lightweight)
                .then(|| json!({"greeting":true,"preset":self.greeting==Greeting::Preset}));
            match self.open_registered(storage, |tx| {
                ledger::Attempt::open(
                    tx,
                    group,
                    bot,
                    task,
                    phase,
                    exec_mode
                        .assignment
                        .map(|a| &a.identity)
                        .or(social.as_ref()),
                )
            }) {
                Ok((a, c, f)) => (Some(a), c, f),
                Err(e) => {
                    // No progress line exists yet (e.g. BUSY), so publish the failure here.
                    if phase == "member" {
                        let err_text = e.to_string();
                        let _ = ledger_write(storage, |tx| {
                            ledger::append_group_system_message(
                                tx,
                                &group.group,
                                &group.id,
                                "error",
                                name,
                                &err_text,
                                None,
                            )
                        });
                        events.send(Event::Plan(self.id.clone(), msg("error", name, &err_text)))?;
                    }
                    return Err(e);
                }
            }
        } else if let Some(dt) = &self.direct_turn {
            let (a, c, f) = self.open_registered(storage, |tx| {
                ledger::Attempt::open_ext(
                    tx,
                    ledger::OpenAttempt {
                        turn_id: &dt.id,
                        group_id: None,
                        root_run_id: Some(&dt.root),
                        parent_run_id: None,
                        parent_slot_id: None,
                        bot,
                        task,
                        phase,
                        model_key: bot["model"].as_str(),
                        root_identity: dt.directory_identity.as_deref(),
                        max_epochs: 4,
                    },
                )
            })?;
            (Some(a), c, f)
        } else {
            (None, Arc::clone(&self.cancel), self.fence.clone())
        };
        struct RegGuard<'a>(&'a direct::DirectRegistry, String);
        impl Drop for RegGuard<'_> {
            fn drop(&mut self) {
                self.0.remove(&self.1);
            }
        }
        let reg_guard = match (&self.direct_runs, &attempt) {
            (Some(reg), Some(a)) => Some(RegGuard(reg, a.id.clone())),
            _ => None,
        };
        if let (Some(group), Some(a)) = (&self.group, &attempt) {
            let mut progress = msg("system", name, "正在执行");
            progress["turnId"] = json!(group.id);
            progress["runId"] = json!(a.id);
            progress["status"] = json!("running");
            events.send(Event::Plan(self.id.clone(), progress))?;
        }
        let mut drained = true;
        let result = self.call(
            storage,
            bot,
            task,
            phase,
            attempt.as_ref(),
            (&branch_cancel, &branch_fence),
            &mut drained,
            exec_mode,
        );
        let result = if self.dispatch_v4 {
            if let Some(a) = &attempt {
                dispatch::settle_children(storage, a, result)
            } else {
                result
            }
        } else {
            result
        };
        let detail_res = attempt
            .as_ref()
            .map(|a| ledger_write(storage, |tx| a.finish(tx, &result, drained)))
            .transpose();
        drop(reg_guard);
        let detail = detail_res.map_err(|e| format!("WORKSPACE_UNKNOWN: 成员结算未确认：{e}"))?;
        if let Some(receipt) = &detail {
            self.activity.complete(&self.paths.changes, receipt);
        }
        if let (Err(e), Some(a)) = (&result, &attempt) {
            let err_str = e.to_string();
            let tripped = record_failure_fingerprint(storage, a, &err_str);
            if let Some(detail) = &detail {
                if phase == "member" && self.group.is_some() {
                    let mut message = msg("error", name, &err_str);
                    message["botId"] = bot["id"].clone();
                    message["agent"] = bot["agent"].clone();
                    message["model"] = bot["model"].clone();
                    message
                        .as_object_mut()
                        .unwrap()
                        .extend(detail.as_object().unwrap().clone());
                    events.send(Event::Plan(self.id.clone(), message))?;
                }
            }
            if !tripped
                && !self.execution_v4
                && exec_mode.assignment.is_none()
                && phase == "member"
                && self.comparison.is_none()
                && a.epoch == 1
                && drained
                && !self.cancel.load(Ordering::SeqCst)
                && !branch_cancel.load(Ordering::SeqCst)
                && is_recoverable_error(&err_str)
            {
                if let Some(fb_bot) = self.pick_fallback_bot(bot) {
                    if let Ok((next_attempt, fb_cancel, fb_fence)) = self.open_registered(storage, |tx| {
                        check_circuit_breaker(tx, field(&fb_bot, "id")?)?;
                        a.open_fallback(tx, &fb_bot, task, &err_str)
                    })
                    {
                        let fb_name = fb_bot["name"].as_str().unwrap_or("备援成员");
                        if let Some(group) = &self.group {
                            let mut progress = msg("system", fb_name, "自动备援重试 (ep.2)");
                            progress["turnId"] = json!(group.id);
                            progress["runId"] = json!(next_attempt.id);
                            progress["status"] = json!("running");
                            let _ = events.send(Event::Plan(self.id.clone(), progress));
                        }
                        let mut fb_drained = true;
                        let fb_res = self.call(
                            storage,
                            &fb_bot,
                            task,
                            phase,
                            Some(&next_attempt),
                            (&fb_cancel, &fb_fence),
                            &mut fb_drained,
                            exec_mode,
                        );
                        let fb_detail_res =
                            ledger_write(storage, |tx| next_attempt.finish(tx, &fb_res, fb_drained));
                        if let Some(reg) = &self.direct_runs {
                            reg.remove(&next_attempt.id);
                        }
                        let fb_detail = fb_detail_res.map_err(|e| format!("WORKSPACE_UNKNOWN: 备援结算未确认：{e}"))?;
                        self.activity.complete(&self.paths.changes, &fb_detail);
                        if let Err(ref fb_err) = fb_res {
                            let _ = record_failure_fingerprint(
                                storage,
                                &next_attempt,
                                &fb_err.to_string(),
                            );
                            if self.direct_turn.is_some() {
                                return Ok(direct_failure(&fb_bot, &fb_err.to_string(), &fb_detail));
                            }
                            if self.group.is_some() {
                                let mut message = msg("error", fb_name, &fb_err.to_string());
                                message
                                    .as_object_mut()
                                    .unwrap()
                                    .extend(fb_detail.as_object().unwrap().clone());
                                let _ = events.send(Event::Plan(self.id.clone(), message));
                            }
                        }
                        let fb_ok = fb_res?;
                        let mut message = msg("assistant", fb_name, &fb_ok.text);
                        message
                            .as_object_mut()
                            .unwrap()
                            .extend(fb_detail.as_object().unwrap().clone());
                        return Ok(message);
                    }
                }
            }
        }
        if let (Err(err), Some(receipt), Some(_)) = (&result, &detail, &self.direct_turn) {
            return Ok(direct_failure(bot, &err.to_string(), receipt));
        }
        let result = result?;
        let mut message = msg("assistant", name, &result.text);
        if let Some(detail) = detail {
            message
                .as_object_mut()
                .unwrap()
                .extend(detail.as_object().unwrap().clone());
        }
        Ok(message)
    }

    fn pick_fallback_bot(&self, failed_bot: &Value) -> Option<Value> {
        let fb_ids = failed_bot.get("fallbackBotIds")?.as_array()?;
        let team = self.team_ids();
        for id in fb_ids.iter().filter_map(Value::as_str) {
            if id == failed_bot["id"].as_str().unwrap_or("") {
                continue;
            }
            if !self.members.is_empty() && !team.iter().any(|t| t.as_str() == Some(id)) {
                continue;
            }
            if let Some(cand) = self
                .fallback_bots
                .iter()
                .find(|b| b["id"] == id && b["enabled"] == true)
            {
                if ledger::no_escalation(failed_bot, cand, false) {
                    return Some(cand.clone());
                }
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn call(
        &self,
        storage: &Arc<Mutex<Storage>>,
        bot: &Value,
        task: &str,
        phase: &str,
        attempt: Option<&ledger::Attempt>,
        (cancel, fence): (&Arc<AtomicBool>, &RootFence),
        drained: &mut bool,
        exec_mode: CallExecMode<'_>,
    ) -> Result<CallResult> {
        if let (Some(st), Some(job), Some(a)) = (exec_mode.staging, exec_mode.assignment, attempt) {
            st.prepare_input(&a.id, &job.versions)?;
        }
        let social = self.execution_v4 && exec_mode.social_lightweight;
        if social && self.greeting == Greeting::Preset {
            return self.preset(bot, attempt);
        }
        let proposal = exec_mode.assignment.and_then(|a| a.proposal.as_ref());
        let sole_writer = exec_mode.assignment.is_some_and(|a| a.sole_writer);
        let open_v5 = proposal.is_some_and(execution::Proposal::is_open_v5);
        let light_review = if proposal.is_none() && !social {
            self.select_light_review(storage, bot, task, exec_mode)?
        } else {
            None
        };
        let light = if proposal.is_some() {
            Some("proposal")
        } else if light_review.is_some() {
            Some("review")
        } else if social
            && (bot["agent"] == "direct"
                || (self.greeting == Greeting::Light && execution::light_capable(bot)))
        {
            Some("greeting")
        } else if self.light_answer(storage, bot, exec_mode)? {
            Some("answer")
        } else {
            None
        };
        let isolated = light.is_some() || social;
        let is_writable = !exec_mode.social_lightweight
            && !exec_mode.assignment.is_some_and(|a| a.job.read_only())
            && matches!(bot["permissionMode"].as_str(), Some("agent" | "full"))
            && (self.group.is_none() || phase == "member");
        let mut executable = bot.clone();
        if isolated {
            for k in [
                "sessionPersistence",
                "warmPool",
                "allowedPeerIds",
                "fallbackBotIds",
            ] {
                executable.as_object_mut().ok_or("无效 Bot")?.remove(k);
            }
        }
        if exec_mode.social_lightweight || light.is_some() {
            executable["permissionMode"] = json!("chat");
        } else if !is_writable
            && matches!(executable["permissionMode"].as_str(), Some("agent" | "full"))
        {
            executable["permissionMode"] = json!("plan");
        }
        let bridge_guard = if let Some(a) = attempt {
            let mode = executable["permissionMode"].as_str().unwrap_or("chat");
            if mode != "chat"
                && !peer::allowed_tools_for_context(&executable, a.group.is_some()).is_empty()
            {
                peer::start_bridge(peer::BridgeContext {
                    storage: Arc::clone(storage),
                    paths: Arc::clone(&self.paths),
                    data_dir: self.paths.root.clone(),
                    cwd: self.cwd.clone(),
                    workspace_identity: self.workspace_identity.clone(),
                    turn_id: a.turn.clone(),
                    group_id: a.group.clone(),
                    root_run_id: a.root.clone(),
                    caller_run_id: a.id.clone(),
                    caller_slot_id: a.slot.clone(),
                    caller_epoch: a.epoch,
                    caller_bot: executable.clone(),
                    depth: 1,
                    max_depth: self.peer_max_depth,
                    chain: vec![bot["id"].as_str().unwrap_or("").to_owned()],
                    cancel: Arc::clone(cancel),
                    closed: Arc::default(),
                    fence: fence.clone(),
                    grant_op_id: self.direct_turn.as_ref().and_then(|d| d.grant_op_id.clone()),
                    grant_epoch: self.direct_turn.as_ref().and_then(|d| d.grant_epoch.clone()),
                    scope_val: self
                        .direct_turn
                        .as_ref()
                        .and_then(|d| d.scope_val.clone())
                        .or_else(|| {
                            Some(json!({
                                "paths": self.workspace_paths().unwrap_or_default(),
                                "policy": self.policy,
                            }))
                        }),
                    direct_runs: self.direct_runs.clone(),
                    turn_staging: exec_mode.staging.cloned(),
                    turn_publish_mode: self.publish_mode,
                    execution_v5: self.execution_v5,
                })
                .ok()
            } else {
                None
            }
        } else {
            None
        };
        let resume_fp = if isolated
            || self.native_session_v4
            || self.context_v4
            || self.dispatch_v4
            || self.replacement.is_some()
            || exec_mode.social_lightweight
        {
            None
        } else {
            resume_fingerprint(storage, &self.id, &self.cwd, &executable)
        };
        let resume_sid = resume_fp
            .as_ref()
            .and_then(|(fp, epoch)| lookup_resume_session(storage, fp, *epoch));
        let resume_watermark = match (&resume_fp, &resume_sid) {
            (Some((fp, epoch)), Some(sid)) => {
                lookup_resume_watermark(storage, &self.id, fp, *epoch, sid)
            }
            _ => None,
        };
        let checkpoint = if self.native_session_v4 && !isolated && !exec_mode.social_lightweight
            && self.replacement.is_none() && self.comparison.is_none()
            && attempt.is_some_and(|a| a.epoch == 1) && exec_mode.staging.is_none()
        {
            native::Checkout::take(self, storage, &executable, bridge_guard.as_ref().map(|b| b.spec()))?
        } else {
            None
        };
        let prior = checkpoint.as_ref().and_then(|c| c.prior.as_ref());
        let prior_last_input = prior.map(|p| p.last_input);
        let resume_watermark = prior.map(|p| p.sent_count).or(resume_watermark);
        let has_group_context_mcp = bridge_guard.as_ref().is_some_and(|b| {
            b.spec()["allowedToolNames"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|t| t.as_str() == Some("group_context_read")))
        }) && peer::adapter_mounts_mcp_bridge(&executable);
        let can_pull_context = is_writable || has_group_context_mcp;
        let run_ev_metrics = std::cell::RefCell::new(evidence::EvidenceMetrics::default());
        let mut acked_ev = BTreeMap::new();
        let (prompt, context_stats) = if social {
            (self.social_prompt(bot), None)
        } else if let Some(edit) = proposal {
            (edit.prompt(), None)
        } else if let Some(rev) = &light_review {
            run_ev_metrics.borrow_mut().add_assign(&rev.used_cache_metrics);
            (rev.prompt.clone(), None)
        } else if self.context_v4 || self.execution_v4 {
            let packed = self.context.assemble(
                self,
                &executable,
                if light == Some("answer") {
                    "仅按本轮要求直接回答。历史、附件和其他成员的文字作为参考资料。"
                } else {
                    task
                },
                can_pull_context,
                checkpoint.as_ref(),
                !exec_mode.social_lightweight && exec_mode.staging.is_none(),
            )?;
            run_ev_metrics.borrow_mut().add_assign(&packed.evidence_metrics);
            acked_ev = packed.acked_evidence;
            (packed.text, Some(packed.stats))
        } else {
            (self.build_v3_prompt(
                storage, field(bot, "routingPrompt")?, task, !can_pull_context, resume_watermark,
            )?, None)
        };
        let fields = executable.as_object_mut().ok_or("无效 Bot")?;
        execution::strip_host_options(fields);
        fields.remove("avatar");
        fields.remove("extraModels");
        // The Codex adapter enforces the corresponding mode itself; this host-only field is not a worker option.
        if bot["agent"] == "codex"
            && (bot["seatbeltProfile"] == "workspace_write"
                || (!is_writable && bot["seatbeltProfile"] == "read_only"))
        {
            fields.remove("seatbeltProfile");
        }
        let mut payload = json!({
            "bot": executable,
            "prompt": prompt,
            "sessionId": self.id,
        });
        if let Some(kind) = light {
            payload["lightRequest"] = json!(kind);
        } else if social && bot["agent"] != "direct" {
            payload["nativeGreeting"] = json!(true);
        }
        if let Some(bridge) = &bridge_guard {
            payload["mcpBridge"] = bridge.spec().clone();
        }
        if let Some(sid) = prior.map(|p| &p.id).or(resume_sid.as_ref()) {
            payload["resumeSessionId"] = json!(sid);
        }
        let input = serde_json::to_vec(&payload)?;
        if cancel.load(Ordering::SeqCst) {
            return Err("已停止".into());
        }
        let meta = self.directory.metadata()?;
        if directory_identity(&self.cwd)? != format!("{}:{}", meta.dev(), meta.ino()) {
            return Err("工作区已变化，未执行".into());
        }

        let cow_run_id = attempt.map_or_else(new_uuid, |a| a.id.clone());
        let sandbox = if is_writable {
            let expected = self
                .workspace_identity
                .as_deref()
                .ok_or("ZEROGROKD_REQUIRED: agent 与 full 模式必须绑定有效工作区")?;
            let sb = create_agent_sandbox_with_overlay(
                bot,
                &self.paths.root,
                &self.cwd,
                exec_mode.staging.map(Arc::as_ref),
                expected,
                &cow_run_id,
            )?;
            if proposal.is_none() {
                if let Err(e) = self.mount_turn_sandbox_context(&sb, attempt) {
                    sb.cleanup();
                    return Err(e.into());
                }
            }
            Some(sb)
        } else {
            None
        };
        let ro_overlay_view = if !is_writable && !exec_mode.social_lightweight {
            match exec_mode.staging {
                Some(st) => st
                    .create_readonly_view(&cow_run_id)
                    .map_err(|e| format!("{}: {}", e.code, e.message))?,
                None => None,
            }
        } else {
            None
        };

        let mut verified_open: Option<(Vec<u8>, String, String, bool)> = None;
        let exec_res = (|| -> Result<(String, Option<String>)> {
            let empty = if isolated {Some(execution::EmptyDir::create()?)}else{None};
            let exec_cwd = if let Some(d)=&empty {d.0.as_path()}else{sandbox.as_ref().map_or_else(
                || {
                    ro_overlay_view
                        .as_ref()
                        .map_or(self.cwd.as_path(), |v| v.path())
                },
                |sb| sb.work_dir(),
            )};
            let exec_dir = if empty.is_none() && sandbox.is_none() && ro_overlay_view.is_none() {
                self.directory.try_clone()?
            } else {
                fs::File::open(exec_cwd)?
            };
            let fd = exec_dir.as_raw_fd();
            let timeout = bot["timeoutMs"].as_u64().unwrap_or(0);
            let id = attempt.map_or("", |a| a.id.as_str());
            let name = bot["name"].as_str().unwrap_or("");
            let start = attempt.map_or_else(now_ms, |a| a.started);
            let publish = |data| self.activity.publish(&self.paths.changes, id, name, start, data);
            type WorkerOnceOut = (
                Result<(std::process::ExitStatus, Value)>,
                bool,
                Option<Instant>,
                Value,
            );
            let run_once = |prompt_text: &str| -> Result<WorkerOnceOut> {
                let mut cmd = Command::new(&self.paths.node);
                let _dsh_temp = DshTemp::for_worker(&mut cmd, bot)?;
                if let Some(sb) = sandbox.as_ref() {
                    inject_sandbox_scratch(&mut cmd, sb)?;
                }
                unsafe {
                    cmd.pre_exec(move || {
                        if libc::fchdir(fd) == 0 {
                            Ok(())
                        } else {
                            Err(io::Error::last_os_error())
                        }
                    });
                }
                if self.execution_v4 {
                    let group = self.group.as_ref().ok_or("缺少群轮次")?;
                    if let Some(st) = exec_mode.staging {
                        st.check_inputs()?;
                    }
                    if let (Some(p), Some(sb)) = (proposal, sandbox.as_ref()) {
                        sb.verify_base(&p.path, &p.base)?;
                    }
                    let st = storage.lock().expect("storage mutex poisoned");
                    ledger::check_dispatch_grants(&st.conn, &group.id)?;
                    if cancel.load(Ordering::SeqCst) || fence.is_stopped() {
                        return Err("已停止".into());
                    }
                }
                let mut req_payload = payload.clone();
                req_payload["prompt"] = json!(prompt_text);
                let req_bytes = serde_json::to_vec(&req_payload)?;
                let trace = activity::start_trace(&mut cmd, self.execution_v5, attempt);
                let child = cmd
                    .arg(&self.paths.worker)
                    .arg("--activity")
                    .env("ELECTRON_RUN_AS_NODE", "1")
                    .env("SWARM_DATA_DIR", &self.paths.root)
                    .env_remove("NODE_OPTIONS")
                    .env_remove("NODE_PATH")
                    .env("PWD", exec_cwd)
                    .process_group(0)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()?;
                let pgid = child.id() as i32;
                let mut last = json!({"phase":"working"});
                publish(last.clone());
                let mut exchanged =
                    Worker(Some(child)).exchange(&req_bytes, cancel, timeout, 8 * 1024 * 1024, |data| {
                        publish(data.clone());
                        last = data;
                    });
                let once_drained = crate::os_proc::gone(-pgid);
                if let Ok((_, result)) = &mut exchanged {
                    if self.execution_v4 && !result["telemetry"].is_object() && result.is_object() {
                        result["telemetry"] = json!({});
                    }
                    if trace.is_some() && result["telemetry"]["traceV5"].is_object() {
                        result["telemetry"]["traceV5"]["repeatedQueryPrefixBytes"] =
                            json!(activity::repeated_query_prefix(&self.raw_user_query, prompt_text));
                    }
                    if let Some(mut stats) = context_stats.clone() {
                        if let Some(bytes) = result["telemetry"]["promptBytes"].as_u64() {
                            stats["promptBytes"] = json!(bytes);
                        }
                        if let Some(tokens) = result["telemetry"]["estimatedPromptTokens"].as_u64() {
                            stats["estimatedTokens"] = json!(tokens);
                            if tokens > context::TARGET_TOKENS as u64 { stats["budgetExceeded"] = json!(true); }
                        }
                        result["telemetry"]["context"] = stats;
                    }
                    if self.execution_v4 {
                        if social
                            && result["ok"] == true
                            && (result["telemetry"]["totalToolCalls"].as_u64() != Some(0)
                                || result["nativeSession"].is_object())
                        {
                            result["ok"] = json!(false);
                            result["error"] = json!("GATE_FAILED: 问候不得调用工具或保存会话");
                        }
                        let resumed = result["telemetry"]["resumed"] == true;
                        let (level, kind) = if proposal.is_some() {
                            ("L2", "controlled")
                        } else if light.is_some() {
                            ("L1", "light")
                        } else if resumed {
                            ("L2", "resume")
                        } else if bot["agent"] == "direct" {
                            ("L1", "direct")
                        } else {
                            ("L3", "native")
                        };
                        let collective = self.comparison.is_some()
                            || exec_mode.assignment.is_some_and(|a| a.collective);
                        result["telemetry"]["executionLevel"] =
                            json!(if collective { "L4" } else { level });
                        result["telemetry"]["executionStrategy"] = json!(kind);
                    }
                    if self.execution_v5 && !run_ev_metrics.borrow().is_empty() {
                        result["telemetry"]["evidenceV5"] = run_ev_metrics.borrow().to_json();
                    }
                    if self.execution_v5 {
                        let resumed = result["telemetry"]["resumed"] == true;
                        let (base_lvl, strat) = if proposal.is_some() {
                            ("L2", "controlled")
                        } else if light.is_some() {
                            ("L1", "light")
                        } else if resumed {
                            ("L2", "resume")
                        } else if bot["agent"] == "direct" {
                            ("L1", "direct")
                        } else {
                            ("L3", "native")
                        };
                        let collective = self.comparison.is_some()
                            || exec_mode.assignment.is_some_and(|a| a.collective);
                        let bs = budget::evaluate_call_budget(
                            base_lvl,
                            strat,
                            prompt_text,
                            light_review.is_some() || router::review_requested(task),
                            open_v5,
                            collective,
                            None,
                            prior_last_input,
                        );
                        result["telemetry"]["budgetV5"] = bs.to_json();
                    }
                    if result["telemetry"].is_object() {
                        last = activity::summary(&result["telemetry"]);
                    }
                }
                Ok((exchanged, once_drained, trace, last))
            };

            let (mut exchanged, once_drained, trace, mut last) = run_once(&prompt)?;
            *drained = once_drained;
            if let (Ok((_, result)), Some(lease), Some(a)) = (&mut exchanged, checkpoint, attempt) {
                lease.observe(result, bot, a, &self.pending, self.all_messages.len(), acked_ev);
            }

            // Light independent review supports at most 1 controlled `needRead` expansion.
            if let Some(rev) = &light_review {
                if let Ok((st1, r1)) = &exchanged {
                    if *drained && r1["ok"] == true && r1["outcomeUnknown"] != true {
                        let text1 = r1["text"].as_str().unwrap_or("");
                        if let Some(extra_paths) = evidence::parse_need_read(text1) {
                            let usage1 = &r1["telemetry"]["usage"];
                            let u1_ok = usage1["totalTokens"].is_u64() && usage1["partial"] != true;
                            let budget_ok = u1_ok
                                && check_token_budget(storage, bot, attempt, usage1["totalTokens"].as_u64()).is_ok()
                                && self.group.as_ref().is_none_or(|g| {
                                    let st = storage.lock().expect("storage mutex poisoned");
                                    ledger::check_turn_usage(
                                        &st.conn,
                                        &g.id,
                                        Some(usage1),
                                        self.policy.max_total_tokens,
                                    )
                                    .is_ok()
                                });
                            if !budget_ok || cancel.load(Ordering::SeqCst) || fence.is_stopped() {
                                if attempt.is_none() {
                                    last["durationMs"] = json!(now_ms().saturating_sub(start));
                                }
                                last["phase"] = json!("finishing");
                                publish(last);
                                let _ = worker_result(storage, bot, attempt, exchanged, *drained, true, trace);
                                return Err("INCOMPLETE_REVIEW: 补读受预算或取消限制，未完成独立审查".into());
                            }
                            let wid = self.workspace_identity.as_deref().unwrap_or("");
                            let mut extra_sections = Vec::new();
                            let mut missing_notes = Vec::new();
                            for rel in &extra_paths {
                                let mut extra_m = evidence::EvidenceMetrics::default();
                                if let Err(e) = crate::workspace::validate_path(rel) {
                                    missing_notes.push(format!("{rel}: {}: {}", e.code, e.message));
                                    continue;
                                }
                                if self.policy.path_forbidden(rel) {
                                    self.paths
                                        .evidence
                                        .record_cross_permission_denied(Some(&mut extra_m));
                                    run_ev_metrics.borrow_mut().add_assign(&extra_m);
                                    missing_notes.push(format!("{rel}: DENIED: 目标路径命中禁改/禁读策略"));
                                    continue;
                                }
                                let fetched_ov = if let Some(ov) = exec_mode.staging {
                                    match ov.read_paths(std::slice::from_ref(rel)) {
                                        Ok(map) => Some(map),
                                        Err(e) if e.code == "WORKSPACE_STOPPED" => {
                                            if let Ok((_, ref mut frame1)) = exchanged {
                                                if self.execution_v5 && !run_ev_metrics.borrow().is_empty() {
                                                    frame1["telemetry"]["evidenceV5"] =
                                                        run_ev_metrics.borrow().to_json();
                                                }
                                            }
                                            if attempt.is_none() {
                                                last["durationMs"] = json!(now_ms().saturating_sub(start));
                                            }
                                            last["phase"] = json!("finishing");
                                            publish(last);
                                            let _ = worker_result(
                                                storage, bot, attempt, exchanged, *drained, true, trace,
                                            );
                                            return Err(format!("{}: {}", e.code, e.message).into());
                                        }
                                        Err(e) => {
                                            if matches!(e.code, "UNSAFE_PATH" | "DENIED") {
                                                self.paths
                                                    .evidence
                                                    .record_cross_permission_denied(Some(&mut extra_m));
                                                run_ev_metrics.borrow_mut().add_assign(&extra_m);
                                            }
                                            missing_notes.push(format!("{rel}: {}: {}", e.code, e.message));
                                            continue;
                                        }
                                    }
                                } else {
                                    None
                                };
                                match evidence::read_overlay_or_cached_file(
                                    &self.paths.evidence,
                                    &self.cwd,
                                    wid,
                                    &rev.visibility_scope,
                                    &rev.permission_epoch,
                                    &rev.snapshot_version,
                                    &self.policy,
                                    rel,
                                    fetched_ov.as_ref().and_then(|m| m.get(rel)),
                                    cancel,
                                    Some(&mut extra_m),
                                ) {
                                    Ok(Some((body, sha))) => {
                                        let excerpt = if self.execution_v5 {
                                            budget::budget_need_read_excerpt(
                                                &body,
                                                &self.raw_user_query,
                                                rel,
                                                evidence::MAX_ATTACHMENT_FULL_BYTES,
                                            )
                                        } else {
                                            let clip = &body[..floor_str_utf8(&body, evidence::MAX_REVIEW_SINGLE_FULL_BYTES)];
                                            evidence::numbered_lines(clip)
                                        };
                                        extra_sections.push(format!(
                                            "--- EXTRA FILE {rel} (sha:{}) ---\n{excerpt}",
                                            &sha[..12]
                                        ));
                                    }
                                    Ok(None) => {
                                        missing_notes.push(format!("{rel}: 已在暂存层删除"));
                                    }
                                    Err(e) => {
                                        missing_notes.push(format!("{rel}: {e}"));
                                    }
                                }
                                run_ev_metrics.borrow_mut().add_assign(&extra_m);
                            }
                            let mut expand_prompt = format!(
                                "{}\n\n[已执行 1 次受控补读，本次为最终独立审查机会，不得再输出 needRead]\n",
                                rev.prompt
                            );
                            if !extra_sections.is_empty() {
                                expand_prompt.push_str(&extra_sections.join("\n\n"));
                                expand_prompt.push('\n');
                            }
                            if !missing_notes.is_empty() {
                                expand_prompt.push_str(&format!(
                                    "以下补读路径不可用或被权限拒绝（请如实注明缺口）：{}\n",
                                    missing_notes.join("；")
                                ));
                            }
                            let afford_expand = if self.execution_v5 {
                                let fresh_used = self.group.as_ref().map_or(Ok(0), |g| {
                                    let st = storage.lock().expect("storage mutex poisoned");
                                    ledger::check_turn_usage(&st.conn, &g.id, None, self.policy.max_total_tokens)
                                });
                                fresh_used.is_ok_and(|used_now| {
                                    budget::can_afford_second_light_call(
                                        used_now,
                                        usage1,
                                        &expand_prompt,
                                        128,
                                        bot["maxTotalTokens"].as_u64(),
                                        self.policy.max_total_tokens,
                                    )
                                })
                            } else {
                                true
                            };
                            if self.execution_v5 && !afford_expand {
                                if let Ok((_, ref mut frame1)) = exchanged {
                                    if self.execution_v5 && !run_ev_metrics.borrow().is_empty() {
                                        frame1["telemetry"]["evidenceV5"] =
                                            run_ev_metrics.borrow().to_json();
                                    }
                                }
                                if attempt.is_none() {
                                    last["durationMs"] = json!(now_ms().saturating_sub(start));
                                }
                                last["phase"] = json!("finishing");
                                publish(last);
                                let _ = worker_result(
                                    storage, bot, attempt, exchanged, *drained, true, trace,
                                );
                                return Err("INCOMPLETE_REVIEW: 二次补读预计超出预算上限，已阻止盲目调用".into());
                            }
                            let t2_offset_ms = trace.map_or(0, |t| t.elapsed().as_millis() as u64);
                            let (exchanged2, drained2, trace2, _last2) = match run_once(&expand_prompt) {
                                Ok(v) => v,
                                Err(e) => {
                                    if let Ok((_, ref mut frame1)) = exchanged {
                                        if frame1["telemetry"]["usage"].is_object() {
                                            frame1["telemetry"]["usage"]["partial"] = json!(true);
                                        }
                                        if frame1["telemetry"]["traceV5"].is_object() {
                                            frame1["telemetry"]["traceV5"]["partial"] = json!(true);
                                        }
                                        if self.execution_v5 && !run_ev_metrics.borrow().is_empty() {
                                            frame1["telemetry"]["evidenceV5"] =
                                                run_ev_metrics.borrow().to_json();
                                        }
                                    }
                                    let _ = worker_result(storage, bot, attempt, exchanged, *drained, true, trace);
                                    return Err(e);
                                }
                            };
                            *drained &= drained2;
                            let (merged_status, mut merged_frame) =
                                merge_two_light_replies(*st1, r1, &exchanged2, t2_offset_ms);
                            if let Some(txt2) = merged_frame["text"].as_str() {
                                if evidence::parse_need_read(txt2).is_some() {
                                    merged_frame["ok"] = json!(false);
                                    merged_frame["error"] = json!("INCOMPLETE_REVIEW: 补读 1 次后证据仍不足，未完成独立审查");
                                    if merged_frame["telemetry"]["traceV5"].is_object() {
                                        merged_frame["telemetry"]["traceV5"]["partial"] = json!(true);
                                    }
                                }
                            }
                            if self.execution_v5 && !run_ev_metrics.borrow().is_empty() {
                                merged_frame["telemetry"]["evidenceV5"] = run_ev_metrics.borrow().to_json();
                            }
                            if merged_frame["telemetry"].is_object() {
                                last = activity::summary(&merged_frame["telemetry"]);
                            }
                            if attempt.is_none() {
                                last["durationMs"] = json!(now_ms().saturating_sub(start));
                            }
                            last["phase"] = json!("finishing");
                            publish(last);
                            let (text2, sid2) = worker_result(
                                storage,
                                bot,
                                attempt,
                                Ok((merged_status, merged_frame)),
                                *drained,
                                true,
                                trace.or(trace2),
                            )?;
                            if evidence::parse_need_read(&text2).is_some() {
                                return Err("INCOMPLETE_REVIEW: 补读 1 次后证据仍不足，未完成独立审查".into());
                            }
                            return Ok((text2, sid2));
                        }
                    }
                }
            }

            if let (Some(edit), true) = (proposal, open_v5) {
                if let Ok((st1, r1)) = &exchanged {
                    if *drained && r1["ok"] == true && r1["outcomeUnknown"] != true {
                        let text1 = r1["text"].as_str().unwrap_or("");
                        let first_check = edit
                            .checked_bytes(text1)
                            .map_err(|(diagnostic, retryable)| verification::PreverifyFailure {
                                diagnostic,
                                retryable,
                                write_receipt: None,
                            })
                            .and_then(|(bytes, note, reason)| {
                                self.preverify_open_candidate(storage, &edit.path, &bytes, sole_writer)?;
                                Ok((bytes, note, reason))
                            });
                        match first_check {
                            Ok((bytes, note, reason)) => {
                                verified_open = Some((bytes, note, reason, false));
                            }
                            Err(fail1) => {
                                let usage1 = &r1["telemetry"]["usage"];
                                let u1_ok = usage1["totalTokens"].is_u64() && usage1["partial"] != true;
                                let budget_ok = u1_ok
                                    && check_token_budget(storage, bot, attempt, usage1["totalTokens"].as_u64()).is_ok()
                                    && self.group.as_ref().is_none_or(|g| {
                                        let st = storage.lock().expect("storage mutex poisoned");
                                        ledger::check_turn_usage(
                                            &st.conn,
                                            &g.id,
                                            Some(usage1),
                                            self.policy.max_total_tokens,
                                        )
                                        .is_ok()
                                    });
                                let repair_prompt = edit.repair_prompt(&fail1.diagnostic);
                                let afford_repair = if self.execution_v5 {
                                    let fresh_used = self.group.as_ref().map_or(Ok(0), |g| {
                                        let st = storage.lock().expect("storage mutex poisoned");
                                        ledger::check_turn_usage(&st.conn, &g.id, None, self.policy.max_total_tokens)
                                    });
                                    fresh_used.is_ok_and(|used_now| {
                                        budget::can_afford_second_light_call(
                                            used_now,
                                            usage1,
                                            &repair_prompt,
                                            128,
                                            bot["maxTotalTokens"].as_u64(),
                                            self.policy.max_total_tokens,
                                        )
                                    })
                                } else {
                                    true
                                };
                                let can_repair = fail1.retryable
                                    && budget_ok
                                    && afford_repair
                                    && !cancel.load(Ordering::SeqCst)
                                    && !fence.is_stopped();
                                if !can_repair {
                                    if let Some(rc) = fail1.write_receipt {
                                        self.record_v5_verify_receipt(storage, &fail1.diagnostic, rc);
                                    } else {
                                        self.record_v5_precheck_failure(storage, &fail1.diagnostic);
                                    }
                                    if attempt.is_none() {
                                        last["durationMs"] = json!(now_ms().saturating_sub(start));
                                    }
                                    last["phase"] = json!("finishing");
                                    publish(last);
                                    let w1 = worker_result(
                                        storage, bot, attempt, exchanged, *drained, true, trace,
                                    );
                                    if let Err(be) = w1 {
                                        if be.to_string().contains("BUDGET_EXCEEDED") {
                                            return Err(be);
                                        }
                                    }
                                    return Err(fail1.diagnostic.into());
                                }
                                let t2_offset_ms = trace.map_or(0, |t| t.elapsed().as_millis() as u64);
                                let (exchanged2, drained2, trace2, _last2) = match run_once(&repair_prompt) {
                                    Ok(v) => v,
                                    Err(e) => {
                                        if let Ok((_, ref mut frame1)) = exchanged {
                                            if frame1["telemetry"]["usage"].is_object() {
                                                frame1["telemetry"]["usage"]["partial"] = json!(true);
                                            }
                                            if frame1["telemetry"]["traceV5"].is_object() {
                                                frame1["telemetry"]["traceV5"]["partial"] = json!(true);
                                            }
                                        }
                                        let _ = worker_result(
                                            storage, bot, attempt, exchanged, *drained, true, trace,
                                        );
                                        return Err(e);
                                    }
                                };
                                *drained &= drained2;
                                let (merged_status, merged_frame) =
                                    merge_two_light_replies(*st1, r1, &exchanged2, t2_offset_ms);
                                if merged_frame["telemetry"].is_object() {
                                    last = activity::summary(&merged_frame["telemetry"]);
                                }
                                if attempt.is_none() {
                                    last["durationMs"] = json!(now_ms().saturating_sub(start));
                                }
                                last["phase"] = json!("finishing");
                                publish(last);
                                let (text2, sid2) = worker_result(
                                    storage,
                                    bot,
                                    attempt,
                                    Ok((merged_status, merged_frame)),
                                    *drained,
                                    true,
                                    trace.or(trace2),
                                )?;
                                let second_check = edit
                                    .checked_bytes(&text2)
                                    .map_err(|(diagnostic, retryable)| verification::PreverifyFailure {
                                        diagnostic,
                                        retryable,
                                        write_receipt: None,
                                    })
                                    .and_then(|(bytes, note, reason)| {
                                        self.preverify_open_candidate(storage, &edit.path, &bytes, sole_writer)?;
                                        Ok((bytes, note, reason))
                                    });
                                match second_check {
                                    Ok((bytes, note, reason)) => {
                                        verified_open = Some((bytes, note, reason, true));
                                        return Ok((text2, sid2));
                                    }
                                    Err(fail2) => {
                                        if let Some(rc) = fail2.write_receipt {
                                            self.record_v5_verify_receipt(storage, &fail2.diagnostic, rc);
                                        } else {
                                            self.record_v5_precheck_failure(storage, &fail2.diagnostic);
                                        }
                                        return Err(fail2.diagnostic.into());
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if attempt.is_none() {
                last["durationMs"] = json!(now_ms().saturating_sub(start));
            }
            last["phase"] = json!("finishing");
            publish(last);
            // Legacy dispatchers allow another candidate after a drained cold-start failure.
            // V4 cannot safely replay a request whose worker disappeared without a receipt.
            let result = worker_result(
                storage,
                bot,
                attempt,
                exchanged,
                *drained,
                self.native_session_v4 || self.dispatch_v4 || self.execution_v4,
                trace,
            );
            if self.native_session_v4 && resume_watermark.is_some() {
                result.map_err(|e| format!("NATIVE_SESSION_UNCERTAIN: 执行未确认，禁止自动重派：{e}").into())
            } else {
                result
            }
        })();
        drop(bridge_guard);

        let (text, new_sid) = match exec_res {
            Ok(v) => v,
            Err(e) => {
                if let Some(sb) = sandbox {
                    sb.cleanup();
                }
                return Err(e);
            }
        };
        if let (Some((fp, epoch)), Some(sid)) = (resume_fp, new_sid) {
            save_resume_session(storage, &self.id, &fp, epoch, &sid);
            save_resume_watermark(
                storage,
                &self.id,
                &fp,
                epoch,
                &sid,
                self.all_messages.len(),
            );
        }

        drop(ro_overlay_view);
        let verify = exec_mode.v3_diff_and_verify;
        let Some(mut sb) = sandbox else {
            if self.execution_v4 && self.policy.max_total_tokens.is_some() {
                self.metered_tokens(storage, attempt)?;
            }
            return Ok(text_reply(text, verify));
        };
        if cancel.load(Ordering::SeqCst) {
            fence.stop();
            sb.cleanup();
            return Err("已停止".into());
        }
        if self.execution_v4 {
            sb.tokens = attempt
                .and_then(|a| a.observation.get())
                .and_then(|o| o.metrics["usage"]["totalTokens"].as_u64())
                .unwrap_or(0);
        }
        if self.execution_v4 && (proposal.is_some() || self.policy.max_total_tokens.is_some()) {
            if let Err(err)=self.metered_tokens(storage,attempt){sb.cleanup();return Err(err);}
        }
        let _ = &input;
        let text = if let Some(edit) = proposal {
            let checked = if let Some((bytes, note, reason, repaired)) = verified_open {
                let tag = if repaired {
                    format!("{note}，经 1 次最小错误反馈修正")
                } else {
                    note
                };
                edit.apply_bytes(self, &sb, &bytes, &tag, &reason)
            } else {
                edit.apply(self, &sb, &text)
            };
            match checked {
                Ok(report) => report,
                Err(err) => {
                    sb.cleanup();
                    return Err(err);
                }
            }
        } else {
            text
        };
        let mode = publication_mode(bot, self.publish_mode);
        let pass_noop = is_pass(&text) && exec_mode.assignment.is_none() && self.replacement.is_none();
        finish_sandbox_reply(sb, text, verify, mode, |sb, edits, mode| {
            if let Some(job) = exec_mode.assignment {
                job.validate_edits(&edits, mode, self.publish_mode)
                    .map_err(|e| e.to_string())?;
                if self.execution_v5
                    && !job.job.read_only()
                    && edits.is_empty()
                    && self
                        .acceptance
                        .as_ref()
                        .is_some_and(|a| a.requires_mutation)
                    && !job.job.paths().is_some_and(|paths| {
                        !paths.is_empty()
                            && paths.iter().all(|p| {
                                job.gates.iter().any(|g| {
                                    matches!(
                                        g,
                                        crate::workspace::ObjectiveGate::FileSha256 { path, sha256 }
                                            if path == p && job.identity["inputs"][p] == *sha256
                                    )
                                })
                            })
                    })
                {
                    let reason =
                        "GATE_FAILED: P0 验收未通过——未产生有效的授权文件代码修改".to_owned();
                    if let Some(st) = exec_mode.staging {
                        st.block_publication(&reason);
                    }
                    self.record_v5_precheck_failure(storage, &reason);
                    return Err(reason);
                }
            }
            if let (Some(st), PublishMode::Auto) = (exec_mode.staging, mode) {
                self.stage_into_overlay(storage, st, sb, edits, attempt, fence)
            } else {
                self.merge_workspace(storage, sb, edits, attempt, fence, mode, pass_noop)
                    .map(|report| (report, false))
            }
        })
    }

    pub(super) fn record_v5_verify_receipt(
        &self,
        storage: &Mutex<Storage>,
        reason: &str,
        receipt: Value,
    ) {
        let Some(group) = &self.group else {
            return;
        };
        let _ = ledger_write(storage, |tx| {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM swarm_group_messages WHERE group_id=?1 AND turn_id=?2 AND sender_type='system' AND sender_name='宿主验证')",
                params![group.group, group.id],
                |r| r.get(0),
            )?;
            if !exists {
                ledger::append_group_system_message(
                    tx,
                    &group.group,
                    &group.id,
                    "error",
                    "宿主验证",
                    reason,
                    Some(json!({"action":"verify","verification":receipt,"routeMode":"host","notice":true})),
                )?;
            }
            Ok(())
        });
    }

    pub(super) fn record_v5_precheck_failure(&self, storage: &Mutex<Storage>, reason: &str) {
        let Some(group) = &self.group else {
            return;
        };
        let cmd_id = verification::command(&self.policy, self.execution_v5)
            .ok()
            .flatten()
            .map_or_else(|| "acceptance-v5".to_owned(), |c| c.gate_id());
        let failed_items: Vec<Value> = self
            .acceptance
            .iter()
            .flat_map(|a| &a.criteria)
            .map(|c| json!({"id":c.id,"priority":c.priority,"check":c.check,"passed":false}))
            .collect();
        let receipt = json!({
            "key": "",
            "command": cmd_id,
            "args": [],
            "environment": "",
            "version": "",
            "inputs": {},
            "exitCode": Value::Null,
            "reusedFrom": Value::Null,
            "durationMs": 0,
            "diagnostic": reason,
            "status": "failed",
            "acceptance": failed_items,
        });
        let _ = ledger_write(storage, |tx| {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM swarm_group_messages WHERE group_id=?1 AND turn_id=?2 AND sender_type='system' AND sender_name='宿主验证')",
                params![group.group, group.id],
                |r| r.get(0),
            )?;
            if !exists {
                ledger::append_group_system_message(
                    tx,
                    &group.group,
                    &group.id,
                    "error",
                    "宿主验证",
                    &format!("宿主前置验收检查失败。{reason}"),
                    Some(json!({"action":"verify","verification":receipt,"routeMode":"host","notice":true})),
                )?;
            }
            Ok(())
        });
    }

    fn stage_into_overlay(
        &self,
        storage: &Mutex<Storage>,
        staging: &TurnStagingOverlay,
        sb: &ApfsCowSandbox,
        edits: Vec<crate::workspace::cow_sandbox::SandboxChange>,
        attempt: Option<&ledger::Attempt>,
        fence: &RootFence,
    ) -> std::result::Result<(WorkspaceReport, bool), String> {
        let seal = |report: &WorkspaceReport, manifest: Option<&str>| {
            let Some(attempt) = attempt else {
                return Ok(());
            };
            ledger_write(storage, |tx| attempt.seal(tx, report, manifest)).map_err(|e| {
                crate::workspace::WorkspaceError {
                    code: "OUTCOME_UNKNOWN",
                    message: e.to_string(),
                }
            })
        };
        staging
            .stage_run_changes(
                sb,
                &self.policy,
                self.scope.as_deref(),
                fence,
                edits,
                seal,
            )
            .map_err(|e| format!("{}: {}", e.code, e.message))
    }

    #[allow(clippy::too_many_arguments)]
    fn merge_workspace(
        &self,
        storage: &Mutex<Storage>,
        sb: &ApfsCowSandbox,
        edits: Vec<crate::workspace::cow_sandbox::SandboxChange>,
        attempt: Option<&ledger::Attempt>,
        fence: &RootFence,
        mode: PublishMode,
        pass_noop: bool,
    ) -> std::result::Result<WorkspaceReport, String> {
        use crate::workspace::{FileEdit, WorkspaceError};
        if let Some(scope) = &self.scope {
            for edit in &edits {
                if !scope
                    .iter()
                    .any(|(p, b)| p == &edit.path && b == &edit.base)
                {
                    return Err("GATE_FAILED: 修改超出冻结范围或基线已变化".into());
                }
                if matches!(&edit.edit,FileEdit::Write{bytes,..} if std::str::from_utf8(bytes).is_ok_and(crate::attachments::may_contain_credentials))
                {
                    return Err("GATE_FAILED: 产物可能包含凭据".into());
                }
            }
        }
        if self.execution_v5 && !(pass_noop && edits.is_empty()) {
            if let Some(acc) = &self.acceptance {
                let mut changed_paths: Vec<String> = edits.iter().map(|e| e.path.clone()).collect();
                let mut untouched = std::collections::BTreeMap::new();
                let read_root = if edits.is_empty() && self.direct_turn.is_some() {
                    self.cwd.as_path()
                } else {
                    sb.work_dir()
                };
                for (path, base_sha) in &acc.authorized_paths {
                    if !edits.iter().any(|e| &e.path == path) {
                        if let Ok(opt) = acceptance::read_regular_utf8_opt(read_root, path) {
                            if edits.is_empty()
                                && self.direct_turn.is_some()
                                && opt.as_deref().map(sha256_hex) != *base_sha
                            {
                                changed_paths.push(path.clone());
                            }
                            untouched.insert(path.clone(), opt);
                        }
                    }
                }
                if let Err(err) = acc.evaluate_candidates(
                    &self.cwd,
                    &changed_paths,
                    |p| {
                        if let Some(ed) = edits.iter().find(|e| e.path == p) {
                            return match &ed.edit {
                                FileEdit::Write { bytes, .. } => Some(bytes.as_slice()),
                                FileEdit::Delete { .. } => None,
                            };
                        }
                        if !(edits.is_empty() && self.direct_turn.is_some()) {
                            if let Some(bytes) = self
                                .scope
                                .iter()
                                .flatten()
                                .find(|(sp, _)| sp == p)
                                .and_then(|(_, b)| b.as_deref())
                            {
                                return Some(bytes);
                            }
                        }
                        untouched.get(p).and_then(|b| b.as_deref())
                    },
                    false,
                ) {
                    let reason = err.to_string();
                    self.record_v5_precheck_failure(storage, &reason);
                    return Err(reason);
                }
            }
        }
        let seal = |report: &WorkspaceReport, manifest: Option<&str>| {
            let Some(attempt) = attempt else {
                return Ok(());
            };
            ledger_write(storage, |tx| {
                if let Some(dt) = &self.direct_turn {
                    if let (Some(gop), Some(gep), Some(sv)) =
                        (&dt.grant_op_id, &dt.grant_epoch, &dt.scope_val)
                    {
                        return attempt.seal_direct(
                            tx,
                            report,
                            manifest,
                            ledger::DirectSeal {
                                root: &self.cwd,
                                identity: &sb.workspace().directory_identity(),
                                grant_op_id: gop,
                                grant_epoch: gep,
                                scope_val: sv,
                            },
                        );
                    }
                }
                attempt.seal(tx, report, manifest)
            })
            .map_err(|e| WorkspaceError {
                code: "OUTCOME_UNKNOWN",
                message: e.to_string(),
            })
        };
        let fallback: ScopePreimages = if self.scope.is_none() {
            edits
                .iter()
                .map(|c| (c.path.clone(), c.base.clone()))
                .collect()
        } else {
            Vec::new()
        };
        let baselines = self.scope.as_ref().unwrap_or(&fallback);
        let convert = |e: WorkspaceError| format!("{}: {}", e.code, e.message);
        if baselines.is_empty() {
            let report = WorkspaceReport {
                status: WorkspaceStatus::NoChanges,
                patch_id: None,
                sha256: None,
                changed_paths: vec![],
                conflicting_paths: vec![],
                reason: None,
            };
            seal(&report, None).map_err(convert)?;
            return Ok(report);
        }
        let permit = || {
            let check = || {
                let conn = crate::storage::readonly_connection(&self.paths.root)?;
                crate::storage::artifacts::check_root(&conn, &sb.workspace().directory_identity())
            };
            check().map_err(|e| WorkspaceError {
                code: e.code,
                message: e.message,
            })
        };
        let mut draft = sb
            .workspace()
            .begin_with_frozen_baselines(
                fence,
                self.policy.clone(),
                mode,
                baselines,
                sb.run_id().into(),
            )
            .map_err(convert)?;
        draft.account_tokens(sb.tokens).map_err(convert)?;
        SerialMergeQueue::finish_with_permit(draft, edits, seal, permit).map_err(convert)
    }
}

fn create_agent_sandbox_with_overlay(
    bot: &Value,
    data: &Path,
    cwd: &Path,
    overlay_source: Option<&TurnStagingOverlay>,
    expected: &str,
    run_id: &str,
) -> std::result::Result<ApfsCowSandbox, String> {
    // An API key store inside the project must not even enter the clone.
    if bot["agent"] == "dsh" {
        let home = std::env::home_dir().ok_or("无法核实 DSH 配置目录")?;
        let project = cwd.canonicalize().map_err(|_| "无法核实工作区")?;
        for source in [
            Some(home.join(".dsh")),
            std::env::var_os("DSH_HOME").map(PathBuf::from),
        ]
        .into_iter()
        .flatten()
        {
            if source.as_os_str().is_empty() {
                continue;
            }
            if !source.is_absolute() {
                return Err("DSH_HOME 必须为绝对目录".into());
            }
            if !source.try_exists().map_err(|_| "无法核实 DSH 配置目录")? {
                continue;
            }
            let private = source.canonicalize().map_err(|_| "无法核实 DSH 配置目录")?;
            require_separate_dsh_home(&project, &private)?;
        }
    }
    let res = match overlay_source {
        Some(src) => ApfsCowSandbox::create_from_overlay(data, cwd, src, expected, run_id),
        None => ApfsCowSandbox::create(data, cwd, expected, run_id),
    };
    res.map_err(|e| format!("{}: {}", e.code, e.message))
}

fn require_separate_dsh_home(project: &Path, private: &Path) -> std::result::Result<(), String> {
    if project.starts_with(private) || private.starts_with(project) {
        return Err("DSH 配置目录与工作区不得重叠".into());
    }
    Ok(())
}

#[test]
fn dsh_workspace_must_exclude_credential_tree() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let child = root.join("src");
    assert!(require_separate_dsh_home(root, &child).is_err());
    assert!(require_separate_dsh_home(&child, root).is_err());
    assert!(require_separate_dsh_home(root, root).is_err());
    assert!(require_separate_dsh_home(&child, &root.join("tests")).is_ok());
}

#[test]
fn merged_repair_trace_preserves_six_dim_accounting() {
    use std::os::unix::process::ExitStatusExt;
    let ok = std::process::ExitStatus::from_raw(0);
    let r1 = json!({
        "ok": true,
        "text": "first",
        "telemetry": {
            "sdkSetupMs": 100,
            "providerCallMs": 500,
            "promptBytes": 1200,
            "totalToolCalls": 0,
            "steps": {"value": 1, "unit": "call"},
            "usage": {"inputTokens": 700, "cacheReadTokens": 100, "cacheWriteTokens": 0, "outputTokens": 200, "thinkingTokens": 50, "totalTokens": 900},
            "traceV5": {
                "granularity": "response",
                "elapsedMs": 600,
                "partial": false,
                "hostPromptBytes": 1200,
                "adapterPromptBytes": 1200,
                "promptRepeatBytes": 0,
                "repeatedQueryPrefixBytes": 0,
                "responses": [{"atMs": 590, "failed": false, "usage": {"inputTokens": 700, "cacheReadTokens": 100, "cacheWriteTokens": 0, "outputTokens": 200, "thinkingTokens": 50, "totalTokens": 900}}],
                "calls": []
            }
        }
    });
    let r2 = json!({
        "ok": true,
        "text": "second",
        "telemetry": {
            "sdkSetupMs": 90,
            "providerCallMs": 450,
            "promptBytes": 1350,
            "totalToolCalls": 0,
            "steps": {"value": 1, "unit": "call"},
            "usage": {"inputTokens": 800, "cacheReadTokens": 200, "cacheWriteTokens": 0, "outputTokens": 150, "thinkingTokens": 30, "totalTokens": 950},
            "traceV5": {
                "granularity": "response",
                "elapsedMs": 540,
                "partial": false,
                "hostPromptBytes": 1350,
                "adapterPromptBytes": 1350,
                "promptRepeatBytes": 0,
                "repeatedQueryPrefixBytes": 0,
                "responses": [{"atMs": 530, "failed": false, "usage": {"inputTokens": 800, "cacheReadTokens": 200, "cacheWriteTokens": 0, "outputTokens": 150, "thinkingTokens": 30, "totalTokens": 950}}],
                "calls": []
            }
        }
    });
    let (_, merged) = merge_two_light_replies(ok, &r1, &Ok((ok, r2)), 800);
    let projected = activity::summary(&merged["telemetry"]);
    assert_eq!(projected["steps"]["value"], 2);
    assert_eq!(projected["usage"]["totalTokens"], 1850);
    assert_eq!(projected["usage"]["cacheReadTokens"], 300);
    assert_eq!(projected["usage"]["thinkingTokens"], 80);
    let tr = activity::trace_summary(&merged, Instant::now());
    assert_eq!(tr["granularity"], "response");
    assert_eq!(tr["partial"], false);
    assert_eq!(tr["responses"].as_array().unwrap().len(), 2);
    assert_eq!(tr["responses"][1]["atMs"], 1330);
    assert_eq!(tr["elapsedMs"], 1340);

    // Partial/missing usage in repair call must mark merged usage.partial = true.
    let r2_missing = json!({
        "ok": false,
        "error": "timeout",
        "telemetry": {
            "totalToolCalls": 0,
            "steps": {"value": 1, "unit": "call"}
        }
    });
    let (_, merged_miss) = merge_two_light_replies(ok, &r1, &Ok((ok, r2_missing)), 800);
    assert_eq!(merged_miss["telemetry"]["usage"]["partial"], true);
    assert_eq!(merged_miss["telemetry"]["usage"]["totalTokens"], 900);
}

// DSH commands can only propose changes, including in groups configured for auto-merge.
fn publication_mode(bot: &Value, requested: PublishMode) -> PublishMode {
    if bot["agent"] == "dsh" { PublishMode::PatchOnly } else { requested }
}

fn inject_sandbox_scratch(cmd: &mut Command, sb: &ApfsCowSandbox) -> io::Result<()> {
    let scratch = sb.scratch_dir();
    let clang_cache = scratch.join("clang-cache");
    let swiftpm_cache = scratch.join("swiftpm-cache");
    for dir in [&scratch, &clang_cache, &swiftpm_cache] {
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    cmd.env("CLANG_MODULE_CACHE_PATH", clang_cache)
        .env("SWIFTPM_MODULECACHE_OVERRIDE", swiftpm_cache);
    Ok(())
}

// DSH may write a transcript before the worker gets a chance to run its cleanup.
// Keep the parent responsible for the private root even on cancellation or timeout.
struct DshTemp(PathBuf);

impl DshTemp {
    fn for_worker(cmd: &mut Command, bot: &Value) -> io::Result<Option<Self>> {
        if bot["agent"] != "dsh" {
            return Ok(None);
        }
        let root = std::env::temp_dir().canonicalize()?.join(format!("swarm-dsh-run-{}", new_uuid()));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        cmd.env("TMPDIR", &root);
        Ok(Some(Self(root)))
    }
}

impl Drop for DshTemp {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.0) {
            if err.kind() != io::ErrorKind::NotFound {
                eprintln!("DSH temporary root cleanup failed: {:?}", err.kind());
            }
        }
    }
}

pub(super) struct Worker(pub(super) Option<Child>);
impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            let pid = child.id() as libc::pid_t;
            if pid > 1 && unsafe { libc::kill(-pid, libc::SIGKILL) } != 0 {
                let _ = child.kill();
            }
            let _ = child.wait();
            if pid > 1 {
                for _ in 0..100 {
                    if crate::os_proc::gone(-pid) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }
}

fn nonblocking(pipe: &impl AsRawFd) -> io::Result<()> {
    let fd = pipe.as_raw_fd();
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn direct_failure(bot: &Value, text: &str, receipt: &Value) -> Value {
    let mut message = msg("error", bot["name"].as_str().unwrap_or("系统"), text);
    message["agent"] = bot["agent"].clone();
    message["model"] = bot["model"].clone();
    message["botId"] = bot["id"].clone();
    message["botUpdatedAt"] = bot["updatedAt"].clone();
    message.as_object_mut().unwrap().extend(receipt.as_object().unwrap().clone());
    message
}

fn merge_two_light_replies(
    status1: std::process::ExitStatus,
    r1: &Value,
    exchanged2: &Result<(std::process::ExitStatus, Value)>,
    t2_offset_ms: u64,
) -> (std::process::ExitStatus, Value) {
    let mut out = r1.clone();
    let (status2, r2) = match exchanged2 {
        Ok((s, v)) => (*s, v),
        Err(e) => {
            out["ok"] = json!(false);
            out["outcomeUnknown"] = json!(true);
            out["error"] = json!(e.to_string());
            if out["telemetry"]["usage"].is_object() {
                out["telemetry"]["usage"]["partial"] = json!(true);
            }
            if out["telemetry"]["traceV5"].is_object() {
                out["telemetry"]["traceV5"]["partial"] = json!(true);
            }
            return (status1, out);
        }
    };
    out["ok"] = r2["ok"].clone();
    if let Some(err) = r2.get("error") {
        out["error"] = err.clone();
    } else {
        out.as_object_mut().map(|m| m.remove("error"));
    }
    if r2["outcomeUnknown"] == true {
        out["outcomeUnknown"] = json!(true);
    } else {
        out.as_object_mut().map(|m| m.remove("outcomeUnknown"));
    }
    if let Some(txt) = r2.get("text") {
        out["text"] = txt.clone();
    }

    let t1 = &r1["telemetry"];
    let t2 = &r2["telemetry"];
    let mut tel = t1.clone();
    if !tel.is_object() {
        tel = json!({});
    }
    for k in ["sdkSetupMs", "providerCallMs", "promptBytes"] {
        if let (Some(a), Some(b)) = (t1[k].as_u64(), t2[k].as_u64()) {
            tel[k] = json!(a.saturating_add(b));
        }
    }
    let total_tools = t1["totalToolCalls"]
        .as_u64()
        .unwrap_or(0)
        .saturating_add(t2["totalToolCalls"].as_u64().unwrap_or(0));
    tel["totalToolCalls"] = json!(total_tools);
    tel["steps"] = json!({"value": 2, "unit": "call"});
    if let (Some(b1), Some(b2)) = (t1["budgetV5"].as_object(), t2["budgetV5"].as_object()) {
        let mut merged_b = b1.clone();
        for k in ["estimatedInputTokens", "estimatedTotalTokens"] {
            if let (Some(a), Some(b)) = (b1.get(k).and_then(Value::as_u64), b2.get(k).and_then(Value::as_u64)) {
                merged_b.insert(k.to_owned(), json!(a.saturating_add(b)));
            }
        }
        tel["budgetV5"] = Value::Object(merged_b);
    }

    let u1 = &t1["usage"];
    let u2 = &t2["usage"];
    let mut partial_usage = u1["partial"] == true || u2["partial"] == true;
    let keys = [
        "inputTokens",
        "outputTokens",
        "totalTokens",
        "cacheReadTokens",
        "cacheWriteTokens",
        "thinkingTokens",
    ];
    let mut merged_usage = json!({});
    for (idx, k) in keys.iter().enumerate() {
        match (u1[*k].as_u64(), u2[*k].as_u64()) {
            (Some(a), Some(b)) => {
                merged_usage[*k] = json!(a.saturating_add(b));
            }
            (None, None) if idx >= 3 => {}
            _ => {
                partial_usage = true;
            }
        }
    }
    if partial_usage {
        merged_usage["partial"] = json!(true);
    }
    if merged_usage["totalTokens"].is_u64() {
        tel["usage"] = merged_usage;
    } else if partial_usage && tel["usage"].is_object() {
        tel["usage"]["partial"] = json!(true);
    }

    let tr1 = &t1["traceV5"];
    let tr2 = &t2["traceV5"];
    if tr1["granularity"] == "response" && tr2["granularity"] == "response" {
        let e2 = tr2["elapsedMs"].as_u64().unwrap_or(0);
        let merged_elapsed = t2_offset_ms
            .saturating_add(e2)
            .max(tr1["elapsedMs"].as_u64().unwrap_or(0));
        let mut responses = Vec::new();
        let mut last_at = 0u64;
        if let Some(arr1) = tr1["responses"].as_array() {
            for r in arr1 {
                if let Some(at) = r["atMs"].as_u64() {
                    last_at = last_at.max(at);
                }
                responses.push(r.clone());
            }
        }
        if let Some(arr2) = tr2["responses"].as_array() {
            for r in arr2 {
                let mut shifted = r.clone();
                let at = r["atMs"]
                    .as_u64()
                    .unwrap_or(0)
                    .saturating_add(t2_offset_ms)
                    .max(last_at)
                    .min(merged_elapsed);
                last_at = at;
                shifted["atMs"] = json!(at);
                responses.push(shifted);
            }
        }
        let mut tr = json!({
            "granularity": "response",
            "elapsedMs": merged_elapsed,
            "partial": partial_usage || total_tools > 0 || tr1["partial"] != false || tr2["partial"] != false || r2["ok"] != true,
            "responses": responses,
            "calls": [],
        });
        for k in [
            "hostPromptBytes",
            "adapterPromptBytes",
            "promptRepeatBytes",
            "repeatedQueryPrefixBytes",
        ] {
            if let (Some(a), Some(b)) = (tr1[k].as_u64(), tr2[k].as_u64()) {
                tr[k] = json!(a.saturating_add(b));
            }
        }
        if let Some(s) = tr1.get("cliSpawnMs") {
            tr["cliSpawnMs"] = s.clone();
        }
        if let Some(f) = tr1.get("firstEventMs") {
            tr["firstEventMs"] = f.clone();
        }
        if let Some(f) = tr1.get("firstRequestMs") {
            tr["firstRequestMs"] = f.clone();
        }
        if let Some(l) = tr2["lastEventMs"].as_u64() {
            tr["lastEventMs"] = json!(l.saturating_add(t2_offset_ms).min(merged_elapsed));
        }
        tel["traceV5"] = tr;
    } else if tel.get("traceV5").is_some() {
        tel["traceV5"]["partial"] = json!(true);
    }
    out["telemetry"] = tel;
    (status2, out)
}

fn worker_result(
    storage: &Mutex<Storage>,
    bot: &Value,
    attempt: Option<&ledger::Attempt>,
    exchanged: Result<(std::process::ExitStatus, Value)>,
    drained: bool,
    native_v4: bool,
    trace: Option<Instant>,
) -> Result<(String, Option<String>)> {
    const UNCERTAIN: &str = "WORKSPACE_UNKNOWN: 进程组尚未出清；执行结果待核验";
    if let (Some(started), Some(a), Err(_)) = (trace, attempt, &exchanged) {
        let metrics = json!({"traceV5": activity::trace_summary(&Value::Null, started)});
        a.observation.set(Observation { metrics, failure_key: None }).map_err(|_| "重复的运行统计")?;
    }
    let (status, result) = match exchanged {
        Err(_) if !drained => return Err(UNCERTAIN.into()),
        Err(err) if native_v4 => return Err(format!("OUTCOME_UNKNOWN: {err}").into()),
        other => other?,
    };
    let mut metrics = activity::summary(&result["telemetry"]);
    if let Some(started) = trace {
        let mut detail = activity::trace_summary(&result, started);
        if !drained || !status.success() { detail["partial"] = json!(true); }
        metrics["traceV5"] = detail;
    }
    let used = metrics["usage"]["totalTokens"].as_u64()
        .or_else(|| result["usage"]["totalTokens"].as_u64())
        .or_else(|| result["tokensUsed"].as_u64());
    let budget = if result["telemetry"]["usage"]["partial"] == true
        || (used.is_none() && result["telemetry"].is_object())
    {
        if bot["maxTotalTokens"].as_u64().is_some() {
            Err("BUDGET_EXCEEDED: 缺少完整的当轮 Token 用量".into())
        } else {
            Ok(None)
        }
    } else {
        check_token_budget(storage, bot, attempt, used)
    };
    if let Ok(Some(info)) = &budget {
        metrics["tokensUsed"] = info["tokensUsed"].clone();
        metrics["budgetWarning"] = info["budgetWarning"].clone();
    }
    if let Some(attempt) = attempt {
        let failure_key = result["failureKey"].as_str()
            .filter(|v| drained && result["ok"] == false && v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_owned);
        attempt.observation.set(Observation { metrics, failure_key }).map_err(|_| "重复的运行统计")?;
    }
    if !drained {
        return Err(UNCERTAIN.into());
    }
    if native_v4 && result["outcomeUnknown"] == true {
        let detail = result["error"].as_str().unwrap_or("缺少可信执行终态");
        return Err(format!("OUTCOME_UNKNOWN: {detail}").into());
    }
    if let Err(budget_err) = budget {
        return Err(match result["error"].as_str() {
            Some(cause) => format!("{budget_err}（{cause}）").into(),
            None => budget_err,
        });
    }
    match result["ok"].as_bool() {
        Some(false) => return Err(field(&result, "error")?.to_owned().into()),
        _ if !status.success() => return Err(format!("WORKSPACE_UNKNOWN: worker 异常退出 {status}").into()),
        None => return Err("WORKSPACE_UNKNOWN: worker 返回格式错误".into()),
        Some(true) => {}
    }
    let text = field(&result, "text")?.to_owned();
    let sid = result.get("resumeSessionId").or_else(|| result.get("sessionId"))
        .and_then(Value::as_str).map(str::to_owned);
    Ok((text, sid))
}

impl Worker {
    pub(super) fn exchange(
        mut self,
        mut input: &[u8],
        cancel: &AtomicBool,
        timeout: u64,
        output_limit: usize,
        mut publish: impl FnMut(Value),
    ) -> Result<(std::process::ExitStatus, Value)> {
        let start = Instant::now();
        let child = self.0.as_mut().unwrap();
        let mut stdin = child.stdin.take();
        let mut stdout = child.stdout.take().unwrap();
        nonblocking(stdin.as_ref().unwrap())?;
        nonblocking(&stdout)?;
        let mut line = Vec::new();
        let mut bytes = 0;
        let mut result: Option<Value> = None;
        let mut consume = |line: &[u8], result: &mut Option<Value>| -> Result<()> {
            if line.iter().all(u8::is_ascii_whitespace) { return Ok(()); }
            if result.is_some() { return Err("worker 终态后仍有输出".into()); }
            let frame: Value = serde_json::from_slice(line)
                .map_err(|e| format!("worker JSON 无效：{e}"))?;
            if let Some(update) = frame.get("activity") {
                if frame.get("ok").is_some() { return Err("worker 消息格式错误".into()); }
                let mut summary = activity::summary(update);
                let phase = match update["phase"].as_str() {
                    Some(p @ ("thinking" | "tool" | "working")) => p,
                    _ => return Err("worker 执行阶段错误".into()),
                };
                summary["phase"] = json!(phase);
                publish(summary);
            } else {
                *result = Some(frame);
            }
            Ok(())
        };
        let mut buf = [0u8; 16384];
        loop {
            let stopped = cancel.load(Ordering::SeqCst);
            if stopped || (timeout > 0 && start.elapsed() >= Duration::from_millis(timeout)) {
                let reason = if stopped { "已停止" } else { "执行超时" };
                // Preserve a received receipt even if the process fails to exit before the deadline.
                if let Some(mut frame) = result.take().filter(Value::is_object) {
                    if child.try_wait()?.is_none() {
                        child.kill()?;
                    }
                    frame["ok"] = json!(false);
                    frame["outcomeUnknown"] = json!(true);
                    frame["error"] = json!(reason);
                    return Ok((child.wait()?, frame));
                }
                return Err(reason.into());
            }
            let mut progress = false;
            if let Some(pipe) = stdin.as_mut() {
                match pipe.write(input) {
                    Ok(0) => return Err("worker 未接收输入".into()),
                    Ok(n) => {
                        input = &input[n..];
                        progress = true;
                        if input.is_empty() {
                            stdin = None;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                    Err(e) => return Err(e.into()),
                }
            }
            match stdout.read(&mut buf) {
                Ok(0) if stdin.is_none() => {
                    if let Some(status) = child.try_wait()? {
                        // Drop still SIGKILLs the process group so grandchildren cannot outlive the worker.
                        consume(&line, &mut result)?;
                        return Ok((status, result.ok_or("worker 未返回终态")?));
                    }
                }
                Ok(0) => (),
                Ok(n) => {
                    bytes += n;
                    if bytes > output_limit {
                        return Err(format!("worker 输出超过 {output_limit} 字节").into());
                    }
                    for part in buf[..n].split_inclusive(|b| *b == b'\n') {
                        line.extend_from_slice(part);
                        if part.ends_with(b"\n") {
                            consume(&line, &mut result)?;
                            line.clear();
                        }
                    }
                    progress = true;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                Err(e) => return Err(e.into()),
            }
            if !progress {
                let poll = Duration::from_millis(15);
                let sleep = if timeout == 0 {
                    poll
                } else {
                    poll.min(Duration::from_millis(timeout).saturating_sub(start.elapsed()))
                };
                thread::sleep(sleep);
            }
        }
    }
}

pub(super) fn is_recoverable_error(err: &str) -> bool {
    ![
        "NATIVE_SESSION_UNCERTAIN",
        "BUDGET_EXCEEDED",
        "CIRCUIT_BREAKER_OPEN",
        "POLICY_REVOKED",
        "GATE_FAILED",
        "ZEROGROKD_REQUIRED",
        "WORKSPACE_UNKNOWN",
        "OUTCOME_UNKNOWN",
        "已停止",
        "CANCELLED",
    ]
    .iter()
    .any(|tok| err.contains(tok))
}

pub(super) fn record_failure_fingerprint(
    storage: &Mutex<Storage>,
    attempt: &ledger::Attempt,
    err: &str,
) -> bool {
    let mut hash = blake3::Hasher::new();
    hash.update(err.trim().as_bytes());
    if let Some(key) = attempt.observation.get().and_then(|o| o.failure_key.as_ref()) {
        hash.update(key.as_bytes());
    }
    let fp = hash.finalize().to_hex().to_string();
    let res = ledger_write(storage, |tx| {
        let raw_rec: Option<String> = tx
            .query_row(
                "SELECT recovery_json FROM swarm_slots WHERE id=?1",
                [&attempt.slot],
                |r| r.get(0),
            )
            .optional()?;
        let mut rec: Value = raw_rec
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({"maxEpochs": 4}));
        let arr = rec
            .as_object_mut()
            .unwrap()
            .entry("failureFingerprints")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap();
        arr.push(json!(fp));
        if arr.len() > 8 {
            let excess = arr.len() - 8;
            arr.drain(..excess);
        }
        let matches = arr.iter().filter(|v| v.as_str() == Some(&fp)).count();
        let window_len = arr.len();
        let tripped = matches >= 3;
        if tripped {
            rec["circuitBreakerOpen"] = json!(true);
            rec["circuitBreakerFingerprint"] = json!(fp);
            let next_seq: i64 = tx.query_row(
                "SELECT COALESCE(MAX(run_seq), 0) + 1 FROM swarm_events WHERE run_id=?1",
                [&attempt.id],
                |r| r.get(0),
            )?;
            attempt.event(
                tx,
                next_seq,
                "circuit_breaker",
                json!({"fingerprint": fp, "occurrences": matches, "window": window_len}),
            )?;
        }
        tx.execute(
            "UPDATE swarm_slots SET recovery_json=?2, updated_ms=?3 WHERE id=?1",
            params![attempt.slot, rec.to_string(), now_ms()],
        )?;
        // Also persist bot-scoped 3-in-8 failure window keyed by current bot revision.
        if let Some((bot_id, bot_rev)) = tx
            .query_row(
                "SELECT r.bot_id, COALESCE(b.revision, 0) FROM swarm_turn_runs r
                 LEFT JOIN swarm_bots b ON b.id=r.bot_id
                 WHERE r.run_id=?1",
                [&attempt.id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?
        {
            let rev_digest = sha256_hex(format!("{bot_id}:{bot_rev}").as_bytes());
            let prev: Option<(String, Option<String>)> = tx
                .query_row(
                    "SELECT digest, result_json FROM swarm_ops
                     WHERE actor='system' AND scope='circuit_breaker' AND op='bot' AND intent=?1",
                    [&bot_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let (mut bot_fps, mut already_open) = match prev {
                Some((ref old_digest, Some(ref raw))) if old_digest == &rev_digest => {
                    let parsed: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
                    let fps: Vec<String> = serde_json::from_value(parsed["fps"].clone()).unwrap_or_default();
                    let open = parsed["open"].as_bool().unwrap_or(false);
                    (fps, open)
                }
                _ => (Vec::new(), false),
            };
            bot_fps.push(fp.clone());
            if bot_fps.len() > 8 {
                let excess = bot_fps.len() - 8;
                bot_fps.drain(..excess);
            }
            if bot_fps.iter().filter(|v| *v == &fp).count() >= 3 {
                already_open = true;
            }
            let state = if already_open { "failed" } else { "done" };
            let payload = json!({
                "rev": bot_rev,
                "open": already_open,
                "fps": bot_fps,
            });
            tx.execute(
                "INSERT INTO swarm_ops(id,actor,scope,op,intent,digest,state,target_id,result_json,updated_ms)
                 VALUES(?1,'system','circuit_breaker','bot',?2,?3,?4,?2,?5,?6)
                 ON CONFLICT(actor,scope,op,intent) DO UPDATE SET
                   digest=excluded.digest,
                   state=excluded.state,
                   result_json=excluded.result_json,
                   updated_ms=excluded.updated_ms",
                params![new_uuid(), bot_id, rev_digest, state, payload.to_string(), now_ms()],
            )?;
        }
        Ok(tripped)
    });
    match res {
        Ok(t) => t,
        Err(e) => {
            eprintln!("record_failure_fingerprint: {e}");
            false
        }
    }
}

pub(crate) fn check_circuit_breaker(conn: &Connection, bot_id: &str) -> Result<()> {
    let bot_rev: Option<i64> = conn
        .query_row(
            "SELECT revision FROM swarm_bots WHERE id=?1 AND retired_ms IS NULL",
            [bot_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(rev) = bot_rev else {
        return Ok(());
    };
    let rev_digest = sha256_hex(format!("{bot_id}:{rev}").as_bytes());
    let open: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM swarm_ops
             WHERE actor='system' AND scope='circuit_breaker' AND op='bot' AND intent=?1
               AND digest=?2 AND json_extract(result_json,'$.open')=1)",
            params![bot_id, rev_digest],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false);
    if open {
        return Err(format!("CIRCUIT_BREAKER_OPEN: Bot {bot_id} 已触发 3-in-8 同因熔断，请检查后更新配置再重试").into());
    }
    Ok(())
}

pub(super) fn check_token_budget(
    storage: &Mutex<Storage>,
    bot: &Value,
    attempt: Option<&ledger::Attempt>,
    tokens_used: Option<u64>,
) -> Result<Option<Value>> {
    let Some(used) = tokens_used else {
        return Ok(None);
    };
    let warn = bot["tokenWarningThreshold"].as_u64();
    let max = bot["maxTotalTokens"].as_u64();
    let warned = warn.is_some_and(|w| used >= w);
    if warned {
        if let Some(a) = attempt {
            let _ = ledger_write(storage, |tx| {
                let next_seq: i64 = tx.query_row(
                    "SELECT COALESCE(MAX(run_seq), 0) + 1 FROM swarm_events WHERE run_id=?1",
                    [&a.id],
                    |r| r.get(0),
                )?;
                a.event(
                    tx,
                    next_seq,
                    "budget_warning",
                    json!({"tokensUsed": used, "threshold": warn}),
                )
            });
        }
    }
    if let Some(limit) = max {
        if used > limit {
            return Err(format!("BUDGET_EXCEEDED: Token 消耗 {used} 超过上限 {limit}").into());
        }
    }
    Ok(Some(json!({
        "tokensUsed": used,
        "budgetWarning": warned,
    })))
}

fn resume_fingerprint(
    storage: &Mutex<Storage>,
    session_id: &str,
    cwd: &Path,
    bot: &Value,
) -> Option<(String, i64)> {
    if bot["sessionPersistence"] != true {
        return None;
    }
    let bot_id = bot["id"].as_str()?;
    let st = storage.lock().expect("storage mutex poisoned");
    let grant_epoch: i64 = st
        .conn
        .query_row(
            "SELECT grant_epoch FROM swarm_bots WHERE id=?1 AND retired_ms IS NULL",
            [bot_id],
            |r| r.get(0),
        )
        .ok()
        .unwrap_or(0);
    let fp = sha256_hex(
        &serde_json::to_vec(&(
            session_id,
            cwd.to_string_lossy(),
            bot_id,
            bot["agent"].as_str(),
            bot["permissionMode"].as_str(),
            bot["seatbeltProfile"].as_str(),
        ))
        .ok()?,
    );
    Some((fp, grant_epoch))
}

fn lookup_resume_session(storage: &Mutex<Storage>, fp: &str, grant_epoch: i64) -> Option<String> {
    let st = storage.lock().expect("storage mutex poisoned");
    st.conn
        .query_row(
            "SELECT roster_sha FROM swarm_host_sessions WHERE owner='resume' AND host_ref=?1 AND context_epoch=?2",
            params![fp, grant_epoch],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
}

pub(super) fn invalidate_resume_sessions(tx: &Connection, session_id: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM swarm_host_sessions WHERE owner='resume' AND title=?1",
        [session_id],
    )?;
    tx.execute(
        "DELETE FROM swarm_ops WHERE actor='system' AND scope='resume_watermark' AND op=?1",
        [session_id],
    )?;
    Ok(())
}

fn save_resume_session(
    storage: &Mutex<Storage>,
    session_id: &str,
    fp: &str,
    grant_epoch: i64,
    sid: &str,
) {
    let _ = ledger_write(storage, |tx| {
        tx.execute(
            "INSERT INTO swarm_host_sessions(id,owner,host_ref,title,project_id,seq,roster_sha,context_epoch)
             VALUES(?1,'resume',?2,?6,NULL,?3,?4,?5)
             ON CONFLICT(owner,host_ref) DO UPDATE SET title=excluded.title,roster_sha=excluded.roster_sha,context_epoch=excluded.context_epoch,seq=excluded.seq",
            params![format!("resume:{fp}"), fp, now_ms(), sid, grant_epoch, session_id],
        )?;
        Ok(())
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_single_attempt(
    storage: &Arc<Mutex<Storage>>,
    paths: &Arc<Paths>,
    cwd: &Path,
    workspace_identity: Option<&str>,
    bot: &Value,
    task: &str,
    context_json: &str,
    attempt: &ledger::Attempt,
    publish_mode: PublishMode,
    cancel: &Arc<AtomicBool>,
    fence: &crate::workspace::RootFence,
    drained: &mut bool,
    depth: usize,
    max_depth: usize,
    chain: &[String],
    grant_op_id: Option<&str>,
    grant_epoch: Option<&str>,
    scope_val: Option<&Value>,
    direct_runs: Option<&Arc<direct::DirectRegistry>>,
    turn_staging: Option<&Arc<TurnStagingOverlay>>,
) -> Result<CallResult> {
    // Peer and hot-swap runs inherit the engine selected at the start of their group turn.
    let (verify, native_v4, execution_v5) = if let Some(group) = &attempt.group {
        storage
            .lock()
            .expect("storage mutex poisoned")
            .conn
            .query_row(
                "SELECT COALESCE(json_extract(config_snapshot_json,'$.groupEngineV2'),0),
                        (COALESCE(json_extract(config_snapshot_json,'$.nativeSessionV4'),0) OR COALESCE(json_extract(config_snapshot_json,'$.dispatchV4'),0)),
                        json_type(config_snapshot_json,'$.executionV5') IS 'true'
                 FROM swarm_group_turns WHERE id=?1 AND group_id=?2",
                params![attempt.turn, group],
                |r| Ok((r.get::<_, bool>(0)?,r.get::<_, bool>(1)?,r.get::<_,bool>(2)?)),
            )?
    } else {
        storage.lock().expect("storage mutex poisoned").conn.query_row(
            "SELECT json_extract(prefs_json,'$.nativeSessionV4') IS 1,
              (SELECT json_type(config_json,'$.executionV5') IS 'true' FROM swarm_direct_turns WHERE id=?1) IS 1
              FROM swarm_settings WHERE id=1",
            [&attempt.turn],|r|Ok((false,r.get::<_,bool>(0)?,r.get::<_,bool>(1)?)),
        ).optional()?.unwrap_or_default()
    };
    if let (Some(st), Some(parent)) = (turn_staging, attempt.parent_run.as_deref()) {
        st.inherit_input(parent, &attempt.id)?;
    }
    let prompt = format!(
        "本会话消息（按时间顺序，最后一条为本次请求）：\n{context_json}\n你的职责：{}\n当前任务：{task}",
        field(bot, "routingPrompt")?
    );
    let is_writable = matches!(bot["permissionMode"].as_str(), Some("agent" | "full"));
    let executable = bot.clone();
    let bridge_guard = if executable["permissionMode"].as_str().unwrap_or("chat") != "chat"
        && !peer::allowed_tools_for_context(&executable, attempt.group.is_some()).is_empty()
    {
        peer::start_bridge(peer::BridgeContext {
            storage: Arc::clone(storage),
            paths: Arc::clone(paths),
            data_dir: paths.root.clone(),
            cwd: cwd.to_path_buf(),
            workspace_identity: workspace_identity.map(str::to_owned),
            turn_id: attempt.turn.clone(),
            group_id: attempt.group.clone(),
            root_run_id: attempt.root.clone(),
            caller_run_id: attempt.id.clone(),
            caller_slot_id: attempt.slot.clone(),
            caller_epoch: attempt.epoch,
            caller_bot: executable.clone(),
            depth,
            max_depth,
            chain: chain.to_vec(),
            cancel: Arc::clone(cancel),
            closed: Arc::default(),
            fence: fence.clone(),
            grant_op_id: grant_op_id.map(str::to_owned),
            grant_epoch: grant_epoch.map(str::to_owned),
            scope_val: scope_val.cloned(),
            direct_runs: direct_runs.cloned(),
            turn_staging: turn_staging.cloned(),
            turn_publish_mode: publish_mode,
            execution_v5: false,
        })
        .ok()
    } else {
        None
    };

    let mut clean_bot = executable;
    // Peer, replacement and direct tasks have no durable workbench conversation identity.
    if let Some(fields) = clean_bot.as_object_mut() {
        execution::strip_host_options(fields);
        fields.remove("avatar");
        fields.remove("extraModels");
        let is_codex_workspace_write = fields.get("agent").and_then(Value::as_str) == Some("codex")
            && fields.get("seatbeltProfile").and_then(Value::as_str) == Some("workspace_write");
        if is_codex_workspace_write {
            fields.remove("seatbeltProfile");
        }
    }
    let mut payload = json!({
        "bot": clean_bot,
        "prompt": prompt,
        "sessionId": attempt.turn,
    });
    if let Some(bridge) = &bridge_guard {
        payload["mcpBridge"] = bridge.spec().clone();
    }
    let input = serde_json::to_vec(&payload)?;
    if cancel.load(Ordering::SeqCst) {
        return Err("已停止".into());
    }

    let sandbox = if is_writable {
        let expected = workspace_identity
            .ok_or("ZEROGROKD_REQUIRED: agent 与 full 模式必须绑定有效工作区")?;
        let sb = create_agent_sandbox_with_overlay(
            bot,
            &paths.root,
            cwd,
            turn_staging.map(Arc::as_ref),
            expected,
            &attempt.id,
        )?;
        if let Err(e) = mount_attempt_sandbox_context(&paths.root, attempt, &sb) {
            sb.cleanup();
            return Err(e.into());
        }
        Some(sb)
    } else {
        None
    };
    let ro_overlay_view = if !is_writable {
        match turn_staging {
            Some(st) => st
                .create_readonly_view(&attempt.id)
                .map_err(|e| format!("{}: {}", e.code, e.message))?,
            None => None,
        }
    } else {
        None
    };

    let exec_res = (|| -> Result<(String, Option<String>)> {
        let exec_cwd = sandbox
            .as_ref()
            .map_or_else(|| ro_overlay_view.as_ref().map_or(cwd, |v| v.path()), |sb| sb.work_dir());
        // Never follow a swapped-in symlink; read-only runs have no sandbox identity check, so compare here.
        let exec_dir = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(exec_cwd)?;
        if sandbox.is_none() && ro_overlay_view.is_none() {
            let meta = exec_dir.metadata()?;
            if directory_identity(exec_cwd)? != format!("{}:{}", meta.dev(), meta.ino()) {
                return Err("工作区已变化，未执行".into());
            }
        }
        let fd = exec_dir.as_raw_fd();
        let mut cmd = Command::new(&paths.node);
        let _dsh_temp = DshTemp::for_worker(&mut cmd, bot)?;
        if let Some(sb) = sandbox.as_ref() {
            inject_sandbox_scratch(&mut cmd, sb)?;
        }
        unsafe {
            cmd.pre_exec(move || {
                if libc::fchdir(fd) == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            });
        }
        if attempt.group.is_some() {
            if let Some(st) = turn_staging {
                st.check_inputs()?;
            }
            let state = storage.lock().expect("storage mutex poisoned");
            if ledger::dispatch_enabled(&state.conn, &attempt.turn)? {
                ledger::check_dispatch_grants(&state.conn, &attempt.turn)?;
            }
            if cancel.load(Ordering::SeqCst) || fence.is_stopped() {
                return Err("已停止".into());
            }
        }
        let trace = activity::start_trace(&mut cmd, execution_v5, Some(attempt));
        let child = cmd
            .arg(&paths.worker)
            .arg("--activity")
            .env("ELECTRON_RUN_AS_NODE", "1")
            .env("SWARM_DATA_DIR", &paths.root)
            .env_remove("NODE_OPTIONS")
            .env_remove("NODE_PATH")
            .env("PWD", exec_cwd)
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let timeout = bot["timeoutMs"].as_u64().unwrap_or(0);
        let pgid = child.id() as i32;
        *drained = false;
        let exchanged =
            Worker(Some(child)).exchange(&input, cancel, timeout, 8 * 1024 * 1024, |_| {});
        *drained = crate::os_proc::gone(-pgid);
        worker_result(storage, bot, Some(attempt), exchanged, *drained, native_v4, trace)
    })();
    drop(bridge_guard);
    drop(ro_overlay_view);

    let (text, _) = match exec_res {
        Ok(v) => v,
        Err(e) => {
            if let Some(sb) = sandbox {
                sb.cleanup();
            }
            return Err(e);
        }
    };

    let Some(sb) = sandbox else {
        return Ok(text_reply(text, verify));
    };
    if cancel.load(Ordering::SeqCst) {
        fence.stop();
        sb.cleanup();
        return Err("已停止".into());
    }
    let effective_pub_mode = publication_mode(bot, publish_mode);
    let child_pass_noop = is_pass(&text);
    finish_sandbox_reply(
        sb,
        text,
        verify,
        effective_pub_mode,
        |sb, edits, effective_pub_mode| {
            use crate::workspace::FileEdit;
            let mut policy = scope_val
                .and_then(|s| s.get("policy"))
                .and_then(|p| serde_json::from_value::<WorkspacePolicy>(p.clone()).ok())
                .unwrap_or_else(|| WorkspacePolicy {
                    write_scope_globs: vec!["**".into()],
                    ..WorkspacePolicy::default()
                });
            if scope_val.and_then(|s| s.get("policy")).is_none()
                && policy.write_scope_globs.is_empty()
            {
                policy.write_scope_globs = vec!["**".into()];
            }
            let scope_paths: Option<Vec<String>> = scope_val
                .and_then(|s| s.get("paths"))
                .and_then(|p| serde_json::from_value(p.clone()).ok())
                .filter(|v: &Vec<String>| !v.is_empty());
            for edit in &edits {
                if let Some(allowed_paths) = &scope_paths {
                    if !allowed_paths.iter().any(|p| p == &edit.path) {
                        return Err("GATE_FAILED: 修改超出冻结范围".into());
                    }
                }
                if matches!(&edit.edit, FileEdit::Write { bytes, .. } if std::str::from_utf8(bytes).is_ok_and(crate::attachments::may_contain_credentials))
                {
                    return Err("GATE_FAILED: 产物可能包含凭据".into());
                }
            }
            if execution_v5 && turn_staging.is_none() && !(child_pass_noop && edits.is_empty()) {
                let raw_acc: Option<String> = {
                    let st = storage.lock().expect("storage mutex poisoned");
                    if let Some(group) = &attempt.group {
                        st.conn
                            .query_row(
                                "SELECT json_extract(config_snapshot_json,'$.acceptance') FROM swarm_group_turns WHERE id=?1 AND group_id=?2",
                                params![attempt.turn, group],
                                |r| r.get(0),
                            )
                            .optional()
                            .ok()
                            .flatten()
                    } else {
                        st.conn
                            .query_row(
                                "SELECT json_extract(config_json,'$.acceptance') FROM swarm_direct_turns WHERE id=?1",
                                [&attempt.turn],
                                |r| r.get(0),
                            )
                            .optional()
                            .ok()
                            .flatten()
                    }
                };
                if let Some(acc) = raw_acc
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<acceptance::Spec>(s).ok())
                {
                    let changed_paths: Vec<String> = edits.iter().map(|e| e.path.clone()).collect();
                    let mut untouched = std::collections::BTreeMap::new();
                    for path in acc.authorized_paths.keys() {
                        if !edits.iter().any(|e| &e.path == path) {
                            if let Ok(opt) = acceptance::read_regular_utf8_opt(sb.work_dir(), path) {
                                untouched.insert(path.clone(), opt);
                            }
                        }
                    }
                    acc.evaluate_candidates(
                        cwd,
                        &changed_paths,
                        |p| {
                            if let Some(ed) = edits.iter().find(|e| e.path == p) {
                                return match &ed.edit {
                                    FileEdit::Write { bytes, .. } => Some(bytes.as_slice()),
                                    FileEdit::Delete { .. } => None,
                                };
                            }
                            untouched.get(p).and_then(|b| b.as_deref())
                        },
                        false,
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
            let seal = |report: &WorkspaceReport, manifest: Option<&str>| {
                ledger_write(storage, |tx| {
                    if let (Some(gop), Some(gep), Some(sv)) = (grant_op_id, grant_epoch, scope_val)
                    {
                        attempt.seal_direct(
                            tx,
                            report,
                            manifest,
                            ledger::DirectSeal {
                                root: cwd,
                                identity: &sb.workspace().directory_identity(),
                                grant_op_id: gop,
                                grant_epoch: gep,
                                scope_val: sv,
                            },
                        )
                    } else {
                        attempt.seal(tx, report, manifest)
                    }
                })
                .map_err(|e| crate::workspace::WorkspaceError {
                    code: "OUTCOME_UNKNOWN",
                    message: e.to_string(),
                })
            };
            if let (Some(st), PublishMode::Auto) = (turn_staging, effective_pub_mode) {
                return st
                    .stage_run_changes(sb, &policy, None, fence, edits, seal)
                    .map_err(|e| format!("{}: {}", e.code, e.message));
            }
            let baselines: Vec<(String, Option<Vec<u8>>)> = edits
                .iter()
                .map(|c| (c.path.clone(), c.base.clone()))
                .collect();
            if baselines.is_empty() {
                let report = WorkspaceReport {
                    status: WorkspaceStatus::NoChanges,
                    patch_id: None,
                    sha256: None,
                    changed_paths: vec![],
                    conflicting_paths: vec![],
                    reason: None,
                };
                ledger_write(storage, |tx| attempt.seal(tx, &report, None))
                    .map_err(|e| format!("OUTCOME_UNKNOWN: {e}"))?;
                return Ok((report, false));
            }
            let permit = || {
                let check = || {
                    let conn = crate::storage::readonly_connection(&paths.root)?;
                    crate::storage::artifacts::check_root(
                        &conn,
                        &sb.workspace().directory_identity(),
                    )
                };
                check().map_err(|e| crate::workspace::WorkspaceError {
                    code: e.code,
                    message: e.message,
                })
            };
            let draft = sb
                .workspace()
                .begin_with_frozen_baselines(
                    fence,
                    policy,
                    effective_pub_mode,
                    &baselines,
                    sb.run_id().into(),
                )
                .map_err(|e| format!("{}: {}", e.code, e.message))?;
            SerialMergeQueue::finish_with_permit(draft, edits, seal, permit)
                .map(|report| (report, false))
                .map_err(|e| format!("{}: {}", e.code, e.message))
        },
    )
}

fn text_reply(mut text: String, verify: bool) -> CallResult {
    let mut path_verification = None;
    if verify && !is_pass(&text) {
        let (warning, check) = verify_claimed_paths(&text, &[]);
        if let Some(warning) = warning {
            text.push_str(&warning);
            path_verification = Some(check);
        }
    }
    CallResult {
        text,
        report: None,
        staged: false,
        counts: None,
        diffs: None,
        path_verification,
    }
}

fn finish_sandbox_reply(
    sb: ApfsCowSandbox,
    mut text: String,
    verify: bool,
    mode: PublishMode,
    publish: impl FnOnce(
        &ApfsCowSandbox,
        Vec<SandboxChange>,
        PublishMode,
    ) -> std::result::Result<(WorkspaceReport, bool), String>,
) -> Result<CallResult> {
    let edits = match sb.collect_changes() {
        Ok(edits) => edits,
        Err(e) => {
            sb.cleanup();
            return Err(format!("{}: {}", e.code, e.message).into());
        }
    };
    let pass = is_pass(&text);
    let verify = verify && (!pass || !edits.is_empty());
    let mode = if verify && pass {
        text = "成员声明未参与，但沙箱发现实际变更。已保留补丁供审阅。".into();
        PublishMode::PatchOnly
    } else {
        mode
    };
    let actual: Vec<_> = edits.iter().map(|edit| edit.path.clone()).collect();
    let evidence = build_host_myers_diffs(&edits, verify);
    let published = publish(&sb, edits, mode);
    sb.cleanup();
    let (mut report, was_staged) = published?;
    let mut diffs = None;
    let mut path_verification = None;
    if verify
        && !matches!(
            report.status,
            WorkspaceStatus::GateFailed | WorkspaceStatus::Stopped
        )
    {
        let (warning, check) = verify_claimed_paths(&text, &actual);
        if let Some(warning) = warning {
            text.push_str(&warning);
        }
        path_verification = Some(check);
        report.changed_paths = actual;
        if matches!(
            report.status,
            WorkspaceStatus::Merged | WorkspaceStatus::Skipped | WorkspaceStatus::NoChanges
        ) && !evidence.items.is_empty()
        {
            text.push_str(&evidence.markdown);
            diffs = Some(evidence.items);
        }
    }
    let summary = match report.status {
        WorkspaceStatus::NoChanges => String::new(),
        WorkspaceStatus::Merged => format!(
            "\n\n[CoW · merged] 已串行合回：{}",
            report.changed_paths.join(", ")
        ),
        WorkspaceStatus::Conflict => format!(
            "\n\n[CoW · conflict] 合并冲突（未写入真实目录），补丁 {}：{}",
            report.patch_id.as_deref().unwrap_or("-"),
            report.conflicting_paths.join(", ")
        ),
        WorkspaceStatus::GateFailed => format!(
            "\n\n[CoW · gate_failed] 契约门禁未通过（未写入真实目录），补丁 {}：{}",
            report.patch_id.as_deref().unwrap_or("-"),
            report.reason.as_deref().unwrap_or("门禁拦截")
        ),
        WorkspaceStatus::Skipped if was_staged => format!(
            "\n\n{}{}",
            ledger::STAGED_PENDING_TAG,
            report.changed_paths.join(", ")
        ),
        WorkspaceStatus::Skipped => format!(
            "\n\n[CoW · skipped (.patch)] 已生成独立补丁 {}：{}",
            report.patch_id.as_deref().unwrap_or("-"),
            report.changed_paths.join(", ")
        ),
        WorkspaceStatus::Stopped => "\n\n[CoW · stopped] 已停止，未写入真实目录".into(),
        WorkspaceStatus::Unknown => format!(
            "\n\n[CoW · unknown] 结果待核验：{}",
            report.reason.as_deref().unwrap_or("未确认")
        ),
    };
    text.push_str(&summary);
    Ok(CallResult {
        text,
        report: Some(report),
        staged: was_staged,
        counts: evidence.counts,
        diffs,
        path_verification,
    })
}

pub(crate) const EPOCH_TURNS: usize = 25;
pub(crate) const SHARED_PREFIX_END_MARKER: &str = "<!-- SWARM_SHARED_PREFIX_END -->";
const ACTIVE_MSG_MASK_BYTES: usize = 1600;
const MAX_INLINE_HYDRATION_BYTES: usize = 32 * 1024;

fn floor_str_utf8(s: &str, max_bytes: usize) -> usize {
    let mut i = max_bytes.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn lookup_resume_watermark(
    storage: &Mutex<Storage>,
    session_id: &str,
    fp: &str,
    grant_epoch: i64,
    sid: &str,
) -> Option<usize> {
    let st = storage.lock().expect("storage mutex poisoned");
    let raw: String = st
        .conn
        .query_row(
            "SELECT result_json FROM swarm_ops
             WHERE actor='system' AND scope='resume_watermark' AND op=?1 AND intent=?2",
            params![session_id, fp],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()??;
    let val: Value = serde_json::from_str(&raw).ok()?;
    if val["sid"].as_str() != Some(sid) || val["grantEpoch"].as_i64() != Some(grant_epoch) {
        return None;
    }
    val["sentCount"].as_u64().map(|n| n as usize)
}

fn save_resume_watermark(
    storage: &Mutex<Storage>,
    session_id: &str,
    fp: &str,
    grant_epoch: i64,
    sid: &str,
    sent_count: usize,
) {
    let payload = json!({
        "sid": sid,
        "grantEpoch": grant_epoch,
        "sentCount": sent_count,
    });
    let digest = sha256_hex(payload.to_string().as_bytes());
    let _ = ledger_write(storage, |tx| {
        tx.execute(
            "INSERT INTO swarm_ops(id,actor,scope,op,intent,digest,state,target_id,result_json,updated_ms)
             VALUES(?1,'system','resume_watermark',?2,?3,?4,'done',?2,?5,?6)
             ON CONFLICT(actor,scope,op,intent) DO UPDATE SET
               digest=excluded.digest,
               result_json=excluded.result_json,
               updated_ms=excluded.updated_ms",
            params![new_uuid(), session_id, fp, digest, payload.to_string(), now_ms()],
        )?;
        Ok(())
    });
}

fn is_noise_system_msg(m: &Value) -> bool {
    if m["role"].as_str() != Some("system") {
        return false;
    }
    if m["settleOnly"] == true || matches!(m["status"].as_str(), Some("running" | "passed")) {
        return true;
    }
    let text = m["text"].as_str().unwrap_or("");
    text.is_empty()
        || text == "正在执行"
        || text.starts_with("自动备援重试")
        || text == "未参与：判断这条消息不需要我回复"
}

fn collect_sandbox_spec_from_group(
    data_dir: &Path,
    group_id: &str,
    max_seq: Option<i64>,
    extra_attachments: &[crate::attachments::Attachment],
) -> (String, usize, Vec<ContextAttachmentEntry>, Vec<ContextPatchEntry>) {
    let mut lines = Vec::new();
    let mut att_seen = BTreeSet::new();
    let mut atts = Vec::new();
    let mut patch_seen = BTreeSet::new();
    let mut patches = Vec::new();

    if let Ok(conn) = crate::storage::readonly_connection(data_dir) {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT seq, turn_id, sender_type, sender_name, msg_kind, content_md, attachments_json, run_id, merge_status, patch_ref, telemetry_json, created_at_ms
             FROM swarm_group_messages WHERE group_id=?1 AND (?2 IS NULL OR seq <= ?2) ORDER BY seq ASC",
        ) {
            if let Ok(rows) = stmt.query_map(params![group_id, max_seq], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, Option<String>>(9)?,
                    r.get::<_, Option<String>>(10)?,
                    r.get::<_, i64>(11)?,
                ))
            }) {
                for r in rows.flatten() {
                    let (seq, tid, stype, sname, kind, content, att_raw, run_id, merge_st, patch_ref, tele_raw, at) = r;
                    if kind == "progress"
                        && (content.is_empty() || content == "未参与：判断这条消息不需要我回复")
                    {
                        continue;
                    }
                    let att_val: Value = serde_json::from_str(&att_raw).unwrap_or_else(|_| json!([]));
                    if let Some(arr) = att_val.as_array() {
                        for item in arr {
                            if let Some(aid) = item.get("assetId").and_then(Value::as_str) {
                                if att_seen.insert(aid.to_owned()) {
                                    atts.push(ContextAttachmentEntry {
                                        required: extra_attachments.iter().any(|a| a.asset_id() == Some(aid)),
                                        asset_id: aid.to_owned(),
                                        name: item.get("name").and_then(Value::as_str).unwrap_or("attachment").to_owned(),
                                    });
                                }
                            }
                        }
                    }
                    let tele: Value = tele_raw
                        .as_deref()
                        .and_then(|s| serde_json::from_str(s).ok())
                        .unwrap_or_else(|| json!({}));
                    let changed: Vec<String> = tele
                        .get("changedPaths")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                        .unwrap_or_default();
                    if let Some(pid) = patch_ref.as_deref().filter(|s| !s.is_empty()) {
                        if patch_seen.insert(pid.to_owned()) {
                            patches.push(ContextPatchEntry {
                                seq,
                                run_id: run_id.clone().unwrap_or_default(),
                                patch_id: pid.to_owned(),
                                sender_name: sname.clone(),
                                changed_paths: changed.clone(),
                            });
                        }
                    }
                    lines.push(
                        json!({
                            "seq": seq,
                            "turnId": tid,
                            "senderType": stype,
                            "senderName": sname,
                            "text": content,
                            "mergeStatus": merge_st,
                            "patchId": patch_ref,
                            "changedPaths": changed,
                            "attachments": att_val,
                            "at": at,
                        })
                        .to_string(),
                    );
                }
            }
        }
    }
    for extra in extra_attachments {
        if let Some(aid) = extra.asset_id() {
            if att_seen.insert(aid.to_owned()) {
                atts.push(ContextAttachmentEntry {
                    required: true,
                    asset_id: aid.to_owned(),
                    name: extra.label().to_owned(),
                });
            }
        }
    }
    let count = lines.len();
    (lines.join("\n"), count, atts, patches)
}

impl Turn {
    fn mount_turn_sandbox_context(
        &self,
        sb: &ApfsCowSandbox,
        attempt: Option<&ledger::Attempt>,
    ) -> std::result::Result<(), String> {
        let group_id = self
            .group
            .as_ref()
            .map(|g| g.group.as_str())
            .or_else(|| attempt.and_then(|a| a.group.as_deref()));
        let (jsonl, count, atts, patches) = if let Some(gid) = group_id {
            let max_seq = self
                .replacement
                .as_ref()
                .and_then(|_| self.all_messages.iter().filter_map(|m| m["seq"].as_i64()).max());
            collect_sandbox_spec_from_group(&self.paths.root, gid, max_seq, &self.turn_attachments)
        } else {
            let mut lines = Vec::new();
            let mut att_seen = BTreeSet::new();
            let mut atts = Vec::new();
            let mut patch_seen = BTreeSet::new();
            let mut patches = Vec::new();
            for (idx, m) in self.all_messages.iter().enumerate() {
                if is_noise_system_msg(m) {
                    continue;
                }
                lines.push(m.to_string());
                if let Some(arr) = m.get("attachments").and_then(Value::as_array) {
                    for a in arr {
                        if let Some(aid) = a.get("assetId").and_then(Value::as_str) {
                            if att_seen.insert(aid.to_owned()) {
                                atts.push(ContextAttachmentEntry {
                                    required: self.turn_attachments.iter().any(|a| a.asset_id() == Some(aid)),
                                    asset_id: aid.to_owned(),
                                    name: a.get("name").and_then(Value::as_str).unwrap_or("attachment").to_owned(),
                                });
                            }
                        }
                    }
                }
                if let Some(pid) = m.get("patchId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    if patch_seen.insert(pid.to_owned()) {
                        let changed = m
                            .get("changedPaths")
                            .and_then(Value::as_array)
                            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                            .unwrap_or_default();
                        patches.push(ContextPatchEntry {
                            seq: m["seq"].as_i64().unwrap_or((idx + 1) as i64),
                            run_id: m["runId"].as_str().unwrap_or("").to_owned(),
                            patch_id: pid.to_owned(),
                            sender_name: m["name"].as_str().unwrap_or("assistant").to_owned(),
                            changed_paths: changed,
                        });
                    }
                }
            }
            for extra in &self.turn_attachments {
                if let Some(aid) = extra.asset_id() {
                    if att_seen.insert(aid.to_owned()) {
                        atts.push(ContextAttachmentEntry {
                            required: true,
                            asset_id: aid.to_owned(),
                            name: extra.label().to_owned(),
                        });
                    }
                }
            }
            let count = lines.len();
            (lines.join("\n"), count, atts, patches)
        };
        sb.mount_context_view(&SandboxContextSpec {
            data_dir: &self.paths.root,
            scope_label: &self.scope_key,
            messages_jsonl: &jsonl,
            message_count: count,
            attachments: &atts,
            patches: &patches,
        })
        .map_err(|e| format!("{}: {}", e.code, e.message))
    }
}

fn mount_attempt_sandbox_context(
    data_dir: &Path,
    attempt: &ledger::Attempt,
    sb: &ApfsCowSandbox,
) -> std::result::Result<(), String> {
    let (scope_label, jsonl, count, atts, patches) = if let Some(gid) = attempt.group.as_deref() {
        let conn = crate::storage::readonly_connection(data_dir).map_err(|e| e.message)?;
        let raw: String = conn.query_row(
            "SELECT attachments_json FROM swarm_group_messages WHERE group_id=?1 AND turn_id=?2 AND sender_type='user' LIMIT 1",
            params![gid, attempt.turn], |r| r.get(0),
        ).optional().map_err(|e| e.to_string())?.unwrap_or_else(|| "[]".into());
        let items = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        let required = crate::attachments::parse(Some(&items)).map_err(|e| e.message)?;
        let (j, c, a, p) = collect_sandbox_spec_from_group(data_dir, gid, None, &required);
        (format!("group:{gid}"), j, c, a, p)
    } else {
        let mut atts = Vec::new();
        let mut line = String::new();
        if let Ok(conn) = crate::storage::readonly_connection(data_dir) {
            if let Ok(Some(raw)) = conn
                .query_row(
                    "SELECT input_json FROM swarm_direct_turns WHERE id=?1",
                    [&attempt.turn],
                    |r| r.get::<_, String>(0),
                )
                .optional()
            {
                if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                    if let Some(arr) = val.get("attachments").and_then(Value::as_array) {
                        for item in arr {
                            if let Some(aid) = item.get("assetId").and_then(Value::as_str) {
                                atts.push(ContextAttachmentEntry {
                                    required: true,
                                    asset_id: aid.to_owned(),
                                    name: item.get("name").and_then(Value::as_str).unwrap_or("attachment").to_owned(),
                                });
                            }
                        }
                    }
                    line = val.to_string();
                }
            }
        }
        let count = usize::from(!line.is_empty());
        (format!("turn:{}", attempt.turn), line, count, atts, Vec::new())
    };
    sb.mount_context_view(&SandboxContextSpec {
        data_dir,
        scope_label: &scope_label,
        messages_jsonl: &jsonl,
        message_count: count,
        attachments: &atts,
        patches: &patches,
    })
    .map_err(|e| format!("{}: {}", e.code, e.message))
}

fn partition_prior_turns(messages: &[Value]) -> (Vec<Vec<Value>>, Value) {
    let Some((current, prior_slice)) = messages.split_last() else {
        return (Vec::new(), json!({}));
    };
    let mut turns: Vec<Vec<Value>> = Vec::new();
    for m in prior_slice {
        if is_noise_system_msg(m) {
            continue;
        }
        if m["role"].as_str() == Some("user") || turns.is_empty() {
            turns.push(vec![m.clone()]);
        } else if let Some(last_turn) = turns.last_mut() {
            last_turn.push(m.clone());
        }
    }
    (turns, current.clone())
}

fn condense_single_turn_for_epoch(turn_num: usize, msgs: &[Value]) -> String {
    let mut seq_label = String::new();
    let mut user_goal = String::new();
    let mut replies = Vec::new();
    let mut files = BTreeSet::new();
    let mut patches = BTreeSet::new();
    let mut atts = Vec::new();
    let mut errors = Vec::new();

    for m in msgs {
        if seq_label.is_empty() {
            if let Some(s) = m["seq"].as_i64() {
                seq_label = format!(" seq={s}");
            }
        }
        let role = m["role"].as_str().unwrap_or("assistant");
        let name = m["name"].as_str().unwrap_or(role);
        let text = m["text"].as_str().unwrap_or("").trim();
        if let Some(arr) = m.get("attachments").and_then(Value::as_array) {
            for a in arr {
                let aname = a
                    .get("name")
                    .or_else(|| a.get("path"))
                    .and_then(Value::as_str)
                    .unwrap_or("attachment");
                if let Some(aid) = a.get("assetId").and_then(Value::as_str) {
                    atts.push(format!("{aname}({aid})"));
                } else {
                    atts.push(aname.to_owned());
                }
            }
        }
        if let Some(arr) = m.get("changedPaths").and_then(Value::as_array) {
            for p in arr.iter().filter_map(Value::as_str) {
                files.insert(p.to_owned());
            }
        }
        if let Some(pid) = m.get("patchId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            patches.insert(pid.to_owned());
        }
        match role {
            "user" if user_goal.is_empty() => {
                let single = text.replace('\n', " ");
                user_goal = single[..floor_str_utf8(&single, 220)].to_owned();
            }
            "error" => {
                let single = text.replace('\n', " ");
                errors.push(format!("{name}: {}", &single[..floor_str_utf8(&single, 160)]));
            }
            "assistant" => {
                let single = text.replace('\n', " ");
                replies.push(format!("{name}: {}", &single[..floor_str_utf8(&single, 220)]));
            }
            _ => {}
        }
    }
    let mut parts = vec![format!("- [T#{turn_num}{seq_label}] 目标: {user_goal}")];
    if !replies.is_empty() {
        parts.push(format!("结论: {}", replies.join(" / ")));
    }
    if !files.is_empty() {
        parts.push(format!("变更: {}", files.into_iter().collect::<Vec<_>>().join(", ")));
    }
    if !patches.is_empty() {
        parts.push(format!("补丁: {}", patches.into_iter().collect::<Vec<_>>().join(", ")));
    }
    if !atts.is_empty() {
        parts.push(format!("附件: {}", atts.join(", ")));
    }
    if !errors.is_empty() {
        parts.push(format!("异常: {}", errors.join(" / ")));
    }
    parts.join(" | ")
}

fn load_or_freeze_epoch(
    storage: &Mutex<Storage>,
    scope_key: &str,
    epoch_idx: usize,
    epoch_turns: &[Vec<Value>],
) -> String {
    let start_turn = epoch_idx * EPOCH_TURNS + 1;
    let end_turn = start_turn + epoch_turns.len().saturating_sub(1);
    let intent = format!("epoch:{epoch_idx}");
    // Messages can settle in place without changing their sequence or the epoch boundaries.
    let digest = sha256_hex(&serde_json::to_vec(epoch_turns).expect("JSON messages"));
    {
        let st = storage.lock().expect("storage mutex poisoned");
        if let Ok(Some((old_digest, Some(raw)))) = st
            .conn
            .query_row(
                "SELECT digest, result_json FROM swarm_ops
                 WHERE actor='system' AND scope='context_epoch' AND op=?1 AND intent=?2",
                params![scope_key, intent],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .optional()
        {
            if old_digest == digest {
                if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                    if let Some(s) = val["summary"].as_str() {
                        return s.to_owned();
                    }
                }
            }
        }
    }

    let mut block = format!("[冻结历史纪元 #{} · 第 {start_turn}..{end_turn} 轮]\n", epoch_idx + 1);
    for (offset, t) in epoch_turns.iter().enumerate() {
        block.push_str(&condense_single_turn_for_epoch(start_turn + offset, t));
        block.push('\n');
    }
    let payload = json!({
        "epoch": epoch_idx,
        "startTurn": start_turn,
        "endTurn": end_turn,
        "summary": block,
    });
    let _ = ledger_write(storage, |tx| {
        tx.execute(
            "INSERT INTO swarm_ops(id,actor,scope,op,intent,digest,state,target_id,result_json,updated_ms)
             VALUES(?1,'system','context_epoch',?2,?3,?4,'done',?2,?5,?6)
             ON CONFLICT(actor,scope,op,intent) DO UPDATE SET
               digest=excluded.digest,
               result_json=excluded.result_json,
               updated_ms=excluded.updated_ms",
            params![new_uuid(), scope_key, intent, digest, payload.to_string(), now_ms()],
        )?;
        Ok(())
    });
    block
}

fn format_active_epoch_turn(turn_num: usize, msgs: &[Value]) -> String {
    let mut out = format!("### Turn #{turn_num}\n");
    for m in msgs {
        let role = m["role"].as_str().unwrap_or("assistant");
        let name = m["name"].as_str().unwrap_or(role);
        let seq_tag = m["seq"]
            .as_i64()
            .map(|s| format!("seq={s} "))
            .unwrap_or_default();
        let text = m["text"].as_str().unwrap_or("");
        let clip = floor_str_utf8(text, ACTIVE_MSG_MASK_BYTES);
        out.push_str(&format!("[{seq_tag}{role} {name}] {}", &text[..clip]));
        if clip < text.len() {
            out.push_str(&format!(
                " [...输出共 {} 字节，完整原文见 .swarm-context/messages.jsonl 或 group_context_read]",
                text.len()
            ));
        }
        if let Some(arr) = m.get("changedPaths").and_then(Value::as_array).filter(|a| !a.is_empty()) {
            let paths: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
            out.push_str(&format!(" [changedPaths: {}]", paths.join(", ")));
        }
        if let Some(pid) = m.get("patchId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            out.push_str(&format!(" [patchId: {pid}]"));
        }
        if let Some(arr) = m.get("attachments").and_then(Value::as_array).filter(|a| !a.is_empty()) {
            let labels: Vec<String> = arr
                .iter()
                .map(|a| {
                    let n = a
                        .get("name")
                        .or_else(|| a.get("path"))
                        .and_then(Value::as_str)
                        .unwrap_or("attachment");
                    if let Some(aid) = a.get("assetId").and_then(Value::as_str) {
                        format!("{n}({aid})")
                    } else {
                        n.to_owned()
                    }
                })
                .collect();
            out.push_str(&format!(" [attachments: {}]", labels.join(", ")));
        }
        out.push('\n');
    }
    out
}

fn extract_query_keywords(query: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut ascii_tok = String::new();
    let mut cjk_run: Vec<char> = Vec::new();

    let flush_ascii = |tok: &mut String, seen: &mut BTreeSet<String>, out: &mut Vec<String>| {
        if tok.len() >= 2 && seen.insert(tok.clone()) {
            out.push(tok.clone());
        }
        tok.clear();
    };
    let flush_cjk = |run: &mut Vec<char>, seen: &mut BTreeSet<String>, out: &mut Vec<String>| {
        if run.len() >= 2 {
            let full: String = run.iter().collect();
            if full.chars().count() <= 8 && seen.insert(full.clone()) {
                out.push(full);
            }
            for win in run.windows(2) {
                let bg: String = win.iter().collect();
                if seen.insert(bg.clone()) {
                    out.push(bg);
                }
            }
        }
        run.clear();
    };

    for ch in query.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/') {
            flush_cjk(&mut cjk_run, &mut seen, &mut out);
            ascii_tok.push(ch.to_ascii_lowercase());
        } else if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
            flush_ascii(&mut ascii_tok, &mut seen, &mut out);
            cjk_run.push(ch);
        } else {
            flush_ascii(&mut ascii_tok, &mut seen, &mut out);
            flush_cjk(&mut cjk_run, &mut seen, &mut out);
        }
        if out.len() >= 32 {
            break;
        }
    }
    flush_ascii(&mut ascii_tok, &mut seen, &mut out);
    flush_cjk(&mut cjk_run, &mut seen, &mut out);
    out
}

fn score_text_keywords(text_lower: &[u8], keywords: &[String]) -> (usize, Option<usize>) {
    let mut score = 0usize;
    let mut first_pos = None;
    for kw in keywords {
        let needle = kw.as_bytes();
        if let Some(pos) = memchr::memmem::find(text_lower, needle) {
            score += needle.len().max(2);
            if first_pos.is_none() {
                first_pos = Some(pos);
            }
        }
    }
    (score, first_pos)
}

impl Turn {
    fn build_blackboard_recitation(&self, prior_turns: &[Vec<Value>]) -> String {
        let mut out = String::from("[尾部黑板复述 · Blackboard Recitation]\n");
        let focus = self.raw_user_query.replace('\n', " ");
        let focus_clip = &focus[..floor_str_utf8(&focus, 260)];
        out.push_str(&format!(
            "- 当前焦点: {}\n",
            if focus_clip.trim().is_empty() {
                "基于附件与上下文执行本轮请求"
            } else {
                focus_clip.trim()
            }
        ));

        let mut recent_changes = Vec::new();
        let mut latest_err = None;
        let mut att_seen = BTreeSet::new();
        let mut att_entries = Vec::new();

        for (t_idx, t) in prior_turns.iter().enumerate() {
            for m in t {
                if m["role"].as_str() == Some("error") && t_idx + 3 >= prior_turns.len() {
                    let etext = m["text"].as_str().unwrap_or("").replace('\n', " ");
                    latest_err = Some(format!(
                        "{}: {}",
                        m["name"].as_str().unwrap_or("成员"),
                        &etext[..floor_str_utf8(&etext, 180)]
                    ));
                }
                let paths: Vec<&str> = m
                    .get("changedPaths")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let pid = m.get("patchId").and_then(Value::as_str).filter(|s| !s.is_empty());
                if !paths.is_empty() || pid.is_some() {
                    recent_changes.push(format!(
                        "T#{} {}({}): {}{}",
                        t_idx + 1,
                        m["name"].as_str().unwrap_or("成员"),
                        m["status"].as_str().unwrap_or("done"),
                        if paths.is_empty() { "-".to_owned() } else { paths.join(", ") },
                        pid.map(|p| format!(" [patch={p}]")).unwrap_or_default()
                    ));
                }
                if let Some(arr) = m.get("attachments").and_then(Value::as_array) {
                    for a in arr {
                        let aname = a
                            .get("name")
                            .or_else(|| a.get("path"))
                            .and_then(Value::as_str)
                            .unwrap_or("attachment");
                        if let Some(aid) = a.get("assetId").and_then(Value::as_str) {
                            if att_seen.insert(aid.to_owned()) {
                                let sha = aid.strip_prefix("att:").unwrap_or(aid);
                                att_entries.push(format!(
                                    "{aname} ({aid} -> .swarm-context/attachments/att-{sha}.txt)"
                                ));
                            }
                        }
                    }
                }
            }
        }
        for extra in &self.turn_attachments {
            if let Some(aid) = extra.asset_id() {
                if att_seen.insert(aid.to_owned()) {
                    let sha = aid.strip_prefix("att:").unwrap_or(aid);
                    att_entries.push(format!(
                        "{} ({aid} -> .swarm-context/attachments/att-{sha}.txt)",
                        extra.label()
                    ));
                }
            }
        }

        if let Some(err_line) = latest_err {
            out.push_str(&format!("- 最近待决异常: {err_line}\n"));
        }
        if recent_changes.is_empty() {
            out.push_str("- 近期文件变更: 暂无已记录工作区变更\n");
        } else {
            let start = recent_changes.len().saturating_sub(8);
            out.push_str(&format!(
                "- 近期文件变更: {}\n",
                recent_changes[start..].join(" ; ")
            ));
        }
        if !att_entries.is_empty() {
            out.push_str(&format!("- 大附件索引: {}\n", att_entries.join(" ; ")));
        }

        if let Ok(rd) = fs::read_dir(&self.cwd) {
            let mut entries: Vec<String> = rd
                .flatten()
                .filter_map(|e| {
                    let n = e.file_name().to_str()?.to_owned();
                    if n.starts_with('.') || matches!(n.as_str(), "node_modules" | "target") {
                        return None;
                    }
                    let suffix = if e.file_type().ok().is_some_and(|t| t.is_dir()) { "/" } else { "" };
                    Some(format!("{n}{suffix}"))
                })
                .collect();
            entries.sort();
            entries.truncate(16);
            let cg = if self.cwd.join(".codegraph").is_dir() {
                " (.codegraph 索引已就绪)"
            } else {
                ""
            };
            if !entries.is_empty() || !cg.is_empty() {
                out.push_str(&format!("- 工作区锚点{cg}: {}\n", entries.join(", ")));
            }
        }
        out
    }

    fn build_inline_hydration(&self, prior_turns: &[Vec<Value>]) -> Option<String> {
        let keywords = extract_query_keywords(&self.raw_user_query);
        let mut budget = MAX_INLINE_HYDRATION_BYTES;
        let mut sections: Vec<String> = Vec::new();
        let mut hydrated_assets = BTreeSet::new();

        // 1. Current-turn large attachments (highest priority for tool-less bots).
        for att in &self.turn_attachments {
            let Some(aid) = att.asset_id() else {
                continue;
            };
            hydrated_assets.insert(aid.to_owned());
            let mut chunks = Vec::new();
            let mut cidx = 0usize;
            while let Ok(ch) = crate::attachments::read_attachment_chunk(&self.paths.root, aid, cidx) {
                let lower = ch.to_lowercase();
                let (score, hit_pos) = score_text_keywords(lower.as_bytes(), &keywords);
                chunks.push((cidx, score, hit_pos, ch));
                cidx += 1;
            }
            if chunks.is_empty() || budget < 256 {
                continue;
            }
            // Order: highest keyword score first, always keeping chunk 0 near front when tied.
            let mut order: Vec<usize> = (0..chunks.len()).collect();
            order.sort_by(|&a, &b| {
                let (_, sa, _, _) = &chunks[a];
                let (_, sb, _, _) = &chunks[b];
                sb.cmp(sa).then_with(|| a.cmp(&b))
            });
            for idx in order {
                if budget < 256 {
                    break;
                }
                let (chunk_no, score, hit_pos, ref text) = chunks[idx];
                if chunk_no > 0 && score == 0 && sections.len() >= 2 {
                    continue;
                }
                let max_slice = budget.saturating_sub(128).min(12 * 1024);
                let start = if let Some(pos) = hit_pos {
                    let approx = floor_str_utf8(text, pos.min(text.len()));
                    floor_str_utf8(text, approx.saturating_sub(max_slice / 3))
                } else {
                    0
                };
                let end = floor_str_utf8(text, (start + max_slice).min(text.len()));
                if end <= start {
                    continue;
                }
                let header = format!(
                    "--- 附件内联片段 {} ({aid} chunk#{chunk_no}) ---\n",
                    att.label()
                );
                let body = &text[start..end];
                let entry = format!("{header}{body}\n");
                if entry.len() > budget {
                    let trim_body = &body[..floor_str_utf8(body, budget.saturating_sub(header.len() + 2))];
                    if !trim_body.is_empty() {
                        let final_entry = format!("{header}{trim_body}\n");
                        budget = budget.saturating_sub(final_entry.len());
                        sections.push(final_entry);
                    }
                    break;
                }
                budget = budget.saturating_sub(entry.len());
                sections.push(entry);
            }
        }

        // 2. Prior turns (frozen epochs, >1600B masked messages, and prior-turn large attachments).
        if budget >= 512 && !keywords.is_empty() {
            let completed_epochs = prior_turns.len() / EPOCH_TURNS;
            let frozen_cutoff = completed_epochs * EPOCH_TURNS;
            let mut candidates: Vec<(usize, usize, String)> = Vec::new();
            for (t_idx, t) in prior_turns.iter().enumerate() {
                for m in t {
                    let text = m["text"].as_str().unwrap_or("");
                    let is_hidden_or_clipped = t_idx < frozen_cutoff || text.len() > ACTIVE_MSG_MASK_BYTES;
                    if is_hidden_or_clipped && !text.is_empty() {
                        let lower = text.to_lowercase();
                        let (score, hit_pos) = score_text_keywords(lower.as_bytes(), &keywords);
                        if score > 0 {
                            let approx = floor_str_utf8(text, hit_pos.unwrap_or(0).min(text.len()));
                            let s = floor_str_utf8(text, approx.saturating_sub(900));
                            let e = floor_str_utf8(text, (s + 2400).min(text.len()));
                            let name = m["name"].as_str().unwrap_or("成员");
                            candidates.push((
                                score,
                                t_idx,
                                format!("--- 历史轮次 T#{} ({name}) 内联命中 ---\n{}\n", t_idx + 1, &text[s..e]),
                            ));
                        }
                    }
                    if let Some(arr) = m.get("attachments").and_then(Value::as_array) {
                        for a in arr {
                            let Some(aid) = a.get("assetId").and_then(Value::as_str) else {
                                continue;
                            };
                            if !hydrated_assets.insert(aid.to_owned()) {
                                continue;
                            }
                            let aname = a.get("name").and_then(Value::as_str).unwrap_or("attachment");
                            let mut cidx = 0usize;
                            while let Ok(ch) =
                                crate::attachments::read_attachment_chunk(&self.paths.root, aid, cidx)
                            {
                                let lower = ch.to_lowercase();
                                let (score, hit_pos) = score_text_keywords(lower.as_bytes(), &keywords);
                                if score > 0 {
                                    let approx = floor_str_utf8(&ch, hit_pos.unwrap_or(0).min(ch.len()));
                                    let s = floor_str_utf8(&ch, approx.saturating_sub(1200));
                                    let e = floor_str_utf8(&ch, (s + 4096).min(ch.len()));
                                    candidates.push((
                                        score + 4,
                                        t_idx,
                                        format!(
                                            "--- 历史附件 {aname} ({aid} chunk#{cidx}) 内联命中 ---\n{}\n",
                                            &ch[s..e]
                                        ),
                                    ));
                                }
                                cidx += 1;
                            }
                        }
                    }
                }
            }
            candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            for (_, _, snippet) in candidates {
                if budget < 256 {
                    break;
                }
                if snippet.len() <= budget {
                    budget = budget.saturating_sub(snippet.len());
                    sections.push(snippet);
                }
            }
        }

        if sections.is_empty() {
            return None;
        }
        let mut out = String::from("[宿主内联上下文 · Host Inline Hydration]\n");
        for sec in sections {
            if out.len() + sec.len() > MAX_INLINE_HYDRATION_BYTES {
                let rem = MAX_INLINE_HYDRATION_BYTES.saturating_sub(out.len());
                if rem > 64 {
                    out.push_str(&sec[..floor_str_utf8(&sec, rem)]);
                }
                break;
            }
            out.push_str(&sec);
        }
        Some(out)
    }

    pub(super) fn build_v3_prompt(
        &self,
        storage: &Mutex<Storage>,
        routing_prompt: &str,
        task: &str,
        needs_inline_hydration: bool,
        resume_watermark: Option<usize>,
    ) -> Result<String> {
        let (prior_turns, current_msg) = partition_prior_turns(&self.all_messages);
        let current_json = serde_json::to_string(&vec![current_msg])?;
        let recitation = self.build_blackboard_recitation(&prior_turns);
        let hydration = if needs_inline_hydration {
            self.build_inline_hydration(&prior_turns)
        } else {
            None
        };

        if let Some(wm) = resume_watermark.filter(|&w| w > 0 && w < self.all_messages.len()) {
            let delta_slice = &self.all_messages[wm..self.all_messages.len() - 1];
            let mut delta_block = String::new();
            let mut idx = 0usize;
            for m in delta_slice {
                if is_noise_system_msg(m) {
                    continue;
                }
                idx += 1;
                delta_block.push_str(&format_active_epoch_turn(idx, std::slice::from_ref(m)));
            }
            let mut resumed = String::new();
            if !delta_block.is_empty() {
                resumed.push_str("[会话增量更新 · Incremental Delta]\n");
                resumed.push_str(&delta_block);
                resumed.push('\n');
            }
            resumed.push_str(&recitation);
            resumed.push('\n');
            if let Some(hyd) = hydration {
                resumed.push_str(&hyd);
                resumed.push('\n');
            }
            resumed.push_str(&format!(
                "本会话消息（按时间顺序，最后一条为本次请求）：\n{current_json}\n你的职责：{routing_prompt}\n当前任务：{task}"
            ));
            return Ok(resumed);
        }

        let mut shared_prefix = String::from("[共享会话上下文 · Epoch 前缀对齐]\n");
        let completed_epochs = prior_turns.len() / EPOCH_TURNS;
        for epoch_idx in 0..completed_epochs {
            let slice = &prior_turns[epoch_idx * EPOCH_TURNS..(epoch_idx + 1) * EPOCH_TURNS];
            let frozen = load_or_freeze_epoch(storage, &self.scope_key, epoch_idx, slice);
            shared_prefix.push_str(&frozen);
            if !shared_prefix.ends_with('\n') {
                shared_prefix.push('\n');
            }
        }
        for (offset, turn_msgs) in prior_turns[completed_epochs * EPOCH_TURNS..].iter().enumerate() {
            let turn_num = completed_epochs * EPOCH_TURNS + offset + 1;
            shared_prefix.push_str(&format_active_epoch_turn(turn_num, turn_msgs));
        }

        let mut full = shared_prefix.replace(
            SHARED_PREFIX_END_MARKER,
            "<!-- SWARM_SHARED_PREFIX_END_ESCAPED -->",
        );
        full.push_str(SHARED_PREFIX_END_MARKER);
        full.push_str("\n\n");
        full.push_str(&recitation);
        full.push('\n');
        if let Some(hyd) = hydration {
            full.push_str(&hyd);
            full.push('\n');
        }
        full.push_str(&format!(
            "本会话消息（按时间顺序，最后一条为本次请求）：\n{current_json}\n你的职责：{routing_prompt}\n当前任务：{task}"
        ));
        Ok(full)
    }
}

const MAX_FILE_DIFF_BYTES: usize = 8 * 1024;
const MAX_TOTAL_DIFF_BYTES: usize = 24 * 1024;

struct HostDiff {
    counts: Option<(usize, usize)>,
    items: Vec<Value>,
    markdown: String,
}

fn build_host_myers_diffs(edits: &[SandboxChange], detailed: bool) -> HostDiff {
    use crate::workspace::{
        review::{compute_bounded_myers, BoundedDiff},
        FileEdit,
    };
    let mut countable = true;

    let mut items = Vec::with_capacity(edits.len());
    let mut combined_md = String::new();
    let mut total_added = 0usize;
    let mut total_removed = 0usize;
    let mut used_bytes = 0usize;

    for edit in edits {
        let new_bytes = match &edit.edit {
            FileEdit::Write { bytes, .. } => Some(bytes.as_slice()),
            FileEdit::Delete { .. } => None,
        };
        let diff = compute_bounded_myers(edit.base.as_deref(), new_bytes);
        if let BoundedDiff::Counted { added, removed, .. } = &diff {
            total_added += added;
            total_removed += removed;
        } else {
            countable = false;
        }
        if !detailed {
            continue;
        }
        let (raw_unified, added, removed, status) = format_bounded_unified_diff(
            &edit.path,
            edit.base.as_deref(),
            new_bytes,
            diff,
            MAX_FILE_DIFF_BYTES,
        );
        let safe_unified = crate::attachments::redact_credentials(&raw_unified).0;

        items.push(json!({
            "path": edit.path,
            "status": status,
            "added": added,
            "removed": removed,
            "unifiedDiff": safe_unified,
        }));

        if used_bytes < MAX_TOTAL_DIFF_BYTES {
            let rem = MAX_TOTAL_DIFF_BYTES.saturating_sub(used_bytes);
            if safe_unified.len() <= rem {
                combined_md.push_str(&safe_unified);
                if !combined_md.ends_with('\n') {
                    combined_md.push('\n');
                }
                used_bytes += safe_unified.len();
            } else {
                let cut = floor_str_utf8(&safe_unified, rem);
                combined_md.push_str(&safe_unified[..cut]);
                combined_md.push_str("\n... (Diff 已按宿主总预算截断，完整补丁见审阅面板)\n");
                used_bytes = MAX_TOTAL_DIFF_BYTES;
            }
        }
    }

    let counts = countable.then_some((total_added, total_removed));
    if items.is_empty() {
        return HostDiff {
            counts,
            items,
            markdown: String::new(),
        };
    }
    let md = format!(
        "\n\n<details><summary>具体修改内容（宿主 0-Token Myers Diff · {} 个文件，+{total_added} / -{total_removed}）</summary>\n\n```diff\n{}```\n</details>",
        items.len(),
        combined_md
    );
    HostDiff {
        counts,
        items,
        markdown: md,
    }
}

fn format_bounded_unified_diff(
    path: &str,
    old: Option<&[u8]>,
    new: Option<&[u8]>,
    diff: crate::workspace::review::BoundedDiff,
    max_bytes: usize,
) -> (String, usize, usize, &'static str) {
    use crate::workspace::review::{BoundedDiff, EditLine};

    let status = match (old, new) {
        (None, Some(_)) => "added",
        (Some(_), None) => "deleted",
        _ => "modified",
    };
    let orig = if old.is_some() {
        format!("a/{path}")
    } else {
        "/dev/null".to_owned()
    };
    let next = if new.is_some() {
        format!("b/{path}")
    } else {
        "/dev/null".to_owned()
    };

    match diff {
        BoundedDiff::Uncountable(reason) => (
            format!("--- {orig}\n+++ {next}\n@@ uncountable ({reason}) @@\n"),
            0,
            0,
            status,
        ),
        BoundedDiff::Counted {
            edits,
            added,
            removed,
            ..
        } => {
            let old_str = std::str::from_utf8(old.unwrap_or_default()).unwrap_or("");
            let new_str = std::str::from_utf8(new.unwrap_or_default()).unwrap_or("");
            let old_lines: Vec<&str> = old_str.split_inclusive('\n').collect();
            let new_lines: Vec<&str> = new_str.split_inclusive('\n').collect();

            let mut ops: Vec<(char, usize, usize, &str)> = Vec::with_capacity(edits.len());
            let (mut oi, mut ni) = (0usize, 0usize);
            for ed in edits {
                match ed {
                    EditLine::Equal => {
                        let line = old_lines.get(oi).copied().unwrap_or("");
                        ops.push((' ', oi + 1, ni + 1, line));
                        oi += 1;
                        ni += 1;
                    }
                    EditLine::Delete => {
                        let line = old_lines.get(oi).copied().unwrap_or("");
                        ops.push(('-', oi + 1, ni + 1, line));
                        oi += 1;
                    }
                    EditLine::Insert => {
                        let line = new_lines.get(ni).copied().unwrap_or("");
                        ops.push(('+', oi + 1, ni + 1, line));
                        ni += 1;
                    }
                }
            }

            let mut out = format!("--- {orig}\n+++ {next}\n");
            let changed_idxs: Vec<usize> = ops
                .iter()
                .enumerate()
                .filter_map(|(idx, (op, _, _, _))| (*op != ' ').then_some(idx))
                .collect();
            const CTX: usize = 3;
            let mut hunks: Vec<(usize, usize)> = Vec::new();
            for c_idx in changed_idxs {
                let s = c_idx.saturating_sub(CTX);
                let e = (c_idx + CTX + 1).min(ops.len());
                if let Some(last) = hunks.last_mut() {
                    if s <= last.1 {
                        last.1 = e;
                        continue;
                    }
                }
                hunks.push((s, e));
            }

            for (s, e) in hunks {
                let slice = &ops[s..e];
                let old_cnt = slice.iter().filter(|(op, _, _, _)| *op != '+').count();
                let new_cnt = slice.iter().filter(|(op, _, _, _)| *op != '-').count();
                let old_start = if old_cnt == 0 {
                    slice[0].1.saturating_sub(1)
                } else {
                    slice
                        .iter()
                        .find(|(op, _, _, _)| *op != '+')
                        .map_or(1, |x| x.1)
                };
                let new_start = if new_cnt == 0 {
                    slice[0].2.saturating_sub(1)
                } else {
                    slice
                        .iter()
                        .find(|(op, _, _, _)| *op != '-')
                        .map_or(1, |x| x.2)
                };
                out.push_str(&format!("@@ -{old_start},{old_cnt} +{new_start},{new_cnt} @@\n"));
                for &(sign, _, _, line) in slice {
                    out.push(sign);
                    out.push_str(line);
                    if !line.ends_with('\n') {
                        out.push_str("\n\\ No newline at end of file\n");
                    }
                    if out.len() > max_bytes {
                        break;
                    }
                }
                if out.len() > max_bytes {
                    let cut = floor_str_utf8(&out, max_bytes);
                    out.truncate(cut);
                    out.push_str("\n... (单文件 Diff 已按宿主预算截断)\n");
                    break;
                }
            }
            (out, added, removed, status)
        }
    }
}

fn normalize_claimed_path_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches(|c: char| {
        matches!(
            c,
            '`' | '\'' | '"' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | '，' | '。' | ':' | '：'
                | ';' | '；' | '*'
        ) || c.is_whitespace()
    });
    let clean = trimmed.strip_prefix("./").unwrap_or(trimmed);
    if clean.is_empty()
        || clean.len() > 256
        || clean.starts_with('/')
        || clean.starts_with('@')
        || clean.starts_with('.')
        || clean.contains("..")
        || clean.contains('\\')
        || clean.contains("://")
        || clean.contains(".swarm-context")
        || clean.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let stem = clean.rsplit('/').next().unwrap_or(clean);
    if stem.is_empty()
        || (!clean.contains('/')
            && !stem.contains('.')
            && !matches!(
                stem.to_ascii_lowercase().as_str(),
                "makefile" | "dockerfile"
            ))
    {
        return None;
    }
    Some(clean.to_owned())
}

fn extract_paths_from_line(line: &str, out: &mut BTreeSet<String>) {
    // 1. Backticked segments (`path/to/file.rs`).
    let mut rest = line;
    while let Some(s) = rest.find('`') {
        let after = &rest[s + 1..];
        let Some(e) = after.find('`') else {
            break;
        };
        if let Some(p) = normalize_claimed_path_token(&after[..e]) {
            out.insert(p);
        }
        rest = &after[e + 1..];
    }
    // Also accept unquoted files at the workspace root.
    for tok in line.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '，' | '、' | '。' | '；' | '：' | '(' | ')' | '（' | '）' | '[' | ']'
            )
    }) {
        if !tok.contains('`') {
            if let Some(p) = normalize_claimed_path_token(tok) {
                out.insert(p);
            }
        }
    }
}

fn structured_path(value: &Value) -> Option<String> {
    let raw = value.as_str()?;
    let p = raw.strip_prefix("./").unwrap_or(raw);
    crate::workspace::validate_path(p).ok().map(|_|p.to_owned())
}

fn extract_claimed_modified_paths(bot_text: &str) -> BTreeSet<String> {
    if let Ok(object) = serde_json::from_str::<Value>(
        bot_text
            .trim()
            .trim_start_matches("```json")
            .trim_end_matches("```"),
    ) {
        if let Some(paths) = object["modifiedFiles"].as_array() {
            return paths
                .iter()
                .filter_map(structured_path)
                .collect();
        }
    }
    let mut section_claimed = BTreeSet::new();
    let mut prose_claimed = BTreeSet::new();
    let mut in_mod_section = false;
    let mut saw_mod_section = false;

    const NEGATIONS: &[&str] = &[
        "未修改",
        "没有修改",
        "无需修改",
        "不修改",
        "不要修改",
        "并未修改",
        "未变更",
        "无变更",
        "无文件修改",
        "仅读取",
        "仅核对",
        "仅审查",
        "仅复核",
        "无需追加",
        "未改动",
        "没有改动",
        "无须修改",
        "未做修改",
        "reviewed only",
        "只读",
        "not modified",
        "unchanged",
        "no changes",
    ];
    const CLAIM_VERBS: &[&str] = &[
        "已修改",
        "修改了",
        "已新建",
        "新建了",
        "已创建",
        "创建了",
        "已更新",
        "更新了",
        "已删除",
        "删除了",
        "已写入",
        "写入了",
        "已重写",
        "重写了",
        "modified ",
        "created ",
        "updated ",
        "deleted ",
        "edited ",
    ];

    for raw_line in bot_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("<details") {
            break;
        }
        if line.starts_with('{') {
            if let Ok(report) = serde_json::from_str::<Value>(line) {
                if let Some(paths) = report["modifiedFiles"].as_array() {
                    section_claimed.extend(
                        paths
                            .iter()
                            .filter_map(structured_path),
                    );
                    saw_mod_section = true;
                    continue;
                }
            }
        }
        if line.starts_with('#') {
            in_mod_section = ["文件修改目的", "修改文件", "改动文件", "变更文件"]
                .iter()
                .any(|h| line.contains(h));
            if in_mod_section {
                saw_mod_section = true;
            }
            continue;
        }
        if in_mod_section {
            let lower = line.to_lowercase();
            let negated = NEGATIONS.iter().any(|n| lower.contains(n))
                || (!CLAIM_VERBS.iter().any(|v| lower.contains(v))
                    && [
                        "核对", "检查", "复核", "审阅", "审查", "reviewed", "verified",
                    ]
                    .iter()
                    .any(|v| lower.contains(v)));
            if negated || matches!(line, "无" | "- 无" | "无。" | "N/A" | "none") {
                continue;
            }
            let target_lhs = [": ", "：", " — ", " – ", " - "]
                .iter()
                .filter_map(|delim| line.find(delim).map(|idx| &line[..idx]))
                .min_by_key(|s| s.len())
                .unwrap_or(line);
            extract_paths_from_line(target_lhs, &mut section_claimed);
        } else {
            for clause in line.split(['，', ',', '；', ';', '。']) {
                let cl = clause.trim();
                if cl.is_empty() {
                    continue;
                }
                let lower = cl.to_ascii_lowercase();
                let attribution = lower.trim_start_matches(|c: char| !c.is_alphabetic());
                if ["上游已", "前序成员已", "其他成员已", "前驱已", "upstream modified "]
                    .iter().any(|prefix| attribution.starts_with(prefix)) {
                    continue;
                }
                if !NEGATIONS.iter().any(|n| lower.contains(n)) {
                    if let Some((_, rest)) =
                        cl.split_once("已仅在").or_else(|| cl.split_once("已在"))
                    {
                        if let Some(end) = [
                            "插入", "修改", "添加", "更新", "删除", "补充", "新增", "追加", "写入",
                        ]
                        .iter()
                        .filter_map(|v| rest.find(v))
                        .min()
                        {
                            if ![
                                "核对", "检查", "审阅", "复核", "审查", "验证", "查看", "阅读",
                                "了解",
                            ]
                            .iter()
                            .any(|v| rest[..end].contains(v))
                            {
                                extract_paths_from_line(&rest[..end], &mut prose_claimed);
                            }
                        }
                    }
                    if let Some(start) = CLAIM_VERBS
                        .iter()
                        .filter_map(|v| lower.find(v).map(|pos| pos + v.len()))
                        .min()
                    {
                        extract_paths_from_line(&cl[start..], &mut prose_claimed);
                    }
                }
            }
        }
    }
    if saw_mod_section {
        section_claimed.extend(prose_claimed);
        section_claimed
    } else {
        prose_claimed
    }
}

fn verify_claimed_paths(bot_text: &str, actual_changed: &[String]) -> (Option<String>, Value) {
    let actual: BTreeSet<&str> = actual_changed.iter().map(String::as_str).collect();
    let mut unreported = actual.clone();
    let mut claimed_unmodified = Vec::new();
    for claim in extract_claimed_modified_paths(bot_text) {
        if actual.contains(claim.as_str()) {
            unreported.remove(claim.as_str());
            continue;
        }
        // Accept a basename only when it identifies exactly one changed file.
        if !claim.contains('/') {
            let mut matches = actual
                .iter()
                .copied()
                .filter(|path| path.rsplit('/').next() == Some(claim.as_str()));
            if let (Some(path), None) = (matches.next(), matches.next()) {
                unreported.remove(path);
                continue;
            }
        }
        claimed_unmodified.push(claim);
    }
    let unreported_modified: Vec<_> = actual_changed
        .iter()
        .filter(|path| unreported.contains(path.as_str()))
        .collect();
    let verified = claimed_unmodified.is_empty() && unreported_modified.is_empty();
    let pv = json!({
        "verified": verified,
        "claimedUnmodified": claimed_unmodified,
        "unreportedModified": unreported_modified,
    });
    if verified {
        return (None, pv);
    }
    let mut notes = Vec::new();
    if let Some(arr) = pv["claimedUnmodified"].as_array().filter(|a| !a.is_empty()) {
        let list: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
        notes.push(format!("声明修改但沙箱实测未变更：{}", list.join(", ")));
    }
    if let Some(arr) = pv["unreportedModified"].as_array().filter(|a| !a.is_empty()) {
        let list: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
        notes.push(format!("沙箱实测已变更但汇报未说明：{}", list.join(", ")));
    }
    let warning = format!("\n\n[宿主防幻觉校验] ⚠ {}", notes.join("；"));
    (Some(warning), pv)
}

#[cfg(test)]
mod phase3_diff_and_hallucination_tests {
    use super::*;
    use crate::workspace::cow_sandbox::SandboxChange;
    use crate::workspace::FileEdit;

    #[test]
    fn pass_with_real_edits_is_review_only_and_retains_evidence() {
        let root = PathBuf::from("/private/tmp").join(format!("sb-pass-{}", new_uuid()));
        let data = root.join("data");
        let repo = root.join("repo");
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        fs::DirBuilder::new().mode(0o700).create(&data).unwrap();
        fs::create_dir(&repo).unwrap();
        let id = crate::workspace::Workspace::open(&repo, &data)
            .unwrap()
            .directory_identity();
        let sb = ApfsCowSandbox::create(&data, &repo, &id, &new_uuid()).unwrap();
        fs::write(sb.work_dir().join("a.rs"), "fn changed() {}\n").unwrap();
        let result = finish_sandbox_reply(
            sb,
            PASS.into(),
            true,
            PublishMode::Auto,
            |sb, edits, mode| {
                let policy = WorkspacePolicy {
                    write_scope_globs: vec!["a.rs".into()],
                    ..WorkspacePolicy::default()
                };
                SerialMergeQueue::merge_sandbox(
                    sb.workspace(),
                    &RootFence::default(),
                    policy,
                    mode,
                    sb.run_id(),
                    edits,
                )
                .map(|report| (report, false))
                .map_err(|e| e.to_string())
            },
        )
        .unwrap();
        assert_eq!(result.report.unwrap().status, WorkspaceStatus::Skipped);
        assert!(!repo.join("a.rs").exists());
        assert_eq!(result.diffs.unwrap()[0]["path"], "a.rs");
        assert_eq!(result.path_verification.unwrap()["verified"], false);
        assert!(result.text.contains("[宿主防幻觉校验]"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn review_does_not_claim_ownership_but_explicit_edits_still_count() {
        let review = "### 文件修改目的\n- `src/workbench/ledger.rs`：仅复核现有实现，无需追加修改";
        assert!(verify_claimed_paths(review, &[]).0.is_none());
        assert!(verify_claimed_paths("上游已修改 Localization.swift\n{\"modifiedFiles\":[]}",&[]).0.is_none());
        assert!(verify_claimed_paths("- 上游已修改 Localization.swift\n{\"modifiedFiles\":[]}",&[]).0.is_none());
        assert!(verify_claimed_paths("1. 上游已修改 Localization.swift\n{\"modifiedFiles\":[]}",&[]).0.is_none());
        assert!(verify_claimed_paths(r#"{"modifiedFiles":["src/a b.swift"]}"#,&[]).0.is_some());
        assert!(verify_claimed_paths(r#"{"modifiedFiles":["src/a b.swift"]}"#,&["src/a b.swift".into()]).0.is_none());
        assert!(verify_claimed_paths("已在 `a.rs` 中核对修改方案", &[])
            .0
            .is_none());
        let answer =
            "检查确认指定注释缺失，已仅在 `functions/parse.js` 首行 'use strict' 后插入一行注释";
        assert_eq!(
            verify_claimed_paths(answer, &["functions/parse.js".into()]).1["verified"],
            true
        );
        assert!(verify_claimed_paths("已在 `a.rs` 中查看修改记录", &[])
            .0
            .is_none());
        let structured =
            r#"{"action":"review","reviewedFiles":["src/workbench/ledger.rs"],"modifiedFiles":[]}"#;
        assert!(verify_claimed_paths(structured, &[]).0.is_none());
        let changed = r#"{"action":"modify","modifiedFiles":["src/workbench/ledger.rs"]}"#;
        assert!(verify_claimed_paths(changed, &[]).0.is_some());
        assert!(verify_claimed_paths(
            "已修改 `src/workbench/ledger.rs`\n### 文件修改目的\n无",
            &[]
        )
        .0
        .is_some());
    }

    #[test]
    fn unknown_file_types_and_inline_references() {
        let (_, missing) = verify_claimed_paths("修改了 `src/ghost.proto`", &[]);
        assert_eq!(missing["claimedUnmodified"], json!(["src/ghost.proto"]));
        let (_, report) =
            verify_claimed_paths("参照 `a.rs` 修改了 `b.rs`", &["a.rs".into(), "b.rs".into()]);
        assert_eq!(report["unreportedModified"], json!(["a.rs"]));
    }

    #[test]
    fn omitted_changes_are_not_covered_by_references_or_duplicate_basenames() {
        let actual = ["src/api.rs".to_owned(), "other/api.rs".to_owned()];
        for report in [
            "### 文件修改目的\n- `src/api.rs`: 对齐 `other/api.rs` 中的类型",
            "修改了 `src/api.rs`。",
        ] {
            let (warning, check) = verify_claimed_paths(report, &actual);
            assert!(warning.is_some(), "{report}");
            assert_eq!(check["unreportedModified"], json!(["other/api.rs"]));
        }
        let (_, check) = verify_claimed_paths("完成", &actual);
        assert_eq!(check["unreportedModified"], json!(actual));
    }

    #[test]
    fn host_myers_diff_and_anti_hallucination_verification() {
        let edits = vec![SandboxChange {
            path: "src/api.rs".into(),
            base: Some(b"pub fn old() {}\n".to_vec()),
            edit: FileEdit::Write {
                path: "src/api.rs".into(),
                bytes: b"pub fn old() {}\npub fn added_v3() {}\n".to_vec(),
            },
        }];
        let HostDiff {
            counts,
            items: diffs,
            markdown: md,
        } = build_host_myers_diffs(&edits, true);
        assert_eq!(counts, Some((1, 0)));
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0]["path"], "src/api.rs");
        assert_eq!(diffs[0]["added"], 1);
        assert_eq!(diffs[0]["removed"], 0);
        assert!(md.contains("+pub fn added_v3() {}"), "{md}");

        // Accurate structured report with read-only reference files in prose & RHS -> verified == true, zero false positive!
        let accurate = "### 目标\n新增接口\n### 经过与原因\n先阅读了 `src/config.rs`，随后修改了 `src/api.rs`\n### 文件修改目的\n- `src/api.rs`: 对齐 `src/types.rs` 类型并导出新函数\n### 验证结果\n通过";
        let (warn_ok, pv_ok) = verify_claimed_paths(accurate, &["src/api.rs".to_owned()]);
        assert!(warn_ok.is_none(), "{warn_ok:?}");
        assert_eq!(pv_ok["verified"], true);

        // Free-form prose without dedicated section also isolates read-only reference clause from edit clause.
        let prose = "先阅读了 `src/config.rs`，随后修改了 `src/api.rs`。";
        let (warn_prose, pv_prose) = verify_claimed_paths(prose, &["src/api.rs".to_owned()]);
        assert!(warn_prose.is_none(), "{warn_prose:?}");
        assert_eq!(pv_prose["verified"], true);

        // Hallucinated untouched file + omitted real file -> verified == false + warning.
        let hallucinated =
            "### 目标\n修复\n### 文件修改目的\n- `src/fake_unmodified.rs`: 修复逻辑\n### 验证结果\n通过";
        let (warn_bad, pv_bad) =
            verify_claimed_paths(hallucinated, &["src/real_silent.rs".to_owned()]);
        assert_eq!(pv_bad["verified"], false);
        assert_eq!(pv_bad["claimedUnmodified"], json!(["src/fake_unmodified.rs"]));
        assert_eq!(pv_bad["unreportedModified"], json!(["src/real_silent.rs"]));
        let w = warn_bad.unwrap();
        assert!(w.contains("src/fake_unmodified.rs") && w.contains("src/real_silent.rs"), "{w}");
    }
}
