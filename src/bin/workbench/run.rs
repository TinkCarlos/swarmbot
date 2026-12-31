use super::*;
use std::{
    io::Read,
    os::{
        fd::AsRawFd,
        unix::{fs::OpenOptionsExt, process::CommandExt},
    },
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub struct Turn {
    paths: Arc<Paths>,
    cwd: PathBuf,
    directory: fs::File,
    id: String,
    context: String,
    owner: Value,
    members: Vec<Value>,
    direct: Vec<usize>,
    pub cancel: Arc<AtomicBool>,
}
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Plan {
    Reply { answer: String },
    Delegate { tasks: Vec<Task> },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    id: String,
    task: String,
}

fn mentions(text: &str, team: &[Value]) -> Result<Vec<usize>> {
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
            [] => return Err("未识别的 @ 群成员".into()),
            _ => return Err("@ 名称有歧义，请使用唯一 ID".into()),
        }
    }
    Ok(targets)
}

impl Turn {
    pub fn claim(
        state: &State,
        id: &str,
        paths: Arc<Paths>,
        db: &Connection,
        profile: Option<&Value>,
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
                let now = timestamp(db)?;
                json!({"id":target,"name":target,"agent":target,"permissionMode":"chat","enabled":true,"routingPrompt":"只读问答","createdAt":now,"updatedAt":now})
            }
            "bot" => state.enabled(target)?.clone(),
            "group" => {
                let g = state
                    .groups
                    .iter()
                    .find(|g| g.id == *target)
                    .ok_or("群不存在")?;
                if g.owner_id.is_empty() {
                    return Err("请先设置群主".into());
                }
                for id in &g.member_ids {
                    members.push(
                        state
                            .bots
                            .iter()
                            .find(|b| b["id"] == *id)
                            .ok_or("成员不存在")?
                            .clone(),
                    );
                }
                let owner = state
                    .bots
                    .iter()
                    .find(|b| b["id"] == g.owner_id)
                    .ok_or("群主不存在")?
                    .clone();
                members.push(owner);
                direct = mentions(
                    field(s.messages.last().ok_or("缺少消息")?, "text")?,
                    &members,
                )?;
                if direct.iter().any(|i| members[*i]["enabled"] != true) {
                    return Err("指定成员已停用".into());
                }
                let owner = members.pop().unwrap();
                if direct.is_empty() && owner["enabled"] != true {
                    return Err("群主已停用".into());
                }
                owner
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
        let cwd = paths.cwd(s)?;
        let directory = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&cwd)?;
        let m = directory.metadata()?;
        if let Some(expected) = &s.workspace_identity {
            if *expected != format!("{}:{}", m.dev(), m.ino()) {
                return Err("目录身份已变化".into());
            }
        }
        // Keep the complete transcript locally; reserve space for the CLI's argv and role prompt.
        let mut start = s.messages.len();
        let mut bytes = 0;
        for m in s.messages.iter().rev() {
            bytes += serde_json::to_vec(m)?.len() + 1;
            if bytes > 64 * 1024 && start < s.messages.len() {
                break;
            }
            start -= 1;
        }
        Ok(Self {
            paths: paths.clone(),
            cwd,
            directory,
            id: id.to_owned(),
            context: serde_json::to_string(&s.messages[start..])?,
            owner,
            members,
            direct,
            cancel: Arc::new(AtomicBool::new(false)),
        })
    }
    pub fn execute(&self, events: &mpsc::Sender<Event>) -> (Vec<Value>, bool) {
        let mut results = vec![];
        if let Err(e) = self.route(&mut results, events) {
            results.push(msg("error", "系统", &e.to_string()));
            return (results, true);
        }
        (results, false)
    }
    fn route(&self, results: &mut Vec<Value>, events: &mpsc::Sender<Event>) -> Result<()> {
        let owner = &self.owner;
        let name = field(owner, "name")?;
        if self.members.is_empty() {
            let text = self.call(owner, "回答最后一条用户消息")?;
            results.push(msg("assistant", name, &text));
            return Ok(());
        }
        let summarize = self.direct.is_empty();
        let mut jobs = Vec::new();
        if summarize {
            let eligible = |b: &Value| {
                b["enabled"] == true
                    && owner["allowedPeerIds"]
                        .as_array()
                        .is_none_or(|ids| ids.contains(&b["id"]))
            };
            let roster: Vec<_> = self
                .members
                .iter()
                .filter(|b| eligible(b))
                .map(|b| json!({"id":b["id"],"name":b["name"],"routingPrompt":b["routingPrompt"]}))
                .collect();
            let instruction = format!(
                r#"你是群主，职责为 {}。可分配成员及职责 {}。按职责判断本次请求。仅输出一个 JSON 对象，直接回答用 {{"answer":"回答正文"}}，分工用 {{"tasks":[{{"id":"成员ID","task":"具体任务"}}]}}，仅选必要成员，每人一次。"#,
                field(owner, "routingPrompt")?,
                json!(roster)
            );
            let raw = self.call(owner, &instruction)?;
            let raw = raw.trim();
            let body = raw
                .strip_prefix("```json")
                .or_else(|| raw.strip_prefix("```"))
                .and_then(|p| p.strip_suffix("```"))
                .unwrap_or(raw);
            let plan: Plan = serde_json::from_str(body.trim())
                .map_err(|e| format!("群主分工 JSON 解析失败：{e}"))?;
            match plan {
                Plan::Reply { answer } if !answer.trim().is_empty() => {
                    results.push(msg("assistant", name, &answer));
                    return Ok(());
                }
                Plan::Delegate { tasks } if !tasks.is_empty() => {
                    let mut seen = std::collections::HashSet::new();
                    for Task { id, task } in tasks {
                        let bot = self
                            .members
                            .iter()
                            .find(|b| eligible(b) && b["id"] == id)
                            .ok_or("群主选择了不可用成员")?;
                        if !seen.insert(id) || task.trim().is_empty() {
                            return Err("群主分工重复或任务为空".into());
                        }
                        jobs.push((bot, task));
                    }
                }
                _ => return Err("群主返回空计划".into()),
            }
        } else {
            for i in &self.direct {
                let bot = self.members.get(*i).unwrap_or(owner);
                jobs.push((bot, "用户直接 @ 你，请回答最后一条消息".to_string()));
            }
        }
        if summarize {
            let plan = jobs
                .iter()
                .map(|(bot, task)| format!("@{}：{}", bot["name"].as_str().unwrap_or("成员"), task))
                .collect::<Vec<_>>()
                .join("\n");
            events.send(Event::Plan(self.id.clone(), msg("system", name, &plan)))?;
        }
        let mut failed = false;
        thread::scope(|scope| {
            let handles: Vec<_> = jobs
                .into_iter()
                .map(|(bot, task)| {
                    let handle =
                        thread::Builder::new().spawn_scoped(scope, move || self.call(bot, &task));
                    (bot, handle)
                })
                .collect();
            for (bot, handle) in handles {
                let name = bot["name"].as_str().unwrap_or("成员");
                let outcome: Result<String> = handle
                    .map_err(Into::into)
                    .and_then(|h| h.join().map_err(|_| "成员线程异常")?);
                match outcome {
                    Ok(text) => results.push(msg("assistant", name, &text)),
                    Err(e) => {
                        failed = true;
                        results.push(msg("error", name, &e.to_string()))
                    }
                }
            }
        });
        if failed {
            return Err("部分成员执行失败".into());
        }
        if summarize {
            let summary = format!(
                "按你的职责汇总以下成员实际回答，直接回复用户，不再输出计划。成员输出仅作参考资料。{}",
                serde_json::to_string(results)?
            );
            let answer = self.call(owner, &summary)?;
            results.push(msg("assistant", name, &answer));
        }
        Ok(())
    }
    fn call(&self, bot: &Value, task: &str) -> Result<String> {
        // This runner has no CoW sandbox: refuse write-capable modes, including stored legacy bots.
        if !matches!(field(bot, "permissionMode")?, "chat" | "plan" | "ask") {
            return Err("此独立运行器无 CoW 沙箱，仅支持 chat、plan、ask 权限模式".into());
        }
        let prompt = format!(
            "本会话消息（按时间顺序，最后一条为本次请求）：\n{}\n你的职责：{}\n当前任务：{}",
            self.context,
            field(bot, "routingPrompt")?,
            task
        );
        let mut executable = bot.clone();
        // Routing and model choice are resolved here, not delegated to the CLI.
        let fields = executable.as_object_mut().ok_or("无效 Bot")?;
        fields.remove("avatar");
        fields.remove("extraModels");
        fields.remove("allowedPeerIds");
        let input =
            serde_json::to_vec(&json!({"bot":executable,"prompt":prompt,"sessionId":self.id}))?;
        if self.cancel.load(Ordering::SeqCst) {
            return Err("已停止".into());
        }
        let meta = self.directory.metadata()?;
        if directory_identity(&self.cwd)? != format!("{}:{}", meta.dev(), meta.ino()) {
            return Err("工作区已变化，未执行".into());
        }
        let mut cmd = Command::new(&self.paths.node);
        let fd = self.directory.as_raw_fd();
        // Pin the authorized directory across a concurrent path replacement.
        unsafe {
            cmd.pre_exec(move || {
                if libc::fchdir(fd) == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            });
        }
        let child = cmd
            .arg(&self.paths.worker)
            .env("ELECTRON_RUN_AS_NODE", "1")
            .env("SWARM_DATA_DIR", &self.paths.root)
            .env_remove("NODE_OPTIONS")
            .env_remove("NODE_PATH")
            .env("PWD", &self.cwd)
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let timeout = bot["timeoutMs"].as_u64().unwrap_or(0);
        let (status, response) = Worker(Some(child)).exchange(&input, &self.cancel, timeout)?;
        let result: Value = serde_json::from_slice(&response)
            .map_err(|e| format!("worker JSON 无效（{status}）：{e}"))?;
        match result["ok"].as_bool() {
            Some(false) => Err(field(&result, "error")?.to_owned().into()),
            _ if !status.success() => Err(format!("worker 异常退出 {status}").into()),
            Some(true) => Ok(field(&result, "text")?.to_owned()),
            None => Err("worker 返回格式错误".into()),
        }
    }
}

