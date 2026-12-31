//! JSONL coordinator. Only the event loop owns the database and writes stdout.
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
};
use swarmbot::{new_uuid, now_ms, sha256_hex};
#[path = "workbench/config.rs"]
mod config;
#[path = "workbench/inbox.rs"]
mod inbox;
#[path = "workbench/run.rs"]
mod run;
use inbox::{NativeSource, Project};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Serialize, Deserialize, Default)]
struct State {
    #[serde(default)]
    projects: Vec<Project>,
    bots: Vec<Value>,
    groups: Vec<Group>,
    sessions: Vec<Session>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Group {
    id: String,
    name: String,
    owner_id: String,
    member_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project_id: Option<String>,
}
#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Session {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native: Option<NativeSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    solo_profile: Option<Value>,
    #[serde(default)]
    updated_at: i64,
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    favorite: bool,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    unread: bool,
    #[serde(default)]
    renamed: bool,
    id: String,
    title: String,
    kind: String,
    target_id: String,
    workspace: String,
    #[serde(default)]
    workspace_identity: Option<String>,
    #[serde(default)]
    last_intent: Option<String>,
    status: String,
    messages: Vec<Value>,
}
impl State {
    fn enabled(&self, id: &str) -> Result<&Value> {
        self.bots
            .iter()
            .find(|b| b["id"] == id && b["enabled"] == true)
            .ok_or_else(|| format!("Bot {id} 不存在或已停用").into())
    }
    fn session(&mut self, id: &str) -> Result<&mut Session> {
        self.sessions
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or_else(|| "会话不存在".into())
    }
    fn edit(&mut self, op: &str, body: &Value, now: String) -> Result<Option<String>> {
        // Freeze only the participants of an active turn, including its planning phase.
        if matches!(op, "updateBot" | "updateGroup") {
            let group = op == "updateGroup";
            let id = field(&body[if group { "group" } else { "bot" }], "id")?;
            for s in self.sessions.iter().filter(|s| s.active()) {
                let used = if group {
                    s.kind == "group" && s.target_id == id
                } else {
                    s.kind == "bot" && s.target_id == id
                        || s.kind == "group"
                            && self.groups.iter().any(|g| {
                                g.id == s.target_id
                                    && (g.owner_id == id || g.member_ids.iter().any(|m| m == id))
                            })
                };
                if used {
                    return Err("该配置正在执行中，请先停止关联任务再修改".into());
                }
            }
        }
        match op {
            "addProject" => return self.add_project(body).map(Some),
            "removeProject" | "updateProject" => self.edit_project(op, body)?,
            "updateSessions" => self.update_sessions(body)?,
            "createBot" | "updateBot" => {
                let create = op == "createBot";
                let bot = config::bot(body["bot"].clone(), self, create, now)?;
                let id = field(&bot, "id")?.to_owned();
                if create {
                    self.bots.push(bot);
                    return Ok(Some(id));
                }
                *self
                    .bots
                    .iter_mut()
                    .find(|b| b["id"] == id)
                    .ok_or("Bot 不存在")? = bot;
            }
            "deleteBot" => {
                let id = field(body, "id")?;
                if self
                    .groups
                    .iter()
                    .any(|g| g.owner_id == id || g.member_ids.iter().any(|m| m == id))
                    || self
                        .sessions
                        .iter()
                        .any(|s| !s.hidden && s.kind == "bot" && s.target_id == id)
                    || self.bots.iter().any(|b| {
                        ["allowedPeerIds", "fallbackBotIds"]
                            .iter()
                            .any(|k| b[*k].as_array().is_some_and(|a| a.iter().any(|v| v == id)))
                    })
                {
                    return Err("Bot 仍被群、会话或其他 Bot 引用".into());
                }
                let i = self
                    .bots
                    .iter()
                    .position(|b| b["id"] == id)
                    .ok_or("Bot 不存在")?;
                self.bots.remove(i);
            }
            "createGroup" | "updateGroup" => {
                let create = op == "createGroup";
                if !body["group"].is_object() {
                    return Err("缺少群配置".into());
                }
                let g = config::group(body["group"].clone(), self, create)?;
                match (create, self.groups.iter_mut().find(|x| x.id == g.id)) {
                    (true, None) => {
                        let id = g.id.clone();
                        self.groups.push(g);
                        return Ok(Some(id));
                    }
                    (false, Some(old)) => *old = g,
                    _ => return Err("群 ID 已存在或目标不存在".into()),
                }
            }
            "createSession" => {
                let kind = field(body, "kind")?;
                let target = field(body, "targetId")?;
                let mut project_id = body
                    .get("projectId")
                    .map(|_| field(body, "projectId"))
                    .transpose()?;
                let label = match kind {
                    "solo" if config::solo(target) => target,
                    "bot" => field(self.enabled(target)?, "name")?,
                    "group" => {
                        let group = self
                            .groups
                            .iter()
                            .find(|g| g.id == target)
                            .ok_or("群不存在")?;
                        if let Some(bound) = group.project_id.as_deref() {
                            if project_id.is_some_and(|id| id != bound) {
                                return Err("群不属于该项目".into());
                            }
                            project_id = Some(bound);
                        }
                        &group.name
                    }
                    _ => return Err("无效会话目标".into()),
                };
                let opt = |k: &str| {
                    body.get(k)
                        .map_or(Ok(""), |v| v.as_str().ok_or("字段应为字符串"))
                };
                let title = opt("title")?.trim();
                let (workspace, workspace_identity) = if let Some(pid) = project_id {
                    let project = self.project(pid)?;
                    if body.get("workspace").is_some() || body.get("workspaceIdentity").is_some() {
                        return Err("项目会话不能另选目录".into());
                    }
                    (project.path.as_str(), Some(project.identity.clone()))
                } else if opt("workspace")?.is_empty() {
                    ("", None)
                } else {
                    let workspace = opt("workspace")?;
                    let key = directory_identity(Path::new(workspace))?;
                    if field(body, "workspaceIdentity")? != key {
                        return Err("目录已变化，请重新选择".into());
                    }
                    (workspace, Some(key))
                };
                let id = new_uuid();
                self.sessions.push(Session {
                    id: id.clone(),
                    title: if title.is_empty() { label } else { title }.into(),
                    kind: kind.into(),
                    target_id: target.into(),
                    workspace: workspace.into(),
                    workspace_identity,
                    last_intent: None,
                    status: "idle".into(),
                    project_id: project_id.map(str::to_owned),
                    updated_at: now_ms(),
                    ..Session::default()
                });
                return Ok(Some(id));
            }
            _ => return Err("未知操作".into()),
        }
        Ok(None)
    }
}
fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
        .ok_or_else(|| format!("缺少或无效的 {k}").into())
}
fn msg(role: &str, name: &str, text: &str) -> Value {
    json!({"role":role,"name":name,"text":text,"at":now_ms()})
}

