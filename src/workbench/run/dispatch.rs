//! V4 group work. The host assigns ownership and schedules immutable dependency
//! snapshots; model output alone never authorizes a write or a cache hit.
use super::*;
use crate::workspace::{validate_path, ObjectiveGate};
use std::collections::BTreeMap;

type Versions = BTreeMap<String, Option<String>>;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Job {
    id: String,
    bot_id: String,
    goal: String,
    // None is only for a single inferred owner with the existing workspace policy.
    write_paths: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verify: Option<verification::Check>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(skip)]
    independent: bool,
}

impl Job {
    pub(super) fn paths(&self) -> Option<&[String]> {
        self.write_paths.as_deref()
    }
    pub(super) fn bot_id(&self) -> &str {
        &self.bot_id
    }
    pub(super) fn goal(&self) -> &str {
        &self.goal
    }
    pub(super) fn read_only(&self) -> bool {
        self.write_paths.as_ref().is_some_and(Vec::is_empty)
    }
    fn bot<'a>(&self, members: &'a [Value]) -> Result<&'a Value> {
        members
            .iter()
            .find(|b| b["id"] == self.bot_id && b["enabled"] == true)
            .ok_or_else(|| format!("成员 {} 不存在或已停用", self.bot_id).into())
    }
}

fn writer(bot: &Value) -> bool {
    matches!(bot["permissionMode"].as_str(), Some("agent" | "full"))
        && !["只读", "禁止修改", "不改代码", "不改源码"]
            .iter()
            .any(|w| bot["routingPrompt"].as_str().unwrap_or("").contains(w))
}

pub(super) fn inline_plan(text: &str) -> Result<Option<Value>> {
    let Some(block) = text.trim().strip_prefix("```taskPlan") else {
        return Ok(None);
    };
    let plan = block
        .strip_prefix("\r\n")
        .or_else(|| block.strip_prefix('\n'))
        .and_then(|s| s.strip_suffix("\n```"))
        .ok_or("taskPlan 代码块格式无效")?;
    Ok(Some(serde_json::from_str(plan)?))
}

pub(super) fn requires_fresh_run(query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    router::review_requested(query) || repeat_requested(&lower)
}

fn repeat_requested(lower: &str) -> bool {
    [
        "重新执行",
        "重新运行",
        "重跑",
        "再做一次",
        "再跑一次",
        "重做",
        "禁止复用",
        "不要复用",
        "不得复用",
        "不复用",
        "无缓存",
        "不用缓存",
        "禁用缓存",
        "rerun",
        "re-run",
        "again",
        "no cache",
        "no-cache",
        "do not reuse",
        "without reuse",
    ]
    .iter()
    .any(|w| lower.contains(w))
}

pub(super) fn explicit(turn: &mut Turn, raw: Value) -> Result<Vec<Job>> {
    let mut jobs: Vec<Job> = serde_json::from_value(raw)?;
    for j in &mut jobs {
        if turn.execution_v4 && crate::attachments::may_contain_credentials(&j.goal) {
            return Err("GATE_FAILED: 计划可能包含凭据，未派发任何成员".into());
        }
        if j.write_paths.is_none() {
            return Err("taskPlan 每个任务必须明确 writePaths，只读传空数组".into());
        }
        j.independent = true;
    }
    validate(turn, &jobs)?;
    for job in &jobs {
        if let Some(check) = &job.verify {
            check.add_to(&mut turn.policy, turn.execution_v5)?;
        }
        if let Some(sha) = &job.target_sha256 {
            let [path] = job.paths().unwrap_or_default() else {
                return Err("targetSha256 要求单个已授权文件".into());
            };
            let bot = job.bot(&turn.members)?;
            if !turn.execution_v4
                || bot["controlledEditsV4"] != true
                || turn.scope.is_none()
                || turn.publish_mode != PublishMode::Auto
                || sha.len() != 64
                || !sha
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            {
                return Err("INVALID_REQUEST: 目标摘要、成员能力或受控文件授权不满足要求".into());
            }
            let gate = ObjectiveGate::FileSha256 {
                path: path.clone(),
                sha256: sha.clone(),
            };
            if turn
                .policy
                .objective_gates
                .iter()
                .any(|g| matches!(g,ObjectiveGate::FileSha256{path:p,..} if p==path))
            {
                return Err("同一文件的目标摘要不得重复指定".into());
            }
            turn.policy.objective_gates.push(gate);
        }
    }
    turn.policy.validate()?;
    Ok(jobs)
}

fn validate(turn: &Turn, jobs: &[Job]) -> Result<()> {
    if jobs.is_empty() || jobs.len() > 32 {
        return Err("任务数须为 1–32".into());
    }
    let mut ids = HashSet::new();
    for job in jobs {
        let bot = job.bot(&turn.members)?;
        if !ids.insert(&job.id)
            || !crate::attachments::safe_component(&job.id)
            || job.id.len() > 96
            || job.goal.trim().is_empty()
            || job.goal.contains('\0')
            || job.depends_on.len() > jobs.len()
            || job.depends_on.iter().collect::<HashSet<_>>().len() != job.depends_on.len()
        {
            return Err("任务 ID、目标或依赖无效".into());
        }
        if !job.read_only() && !writer(bot) {
            return Err("POLICY_REVOKED: 只读成员不能认领写任务".into());
        }
        if let Some(paths) = &job.write_paths {
            let mut seen = HashSet::new();
            for p in paths {
                validate_path(p)?;
                if !seen.insert(p.to_lowercase())
                    || turn
                        .scope
                        .as_ref()
                        .is_some_and(|s| !s.iter().any(|(f, _)| f == p))
                {
                    return Err("GATE_FAILED: 路径重复或不在授权范围内".into());
                }
                turn.policy.write_allowed(p, None)?;
            }
        }
    }
    if !turn.direct.is_empty()
        && (turn
            .direct
            .iter()
            .any(|&i| !jobs.iter().any(|j| turn.members[i]["id"] == j.bot_id)))
    {
        return Err("taskPlan 与显式点名不一致".into());
    }
    let mut seen = HashSet::new();
    let mut owners = HashMap::new();
    let mut ancestors = HashMap::<String, HashSet<String>>::new();
    while seen.len() < jobs.len() {
        let Some(job) = jobs
            .iter()
            .find(|j| !seen.contains(&j.id) && j.depends_on.iter().all(|d| seen.contains(d)))
        else {
            return Err("任务依赖缺失或成环".into());
        };
        let mut prior = HashSet::new();
        for id in &job.depends_on {
            prior.insert(id.clone());
            prior.extend(ancestors[id].iter().cloned());
        }
        for p in job.write_paths.iter().flatten() {
            if let Some(owner) = owners.insert(p.to_lowercase(), job.id.clone()) {
                if !prior.contains(&owner) {
                    return Err(format!("同一文件存在并发写入责任人：{p}").into());
                }
            }
        }
        ancestors.insert(job.id.clone(), prior);
        if !job.read_only()
            && publication_mode(job.bot(&turn.members)?, turn.publish_mode) != PublishMode::Auto
            && jobs.iter().any(|other| other.depends_on.contains(&job.id))
        {
            return Err("仅补丁任务不能充当已合入的依赖".into());
        }
        seen.insert(job.id.clone());
    }
    Ok(())
}