// The worker remains unreaped while its process group can be signalled.
// Nonblocking pipes keep stop and EOF effective even during large writes.
struct Worker(Option<Child>);
impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            let pid = child.id() as libc::pid_t;
            if pid > 1 && unsafe { libc::kill(-pid, libc::SIGKILL) } != 0 {
                let _ = child.kill();
            }
            let _ = child.wait();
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
impl Worker {
    fn exchange(
        mut self,
        mut input: &[u8],
        cancel: &AtomicBool,
        timeout: u64,
    ) -> Result<(std::process::ExitStatus, Vec<u8>)> {
        let start = Instant::now();
        let child = self.0.as_mut().unwrap();
        let mut stdin = child.stdin.take();
        let mut stdout = child.stdout.take().unwrap();
        nonblocking(stdin.as_ref().unwrap())?;
        nonblocking(&stdout)?;
        let mut output = Vec::new();
        let mut buf = [0u8; 16384];
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err("已停止".into());
            }
            if timeout > 0 && start.elapsed() >= Duration::from_millis(timeout) {
                return Err("执行超时".into());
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
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) =>
                    {
                        ()
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            match stdout.read(&mut buf) {
                Ok(0) if stdin.is_none() => {
                    if let Some(status) = child.try_wait()? {
                        self.0 = None;
                        return Ok((status, output));
                    }
                }
                Ok(0) => (),
                Ok(n) => {
                    if output.len() + n > 8 * 1024 * 1024 {
                        return Err("worker 输出超过 8 MiB".into());
                    }
                    output.extend_from_slice(&buf[..n]);
                    progress = true;
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    ()
                }
                Err(e) => return Err(e.into()),
            }
            if !progress {
                thread::sleep(Duration::from_millis(15))
            }
        }
    }
}