struct Paths {
    root: PathBuf,
    node: PathBuf,
    worker: PathBuf,
}
fn private(path: &Path) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    if !path.is_absolute()
        || !m.is_dir()
        || m.uid() != unsafe { libc::geteuid() }
        || m.mode() & 0o777 != 0o700
    {
        return Err("数据目录必须是本人拥有的 0700 绝对目录".into());
    }
    Ok(())
}
fn directory_identity(path: &Path) -> Result<String> {
    let m = fs::symlink_metadata(path)?;
    if !path.is_absolute() || !m.is_dir() || path.canonicalize()? != path {
        return Err("授权工作目录无效".into());
    }
    Ok(format!("{}:{}", m.dev(), m.ino()))
}
impl Paths {
    fn args() -> Result<Self> {
        let mut args = std::env::args_os().skip(1);
        let mut values = HashMap::new();
        while let Some(flag) = args.next() {
            let path = PathBuf::from(args.next().ok_or("缺少参数")?);
            if !path.is_absolute() || values.insert(flag, path).is_some() {
                return Err("参数重复或路径非绝对路径".into());
            }
        }
        let mut take = |k: &str| {
            values
                .remove(std::ffi::OsStr::new(k))
                .ok_or("启动参数不完整")
        };
        let paths = Self {
            root: take("--data-dir")?,
            node: take("--node")?,
            worker: take("--worker")?,
        };
        if !values.is_empty() || !paths.node.is_file() || !paths.worker.is_file() {
            return Err("启动参数或 worker 路径无效".into());
        }

        Ok(paths)
    }
    fn cwd(&self, s: &Session) -> Result<PathBuf> {
        if !s.workspace.is_empty() {
            let path = PathBuf::from(&s.workspace);
            if s.workspace_identity.as_deref() != Some(directory_identity(&path)?.as_str()) {
                return Err("授权工作区已变化，请重新选择目录并创建会话".into());
            }
            return Ok(path);
        }
        uuid::Uuid::parse_str(&s.id)?;
        let path = self.root.join(format!("workspace-{}", s.id));
        match fs::DirBuilder::new().mode(0o700).create(&path) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => (),
        }
        private(&path)?;
        Ok(path)
    }
}