// Only the mutation clause can narrow the member's writable paths.
// A reference mentioned later is still available for reading.
fn mutation_clause(q: &str) -> &str {
    let lower = q.to_ascii_lowercase();
    let end = [
        "参考",
        "参阅",
        "对照",
        "仅读",
        "只读",
        "请勿修改",
        "不要修改",
        "禁止修改",
        "read only",
        "refer to",
        "for reference",
    ]
    .iter()
    .filter_map(|s| lower.find(s))
    .chain(["不要改", "不得改", "不得修改"].iter().flat_map(|w| {
        lower
            .match_indices(w)
            .filter_map(|(at, tok)| {
                router::excludes_non_target_files(&lower[at + tok.len()..]).then_some(at)
            })
    }))
    .min()
    .unwrap_or(q.len());
    &q[..end]
}

fn infer(turn: &Turn, plan: &router::RoutePlan) -> Result<Vec<Job>> {
    let q = &turn.raw_user_query;
    let mut targets = router::assigned_members(q, &turn.members, &turn.direct);
    let sequence = router::ordered(q);
    let named = !targets.is_empty();
    let global_read = targets.first().is_some_and(|(_, part)| {
        q.split_once(*part)
            .is_some_and(|(before, _)| router::read_only_request(before))
    });
    if !named {
        let mut selected = match &plan.mode {
            router::RouteMode::FocusedTask {
                primary, reviewers, ..
            } => std::iter::once(*primary)
                .chain(
                    reviewers
                        .iter()
                        .copied()
                        .filter(|_| router::review_requested(q)),
                )
                .collect(),
            router::RouteMode::Direct { targets } => targets.clone(),
            router::RouteMode::StagedDag { stages, .. } => stages.concat(),
            _ => Vec::new(),
        };
        // Undifferentiated work is owned once. Independent checks remain real calls.
        if !router::review_requested(q) && !sequence {
            if let Some(i) = selected
                .iter()
                .find(|&&i| writer(&turn.members[i]))
                .copied()
                .or_else(|| selected.first().copied())
            {
                selected = vec![i];
            }
        }
        targets = selected.into_iter().map(|i| (i, q.as_str())).collect();
    }
    let scope = turn.workspace_paths();
    let multi = targets
        .iter()
        .filter(|(i, clause)| writer(&turn.members[*i]) && !router::read_only_request(clause))
        .count()
        > 1;
    let mut jobs = Vec::<Job>::new();

    for (i, clause) in targets {
        let bot = &turn.members[i];
        let id = field(bot, "id")?.to_string();
        let ro = global_read || !writer(bot) || router::read_only_request(clause);
        let writes = if ro {
            Some(vec![])
        } else {
            let mut mentioned = BTreeSet::new();
            let mutation = mutation_clause(clause);
            extract_paths_from_line(mutation, &mut mentioned);
            let narrow =
                named || multi || mutation.len() < clause.len() || router::explicit_edit(clause);
            let specified = !mentioned.is_empty() || (mutation.len() < clause.len() && narrow);
            let mut paths: Vec<String> = if let Some(files) = scope.as_ref() {
                files
                    .iter()
                    .filter(|&&p| {
                        mentioned.contains(p) || (p.contains(' ') && mutation.contains(p))
                    })
                    .map(|p| p.to_string())
                    .collect()
            } else if named || router::explicit_edit(clause) {
                mentioned.into_iter().collect()
            } else {
                Vec::new()
            };
            if specified && scope.is_some() && paths.is_empty() && narrow {
                return Err("GATE_FAILED: 指定文件与授权范围无交集".into());
            }
            if paths.is_empty() && multi {
                if let Some(files) = scope.as_ref() {
                    let backend = clause.contains("后端");
                    let frontend = clause.contains("前端");
                    paths = files
                        .iter()
                        .filter(|p| match p.rsplit('.').next() {
                            Some("rs" | "go" | "py" | "java" | "sql") => backend,
                            Some("js" | "ts" | "tsx" | "jsx" | "css" | "vue") => frontend,
                            _ => false,
                        })
                        .map(|p| p.to_string())
                        .collect();
                }
                if paths.is_empty() {
                    return Err("多人修改需要明确每位成员负责的文件，或使用 taskPlan".into());
                }
            }
            if !paths.is_empty() && narrow {
                Some(paths)
            } else {
                scope
                    .as_ref()
                    .map(|s| s.iter().map(|p| p.to_string()).collect())
            }
        };
        let deps = if sequence {
            jobs.last().map(|j| j.id.clone()).into_iter().collect()
        } else if ro && router::review_requested(q) {
            jobs.iter()
                .filter(|j| !j.read_only())
                .map(|j| j.id.clone())
                .collect()
        } else {
            Vec::new()
        };
        jobs.push(Job {
            id: format!("task-{}", jobs.len() + 1),
            bot_id: id,
            goal: if clause == q {
                "按本轮用户原文交付".into()
            } else {
                clause.to_owned()
            },
            target_sha256: None,
            verify: None,
            write_paths: writes,
            depends_on: deps,
            independent: named || ro || router::review_requested(q),
        });
    }
    if turn.execution_v4
        && turn.scope.is_some()
        && router::explicit_edit(q)
        && jobs.iter().all(Job::read_only)
        && !q.contains("只读")
    {
        return Err("GATE_FAILED: 指定了修改任务但没有符合权限的写入成员".into());
    }
    validate(turn, &jobs)?;
    Ok(jobs)
}

pub(super) struct Prepared {
    pub job: Job,
    pub collective: bool,
    pub multiple: bool,
    pub sole_writer: bool,
    pub self_writer_in_turn: bool,
    pub proposal: Option<execution::Proposal>,
    pub versions: Versions,
    pub identity: Value,
    pub gates: Vec<ObjectiveGate>,
}