fn load(db: &Connection) -> Result<State> {
    let data: String = db.query_row("SELECT data FROM state WHERE id=1", [], |r| r.get(0))?;
    Ok(serde_json::from_str(&data)?)
}
fn save(db: &Connection, state: &State) -> Result<()> {
    if db.execute(
        "UPDATE state SET data=? WHERE id=1",
        [serde_json::to_string(state)?],
    )? != 1
    {
        return Err("状态写入失败".into());
    }
    Ok(())
}
fn timestamp(db: &Connection) -> Result<String> {
    Ok(
        db.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')", [], |r| {
            r.get(0)
        })?,
    )
}
fn recover_status(status: &str) -> &str {
    match status {
        "running" | "stopping" => "unknown",
        other => other,
    }
}
fn open(root: &Path) -> Result<Connection> {
    private(root)?;
    let db = Connection::open_with_flags(
        root.canonicalize()?.join("workbench.sqlite3"),
        OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(std::time::Duration::ZERO)?;
    db.execute_batch(
        "PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE;
    CREATE TABLE IF NOT EXISTS state(id INTEGER PRIMARY KEY,data TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS native_history(session_id TEXT PRIMARY KEY, messages TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS intents(id TEXT PRIMARY KEY,digest TEXT NOT NULL);",
    )?;
    db.execute(
        "INSERT OR IGNORE INTO state VALUES(1,?)",
        [serde_json::to_string(&State::default())?],
    )?;
    let mut state = load(&db)?;
    // Reject stale/unsafe adapter options before any persisted bot can run.
    for saved in &state.bots {
        let mut input = saved.clone();
        let map = input.as_object_mut().ok_or("存储的 Bot 无效")?;
        map.remove("createdAt").ok_or("缺少 createdAt")?;
        map.remove("updatedAt").ok_or("缺少 updatedAt")?;
        let checked = config::bot(input, &state, false, field(saved, "updatedAt")?.into())?;
        if checked != *saved {
            return Err("存储的 Bot 配置无效".into());
        }
    }
    for s in &mut state.sessions {
        if s.updated_at == 0 {
            if let Some(at) = s.messages.last().and_then(|m| m["at"].as_i64()) {
                s.updated_at = at;
            }
        }
        s.status = recover_status(&s.status).into();
    }
    save(&db, &state)?;
    db.execute_batch("COMMIT")?;
    Ok(db)
}

enum Event {
    Line(String),
    End,
    Plan(String, Value),
    // Last field: the turn was cancelled before its worker returned.
    Finished(String, Vec<Value>, bool, bool),
}
struct Active {
    cancel: Arc<AtomicBool>,
    handle: thread::JoinHandle<()>,
}
struct Server {
    db: Connection,
    paths: Arc<Paths>,
    tx: mpsc::Sender<Event>,
    runs: HashMap<String, Active>,
}
impl Drop for Server {
    fn drop(&mut self) {
        for r in self.runs.values() {
            r.cancel.store(true, Ordering::SeqCst)
        }
        for (_, r) in self.runs.drain() {
            let _ = r.handle.join();
        }
    }
}
impl Server {
    fn request(&mut self, req: &Value) -> Result<Value> {
        let rid = field(req, "requestId")?;
        let op = field(req, "op")?;
        let body = &req["body"];
        if !body.is_object() {
            return Err("body 应为对象".into());
        }
        let tx = self.db.transaction()?;
        let mut state = load(&tx)?;
        let mut created = None;
        let mut launch = None;
        let mut stop = None;
        match op {
            "snapshot" => (),
            "searchHistory" => {
                let text = field(body, "text")?.trim().to_lowercase();
                state.prepare_snapshot();
                let mut ids = Vec::new();
                for s in state.sessions.iter().filter(|s| s.native.is_some()) {
                    if s.history(&tx)?.iter().any(|m| {
                        m["text"]
                            .as_str()
                            .is_some_and(|v| v.to_lowercase().contains(&text))
                    }) {
                        ids.push(s.id.as_str());
                    }
                }
                return Ok(json!({"ok":true,"requestId":rid,"matches":ids}));
            }
            "readHistory" => {
                let s = state.visible_session(field(body, "id")?)?;
                if s.native.is_some() {
                    s.messages = s.history(&tx)?;
                }
            }
            "importHistory" => state.import_history(&tx, body)?,
            "copySession" => created = Some(state.copy_session(&tx, body)?),
            "send" => {
                let id = field(body, "id")?;
                let text = field(body, "text")?;
                let intent = field(body, "intentId")?;
                let profile = body.get("profile");
                let digest = sha256_hex(&if let Some(p) = profile {
                    serde_json::to_vec(&(id, text, p))?
                } else {
                    serde_json::to_vec(&(id, text))?
                });
                let prior: Option<String> = tx
                    .query_row("SELECT digest FROM intents WHERE id=?", [intent], |r| {
                        r.get(0)
                    })
                    .optional()?;
                if let Some(old) = prior {
                    if old != digest {
                        return Err("intentId 已用于其他消息".into());
                    }
                } else {
                    if self.runs.contains_key(id) {
                        return Err("会话正在运行".into());
                    }
                    let s = state.visible_session(id)?;
                    if s.native.is_some() {
                        return Err("原生会话请使用原生终端".into());
                    }
                    if s.archived {
                        return Err("请先恢复归档会话".into());
                    }
                    if let Some(selected) = profile.filter(|_| s.kind == "solo") {
                        s.solo_profile =
                            Some(config::solo_selection(selected.clone(), &s.target_id)?);
                    }
                    s.updated_at = now_ms();
                    s.unread = false;
                    s.messages.push(msg("user", "我", text));
                    s.last_intent = Some(intent.to_owned());
                    s.status = "running".into();
                    let turn = run::Turn::claim(&state, id, self.paths.clone(), &tx, profile)?;
                    tx.execute("INSERT INTO intents VALUES(?,?)", params![intent, digest])?;
                    launch = Some((id.to_owned(), turn));
                }
            }
            "stop" => {
                let id = field(body, "id")?;
                let s = state.session(id)?;
                if s.last_intent.as_deref() != Some(field(body, "intentId")?) {
                    return Err("目标轮次已变化，未停止其他任务".into());
                }
                if let Some(r) = self.runs.get(id) {
                    s.status = "stopping".into();
                    stop = Some(r.cancel.clone());
                }
            }
            _ => {
                created = state.edit(op, body, timestamp(&tx)?)?;
            }
        }
        if !matches!(op, "snapshot" | "readHistory") {
            save(&tx, &state)?;
        }
        tx.commit()?;
        if let Some(cancel) = stop {
            cancel.store(true, Ordering::SeqCst)
        }
        if let Some((id, turn)) = launch {
            let cancel = turn.cancel.clone();
            let sender = self.tx.clone();
            let key = id.clone();
            let handle = thread::Builder::new().spawn(move || {
                let result = std::panic::catch_unwind(|| turn.execute(&sender));
                let (messages, failed) =
                    result.unwrap_or_else(|_| (vec![msg("error", "系统", "执行线程异常")], true));
                let stopped = turn.cancel.load(Ordering::SeqCst);
                let _ = sender.send(Event::Finished(key, messages, failed, stopped));
            });
            match handle {
                Ok(handle) => {
                    self.runs.insert(id, Active { cancel, handle });
                }
                Err(e) => {
                    let s = state.session(&id)?;
                    s.status = "failed".into();
                    s.messages.push(msg("error", "系统", &e.to_string()));
                    save(&self.db, &state)?;
                }
            }
        }
        state.prepare_snapshot();
        let mut reply = json!({"requestId":rid,"ok":true,"data":state});
        if let Some(id) = created {
            reply["createdId"] = json!(id)
        }
        Ok(reply)
    }
    fn finish(
        &mut self,
        id: String,
        messages: Vec<Value>,
        failed: bool,
        stopped: bool,
    ) -> Result<()> {
        let r = self.runs.remove(&id).ok_or("未知执行")?;
        r.handle.join().map_err(|_| "线程异常")?;
        let mut state = load(&self.db)?;
        let s = state.session(&id)?;
        s.updated_at = now_ms();
        // Judge by the cancel state when the worker returned: a late stop must not drop a finished turn.
        if stopped {
            s.status = "stopped".into()
        } else {
            s.unread = true;
            s.messages.extend(messages);
            s.status = if failed { "failed" } else { "done" }.into();
        }
        save(&self.db, &state)
    }
}
fn main() -> Result<()> {
    unsafe {
        libc::umask(0o077);
    }
    let paths = Arc::new(Paths::args()?);
    let (tx, rx) = mpsc::channel();
    let mut server = Server {
        db: open(&paths.root)?,
        paths,
        tx: tx.clone(),
        runs: HashMap::new(),
    };
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(Event::Line(line)).is_err() {
                return;
            }
        }
        let _ = tx.send(Event::End);
    });
    let mut out = io::stdout().lock();
    for event in rx {
        let response = match event {
            Event::End => break,
            Event::Line(line) => {
                let req: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                server.request(&req).unwrap_or_else(|e| {
                    json!({
                        "requestId": req["requestId"].as_str().unwrap_or(""),
                        "ok": false,
                        "error": e.to_string()
                    })
                })
            }
            // One session's storage failure must not take down every other running turn.
            Event::Plan(id, plan) => {
                let saved = load(&server.db).and_then(|mut state| {
                    state.session(&id)?.messages.push(plan);
                    save(&server.db, &state)
                });
                if let Err(e) = saved {
                    eprintln!("swarm-workbench: 保存分工失败（{id}）：{e}");
                }
                json!({"event":"changed"})
            }
            Event::Finished(id, messages, failed, stopped) => {
                if let Err(e) = server.finish(id.clone(), messages, failed, stopped) {
                    eprintln!("swarm-workbench: 结束会话失败（{id}）：{e}");
                }
                json!({"event":"changed"})
            }
        };
        writeln!(out, "{response}")?;
        out.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn solo_options_cannot_change_engine_or_grant_auto_write() -> Result<()> {
        let options =
            json!({"agent":"antigravity","reasoningEffort":"high","permissionMode":"plan"});
        assert_eq!(
            config::solo_selection(options.clone(), "antigravity")?,
            options
        );
        assert!(config::solo_selection(options, "codex").is_err());
        for mode in ["agent", "full"] {
            assert!(
                config::solo_selection(json!({"agent":"pi","permissionMode":mode}), "pi").is_err()
            );
        }
        Ok(())
    }

    #[test]
    fn empty_store_retains_writer_lock_until_close() -> Result<()> {
        let root = std::env::current_dir()?.join("target").join(new_uuid());
        fs::create_dir_all(root.parent().unwrap())?;
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let writer = open(&root)?;
        assert!(writer.is_autocommit());
        let err = open(&root).expect_err("second writer must fail after commit");
        assert_eq!(
            err.downcast_ref::<rusqlite::Error>()
                .and_then(|e| e.sqlite_error_code()),
            Some(rusqlite::ErrorCode::DatabaseBusy)
        );
        // Use the actual private test directory and empty store, without importing user data.
        let mut state = load(&writer)?;
        let grant = json!({"workspace":root,"workspaceIdentity":directory_identity(&root)?});
        let id = state.add_project(&grant)?;
        assert_eq!(state.add_project(&grant)?, id);
        assert_eq!(state.projects.len(), 1);
        let scan = json!({"projectId":id,"records":[]});
        state.import_history(&writer, &scan)?;
        state.edit_project("removeProject", &json!({"id":id}))?;
        assert!(state.import_history(&writer, &scan).is_err());
        assert_eq!(state.add_project(&grant)?, id);
        state.import_history(&writer, &scan)?;
        assert!(state.sessions.is_empty());
        assert_eq!(
            writer.query_row("SELECT count(*) FROM native_history", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        let before = serde_json::to_value(load(&writer)?)?;
        drop(writer);
        let reopened = open(&root)?;
        assert_eq!(serde_json::to_value(load(&reopened)?)?, before);
        assert_eq!(
            reopened.query_row("SELECT count(*) FROM intents", [], |r| r.get::<_, i64>(0))?,
            0
        );
        drop(reopened);
        fs::remove_file(root.join("workbench.sqlite3"))?;
        fs::remove_dir(root)?;
        Ok(())
    }
    #[test]
    fn recovery_never_resumes_an_interrupted_turn() {
        for status in ["running", "stopping"] {
            assert_eq!(recover_status(status), "unknown");
        }
        for status in ["unknown", "idle", "failed", "stopped", "done"] {
            assert_eq!(recover_status(status), status);
        }
    }
    #[test]
    fn generated_ids_and_tool_contract() {
        assert!(config::valid_id(&new_uuid()));
        let tools: Vec<_> = swarmbot::admin::AGENTS
            .into_iter()
            .filter(|agent| config::solo(agent))
            .collect();
        assert_eq!(
            tools,
            ["pi", "codex", "cursor", "opencode", "antigravity", "claude"]
        );
        assert_eq!(
            swarmbot::admin::PERMISSIONS,
            ["chat", "plan", "ask", "agent", "full"]
        );
    }
}