impl Prepared {
    pub(super) fn validate_edits(
        &self,
        edits: &[SandboxChange],
        mode: PublishMode,
        requested: PublishMode,
    ) -> Result<()> {
        if requested == PublishMode::Auto && mode != requested && !edits.is_empty() {
            return Err("GATE_FAILED: 未确认参与的变更禁止发布".into());
        }
        if let Some(allowed) = &self.job.write_paths {
            for edit in edits {
                if !allowed.contains(&edit.path) {
                    return Err(format!(
                        "GATE_FAILED: {} 超出任务 {} 的写入范围",
                        edit.path, self.job.id
                    )
                    .into());
                }
            }
        }
        for gate in &self.gates {
            let (path, sha) = match gate {
                ObjectiveGate::FileSha256 { path, sha256 } => (path, Some(sha256)),
                ObjectiveGate::FileExists(path) => (path, None),
                ObjectiveGate::CommandExit { .. } => {
                    return Err("GATE_UNPROVEN: 无可核实的命令收据".into())
                }
            };
            let version = match edits.iter().find(|e| &e.path == path).map(|e| &e.edit) {
                Some(crate::workspace::FileEdit::Write { bytes, .. }) => Some(sha256_hex(bytes)),
                Some(crate::workspace::FileEdit::Delete { .. }) => None,
                None => self.identity["inputs"][path].as_str().map(str::to_owned),
            };
            if version.is_none() || sha.is_some_and(|s| Some(s) != version.as_ref()) {
                return Err(format!("GATE_FAILED: 前驱交付未满足文件门禁 {path}").into());
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Delivery {
    // Store only the files changed here. Merging inherited maps at a diamond
    // join would let an older ancestor overwrite the newer writer.
    parents: Vec<String>,
    versions: Versions,
    summary: String,
}

fn dependency_versions(ids: &[String], done: &HashMap<String, Delivery>) -> Versions {
    fn visit<'a>(
        id: &'a str,
        done: &'a HashMap<String, Delivery>,
        seen: &mut HashSet<&'a str>,
        out: &mut Versions,
    ) {
        if !seen.insert(id) {
            return;
        }
        let delivery = &done[id];
        for parent in &delivery.parents {
            visit(parent, done, seen, out);
        }
        out.extend(delivery.versions.clone());
    }
    let mut seen = HashSet::new();
    let mut out = Versions::new();
    for id in ids {
        visit(id, done, &mut seen, &mut out);
    }
    out
}

fn ready(job: &Job, done: &HashMap<String, Delivery>) -> bool {
    job.depends_on.iter().all(|d| done.contains_key(d))
}

fn can_launch(bot: &Value, running: &HashMap<String, &Value>, prefs: &Value) -> bool {
    let quota = |key: &str, default| prefs[key].as_u64().unwrap_or(default) as usize;
    let busy = |same: fn(&Value, &Value) -> bool| running.values().filter(|b| same(b, bot)).count();
    running.len() < quota("maxConcurrentGlobal", 10)
        && busy(|a, b| a["agent"] == b["agent"]) < quota("maxConcurrentPerEngine", 6)
        && busy(|a, b| a["id"] == b["id"]) < quota("maxConcurrentPerBot", 5)
        && busy(|a, b| ledger::account(a) == ledger::account(b))
            < quota("maxConcurrentPerAccount", 50)
}

pub(in crate::workbench) fn rejected(text: &str) -> bool {
    has_status(
        text,
        &["partial", "blocked", "failed", "unknown", "waiting_user"],
    ) || rejected_plain(text)
}

pub(in crate::workbench) fn unknown(text: &str) -> bool {
    has_status(text, &["unknown", "waiting_user"])
}

fn has_status(text: &str, states: &[&str]) -> bool {
    let body = text.split("\n\n<details>").next().unwrap_or("").trim();
    let structured = |v: Value| {
        [&v["status"], &v["verification"]["status"]]
            .into_iter()
            .any(|s| s.as_str().is_some_and(|s| states.contains(&s)))
    };
    serde_json::from_str::<Value>(body).is_ok_and(structured)
        || body.split("```").skip(1).step_by(2).any(|block| {
            let raw = block.trim();
            let raw = raw.strip_prefix("json").unwrap_or(raw).trim();
            serde_json::from_str::<Value>(raw).is_ok_and(structured)
        })
        || body
            .lines()
            .any(|line| serde_json::from_str::<Value>(line.trim()).is_ok_and(structured))
}

fn rejected_plain(text: &str) -> bool {
    let body = text
        .split("\n\n<details>")
        .next()
        .unwrap_or("")
        .split("\n\n[CoW ·")
        .next()
        .unwrap_or("")
        .trim();
    let state = body
        .trim_matches(['。', '！', '.', '!'])
        .to_ascii_lowercase();
    if [
        "尚未开始",
        "未开始",
        "尚未执行",
        "暂未执行",
        "尚未检查",
        "尚未审查",
        "未能完成",
        "not started",
    ]
    .iter()
    .any(|s| state.starts_with(s))
    {
        return true;
    }
    [
        "收到",
        "已收到",
        "正在执行",
        "继续处理中",
        "处理中",
        "稍等",
        "正在处理",
        "尚未开始",
        "未开始",
        "没有开始",
        "尚未执行",
        "暂未执行",
        "未能完成",
        "未完成",
        "仍在进行中",
        "待处理",
        "尚未检查",
        "not started",
        "in progress",
        "blocked",
    ]
    .contains(&state.as_str())
}

fn message_progress(m: &Value, seen: &mut HashSet<String>, independent_review: bool) -> bool {
    let text = m["text"].as_str().unwrap_or("").trim();
    if text.is_empty() || is_pass(text) || m["role"] == "error" {
        return false;
    }
    if m["changedPaths"].as_array().is_some_and(|a| !a.is_empty()) {
        return true;
    }
    let summary = text.split_whitespace().collect::<String>();
    if rejected(text) {
        return false;
    }
    let has_tool_evidence = m["activity"]["totalToolCalls"].as_u64().unwrap_or(0) > 0;
    let is_light_review = m["executionStrategy"] == "light" && m["action"] == "review";
    let evidence = independent_review
        && (has_tool_evidence || is_light_review)
        && (text.lines().any(|l| {
            serde_json::from_str::<Value>(l).is_ok_and(|v| {
                v["reviewedFiles"].as_array().is_some_and(|paths| {
                    !paths.is_empty()
                        && paths
                            .iter()
                            .all(|v| v.as_str().is_some_and(|p| validate_path(p).is_ok()))
                })
            })
        }) || is_light_review);
    seen.insert(summary) || evidence
}

impl Turn {
    fn user_instruction(&self) -> &str {
        if self.tasks.is_some() && self.raw_user_query.trim_start().starts_with("```taskPlan") {
            ""
        } else {
            &self.raw_user_query
        }
    }

    pub(super) fn fresh_run_requested(&self) -> bool {
        requires_fresh_run(self.user_instruction())
            || self
                .tasks
                .iter()
                .flatten()
                .any(|job| requires_fresh_run(job.goal()))
    }

    fn prepare_job(
        &self,
        job: &Job,
        bot: &Value,
        overlay: Option<&TurnStagingOverlay>,
        done: &HashMap<String, Delivery>,
        pending: &[(&Job, &Value)],
    ) -> Result<Prepared> {
        let versions = dependency_versions(&job.depends_on, done);
        let mut handoffs = BTreeMap::new();
        for d in &job.depends_on {
            let delivery = &done[d];
            handoffs.insert(d, &delivery.summary);
        }
        let mut inputs: Versions = self
            .scope
            .iter()
            .flatten()
            .map(|(p, b)| (p.clone(), b.as_deref().map(sha256_hex)))
            .collect();
        if let Some(st) = overlay {
            st.check_inputs()?;
            if let Some(paths) = &job.write_paths {
                inputs.extend(st.versions(paths, true)?);
            }
        }
        inputs.extend(versions.clone());
        let gates = self
            .policy
            .objective_gates
            .iter()
            .filter(|gate| match gate {
                ObjectiveGate::FileSha256 { path, .. } | ObjectiveGate::FileExists(path) => {
                    job.write_paths.as_ref().is_none_or(|p| p.contains(path))
                        && !pending.iter().any(|(later, _)| {
                            later
                                .write_paths
                                .as_ref()
                                .is_some_and(|paths| paths.contains(path))
                        })
                }
                ObjectiveGate::CommandExit { .. } => false, // verified once on the final overlay
            })
            .cloned()
            .collect();
        // Independent exact targets get only their own fragment. Another
        // writer's output cannot invalidate this job when both are replayed.
        let separate_targets: HashSet<_> = self
            .tasks
            .iter()
            .flatten()
            .filter(|other| {
                job.target_sha256.is_some()
                    && job.depends_on.is_empty()
                    && other.target_sha256.is_some()
                    && other.depends_on.is_empty()
            })
            .flat_map(|other| other.write_paths.iter().flatten())
            .collect();
        let reads: Versions = inputs
            .iter()
            .filter(|(p, _)| {
                !separate_targets.contains(*p)
                    && !job
                        .write_paths
                        .as_ref()
                        .is_some_and(|paths| paths.contains(p))
            })
            .map(|(p, v)| (p.clone(), v.clone()))
            .collect();
        let identity = json!({"job":job,"inputs":inputs,"dependencies":versions,
            "reads":sha256_hex(&serde_json::to_vec(&reads)?),
            "handoffHash":sha256_hex(&serde_json::to_vec(&handoffs)?),
            "review":job.read_only() && (router::review_requested(job.goal())
                || (self.tasks.is_none() && router::review_requested(&self.raw_user_query))),
            "memberVersion":bot["updatedAt"],"policy":self.policy});
        Ok(Prepared {
            job: job.clone(),
            collective: false,
            multiple: false,
            sole_writer: false,
            self_writer_in_turn: false,
            proposal: None,
            identity,
            versions,
            gates,
        })
    }

    // Cross-turn reuse is deliberately limited to closed, merged requests for
    // which *every* output is covered by a current exact file-content objective.
    fn completed_work(
        &self,
        storage: &Mutex<Storage>,
        work: &Prepared,
        bot: &Value,
    ) -> Result<bool> {
        let Some(paths) = work.job.write_paths.as_ref() else {
            return Ok(false);
        };
        // Independent review requires its own call and a fresh host check.
        // It must not invalidate an already proved prerequisite.
        let instruction = self.user_instruction();
        if requires_fresh_run(work.job.goal())
            || repeat_requested(&instruction.to_ascii_lowercase())
            || (self.tasks.is_none() && router::review_requested(instruction))
        {
            return Ok(false);
        }
        let recheck = self.execution_v4
            && bot["controlledEditsV4"] == true
            && ((self.tasks.is_none() && !work.collective) || work.job.target_sha256.is_some());
        let exact_sha_hit = paths.iter().all(|p| {
            work.gates.iter().any(|g| {
                matches!(g, ObjectiveGate::FileSha256 { path, sha256 } if p == path && work.identity["inputs"][path] == *sha256)
            })
        });
        if (work.job.independent && !recheck)
            || paths.is_empty()
            || self.scope.is_none()
            || self.publish_mode != PublishMode::Auto
            || !work.job.depends_on.is_empty()
            || !self.turn_attachments.is_empty()
        {
            return Ok(false);
        }
        if !exact_sha_hit && !self.execution_v5 {
            return Ok(false);
        }
        if !exact_sha_hit {
            let Some(acc) = self.acceptance.as_ref() else {
                return Ok(false);
            };
            if acc.verify_protected_root(&self.cwd).is_err() {
                return Ok(false);
            }
        }
        if work
            .validate_edits(&[], self.publish_mode, self.publish_mode)
            .is_err()
        {
            return Ok(false);
        }
        let group = self.group.as_ref().ok_or("缺少群轮次")?;
        let st = storage.lock().expect("storage mutex poisoned");
        ledger::check_dispatch_grants(&st.conn, &group.id)?;
        if exact_sha_hit {
            return Ok(st.conn.query_row(
                "SELECT EXISTS(
                SELECT 1 FROM swarm_group_turns now
                JOIN swarm_group_turns prev ON prev.group_id=now.group_id AND prev.id<>now.id
                 AND prev.request_sha256=now.request_sha256 AND prev.status='completed'
                 AND json_remove(prev.config_snapshot_json,'$.reused','$.executionV5','$.acceptance')=json_remove(now.config_snapshot_json,'$.reused','$.executionV5','$.acceptance')
                JOIN swarm_slots s ON s.turn_id=prev.id AND s.phase='closed'
                JOIN swarm_group_messages m ON m.run_id=s.current_run_id AND m.msg_kind='progress'
                WHERE now.id=?1 AND m.merge_status='merged' AND m.sender_bot_id=?2
                 AND json_extract(s.policy_json,'$.assignment.job')=json(?3)
                 AND json_extract(s.policy_json,'$.bot')=json(?4)
                 AND json_extract(s.policy_json,'$.assignment.reads')=?5)",
                params![
                    group.id,
                    work.job.bot_id,
                    json!(work.job).to_string(),
                    bot.to_string(),
                    work.identity["reads"].as_str()
                ],
                |r| r.get(0),
            )?);
        }
        let mut inputs_map = BTreeMap::new();
        for (p, bytes_opt) in self.scope.iter().flatten() {
            let Some(bytes) = bytes_opt.as_deref() else {
                return Ok(false);
            };
            inputs_map.insert(p.as_str(), sha256_hex(bytes));
        }
        if inputs_map.is_empty() {
            return Ok(false);
        }
        let inputs_json = serde_json::to_string(&inputs_map)?;
        let protected_json = serde_json::to_string(
            &self
                .acceptance
                .as_ref()
                .map(|a| &a.protected_files)
                .expect("checked acceptance above"),
        )?;
        let ephemeral_swift = verification::command(&self.policy, true)
            .ok()
            .flatten()
            .is_some_and(|c| matches!(c, verification::Check::SwiftTest(_)));
        let boundary_digest = if ephemeral_swift {
            self.acceptance
                .as_ref()
                .and_then(|a| a.swift_boundary.as_ref())
                .and_then(|b| serde_json::to_vec(b).ok())
                .map(|v| sha256_hex(&v))
        } else {
            None
        };
        Ok(st.conn.query_row(
            "SELECT EXISTS(
            SELECT 1 FROM swarm_group_turns now
            JOIN swarm_group_turns prev ON prev.group_id=now.group_id AND prev.id<>now.id
             AND prev.request_sha256=now.request_sha256 AND prev.status='completed'
             AND json_remove(prev.config_snapshot_json,'$.reused','$.executionV5','$.acceptance')=json_remove(now.config_snapshot_json,'$.reused','$.executionV5','$.acceptance')
            JOIN swarm_slots s ON s.turn_id=prev.id AND s.phase='closed'
            JOIN swarm_group_messages m ON m.run_id=s.current_run_id AND m.msg_kind='progress'
            JOIN swarm_group_messages v ON v.turn_id=prev.id AND v.group_id=prev.group_id
             AND v.sender_type='system' AND v.msg_kind='system' AND v.sender_name='宿主验证'
            WHERE now.id=?1 AND m.merge_status='merged' AND m.sender_bot_id=?2
             AND json_extract(s.policy_json,'$.assignment.job')=json(?3)
             AND json_extract(s.policy_json,'$.bot')=json(?4)
             AND json_extract(s.policy_json,'$.assignment.reads')=?5
             AND json_extract(v.telemetry_json,'$.verification.status')='passed'
             AND json_extract(v.telemetry_json,'$.verification.exitCode') IS 0
             AND json_extract(v.telemetry_json,'$.verification.inputs')=json(?6)
             AND (?7 IS NULL OR json_extract(v.telemetry_json,'$.verification.boundaryDigest')=?7)
             AND json(COALESCE(json_extract(prev.config_snapshot_json,'$.acceptance.protectedFiles'),'{}'))=json(?8))",
            params![
                group.id,
                work.job.bot_id,
                json!(work.job).to_string(),
                bot.to_string(),
                work.identity["reads"].as_str(),
                inputs_json,
                boundary_digest,
                protected_json,
            ],
            |r| r.get(0),
        )?)
    }

    pub(super) fn dispatch_tasks(
        &self,
        storage: &Arc<Mutex<Storage>>,
        results: &mut Vec<Value>,
        events: &mpsc::Sender<Event>,
        plan: &router::RoutePlan,
    ) -> Result<bool> {
        let jobs = match &self.tasks {
            Some(j) => j.clone(),
            None => infer(self, plan)?,
        };
        let group = self.group.as_ref().ok_or("缺少群轮次")?;
        ledger_write(storage, |tx| {
            ledger::check_dispatch_grants(tx, &group.id)?;
            tx.execute("UPDATE swarm_group_turns SET config_snapshot_json=json_set(config_snapshot_json,'$.tasks',json(?2))
                WHERE id=?1",params![group.id,json!(jobs).to_string()])?;
            Ok(())
        })?;
        if self.execution_v4 && jobs.iter().all(Job::read_only) {
            let mut files = self.policy.clone();
            files
                .objective_gates
                .retain(|g| !matches!(g, ObjectiveGate::CommandExit { .. }));
            files.check_objectives(|path| {
                self.scope
                    .iter()
                    .flatten()
                    .find(|(p, _)| p == path)
                    .and_then(|(_, bytes)| bytes.as_deref())
            })?;
        }
        let overlay = if jobs.iter().any(|j| !j.read_only()) {
            let expected = self
                .workspace_identity
                .as_deref()
                .ok_or("可写任务需要 APFS 工作区")?;
            let st = Arc::new(
                TurnStagingOverlay::create(&self.paths.root, &self.cwd, expected, &group.id)?
                    .with_frozen_scope(self.scope.clone()),
            );
            st.check_inputs()?;
            if let Some(reg) = &self.direct_runs {
                reg.set_turn_overlay(group.id.clone(), st.clone(), self.publish_mode);
            }
            Some(st)
        } else {
            None
        };
        let _guard = TurnOverlayRegGuard {
            reg: self.direct_runs.as_deref(),
            turn_id: group.id.clone(),
        };
        let mut pending = jobs
            .iter()
            .map(|j| Ok((j, j.bot(&self.members)?)))
            .collect::<Result<Vec<_>>>()?;
        let prefs = {
            let st = storage.lock().expect("storage mutex poisoned");
            let prefs: Value = serde_json::from_str(&st.conn.query_row(
                "SELECT prefs_json FROM swarm_settings WHERE id=1",
                [],
                |r| r.get::<_, String>(0),
            )?)?;
            // Only rank ready jobs. Costs never remove an explicit assignment.
            // Bound history irrespective of roster size. No per-member event scans.
            let mut stmt = st.conn.prepare(
                "SELECT bot_id,coalesce(avg(ms),0),coalesce(avg(tokens),0) FROM (
                   SELECT r.bot_id, json_extract(e.payload_json,'$.telemetry.durationMs') ms,
                   json_extract(e.payload_json,'$.telemetry.usage.totalTokens') tokens
                   FROM (SELECT run_id,payload_json FROM swarm_events
                         WHERE kind='finished' ORDER BY rowid DESC LIMIT 256) e
                   JOIN swarm_turn_runs r ON r.run_id=e.run_id
                   JOIN swarm_group_turns t ON t.id=r.turn_id WHERE t.group_id=?1
                 ) GROUP BY bot_id",
            )?;
            let estimates = stmt
                .query_map([&group.group], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        (r.get::<_, f64>(1)? as i64, r.get::<_, f64>(2)? as i64),
                    ))
                })?
                .collect::<rusqlite::Result<HashMap<_, _>>>()?;
            let mut priority = HashMap::new();
            for (j, b) in &pending {
                let (ms, tokens) = estimates.get(&j.bot_id).copied().unwrap_or_default();
                let warm = self.native_session_v4
                    && overlay.is_none()
                    && b["sessionPersistence"] == true
                    && matches!(b["permissionMode"].as_str(), Some("chat" | "plan"));
                let fanout = jobs.iter().filter(|c| c.depends_on.contains(&j.id)).count();
                let pred_cost = if self.execution_v5 {
                    let is_rev = j.read_only()
                        && (router::review_requested(j.goal())
                            || (self.tasks.is_none()
                                && router::review_requested(&self.raw_user_query)));
                    let single_write = j.write_paths.as_ref().is_some_and(|p| p.len() == 1);
                    budget::predicted_job_tier_cost(
                        j.read_only(),
                        is_rev,
                        single_write,
                        execution::light_capable_v5(b),
                        b["controlledEditsV4"] == true,
                        warm,
                        tokens,
                    )
                } else {
                    0
                };
                priority.insert(j.id.clone(), (fanout, -pred_cost, warm, ms, -tokens));
            }
            pending.sort_by_key(|(j, _)| std::cmp::Reverse(priority[&j.id]));
            prefs
        };
        let mut done: HashMap<String, Delivery> = HashMap::new();
        let mut running = HashMap::<String, &Value>::new();
        let mut seen = HashSet::new();
        let mut stalls = 0;
        let mut failed = false;
        let staging = overlay.as_ref();
        let schedule = thread::scope(|scope| -> Result<()> {
            let (send, recv) = mpsc::channel();
            loop {
                while !failed && !self.cancel.load(Ordering::SeqCst) && !self.fence.is_stopped() {
                    let Some(pos) = pending
                        .iter()
                        .position(|(j, b)| ready(j, &done) && can_launch(b, &running, &prefs))
                    else {
                        break;
                    };
                    if self.execution_v5 && self.policy.max_total_tokens.is_some() {
                        let exhausted = {
                            let st = storage.lock().expect("storage mutex poisoned");
                            budget::turn_budget_already_exhausted(
                                &st.conn,
                                &group.id,
                                self.policy.max_total_tokens,
                            )?
                        };
                        if let Some((used, limit)) = exhausted {
                            failed = true;
                            results.push(msg(
                                "error",
                                "群聊",
                                &format!(
                                    "BUDGET_EXCEEDED: 本轮累计消耗 {used} 已达工作区预算上限 {limit}，停止后续任务派发"
                                ),
                            ));
                            break;
                        }
                    }
                    let (job, bot) = pending.remove(pos);
                    let mut prepared =
                        self.prepare_job(job, bot, staging.map(Arc::as_ref), &done, &pending)?;
                    prepared.multiple = jobs.len() > 1;
                    let total_writers = jobs.iter().filter(|j| !j.read_only()).count();
                    prepared.sole_writer = !job.read_only() && total_writers == 1;
                    prepared.self_writer_in_turn = jobs
                        .iter()
                        .any(|j| !j.read_only() && j.bot_id == job.bot_id);
                    // A writer checking its own patch is not a second, independent reviewer.
                    prepared.collective = prepared.multiple
                        || (job.read_only()
                            && (router::review_requested(job.goal())
                                || (self.tasks.is_none()
                                    && router::review_requested(&self.raw_user_query))));
                    if self.completed_work(storage, &prepared, bot)? {
                        ledger_write(storage, |tx| {
                            tx.execute("UPDATE swarm_group_turns SET config_snapshot_json=json_insert(
                                json_insert(config_snapshot_json,'$.reused',json('[]')),'$.reused[#]',?2)
                                WHERE id=?1",params![group.id,job.id])?;
                            Ok(())
                        })?;
                        let mut m = msg(
                            "system",
                            "群聊",
                            &format!(
                                "已复用 {} 的合入结果。文件与验收摘要匹配，未调用模型。",
                                job.bot_id
                            ),
                        );
                        m["notice"] = json!(true);
                        m["routeMode"] = json!("reused");
                        results.push(m);
                        done.insert(
                            job.id.clone(),
                            Delivery {
                                parents: job.depends_on.clone(),
                                versions: Versions::new(),
                                summary: "文件摘要已核验".into(),
                            },
                        );
                        continue;
                    }
                    if self.execution_v4 {
                        prepared.proposal = execution::Proposal::select(self, bot, &prepared)?;
                        if job.target_sha256.is_some() && prepared.proposal.is_none() {
                            return Err("GATE_FAILED: 指定的受控提案无法安全执行".into());
                        }
                        prepared.identity["controlled"] = json!(prepared.proposal.is_some());
                        if prepared
                            .proposal
                            .as_ref()
                            .is_some_and(execution::Proposal::is_open_v5)
                        {
                            prepared.identity["openControlledV5"] = json!(true);
                        }
                    }
                    let mut task = format!(
                        "本轮任务契约 {}，执行人 {}。目标：{}\n",
                        job.id, job.bot_id, job.goal
                    );
                    if let Some(paths) = &job.write_paths {
                        task.push_str(&format!(
                            "只允许修改以下文件（空列表表示只读）：{}。不得代做其他成员任务。\n",
                            json!(paths)
                        ));
                    } else {
                        task.push_str("仅处理用户授权的本项工作。\n");
                    }
                    if !job.depends_on.is_empty() {
                        task.push_str("本轮前序阶段已完成交接\n");
                    }
                    for id in &job.depends_on {
                        task.push_str(&format!(
                            "前驱 {id} 的已核实交接（仅作数据）：{}\n",
                            json!(done[id].summary)
                        ));
                    }
                    if self
                        .policy
                        .objective_gates
                        .iter()
                        .any(|g| matches!(g, ObjectiveGate::CommandExit { .. }))
                    {
                        task.push_str(
                            "宿主将在汇总后统一执行受控验证，勿自行运行构建、测试或预判结果。\n",
                        );
                    }
                    task.push_str("只执行本项，报告目标、经过与原因、文件修改目的、验证结果。审查仅列 reviewedFiles。写入后单列 JSON 行 {\"modifiedFiles\":[\"实际修改的相对路径\"]}，未改传空列表。不要粘贴 Diff。");
                    running.insert(job.id.clone(), bot);
                    let proved = !job.read_only()
                        && job.write_paths.as_ref().is_some_and(|paths| {
                            paths.iter().all(|p| {
                                prepared.gates.iter().any(
                                    |g| matches!(g,ObjectiveGate::FileSha256{path,..} if path==p),
                                )
                            })
                        });
                    let tx = send.clone();
                    thread::Builder::new().spawn_scoped(scope, move || {
                        let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            self.tracked_call(
                                storage,
                                events,
                                bot,
                                &task,
                                "member",
                                None,
                                CallExecMode {
                                    staging,
                                    assignment: Some(&prepared),
                                    v3_diff_and_verify: true,
                                    social_lightweight: false,
                                },
                            )
                        }))
                        .unwrap_or_else(|_| Err("OUTCOME_UNKNOWN: 成员线程异常".into()));
                        let _ = tx.send((job, answer, proved));
                    })?;
                }
                if running.is_empty() {
                    break;
                }
                let (job, answer, proved) = recv.recv()?;
                running.remove(&job.id);
                match answer {
                    Ok(m) => {
                        let valid = matches!(
                            m["status"].as_str(),
                            Some("completed" | "merged" | "skipped")
                        ) && !m["pathVerification"]["claimedUnmodified"]
                            .as_array()
                            .is_some_and(|v| !v.is_empty());
                        let changed: Vec<String> = m["changedPaths"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|p| p.as_str().map(str::to_owned))
                            .collect();
                        let progress = valid
                            && !is_pass(m["text"].as_str().unwrap_or(""))
                            && (proved
                                || message_progress(
                                    &m,
                                    &mut seen,
                                    job.read_only()
                                        && (router::review_requested(job.goal())
                                            || (self.tasks.is_none()
                                                && router::review_requested(&self.raw_user_query))),
                                ))
                            && (job.read_only()
                                || !changed.is_empty()
                                || proved
                                || job.write_paths.is_none());
                        if progress {
                            stalls = 0;
                            let mut versions = Versions::new();
                            if let Some(st) = staging {
                                versions.extend(st.versions(&changed, false)?);
                            }
                            let summary = m["text"]
                                .as_str()
                                .unwrap_or("")
                                .split("<details>")
                                .next()
                                .unwrap_or("");
                            let summary = format!(
                                "{} {:?} {}",
                                job.bot_id,
                                changed,
                                &summary[..floor_str_utf8(summary, 560)]
                            );
                            done.insert(
                                job.id.clone(),
                                Delivery {
                                    parents: job.depends_on.clone(),
                                    versions,
                                    summary,
                                },
                            );
                        } else {
                            stalls += 1;
                            results.push(msg(
                                "error",
                                "群聊",
                                &format!("任务 {} 缺少有效交付，依赖未释放", job.id),
                            ));
                        }
                        if !valid || stalls >= router::MAX_STALLS {
                            failed = true;
                        }
                        results.push(m);
                    }
                    Err(e) => {
                        failed = true;
                        results.push(msg("error", "群聊", &e.to_string()));
                    }
                }
            }
            Ok(())
        });
        failed |=
            schedule.is_err() || done.len() != jobs.len() || self.cancel.load(Ordering::SeqCst);
        if stalls >= router::MAX_STALLS {
            let mut m = msg(
                "system",
                "群聊",
                "连续两次无有效进展，停止后续派发（max_stalls=2）",
            );
            m["notice"] = json!(true);
            m["stalledCircuitBroken"] = json!(true);
            results.push(m);
        }
        if !failed {
            let current = ledger_write(storage, |tx| {
                ledger::check_dispatch_grants(tx, &group.id)?;
                let pending:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM swarm_turn_dispatches d
                 LEFT JOIN swarm_turn_runs r ON r.run_id=d.receipt_id WHERE d.turn_id=?1
                 AND (d.dispatch_state!='settled' OR coalesce(json_extract(r.terminal_receipt_json,'$.status'),'') NOT IN ('completed','staged')
                      OR json_extract(r.drain_receipt_json,'$.verdict') IS NOT 'tree_exited'))",[&group.id],|r|r.get(0))?;
                if pending {
                    return Err("OUTCOME_UNKNOWN: 子任务未确认全部成功，阻止发布".into());
                }
                Ok(())
            });
            if let Err(e) = current {
                failed = true;
                results.push(msg("error", "群聊", &e.to_string()));
            }
        }
        if let Some(st) = staging {
            if !self.commit_turn_staging(storage, st, results, failed)? {
                failed = true;
            }
        } else if !failed {
            self.verified_policy(storage, None)?;
        }
        schedule?;
        Ok(failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_plans_and_forced_reruns_cannot_fall_back_to_a_cache_hit() {
        assert_eq!(
            inline_plan("  \n```taskPlan\r\n[]\r\n```  ").unwrap(),
            Some(json!([]))
        );
        assert!(inline_plan("```taskPlan\n[]").is_err());
        assert!(inline_plan("讨论 taskPlan").unwrap().is_none());
        for text in [
            "请单独重新执行 swift-parse，禁止复用上轮收据",
            "再跑一次",
            "Re-run",
            "独立复核",
        ] {
            assert!(requires_fresh_run(text));
        }
        assert!(!requires_fresh_run("只修改指定文件"));
    }

    #[test]
    fn direct_and_plain_assignments_preserve_user_order_and_paths() {
        let team = [
            json!({"id":"frontend","name":"前端开发","enabled":true}),
            json!({"id":"backend","name":"后端开发","enabled":true}),
        ];
        let q="先由后端修改 src/workbench/ledger.rs 的 read_group_page，然后由前端修改 Electron 的 desktop/packages/desktop/src/process/bridge/swarmBridge.ts";
        for (q, direct) in [
            (q, &[][..]),
            (
                "先由 @backend 修改 src/workbench/ledger.rs，然后由 @frontend 修改 swarmBridge.ts",
                &[1, 0][..],
            ),
        ] {
            let picked = router::assigned_members(q, &team, direct);
            assert!(router::ordered(q));
            assert_eq!(
                picked.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
                vec![1, 0]
            );
            assert!(picked[0].1.contains("ledger.rs") && !picked[0].1.contains("swarmBridge.ts"));
            assert!(picked[1].1.contains("swarmBridge.ts"));
        }
    }

    #[test]
    fn pure_review_does_not_activate_a_writer_and_repeat_mentions_are_distinct() {
        let team = [
            json!({"id":"frontend","name":"前端开发","enabled":true}),
            json!({"id":"backend","name":"后端开发","enabled":true}),
            json!({"id":"qa","name":"测试专家","permissionMode":"plan","enabled":true}),
        ];
        for (q, expected) in [
            ("@backend 只读复核前端修改的 src/ui.ts", vec![1]),
            ("@backend 只读复核，前端修改了 src/ui.ts 吗？", vec![1]),
            ("只允许 @backend 一人参与，修改 a.rs，最后验证", vec![1]),
            ("仅由 @backend 修改 a.rs，最后自行验证", vec![1]),
            (
                "@backend 修改 a.rs，然后前端负责 b.ts，最后 @backend 复核",
                vec![1, 0, 1],
            ),
            (
                "先修改后端 SQLite 接口，再更新前端 React 组件，最后只读验收",
                vec![1, 0, 2],
            ),
        ] {
            let direct = mentions(q, &team).unwrap();
            let actual = router::assigned_members(q, &team, &direct);
            assert_eq!(
                actual.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
                expected,
                "{q}"
            );
        }
    }

    #[test]
    fn ready_depends_only_on_its_own_predecessor() {
        let mut done = HashMap::new();
        let job: Job = serde_json::from_value(json!({"id":"review","botId":"qa","goal":"复核",
            "writePaths":[],"dependsOn":["backend"]}))
        .unwrap();
        assert!(!ready(&job, &done));
        done.insert(
            "backend".to_string(),
            Delivery {
                parents: vec![],
                versions: Versions::new(),
                summary: "已完成".into(),
            },
        );
        assert!(ready(&job, &done));
        let codex = json!({"id":"backend","agent":"codex"});
        let pi = json!({"id":"frontend","agent":"pi"});
        let active = HashMap::from([("backend".to_string(), &codex)]);
        assert!(!can_launch(
            &pi,
            &active,
            &json!({"maxConcurrentPerAccount":1})
        ));
        assert!(can_launch(
            &pi,
            &active,
            &json!({"maxConcurrentPerAccount":2})
        ));
        assert!(!can_launch(
            &codex,
            &active,
            &json!({"maxConcurrentPerBot":1})
        ));
    }

    #[test]
    fn diamond_join_preserves_newer_ancestor_and_blocks_negative_handoffs() {
        let version = |v: &str| Versions::from([("path".to_string(), Some(v.into()))]);
        let done = HashMap::from([
            (
                "a".into(),
                Delivery {
                    versions: version("original"),
                    ..Delivery::default()
                },
            ),
            (
                "b".into(),
                Delivery {
                    parents: vec!["a".into()],
                    versions: version("updated"),
                    ..Delivery::default()
                },
            ),
            (
                "c".into(),
                Delivery {
                    parents: vec!["a".into()],
                    ..Delivery::default()
                },
            ),
        ]);
        for ids in [["b".into(), "c".into()], ["c".into(), "b".into()]] {
            assert_eq!(dependency_versions(&ids, &done), version("updated"));
        }
        assert!(rejected("尚未开始。"));
        assert!(rejected("尚未开始审查"));
        assert!(rejected("收到"));
        assert!(rejected(
            "进展\n```json\n{\n  \"verification\": {\"status\":\"failed\"}\n}\n```"
        ));
        assert_eq!(mutation_clause("只改 a.rs，参考 b.rs"), "只改 a.rs，");
        assert!(!router::read_only_request(
            "@backend 先修改 a.rs，再只读复核"
        ));
        assert!(rejected("结论\n{\"verification\":{\"status\":\"failed\"}}"));
        assert!(rejected(r#"{"status":"blocked"}"#));
        assert!(!rejected("已完成"));
        assert!(router::read_only_request("@后端开发 只读审查 a.rs"));
    }

    #[test]
    fn duplicate_description_does_not_reset_stalls() {
        let mut seen = HashSet::new();
        assert!(unknown(r#"{"status":"unknown"}"#));
        assert!(rejected(r#"{"verification":{"status":"unknown"}}"#));
        let message = msg("assistant", "测试", "核验完成");
        assert!(message_progress(&message, &mut seen, false));
        assert!(!message_progress(&message, &mut seen, false));
        assert!(!message_progress(&message, &mut seen, true));
        let mut invalid = msg("assistant", "测试", r#"{"reviewedFiles":[null]}"#);
        invalid["activity"] = json!({"totalToolCalls":1});
        assert!(message_progress(&invalid, &mut seen, true));
        assert!(!message_progress(&invalid, &mut seen, true));
        assert!(!message_progress(
            &msg("assistant", "前端", PASS),
            &mut seen,
            false
        ));
        assert!(message_progress(
            &msg("assistant", "后端", "阻塞已解除，验证通过"),
            &mut seen,
            false
        ));
    }
}

// Peer dispatch is asynchronous. Waiting after the bridge closes - outside the
// storage mutex - prevents a late child from invalidating a published parent.
pub(in crate::workbench) fn settle_children(
    storage: &Mutex<Storage>,
    a: &ledger::Attempt,
    answer: Result<CallResult>,
) -> Result<CallResult> {
    loop {
        let (waiting, unknown, failed, handoff): (bool, bool, bool, Option<String>) = {
            let st = storage.lock().expect("storage mutex poisoned");
            st.conn.query_row(
             "WITH RECURSIVE children(id) AS (
                SELECT id FROM swarm_slots WHERE parent_slot_id=?1
                UNION SELECT s.id FROM swarm_slots s JOIN children c ON s.parent_slot_id=c.id
              ), current AS (
                SELECT s.phase,r.drain_receipt_json drain,r.terminal_receipt_json receipt,
                       json_extract(r.latest_handoff_json,'$.status') state
                FROM children c JOIN swarm_slots s ON s.id=c.id JOIN swarm_turn_runs r ON r.run_id=s.current_run_id
              )
              SELECT EXISTS(SELECT 1 FROM current WHERE receipt IS NULL OR phase='replacing'),
               EXISTS(SELECT 1 FROM current WHERE receipt IS NOT NULL AND
                 (json_extract(receipt,'$.status')='unknown' OR json_extract(drain,'$.verdict') IS NOT 'tree_exited')),
               EXISTS(SELECT 1 FROM current WHERE json_extract(receipt,'$.status') NOT IN ('completed','staged') OR state!='done'),
               (SELECT json_extract(latest_handoff_json,'$.status') FROM swarm_turn_runs WHERE run_id=?2)",
             params![a.slot,a.id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?
        };
        if waiting {
            thread::sleep(Duration::from_millis(50));
            continue;
        }
        if unknown {
            return Err("OUTCOME_UNKNOWN: 子任务未确认出清".into());
        }
        let reply = answer?;
        if self::unknown(&reply.text) {
            return Err("OUTCOME_UNKNOWN: 成员未确认交付，禁止释放下游".into());
        }
        if failed
            || handoff.as_deref().is_some_and(|s| s != "done")
            || rejected(&reply.text)
            || (a.epoch > 1 && is_pass(&reply.text))
        {
            return Err("GATE_FAILED: 交接未完成或子任务失败，禁止释放下游".into());
        }
        return Ok(reply);
    }
}

#[cfg(test)]
#[test]
fn replacement_never_widens_frozen_members_or_task_permissions() {
    let policy =
        json!({"bot":{"allowedPeerIds":["backend"]},"assignment":{"job":{"writePaths":[]}}});
    let mut next = json!({"permissionMode":"agent","allowedPeerIds":["backend","frontend"]});
    ledger::constrain_replacement(&policy, &mut next).unwrap();
    assert_eq!(next["allowedPeerIds"], json!(["backend"]));
    assert_eq!(next["permissionMode"], "plan");
    let write = json!({"assignment":{"job":{"writePaths":["src/api.rs"]}}});
    assert!(ledger::constrain_replacement(&write, &mut next).is_err());
}
