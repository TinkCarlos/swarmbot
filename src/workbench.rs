//! Desktop workbench coordinator backed exclusively by swarm.db v5 (zero workbench.sqlite3).
use crate::storage::Storage;
use crate::{new_uuid, now_ms, sha256_hex};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
};

mod activity;
pub mod config;
pub(crate) mod direct;
pub mod inbox;
pub(crate) mod ledger;
pub(crate) mod ops_v2;
pub(crate) mod peer;
pub(crate) mod router;
pub mod run;

use inbox::{NativeSource, Project};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Serialize, Deserialize, Default)]
pub struct State {
    #[serde(default)]
    pub projects: Vec<Project>,
    pub bots: Vec<Value>,
    pub groups: Vec<Group>,
    pub sessions: Vec<Session>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Group {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub owner_id: String,
    pub member_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<NativeSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solo_profile: Option<Value>,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub unread: bool,
    #[serde(default)]
    pub renamed: bool,
    pub id: String,
    pub title: String,
    pub kind: String,
    pub target_id: String,
    pub workspace: String,
    #[serde(default)]
    pub workspace_identity: Option<String>,
    #[serde(default)]
    pub last_intent: Option<String>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_seq: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_preview: Option<Value>,
    #[serde(default)]
    pub messages: Vec<Value>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct WorkbenchPrefs {
    #[serde(default)]
    projects: Vec<Project>,
    #[serde(default)]
    group_projects: HashMap<String, String>,
    #[serde(default)]
    group_ids: HashSet<String>,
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
                    (project.path.clone(), Some(project.identity.clone()))
                } else if opt("workspace")?.is_empty() {
                    (String::new(), None)
                } else {
                    let workspace = opt("workspace")?;
                    let key = directory_identity(Path::new(workspace))?;
                    if field(body, "workspaceIdentity")? != key {
                        return Err("目录已变化，请重新选择".into());
                    }
                    (workspace.to_owned(), Some(key))
                };
                let solo_profile = match body.get("profile") {
                    Some(profile) if kind == "solo" && profile["agent"] == target => {
                        Some(config::solo_selection(profile.clone(), target)?)
                    }
                    Some(_) => return Err("初始模型与会话工具不匹配".into()),
                    None => None,
                };
                let resolved_title = if title.is_empty() {
                    label.to_owned()
                } else {
                    title.to_owned()
                };
                let resolved_project_id = project_id.map(str::to_owned);
                if kind == "group" {
                    if let Some(existing) = self
                        .sessions
                        .iter_mut()
                        .find(|s| s.kind == "group" && s.target_id == target && !s.hidden)
                    {
                        existing.archived = false;
                        existing.updated_at = now_ms();
                        return Ok(Some(existing.id.clone()));
                    }
                }
                let id = new_uuid();
                self.sessions.push(Session {
                    id: id.clone(),
                    solo_profile,
                    title: resolved_title,
                    kind: kind.into(),
                    target_id: target.into(),
                    workspace,
                    workspace_identity,
                    last_intent: None,
                    status: "idle".into(),
                    project_id: resolved_project_id,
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

pub fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
        .ok_or_else(|| format!("缺少或无效的 {k}").into())
}

pub fn msg(role: &str, name: &str, text: &str) -> Value {
    json!({"role":role,"name":name,"text":text,"at":now_ms()})
}

fn settle_progress(s:&mut Session, message:&Value) {
    if message["status"] == "running" || !message["runId"].is_string() { return; }
    if let Some(progress)=s.messages.iter_mut().rev().find(|m|m["runId"]==message["runId"] && m["status"]=="running") {
        for k in ["status","patchId","counts","changedPaths"] {
            if let Some(value)=message.get(k) { progress[k]=value.clone(); }
        }
        if message["settleOnly"]==true { progress["text"]=message["text"].clone(); }
    }
}

pub struct Paths {
    pub root: PathBuf,
    pub node: PathBuf,
    pub worker: PathBuf,
    pub(crate) changes: crate::storage::history::Changes,
    pub(crate) evidence: crate::workbench::run::evidence::EvidenceCache,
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

pub fn directory_identity(path: &Path) -> Result<String> {
    let m = fs::symlink_metadata(path)?;
    if !path.is_absolute() || !m.is_dir() || path.canonicalize()? != path {
        return Err("授权工作目录无效".into());
    }
    Ok(format!("{}:{}", m.dev(), m.ino()))
}

impl Paths {
    pub fn new(root: PathBuf, node: PathBuf, worker: PathBuf) -> Result<Self> {
        private(&root)?;
        if !node.is_absolute() || !worker.is_absolute() || !node.is_file() || !worker.is_file() {
            return Err("workbench node/worker 路径无效".into());
        }
        Ok(Self {
            root,
            node,
            worker,
            changes: Default::default(),
            evidence: Default::default(),
        })
    }

    pub fn cwd(&self, s: &Session) -> Result<PathBuf> {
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

pub(crate) fn resolve_private_asset_path(data_dir: &Path, rel: &str) -> Result<PathBuf> {
    private(data_dir)?;
    let p = Path::new(rel);
    if p.is_absolute()
        || p.components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err("无效私有资产相对路径".into());
    }
    let full = data_dir.join(p);
    if let Some(parent) = full.parent() {
        match fs::DirBuilder::new().mode(0o700).create(parent) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => (),
        }
        private(parent)?;
    }
    if let Ok(meta) = fs::symlink_metadata(&full) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err("拒绝读写非普通私有文件".into());
        }
    }
    Ok(full)
}

pub(crate) fn write_private_file(dest: &Path, bytes: &[u8]) -> Result<()> {
    let parent = dest.parent().ok_or("缺少父目录")?;
    let tmp = parent.join(format!(".tmp-{}", new_uuid()));
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(&tmp, dest)?;
    Ok(())
}

fn recover_status(status: &str) -> &str {
    match status {
        "running" | "stopping" => "unknown",
        other => other,
    }
}

fn load_prefs(conn: &Connection) -> Result<(Value, WorkbenchPrefs)> {
    let raw: Option<String> = conn
        .query_row("SELECT prefs_json FROM swarm_settings WHERE id=1", [], |r| {
            r.get(0)
        })
        .optional()?;
    let mut root: Value = match raw {
        Some(s) => serde_json::from_str(&s)?,
        None => json!({}),
    };
    if !root.is_object() {
        root = json!({});
    }
    let wb: WorkbenchPrefs = root
        .get("workbench")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    Ok((root, wb))
}

/// Resolve only previously granted desktop locations, without rebinding or creating a workspace.
pub(crate) fn review_directory(conn: &Connection, scope: &str) -> Result<(PathBuf, String)> {
    if let Some(id) = scope.strip_prefix("project:") {
        let (_, prefs) = load_prefs(conn)?;
        let project = prefs.projects.into_iter()
            .find(|p| !p.removed && !id.is_empty() && p.id == id).ok_or("项目未绑定")?;
        return Ok((project.path.into(), project.identity));
    }
    let id = scope.strip_prefix("session:").ok_or("会话未绑定")?;
    let raw: String = conn.query_row(
        "SELECT roster_sha FROM swarm_host_sessions WHERE owner='workbench' AND host_ref=?1",
        [id], |r| r.get(0)
    )?;
    let s: Session = serde_json::from_str(&raw)?;
    if s.id != id || s.hidden || s.archived || s.project_id.is_some() || s.kind == "group" || s.workspace.is_empty() {
        return Err("会话目录不可用".into());
    }
    Ok((s.workspace.into(), s.workspace_identity.ok_or("会话未绑定")?))
}

fn load_state(conn: &Connection) -> Result<State> {
    load_state_with_prefs(conn, true).map(|(state, _)| state)
}

fn load_state_with_prefs(conn: &Connection, hydrate_groups: bool) -> Result<(State, Value)> {
    let mut state = State::default();
    {
        let mut stmt = conn.prepare(
            "SELECT config_json FROM swarm_bots WHERE retired_ms IS NULL ORDER BY changed_ms ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for row in rows {
            state.bots.push(serde_json::from_str(&row?)?);
        }
    }
    let (prefs, wb) = load_prefs(conn)?;
    state.projects = wb.projects;

    {
        let mut g_stmt = conn.prepare(
            "SELECT id, name, coordinator_bot_id FROM swarm_groups WHERE status='active' ORDER BY created_at_ms ASC, id ASC",
        )?;
        let groups: Vec<(String, String, String)> = g_stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<_, _>>()?;
        let mut m_stmt = conn.prepare(
            "SELECT group_id,bot_id FROM swarm_group_members ORDER BY group_id,display_order",
        )?;
        let mut members: HashMap<String, Vec<String>> = HashMap::new();
        for pair in m_stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))? {
            let (group, bot) = pair?;
            members.entry(group).or_default().push(bot);
        }
        for (id, name, owner_id) in groups {
            if !wb.group_ids.contains(&id) {
                continue;
            }
            let member_ids = members.remove(&id).unwrap_or_default();
            let project_id = wb.group_projects.get(&id).cloned();
            state.groups.push(Group {
                id,
                name,
                owner_id,
                member_ids,
                project_id,
            });
        }
    }

    {
        let mut s_stmt = conn.prepare(
            "SELECT roster_sha FROM swarm_host_sessions WHERE owner='workbench' AND roster_sha IS NOT NULL ORDER BY seq DESC, host_ref ASC",
        )?;
        let rows = s_stmt.query_map([], |r| r.get::<_, String>(0))?;
        for row in rows {
            let mut s: Session = serde_json::from_str(&row?)?;
            if hydrate_groups && s.kind == "group" && s.messages.is_empty() {
                let (msgs, latest_seq, last_preview) =
                    ledger::load_group_messages(conn, &s.target_id)?;
                s.messages = msgs;
                s.latest_seq = latest_seq;
                s.last_preview = last_preview;
            }
            state.sessions.push(s);
        }
    }

    state.rebind_remounted_projects();
    Ok((state, prefs))
}

// Budget the whole list response, independently of the socket frame size.
// A partial list is for first paint only. Destructive actions and layout restore
// wait for the complete inventory and the server's current revision.
fn bound_initial_snapshot(reply: &mut Value, budget: usize) -> Result<()> {
    if serde_json::to_vec(reply)?.len() <= budget {
        return Ok(());
    }
    let mut remaining = budget.saturating_sub(512);
    for key in ["sessions", "projects", "groups", "bots"] {
        let rows = reply["data"][key].as_array_mut().ok_or("工作台列表无效")?;
        let mut count = 0;
        for row in rows.iter_mut() {
            if key == "sessions" {
                row["messages"] = json!([]);
                if let Some(fields) = row.as_object_mut() {
                    fields.remove("liveActivity");
                    fields.remove("lastPreview");
                }
            }
            let size = serde_json::to_vec(row)?.len() + 1;
            if size > remaining { break; }
            remaining -= size;
            count += 1;
        }
        rows.truncate(count);
    }
    reply["partial"] = json!(true);
    Ok(())
}

#[test]
fn desktop_snapshot_budget_keeps_first_page_bounded() {
    let state = State {
        bots: config::default_zerogrok_bots(&now_ms().to_string()).unwrap(),
        ..State::default()
    };
    let mut reply = json!({"data":state});
    let budget = serde_json::to_vec(&reply).unwrap().len() / 2;
    bound_initial_snapshot(&mut reply, budget).unwrap();
    assert_eq!(reply["partial"], true);
    assert!(serde_json::to_vec(&reply).unwrap().len() < budget);
    assert!(reply["data"]["bots"].as_array().unwrap().len() < state.bots.len());
}

fn birth_ns(m: &fs::Metadata) -> Option<i64> {
    let d = m.created().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(d.as_nanos()).ok()
}

fn save_state(tx: &Transaction<'_>, state: &State, now: i64) -> Result<()> {
    // 1. Sync bots in swarm_bots (preserve grant_epoch, bump revision on edits, soft-retire deleted).
    let existing_bots: HashMap<String, (i64, i64, String, Option<i64>)> = {
        let mut stmt = tx.prepare(
            "SELECT id, revision, grant_epoch, config_json, retired_ms FROM swarm_bots",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    (
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                    ),
                ))
            })?
            .collect::<std::result::Result<_, _>>()?;
        rows
    };
    let mut live_bot_ids = HashSet::new();
    for bot in &state.bots {
        let id = field(bot, "id")?.to_owned();
        live_bot_ids.insert(id.clone());
        let cfg = serde_json::to_string(bot)?;
        let restrictions = config::restrictions_for_bot(bot).to_string();
        match existing_bots.get(&id) {
            None => {
                tx.execute(
                    "INSERT INTO swarm_bots(id,revision,grant_epoch,config_json,restrictions_json,retired_ms,changed_ms)
                     VALUES (?1,1,0,?2,?3,NULL,?4)",
                    params![id, cfg, restrictions, now],
                )?;
            }
            Some((rev, epoch, old_cfg, retired)) => {
                if old_cfg != &cfg || retired.is_some() {
                    run::native::invalidate_bot(tx, &id)?;
                    let prior: Value = serde_json::from_str(old_cfg)?;
                    let permissions_changed = ["enabled", "permissionMode", "seatbeltProfile", "lightweightV4", "controlledEditsV4", "presetGreeting", "maxTotalTokens", "agent", "providerId", "model", "cliCommand", "extraArgs", "extraModels"]
                        .iter().any(|key| prior[*key] != bot[*key]);
                    let next_epoch = if retired.is_some() || permissions_changed { epoch + 1 } else { *epoch };
                    tx.execute(
                        "UPDATE swarm_bots SET revision=?2, grant_epoch=?3, config_json=?4, restrictions_json=?5, retired_ms=NULL, changed_ms=?6 WHERE id=?1",
                        params![id, rev + 1, next_epoch, cfg, restrictions, now],
                    )?;
                }
            }
        }
    }
    for (id, (rev, _, _, retired)) in &existing_bots {
        if !live_bot_ids.contains(id) && retired.is_none() {
            run::native::invalidate_bot(tx, id)?;
            tx.execute(
                "UPDATE swarm_bots SET revision=?2, retired_ms=?3, changed_ms=?3 WHERE id=?1",
                params![id, rev + 1, now],
            )?;
        }
    }

    // 2. Sync active workbench-owned groups into swarm_groups / swarm_group_members.
    let (mut root_prefs, old_wb) = load_prefs(tx)?;
    let mut group_projects = HashMap::new();
    let existing_group_ids: HashSet<String> = {
        let mut stmt = tx.prepare("SELECT id FROM swarm_groups WHERE status='active'")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<_, _>>()?;
        rows
    };
    let mut live_group_ids = HashSet::new();
    for g in &state.groups {
        live_group_ids.insert(g.id.clone());
        if let Some(pid) = &g.project_id {
            group_projects.insert(g.id.clone(), pid.clone());
        }
        let project = g.project_id.as_ref().and_then(|id| state.projects.iter().find(|p| &p.id == id && !p.removed));
        let root = project.map(|p| p.path.as_str());
        let identity = project.map(|p| format!("dev-ino:v1:{}", p.identity));
        let exists = existing_group_ids.contains(&g.id);
        if exists && !old_wb.group_ids.contains(&g.id) { return Err("群 ID 已被其他入口占用".into()); }
        let changed = if exists {
            let binding_changed: bool = tx.query_row(
                "SELECT workspace_dir IS NOT ?2 OR workspace_identity IS NOT ?3 FROM swarm_groups WHERE id=?1",
                params![g.id, root, identity], |r| r.get(0))?;
            tx.execute(
                "UPDATE swarm_groups SET name=?2,coordinator_bot_id=?3,updated_at_ms=?4,workspace_dir=?5,workspace_identity=?6,revision=revision+1
                 WHERE id=?1 AND (name IS NOT ?2 OR coordinator_bot_id IS NOT ?3 OR workspace_dir IS NOT ?5 OR workspace_identity IS NOT ?6)",
                params![g.id, g.name, g.owner_id, now, root, identity],
            )?;
            binding_changed
        } else {
            tx.execute(
                "INSERT INTO swarm_groups(id,name,workspace_dir,workspace_identity,coordinator_bot_id,default_multi_model_enabled,im_bound_channel,status,revision,last_read_seq,created_at_ms,updated_at_ms,deleted_at_ms)
                 VALUES (?1,?2,?5,?6,?3,0,NULL,'active',0,0,?4,?4,NULL)",
                params![g.id, g.name, g.owner_id, now, root, identity],
            )?;
            true
        };
        if changed {
            ledger::audit(tx, if exists { "group.update" } else { "group.create" }, "group", &g.id, json!({"directoryChanged":1}))?;
        }
        tx.execute("DELETE FROM swarm_group_members WHERE group_id=?1", [&g.id])?;
        for (order, bot_id) in g.member_ids.iter().enumerate() {
            tx.execute(
                "INSERT INTO swarm_group_members(group_id,bot_id,display_order,added_at_ms) VALUES (?1,?2,?3,?4)",
                params![g.id, bot_id, order as i64, now],
            )?;
        }
    }
    for old_id in old_wb.group_ids {
        if !live_group_ids.contains(&old_id) && existing_group_ids.contains(&old_id) {
            tx.execute(
                "UPDATE swarm_groups SET status='deleted', im_bound_channel=NULL, deleted_at_ms=?2, updated_at_ms=?2 WHERE id=?1",
                params![old_id, now],
            )?;
            tx.execute("DELETE FROM swarm_group_members WHERE group_id=?1", [&old_id])?;
        }
    }

    // 3. Sync workbench prefs (projects, groupProjects, groupIds) into swarm_settings id=1.
    root_prefs["workbench"] = serde_json::to_value(WorkbenchPrefs {
        projects: state.projects.clone(),
        group_projects,
        group_ids: live_group_ids,
    })?;
    let prefs_str = serde_json::to_string(&root_prefs)?;
    let existing_rev: Option<i64> = tx
        .query_row("SELECT revision FROM swarm_settings WHERE id=1", [], |r| {
            r.get(0)
        })
        .optional()?;
    match existing_rev {
        None => {
            tx.execute(
                "INSERT INTO swarm_settings(id,revision,prefs_json,active_build,updated_ms) VALUES (1,1,?1,'swarmbot-v5',?2)",
                params![prefs_str, now],
            )?;
        }
        Some(rev) => {
            tx.execute(
                "UPDATE swarm_settings SET revision=?1, prefs_json=?2, updated_ms=?3 WHERE id=1",
                params![rev + 1, prefs_str, now],
            )?;
        }
    }

    // 4. Sync workbench sessions into swarm_host_sessions (owner='workbench').
    // Group sessions strip `messages[]` and persist only metadata + `latestSeq` + `lastPreview`.
    tx.execute("DELETE FROM swarm_host_sessions WHERE owner='workbench'", [])?;
    for s in &state.sessions {
        let roster_json = persisted_session_json(tx, s)?;
        tx.execute(
            "INSERT INTO swarm_host_sessions(id,owner,host_ref,title,project_id,seq,roster_sha,context_epoch)
             VALUES (?1,'workbench',?2,?3,?4,?5,?6,1)",
            params![
                format!("wb:{}", s.id),
                s.id,
                s.title,
                s.project_id,
                s.updated_at.max(0),
                roster_json
            ],
        )?;
    }
    Ok(())
}

fn persisted_session_json(conn: &Connection, s: &Session) -> Result<String> {
    if s.kind != "group" {
        return Ok(serde_json::to_string(s)?);
    }
    let mut val = serde_json::to_value(s)?;
    let obj = val.as_object_mut().ok_or("无效会话结构")?;
    obj.remove("messages");
    let (latest_seq, last_preview) = ledger::latest_group_summary(conn, &s.target_id)?;
    match latest_seq {
        Some(seq) => {
            obj.insert("latestSeq".into(), json!(seq));
        }
        None => {
            obj.remove("latestSeq");
        }
    }
    match last_preview {
        Some(preview) => {
            obj.insert("lastPreview".into(), preview);
        }
        None => {
            obj.remove("lastPreview");
        }
    }
    Ok(serde_json::to_string(&val)?)
}

fn migrate_legacy_group_rosters(conn: &mut Connection, data_dir: &Path) -> Result<()> {
    let legacy_rows: Vec<(String, Value)> = {
        let mut stmt = conn.prepare(
            "SELECT host_ref, roster_sha FROM swarm_host_sessions WHERE owner='workbench' AND roster_sha IS NOT NULL ORDER BY seq ASC, host_ref ASC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut found = Vec::new();
        for row in rows {
            let (host_ref, raw) = row?;
            let val: Value = serde_json::from_str(&raw)?;
            if val["kind"] == "group"
                && val
                    .get("messages")
                    .and_then(Value::as_array)
                    .is_some_and(|m| !m.is_empty())
            {
                found.push((host_ref, val));
            }
        }
        found
    };
    if legacy_rows.is_empty() {
        return Ok(());
    }
    private(data_dir)?;
    let backups_dir = data_dir.join("backups");
    match fs::DirBuilder::new().mode(0o700).create(&backups_dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    private(&backups_dir)?;
    let backup_path = backups_dir.join(format!(
        "swarm-pre-group-roster-{}-{}.db",
        now_ms(),
        &new_uuid()[..8]
    ));
    let backup_str = backup_path.to_str().ok_or("无效备份文件路径")?;
    conn.execute("VACUUM INTO ?1", [backup_str])?;
    fs::set_permissions(&backup_path, fs::Permissions::from_mode(0o600))?;

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for (host_ref, mut val) in legacy_rows {
        let group_id = field(&val, "targetId")?.to_owned();
        if let Some(legacy_msgs) = val.get("messages").and_then(Value::as_array).cloned() {
            let inserted =
                ledger::reconcile_group_messages(ledger::HistorySource::Legacy, &tx, &host_ref, &group_id, &legacy_msgs)?;
            ledger::audit(
                &tx,
                "workbench.migrateGroupRoster",
                "group",
                &group_id,
                json!({"sessionId": host_ref, "legacyMessages": legacy_msgs.len(), "inserted": inserted}),
            )?;
        }
        let (latest_seq, last_preview) = ledger::latest_group_summary(&tx, &group_id)?;
        if let Some(obj) = val.as_object_mut() {
            obj.remove("messages");
            if let Some(seq) = latest_seq {
                obj.insert("latestSeq".into(), json!(seq));
            }
            if let Some(preview) = last_preview {
                obj.insert("lastPreview".into(), preview);
            }
        }
        tx.execute(
            "UPDATE swarm_host_sessions SET roster_sha=?2 WHERE owner='workbench' AND host_ref=?1",
            params![host_ref, serde_json::to_string(&val)?],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn db_timestamp(conn: &Connection) -> Result<String> {
    Ok(conn.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')", [], |r| {
        r.get(0)
    })?)
}

pub enum Event {
    Plan(String, Value),
    Finished(String, String, Option<String>, Vec<Value>, bool),
    Shutdown,
}

struct Active {
    native: run::native::Pending,
    intent: String,
    activity: activity::Live,
    cancel: Arc<AtomicBool>,
    fence: crate::workspace::RootFence,
    handle: thread::JoinHandle<()>,
    turn_id: Option<String>,
    root_run_id: Option<String>,
}

pub struct Coordinator {
    paths: Option<Arc<Paths>>,
    runs: Mutex<HashMap<String, Active>>,
    direct_runs: Arc<direct::DirectRegistry>,
    tx: mpsc::Sender<Event>,
    bg_thread: Mutex<Option<thread::JoinHandle<()>>>,
}

fn ensure_default_bots(tx: &Transaction<'_>, state: &mut State, now: i64) -> Result<()> {
    let (mut root_prefs, _) = load_prefs(tx)?;
    let seeded = root_prefs
        .get("defaultBotsSeedVersion")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if seeded >= config::DEFAULT_BOTS_SEED_VERSION {
        return Ok(());
    }

    // Retire unreferenced legacy auto-<tool> defaults before seeding built-in ZeroGrok bots.
    let referenced_in_groups: HashSet<String> = {
        let mut set = HashSet::new();
        let mut g_stmt = tx.prepare(
            "SELECT coordinator_bot_id FROM swarm_groups WHERE status='active' AND coordinator_bot_id != ''",
        )?;
        for r in g_stmt.query_map([], |r| r.get::<_, String>(0))? {
            set.insert(r?);
        }
        let mut m_stmt = tx.prepare(
            "SELECT m.bot_id FROM swarm_group_members m JOIN swarm_groups g ON g.id=m.group_id WHERE g.status='active'",
        )?;
        for r in m_stmt.query_map([], |r| r.get::<_, String>(0))? {
            set.insert(r?);
        }
        set
    };
    let legacy_set: HashSet<&str> = config::LEGACY_AUTO_BOT_IDS.into_iter().collect();
    let referenced_by_non_legacy: HashSet<String> = state
        .bots
        .iter()
        .filter(|b| b["id"].as_str().is_none_or(|id| !legacy_set.contains(id)))
        .flat_map(|b| {
            ["allowedPeerIds", "fallbackBotIds"].into_iter().flat_map(|k| {
                b.get(k)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_owned))
            })
        })
        .collect();
    let referenced_by_session: HashSet<String> = state
        .sessions
        .iter()
        .filter(|s| !s.hidden && s.kind == "bot")
        .map(|s| s.target_id.clone())
        .collect();
    state.bots.retain(|b| {
        let Some(id) = b["id"].as_str() else {
            return true;
        };
        if !legacy_set.contains(id) {
            return true;
        }
        referenced_in_groups.contains(id)
            || referenced_by_non_legacy.contains(id)
            || referenced_by_session.contains(id)
    });

    // Seed built-in ZeroGrok default bots once without overwriting or resurrecting existing rows.
    let existing_ids: HashSet<String> = {
        let mut stmt = tx.prepare("SELECT id FROM swarm_bots")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<_, _>>()?;
        rows
    };
    let ts = db_timestamp(tx)?;
    for (idx, bot) in config::default_zerogrok_bots(&ts)?.into_iter().enumerate() {
        let id = field(&bot, "id")?.to_owned();
        if existing_ids.contains(&id) || state.bots.iter().any(|b| b["id"] == id) {
            continue;
        }
        let cfg = serde_json::to_string(&bot)?;
        let restrictions = config::restrictions_for_bot(&bot).to_string();
        tx.execute(
            "INSERT INTO swarm_bots(id,revision,grant_epoch,config_json,restrictions_json,retired_ms,changed_ms)
             VALUES (?1,1,0,?2,?3,NULL,?4)",
            params![id, cfg, restrictions, now + idx as i64],
        )?;
        state.bots.push(bot);
    }

    root_prefs["defaultBotsSeedVersion"] = json!(config::DEFAULT_BOTS_SEED_VERSION);
    let prefs_str = serde_json::to_string(&root_prefs)?;
    let existing_rev: Option<i64> = tx
        .query_row("SELECT revision FROM swarm_settings WHERE id=1", [], |r| {
            r.get(0)
        })
        .optional()?;
    match existing_rev {
        None => {
            tx.execute(
                "INSERT INTO swarm_settings(id,revision,prefs_json,active_build,updated_ms) VALUES (1,1,?1,'swarmbot-v5',?2)",
                params![prefs_str, now],
            )?;
        }
        Some(rev) => {
            tx.execute(
                "UPDATE swarm_settings SET revision=?1, prefs_json=?2, updated_ms=?3 WHERE id=1",
                params![rev + 1, prefs_str, now],
            )?;
        }
    }
    Ok(())
}

impl Coordinator {
    pub fn spawn(
        storage: Arc<Mutex<Storage>>,
        paths: Option<Arc<Paths>>,
    ) -> Result<Arc<Self>> {
        // Recover interrupted workbench sessions and validate stored bot configs on startup.
        {
            let mut st = storage.lock().expect("storage mutex poisoned");
            let data_dir = st.data_dir.clone();
            crate::workspace::cow_sandbox::cleanup_orphan_staging(&data_dir);
            migrate_legacy_group_rosters(&mut st.conn, &data_dir)?;
            let now = now_ms();
            let tx = st
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut state = load_state(&tx)?;
            ensure_default_bots(&tx, &mut state, now)?;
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
            tx.execute(
                "UPDATE swarm_ops SET state='unknown', updated_ms=?1 WHERE actor='desktop' AND scope='workbench' AND state IN ('accepted','running')",
                [now],
            )?;
            ledger::recover(&tx,now)?;
            save_state(&tx, &state, now)?;
            tx.commit()?;
        }

        let (tx, rx) = mpsc::channel::<Event>();
        let coord = Arc::new(Self {
            paths,
            runs: Mutex::new(HashMap::new()),
            direct_runs: Arc::new(direct::DirectRegistry::default()),
            tx,
            bg_thread: Mutex::new(None),
        });
        let bg = Arc::clone(&coord);
        let bg_storage = Arc::clone(&storage);
        let bg_handle = thread::spawn(move || {
            for ev in rx {
                match ev {
                    Event::Shutdown => break,
                    Event::Plan(session_id, plan) => {
                        if let Err(err)=run::ledger_write(&bg_storage,|tx| {
                            let mut state=load_state(tx)?;
                            let s=state.session(&session_id)?;
                            if s.kind != "group" {
                                settle_progress(s,&plan);
                                s.messages.push(plan);
                            }
                            let now = now_ms();
                            s.updated_at = now;
                            save_state(tx,&state,now)
                        }) { eprintln!("workbench progress persistence: {err}"); }
                    }
                    Event::Finished(session_id, intent_id, turn_id, messages, failed) => {
                        // Match send's storage -> runs lock order. Don't admit a new turn before settlement.
                        let mut st = bg_storage.lock().expect("storage mutex poisoned");
                        let (cancelled, activity, native) = {
                            let mut runs = bg.runs.lock().expect("workbench runs poisoned");
                            if runs.get(&session_id).is_some_and(|r| r.intent != intent_id) {
                                eprintln!("workbench ignored stale completion");
                                continue;
                            }
                            if let Some(r) = runs.remove(&session_id) {
                                let _ = r.handle.join();
                                (r.cancel.load(Ordering::SeqCst), Some(r.activity), Some(r.native))
                            } else {
                                (false, None, None)
                            }
                        };
                        {
                            if let Ok(tx) = st
                                .conn
                                .transaction_with_behavior(TransactionBehavior::Immediate)
                            {
                                let now = now_ms();
                                let ledger_status = match turn_id.as_deref().map(|id| {
                                    if cancelled { ledger::mark_stop(&tx,id)?; }
                                    ledger::finish_turn(&tx,id,failed)
                                }).transpose() {
                                    Ok(status) => status,
                                    Err(err) => { eprintln!("workbench turn settlement: {err}"); continue; }
                                };
                                if let Ok(mut state) = load_state(&tx) {
                                    if let Ok(s) = state.session(&session_id) {
                                        if s.last_intent.as_deref() != Some(intent_id.as_str()) {
                                            eprintln!("workbench intent mismatch during settlement");
                                            continue;
                                        }
                                        s.updated_at = now;
                                        s.unread = !cancelled;
                                        if s.kind == "group" {
                                            if !cancelled {
                                                for m in &messages {
                                                    if m["notice"] == true {
                                                        let mut tele = json!({"notice": true});
                                                        for k in [
                                                            "executionLevel",
                                                            "executionStrategy",
                                                            "usage",
                                                            "routeMode",
                                                            "routeTier",
                                                            "standbyBotIds",
                                                            "standbyBotNames",
                                                            "stalledCircuitBroken",
                                                        ] {
                                                            if let Some(v) = m.get(k) {
                                                                tele[k] = v.clone();
                                                            }
                                                        }
                                                        let _ = ledger::append_group_system_message(
                                                            &tx,
                                                            &s.target_id,
                                                            turn_id.as_deref().unwrap_or(""),
                                                            "system",
                                                            m["name"].as_str().unwrap_or("群聊"),
                                                            m["text"].as_str().unwrap_or(""),
                                                            Some(tele),
                                                        );
                                                    } else if m["role"] == "error" && m.get("runId").is_none() {
                                                        let tid = turn_id.as_deref().unwrap_or("");
                                                        let err_txt = m["text"].as_str().unwrap_or("");
                                                        let has_member_rows: bool = !tid.is_empty()
                                                            && tx
                                                                .query_row(
                                                                    "SELECT EXISTS(SELECT 1 FROM swarm_group_messages WHERE turn_id=?1 AND msg_kind IN ('progress','error'))",
                                                                    [tid],
                                                                    |r| r.get(0),
                                                                )
                                                                .unwrap_or(false);
                                                        if !has_member_rows
                                                            || m["turnCommitError"] == true
                                                            || err_txt != "成员执行全部失败"
                                                        {
                                                            let _ = ledger::append_group_system_message(
                                                                &tx,
                                                                &s.target_id,
                                                                tid,
                                                                "error",
                                                                m["name"].as_str().unwrap_or("系统"),
                                                                err_txt,
                                                                None,
                                                            );
                                                        }
                                                    }
                                                }
                                            }
                                            if let (Some(live), Some(tid)) = (&activity, turn_id.as_deref()) {
                                                let _ = ledger::persist_group_activity(
                                                    &tx,
                                                    &s.target_id,
                                                    tid,
                                                    &live.snapshot(),
                                                );
                                            }
                                        } else {
                                            for message in &messages { settle_progress(s,message); }
                                            if !cancelled { s.messages.extend(messages.into_iter().filter(|m| m["settleOnly"]!=true)); }
                                            else if ledger_status==Some("stopped") {
                                                for m in &mut s.messages {
                                                    if turn_id.as_ref().is_some_and(|id|m["turnId"]==*id) && m["status"]=="running" { m["status"]=json!("stopped"); }
                                                }
                                            }
                                            if let Some(live) = activity { live.settle(s); }
                                        }
                                        s.status = match ledger_status {
                                            Some("running") => "running",
                                            Some("stopped") => "stopped",
                                            Some("waiting_user") => "unknown",
                                            Some("failed" | "partial") => "failed",
                                            _ if cancelled => "stopped",
                                            _ if failed => "failed",
                                            _ => "done",
                                        }.into();
                                        if let (Some(pending), Some(tid), Some("completed")) = (&native, &turn_id, ledger_status) {
                                            if !cancelled && !failed {
                                                if let Err(err) = pending.commit(&tx, s, tid) {
                                                    eprintln!("workbench native session not saved: {err}");
                                                }
                                            }
                                        }
                                        if let Err(err) = save_state(&tx, &state, now) { eprintln!("workbench session settlement: {err}"); continue; }
                                    }
                                }
                                if ledger_status == Some("running") {
                                    if let Err(err) = tx.commit() { eprintln!("workbench operation settlement: {err}"); }
                                } else {
                                    let op_state = if ledger_status == Some("waiting_user") { "unknown" } else if cancelled || failed || matches!(ledger_status,Some("failed" | "partial")) { "failed" } else { "done" };
                                    if let Err(err) = tx.execute(
                                        "UPDATE swarm_ops SET state=?2, updated_ms=?3 WHERE actor='desktop' AND scope='workbench' AND op IN ('send','replaceRun') AND intent=?1 AND state IN ('accepted','running')",
                                        params![intent_id, op_state, now],
                                    ).and_then(|_| tx.commit()) { eprintln!("workbench operation settlement: {err}"); }
                                }
                            };
                        }
                    }
                }
            }
        });
        *coord.bg_thread.lock().expect("bg_thread poisoned") = Some(bg_handle);
        Ok(coord)
    }

    pub(crate) fn stop_group(&self, storage:&Mutex<Storage>, data:&Path, req:&crate::protocol::StopTurnReq) -> crate::storage::ApiResult<Option<Value>> {
        use crate::storage::{ApiError,ApiResult};
        if !ledger::is_turn(&crate::storage::readonly_connection(data)?,&req.group_id,&req.turn_id)? { return Ok(None); }
        let mut st=storage.lock().expect("storage mutex poisoned");
        let active={
            let runs=self.runs.lock().expect("workbench runs poisoned");
            let active_turn=runs.values().find(|a| a.turn_id.as_deref()==Some(&req.turn_id)).map(|active| {
                active.fence.stop();
                active.cancel.store(true,Ordering::SeqCst);
            }).is_some();
            let active_direct=!self.direct_runs.stop_turn(&req.turn_id).is_empty();
            active_turn || active_direct
        };
        let mut settle = || -> ApiResult<Value> {
            let tx=st.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if active {
                ledger::mark_stop(&tx,&req.turn_id).map_err(|e|ApiError::new("STOP_OUTCOME_UNKNOWN",e.to_string()))?;
            }
            let (status,stop,epoch,revision):(String,Option<String>,i64,i64)=tx.query_row("SELECT t.status,t.stop_id,t.cancel_epoch,g.revision FROM swarm_group_turns t JOIN swarm_groups g ON g.id=t.group_id WHERE t.id=?1",[&req.turn_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
            tx.commit()?;
            Ok(json!({"ok":true,"turnId":req.turn_id,"status":status,"stopId":stop,"cancelEpoch":epoch,"revision":revision.to_string()}))
        };
        settle().map(Some).map_err(|err| if active && matches!(err.code,"STORAGE_BUSY"|"STORAGE_UNAVAILABLE") {
            ApiError::new("STOP_OUTCOME_UNKNOWN","已发出停止信号，但停止账本尚未确认，请回读原轮次。")
        } else { err })
    }

    pub fn active_count(&self) -> usize {
        self.runs.lock().expect("workbench runs poisoned").len() + self.direct_runs.active_count()
    }

    pub fn shutdown(&self) {
        let active: Vec<Active> = {
            let mut runs = self.runs.lock().expect("workbench runs poisoned");
            for r in runs.values() {
                r.fence.stop();
                r.cancel.store(true, Ordering::SeqCst);
            }
            runs.drain().map(|(_, r)| r).collect()
        };
        self.direct_runs.stop_all();
        for r in active {
            let _ = r.handle.join();
        }
        let _ = self.tx.send(Event::Shutdown);
        if let Some(handle) = self.bg_thread.lock().expect("bg_thread poisoned").take() {
            let _ = handle.join();
        }
    }

    pub(crate) fn stop_roots(&self, roots: &HashSet<String>) -> Vec<String> {
        let mut out = Vec::new();
        let mut matched_turns = Vec::new();
        {
            let runs = self.runs.lock().expect("workbench runs poisoned");
            for (sid, r) in runs.iter() {
                if r.root_run_id.as_ref().is_some_and(|rt| roots.contains(rt))
                    || r.turn_id.as_ref().is_some_and(|t| roots.contains(t))
                    || roots.contains(sid)
                {
                    r.fence.stop();
                    r.cancel.store(true, Ordering::SeqCst);
                    if let Some(tid) = &r.turn_id {
                        matched_turns.push(tid.clone());
                    }
                    out.push(r.root_run_id.clone().unwrap_or_else(|| sid.clone()));
                }
            }
        }
        let _ = self.direct_runs.stop_roots(roots);
        for tid in matched_turns {
            let _ = self.direct_runs.stop_turn(&tid);
        }
        out
    }

    pub(crate) fn stop_all_active(&self) -> Vec<String> {
        let mut out = Vec::new();
        {
            let runs = self.runs.lock().expect("workbench runs poisoned");
            for (sid, r) in runs.iter() {
                r.fence.stop();
                r.cancel.store(true, Ordering::SeqCst);
                out.push(sid.clone());
            }
        }
        self.direct_runs.stop_all();
        out
    }

    pub(crate) fn is_workbench_group(conn: &Connection, group_id: &str) -> bool {
        load_prefs(conn)
            .map(|(_, wb)| wb.group_ids.contains(group_id))
            .unwrap_or(false)
    }

    pub(crate) fn handle_web_submit(
        &self,
        storage: &Arc<Mutex<Storage>>,
        actor: &str,
        _req_id: &str,
        req: &crate::protocol::SubmitTurnReq,
    ) -> crate::storage::ApiResult<crate::protocol::SubmitTurnResp> {
        use crate::storage::ApiError;
        if req
            .attachments
            .as_ref()
            .is_some_and(|a| !a.is_null() && a.as_array().is_none_or(|v| !v.is_empty()))
            || req.comparison.as_ref().is_some_and(|c| !c.is_null())
        {
            return Err(ApiError::new(
                "CAPABILITY_NOT_ENABLED",
                "受限 WebUI 仅支持单流纯文本提问，禁止附件或模型对比。",
            ));
        }
        let client_msg_id = req.client_message_id.trim();
        if client_msg_id.is_empty() || client_msg_id.len() > 128 || client_msg_id != req.client_message_id {
            return Err(ApiError::new("INVALID_CLIENT_MESSAGE_ID", "clientMessageId 无效。"));
        }
        if req.text.trim().is_empty() {
            return Err(ApiError::new("EMPTY_MESSAGE", "消息正文不能为空。"));
        }
        if crate::utf16_len(&req.text) > crate::MAX_TEXT_UTF16 {
            return Err(ApiError::new("MESSAGE_TOO_LONG", "消息正文超过上限。"));
        }
        let conn = crate::storage::readonly_connection(&storage.lock().expect("storage mutex poisoned").data_dir)?;
        if let Ok((prefs, _)) = load_prefs(&conn) {
            if prefs.get("pluginEnabled") == Some(&json!(false)) {
                return Err(ApiError::new("EXECUTION_DISABLED", "协作总开关已关闭。"));
            }
        }
        // Check idempotency against swarm_group_turns first
        let digest = sha256_hex(
            &serde_json::to_vec(&(&req.group_id, &req.text, &req.mentions))
                .map_err(|e| ApiError::new("INTERNAL_ERROR", e.to_string()))?,
        );
        if let Some((turn_id, req_sha, status, mode, user_seq, rev)) = conn
            .query_row(
                "SELECT t.id, t.request_sha256, t.status, t.trigger_mode, t.user_message_seq, g.revision
                 FROM swarm_group_turns t JOIN swarm_groups g ON g.id=t.group_id
                 WHERE t.group_id=?1 AND t.actor_id=?2 AND t.client_message_id=?3",
                params![req.group_id, actor, client_msg_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                },
            )
            .optional()?
        {
            if req_sha == digest {
                return Ok(crate::protocol::SubmitTurnResp {
                    ok: true,
                    accepted: true,
                    deduplicated: true,
                    turn_id,
                    status,
                    trigger_mode: mode,
                    user_message_seq: user_seq.to_string(),
                    revision: rev.to_string(),
                });
            }
            return Err(ApiError::new("IDEMPOTENCY_CONFLICT", "该请求编号已用于不同的消息。"));
        }
        drop(conn);

        let (session_id, send_text) = {
            let mut st = storage.lock().expect("storage mutex poisoned");
            let tx = st.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut state = load_state(&tx).map_err(|e| ApiError::new("STORAGE_UNAVAILABLE", e.to_string()))?;
            // Structured mentions must be members of this group; any not already `@`-mentioned in the text
            // are appended as `@id`, so routing stays the single text parser in run.rs.
            let mut send_text = req.text.clone();
            if let Some(ids) = req.mentions.as_ref().filter(|m| !m.is_empty()) {
                let g = state
                    .groups
                    .iter()
                    .find(|g| g.id == req.group_id)
                    .ok_or_else(|| ApiError::new("INVALID_REQUEST", "群不存在"))?;
                let mut members = Vec::new();
                for id in std::iter::once(&g.owner_id).chain(&g.member_ids) {
                    if id.is_empty() {
                        continue;
                    }
                    if let Some(b) = state.bots.iter().find(|b| b["id"] == *id) {
                        if !members.contains(b) {
                            members.push(b.clone());
                        }
                    }
                }
                let mut hit = run::mentions(&send_text, &members)
                    .map_err(|e| ApiError::new("INVALID_REQUEST", e.to_string()))?;
                for id in ids {
                    let idx = members
                        .iter()
                        .position(|b| b["id"] == *id)
                        .ok_or_else(|| ApiError::new("INVALID_REQUEST", format!("mentions 含非群成员：{id}")))?;
                    if members[idx]["enabled"] != true {
                        return Err(ApiError::new("INVALID_REQUEST", format!("mentions 含已停用成员：{id}")));
                    }
                    if !hit.contains(&idx) {
                        send_text.push_str(&format!(" @{id}"));
                        hit.push(idx);
                    }
                }
                if crate::utf16_len(&send_text) > crate::MAX_TEXT_UTF16 {
                    return Err(ApiError::new("MESSAGE_TOO_LONG", "消息正文超过上限。"));
                }
            }
            let sid = if let Some(existing) = state.sessions.iter().find(|s| s.kind == "group" && s.target_id == req.group_id && !s.hidden && !s.archived) {
                existing.id.clone()
            } else {
                let sid = state
                    .edit("createSession", &json!({"kind": "group", "targetId": req.group_id}), db_timestamp(&tx).unwrap_or_default())
                    .map_err(|e| ApiError::new("INVALID_REQUEST", e.to_string()))?
                    .ok_or_else(|| ApiError::new("STORAGE_UNAVAILABLE", "创建 Web 会话失败"))?;
                save_state(&tx, &state, now_ms()).map_err(|e| ApiError::new("STORAGE_UNAVAILABLE", e.to_string()))?;
                tx.commit()?;
                sid
            };
            (sid, send_text)
        };

        let send_body = json!({
            "id": session_id,
            "text": send_text,
            // swarm_ops intents are global, so scope them per group; the raw id stays the turn's client_message_id.
            "intentId": format!("web:{}:{client_msg_id}", req.group_id),
            "clientMessageId": client_msg_id,
            "publishMode": "patch_only",
        });
        let sent = self
            .handle(storage, "send", &send_body)
            .map_err(|e| ApiError::new("WORKBENCH_ERROR", e))?;
        let deduplicated = sent["deduplicated"] == json!(true);

        let conn = crate::storage::readonly_connection(&storage.lock().expect("storage mutex poisoned").data_dir)?;
        let (turn_id, status, mode, user_seq, rev): (String, String, String, i64, i64) = conn
            .query_row(
                "SELECT t.id, t.status, t.trigger_mode, t.user_message_seq, g.revision
                 FROM swarm_group_turns t JOIN swarm_groups g ON g.id=t.group_id
                 WHERE t.group_id=?1 AND t.client_message_id=?2 ORDER BY t.started_at_ms DESC LIMIT 1",
                params![req.group_id, client_msg_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?;
        Ok(crate::protocol::SubmitTurnResp {
            ok: true,
            accepted: true,
            deduplicated,
            turn_id,
            status,
            trigger_mode: mode,
            user_message_seq: user_seq.to_string(),
            revision: rev.to_string(),
        })
    }

    pub(crate) fn handle_v2_op(
        &self,
        storage: &Arc<Mutex<Storage>>,
        actor: &str,
        req_id: &str,
        op: &str,
        body: Value,
        intent_id: Option<&str>,
    ) -> Option<crate::storage::ApiResult<Value>> {
        use crate::storage::ApiError;
        let err_map = |msg: String| -> ApiError {
            if let Some((code, rest)) = msg.split_once(": ") {
                let code = match code {
                    "INVALID_REQUEST" => "INVALID_REQUEST",
                    "INVALID_SETTINGS" => "INVALID_SETTINGS",
                    "DENIED" => "DENIED",
                    "NOT_FOUND" => "NOT_FOUND",
                    "STALE" => "STALE",
                    "STALE_PREVIEW" => "STALE_PREVIEW",
                    "BUSY" => "BUSY",
                    "IDEMPOTENCY_CONFLICT" => "IDEMPOTENCY_CONFLICT",
                    "POLICY_REVOKED" => "POLICY_REVOKED",
                    "STATE_CONFLICT" => "STATE_CONFLICT",
                    "EXECUTION_DISABLED" => "EXECUTION_DISABLED",
                    "ZEROGROKD_REQUIRED" => "ZEROGROKD_REQUIRED",
                    "CIRCUIT_BREAKER_OPEN" => "CIRCUIT_BREAKER_OPEN",
                    "IMPORT_SOURCE_INVALID" => "IMPORT_SOURCE_INVALID",
                    "IMPORT_SOURCE_UNAVAILABLE" => "IMPORT_SOURCE_UNAVAILABLE",
                    "IMPORT_PREVIEW_REQUIRED" => "IMPORT_PREVIEW_REQUIRED",
                    "IMPORT_SOURCE_CHANGED" => "IMPORT_SOURCE_CHANGED",
                    "FORBIDDEN_SYMLINK" => "FORBIDDEN_SYMLINK",
                    _ => "WORKBENCH_ERROR",
                };
                if code != "WORKBENCH_ERROR" {
                    return ApiError::new(code, rest);
                }
            }
            if msg.contains("ZEROGROKD_REQUIRED") {
                ApiError::new("ZEROGROKD_REQUIRED", msg)
            } else {
                ApiError::new("WORKBENCH_ERROR", msg)
            }
        };
        let data_dir = storage.lock().expect("storage mutex poisoned").data_dir.clone();
        let intent = intent_id.unwrap_or(req_id);
        let res = match op {
            "ReadHistory" if body["view"] == "workbench" => ledger::read_group_page(&data_dir, body),
            "EnterCollaboration" => direct::enter_collaboration(storage, actor, &body).map_err(err_map),
            "DirectSubmit" => direct::direct_submit(
                storage,
                self.paths.as_ref(),
                &self.direct_runs,
                actor,
                &body,
                intent,
                "direct",
            )
            .map_err(err_map),
            "DelegateSubmit" => direct::direct_submit(
                storage,
                self.paths.as_ref(),
                &self.direct_runs,
                actor,
                &body,
                intent,
                "delegate",
            )
            .map_err(err_map),
            "WorkbenchTestDispatch" => direct::direct_submit(
                storage,
                self.paths.as_ref(),
                &self.direct_runs,
                actor,
                &body,
                intent,
                "test",
            )
            .map_err(err_map),
            "DispatchBot" => direct::direct_submit(
                storage,
                self.paths.as_ref(),
                &self.direct_runs,
                actor,
                &body,
                intent,
                "direct",
            )
            .map_err(err_map),
            "DirectHistory" => crate::storage::readonly_connection(&data_dir)
                .and_then(|conn| direct::direct_history(&conn, actor, &body).map_err(err_map)),
            "DirectSnapshot" => crate::storage::readonly_connection(&data_dir)
                .and_then(|conn| direct::direct_snapshot(&conn, actor, &body).map_err(err_map)),
            "StopDirect" => direct::stop_direct(storage, &self.direct_runs, actor, &body).map_err(err_map),
            "StopSelection" => direct::stop_selection(
                storage,
                &self.direct_runs,
                |roots| self.stop_roots(roots),
                actor,
                body,
            )
            .map_err(err_map),
            "ListBots" => crate::storage::readonly_connection(&data_dir)
                .and_then(|conn| direct::list_bots(&conn, &body).map_err(err_map)),
            "GetBotRuns" => crate::storage::readonly_connection(&data_dir)
                .and_then(|conn| direct::get_bot_runs(&conn, &body).map_err(err_map)),
            "HotSwapSlot" => {
                let paths = match self.paths.as_ref() {
                    Some(p) => p,
                    None => return Some(Err(ApiError::new("WORKBENCH_ERROR", "协作工作台未配置执行节点"))),
                };
                direct::hot_swap_slot_internal(
                    storage,
                    paths,
                    Some(&self.direct_runs),
                    body,
                    false,
                )
                .map_err(err_map)
            }
            "CancelBotRun" => direct::cancel_bot_run(
                storage,
                &self.direct_runs,
                |roots| self.stop_roots(roots),
                actor,
                &body,
            )
            .map_err(err_map),
            "OpenBotManager" => crate::storage::readonly_connection(&data_dir)
                .and_then(|conn| direct::open_bot_manager(&conn, &body).map_err(err_map)),
            "WorkbenchHealth" => crate::storage::readonly_connection(&data_dir)
                .and_then(|conn| ops_v2::check_health(&conn, &body).map_err(err_map)),
            "WorkbenchAgentOptions" => Ok(ops_v2::agent_options(&body)),
            "WorkbenchUpdateSettings" => {
                ops_v2::update_settings(storage, || self.stop_all_active(), body).map_err(err_map)
            }
            "WorkbenchOnboarding" => ops_v2::onboarding(storage, &body).map_err(err_map),
            "WorkbenchDiagnose" => ops_v2::diagnose(storage, &body).map_err(err_map),
            "WorkbenchImportPreview" => ops_v2::import_preview(storage, actor, &body).map_err(err_map),
            "WorkbenchImportApply" => ops_v2::import_apply(storage, actor, &body).map_err(err_map),
            "WorkbenchImportStatus" => crate::storage::readonly_connection(&data_dir)
                .and_then(|conn| ops_v2::import_status(&conn, actor, &body).map_err(err_map)),
            "WorkbenchAccess" => crate::access::handle(&data_dir, body),
            "WorkbenchDelivery" => {
                crate::storage::delivery::handle(storage, &data_dir, actor, req_id, body)
            }
            "WorkbenchUpdate" => ops_v2::update(
                storage,
                self.active_count(),
                || self.stop_all_active(),
                &body,
            ),
            _ => return None,
        };
        Some(res)
    }

    pub fn handle(
        &self,
        storage: &Arc<Mutex<Storage>>,
        op: &str,
        body: &Value,
    ) -> std::result::Result<Value, String> {
        let data_dir = storage.lock().expect("storage mutex poisoned").data_dir.clone();
        let scope = if op == "send" && body.get("workspacePaths").is_some() {
            let id = field(body,"id").map_err(|e|e.to_string())?;
            let files: Vec<String> = serde_json::from_value(body["workspacePaths"].clone()).map_err(|e|e.to_string())?;
            let conn=crate::storage::readonly_connection(&data_dir).map_err(|e|e.message)?;
            let replay:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM swarm_ops WHERE actor='desktop' AND scope='workbench' AND op='send' AND intent=?1)", [field(body,"intentId").map_err(|e|e.to_string())?],|r|r.get(0)).map_err(|e|e.to_string())?;
            if replay { None } else {
                let session: String = conn.query_row("SELECT roster_sha FROM swarm_host_sessions WHERE owner='workbench' AND host_ref=?1",[id],|r|r.get(0)).map_err(|e|e.to_string())?;
                let s: Session=serde_json::from_str(&session).map_err(|e|e.to_string())?;
                if s.kind != "group" || s.project_id.is_none() { return Err("授权路径须属于已绑定项目的群".into()); }
                let binding = crate::workspace::review::current_binding(&data_dir,&s.target_id).map_err(|e|e.message)?;
                let files = crate::workspace::review::prepare_workspace_scope(&data_dir,&binding,&files).map_err(|e|e.message)?;
                Some((binding,files))
            }
        } else { None };
        let mut st = storage.lock().expect("storage mutex poisoned");
        let tx = st
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let paged = body["pagedGroups"] == true;
        let hydrate = !paged || matches!(op, "send" | "replaceRun" | "stop");
        let (mut state, prefs) = load_state_with_prefs(&tx, hydrate).map_err(|e| e.to_string())?;
        let group_engine_v2 = prefs["groupEngineV2"].as_bool().unwrap_or(true);
        let native_session_v4 = prefs["nativeSessionV4"].as_bool().unwrap_or(false);
        let context_v4 = prefs["contextV4"].as_bool().unwrap_or(native_session_v4);
        let dispatch_v4 = prefs["dispatchV4"] == true;
        let execution_v4 = prefs["executionV4"] == true;
        let execution_v5 = prefs["executionV5"] == true;
        let greeting: run::Greeting = serde_json::from_value(
            prefs
                .get("greetingStrategy")
                .cloned()
                .unwrap_or(json!("light")),
        )
        .map_err(|e| format!("问候策略无效：{e}"))?;
        let mut created = None;
        let mut launch = None;
        let mut stop = None;
        let mut replacement = None;
        let mut deduplicated = false;

        match op {
            "snapshot" => (),
            "searchHistory" => {
                let text = field(body, "text").map_err(|e| e.to_string())?.trim().to_lowercase();
                state.prepare_snapshot();
                let mut ids = Vec::new();
                if paged {
                    // Sidebar substring matches need group IDs, not the entire execution ledger.
                    let mut query = tx.prepare("SELECT DISTINCT group_id FROM swarm_group_messages
                        WHERE instr(lower(content_md),?1)>0").map_err(|e| e.to_string())?;
                    let groups = query.query_map([&text], |r| r.get::<_,String>(0))
                        .and_then(|rows| rows.collect::<rusqlite::Result<HashSet<_>>>())
                        .map_err(|e|e.to_string())?;
                    ids.extend(state.sessions.iter().filter(|s| s.kind=="group" && groups.contains(&s.target_id)).map(|s| s.id.as_str()));
                }
                for s in state.sessions.iter().filter(|s| s.native.is_some()) {
                    if s.history(&data_dir, &tx)
                        .map_err(|e| e.to_string())?
                        .iter()
                        .any(|m| {
                            m["text"]
                                .as_str()
                                .is_some_and(|v| v.to_lowercase().contains(&text))
                        })
                    {
                        ids.push(s.id.as_str());
                    }
                }
                return Ok(json!({"matches": ids}));
            }
            "readHistory" => {
                let id = field(body, "id").map_err(|e| e.to_string())?;
                let s = state.visible_session(id).map_err(|e| e.to_string())?;
                if s.native.is_some() || s.kind == "group" {
                    s.messages = s.history(&data_dir, &tx).map_err(|e| e.to_string())?;
                }
            }
            "importHistory" => {
                state
                    .import_history(&data_dir, &tx, body)
                    .map_err(|e| e.to_string())?;
            }
            "copySession" => {
                created = Some(
                    state
                        .copy_session(&data_dir, &tx, body)
                        .map_err(|e| e.to_string())?,
                );
            }
            "send" => {
                let id = field(body, "id").map_err(|e| e.to_string())?;
                let text = field(body, "text").map_err(|e| e.to_string())?;
                let intent = field(body, "intentId").map_err(|e| e.to_string())?;
                let client_id = body.get("clientMessageId").and_then(Value::as_str).unwrap_or(intent);
                let profile = body.get("profile");
                let comparison = body.get("comparison");
                let policy_override = body.get("workspacePolicy");
                let publish_mode = match body.get("publishMode").and_then(Value::as_str) {
                    Some("patch_only") => crate::workspace::PublishMode::PatchOnly,
                    Some("auto") => crate::workspace::PublishMode::Auto,
                    None if body.get("publishMode").is_none() => crate::workspace::PublishMode::Auto,
                    _ => return Err("publishMode 仅支持 auto 或 patch_only".into()),
                };
                let attachments = crate::attachments::parse(body.get("attachments")).map_err(|e| e.message)?;
                let workspace_paths: Option<Vec<String>> = body.get("workspacePaths").cloned().map(serde_json::from_value).transpose().map_err(|e| e.to_string())?;
                let legacy = policy_override.is_none() && body.get("publishMode").is_none() && body.get("attachments").is_none() && workspace_paths.is_none() && comparison.is_none();
                let digest = sha256_hex(&if legacy {
                    if let Some(p) = profile { serde_json::to_vec(&(id,text,p)) } else { serde_json::to_vec(&(id,text)) }
                } else {
                    serde_json::to_vec(&(id,text,profile,comparison,policy_override,body.get("publishMode"),&attachments,&workspace_paths))
                }.map_err(|e|e.to_string())?);
                let digest = match body.get("taskPlan") {
                    Some(plan) => sha256_hex(
                        &serde_json::to_vec(&(&digest, plan)).map_err(|e| e.to_string())?,
                    ),
                    None => digest,
                };
                let recipient = body.get("supplementBotId").map(|_| field(body, "supplementBotId"))
                    .transpose().map_err(|e|e.to_string())?;
                let digest = match recipient {
                    None => digest,
                    Some(id) => sha256_hex(format!("{digest}:supplement:{id}").as_bytes()),
                };
                if prefs.get("pluginEnabled") == Some(&json!(false)) {
                    return Err("EXECUTION_DISABLED: 协作总开关已关闭".into());
                }
                let prior: Option<String> = tx
                    .query_row(
                        "SELECT digest FROM swarm_ops WHERE actor='desktop' AND scope='workbench' AND op='send' AND intent=?1",
                        [intent],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                if let Some(old) = prior {
                    if old != digest {
                        return Err("intentId 已用于其他消息".into());
                    }
                    deduplicated = true;
                } else {
                    let paths = self
                        .paths
                        .as_ref()
                        .ok_or_else(|| "协作工作台未配置执行节点，无法启动任务".to_owned())?;
                    if self.runs.lock().expect("workbench runs poisoned").contains_key(id) {
                        return Err("会话正在运行".into());
                    }
                    let s = state.visible_session(id).map_err(|e| e.to_string())?;
                    if s.kind == "group" {
                        let uncertain:bool=tx.query_row(
                            "SELECT EXISTS(SELECT 1 FROM swarm_group_turns t WHERE t.group_id=?1 AND t.request_sha256=?2
                             AND json_extract(t.config_snapshot_json,'$.dispatchV4') IS 1
                             AND (t.status='waiting_user' OR EXISTS(SELECT 1 FROM swarm_turn_dispatches d
                                 WHERE d.turn_id=t.id AND d.dispatch_state='unknown')))",
                            params![s.target_id,digest],|r|r.get(0)).map_err(|e|e.to_string())?;
                        if uncertain {
                            return Err(
                                "OUTCOME_UNKNOWN: 同一任务已有未确认的运行，请先核对执行结果"
                                    .into(),
                            );
                        }
                        let has_active_slot: bool = tx
                            .query_row(
                                "SELECT EXISTS(SELECT 1 FROM swarm_group_turns t JOIN swarm_slots sl ON sl.turn_id=t.id WHERE t.group_id=?1 AND sl.phase IN ('active','replacing'))",
                                [&s.target_id],
                                |r| r.get(0),
                            )
                            .map_err(|e| e.to_string())?;
                        if has_active_slot {
                            return Err("会话正在运行".into());
                        }
                    } else if s.kind == "bot" {
                        if let Some(tid) = s
                            .messages
                            .iter()
                            .rev()
                            .find_map(|m| m.get("turnId").and_then(Value::as_str))
                        {
                            let has_active_slot: bool = tx
                                .query_row(
                                    "SELECT EXISTS(SELECT 1 FROM swarm_slots WHERE turn_id=?1 AND phase IN ('active','replacing'))",
                                    [tid],
                                    |r| r.get(0),
                                )
                                .map_err(|e| e.to_string())?;
                            if has_active_slot {
                                return Err("会话正在运行".into());
                            }
                        }
                    }
                    if s.native.is_some() {
                        return Err("原生会话请使用原生终端".into());
                    }
                    if s.archived {
                        return Err("请先恢复归档会话".into());
                    }
                    if let Some(selected) = profile.filter(|_| s.kind == "solo") {
                        let validated = config::solo_selection(selected.clone(), &s.target_id)
                            .map_err(|e| e.to_string())?;
                        if let Some(next_agent) = validated["agent"].as_str() {
                            if next_agent != s.target_id {
                                s.target_id = next_agent.to_owned();
                                run::invalidate_resume_sessions(&tx, &s.id)
                                    .map_err(|e| e.to_string())?;
                            }
                        }
                        s.solo_profile = Some(validated);
                    }
                    s.updated_at = now_ms();
                    s.unread = false;
                    let scope = scope.map(|(binding,files)| {
                        if s.kind != "group" || binding.group_id != s.target_id
                            || Some(binding.directory_identity) != s.workspace_identity.as_ref().map(|id|format!("dev-ino:v1:{id}"))
                            || crate::storage::artifacts::binding_epoch(&tx,&s.target_id).map_err(|e|e.message)? != binding.binding_epoch {
                            return Err("工作区绑定已变化".to_owned());
                        }
                        Ok(files)
                    }).transpose()?;
                    let mut user = msg("user", "我", text);
                    if !attachments.is_empty() { user["attachments"] = json!(&attachments); }
                    if s.kind == "bot" {
                        if let Some(selected) = profile {
                            user["selectedProfile"] = selected.clone();
                        }
                    }
                    s.messages.push(user);
                    s.last_intent = Some(intent.to_owned());
                    s.status = "running".into();
                    let mut turn = run::Turn::claim(&state,id,Arc::clone(paths),profile,run::SendOptions {
                        dispatch_v4,
                        task_plan:body.get("taskPlan").cloned(),
                        frozen_acceptance: None,
                        execution_v4, execution_v5, greeting,
                        retrying:false,
                        policy:policy_override.cloned(),
                        publish_mode,
                        scope,
                        attachments:attachments.clone(),
                        comparison: comparison.cloned(),
                        peer_max_depth: None,
                        fallback_bots: state.bots.clone(),
                        direct_runs: Some(Arc::clone(&self.direct_runs)),
                        group_engine_v2, native_session_v4, context_v4,
                    }).map_err(|e| e.to_string())?;
                    if recipient.is_some_and(|bot| !turn.targets_only(bot)) {
                        return Err("点名成员已变化或消息还包含其他点名，请核对后重试。".into());
                    }
                    for bid in turn.participating_bot_ids() {
                        run::check_circuit_breaker(&tx, &bid).map_err(|e| e.to_string())?;
                    }
                    let s = state.session(id).map_err(|e| e.to_string())?;
                    if s.kind == "group" {
                        let group = ledger::GroupTurn::begin(&tx,s,client_id,&digest,&attachments,&turn).map_err(|e|e.to_string())?;
                        let (msgs, latest_seq, last_preview) =
                            ledger::load_group_messages(&tx, &s.target_id).map_err(|e| e.to_string())?;
                        s.messages = msgs;
                        s.latest_seq = latest_seq;
                        s.last_preview = last_preview;
                        turn.group = Some(group);
                    } else if s.kind == "bot" {
                        let dt = ledger::DirectTurn::begin(&tx, s, intent, &digest, &attachments, &turn)
                            .map_err(|e| e.to_string())?;
                        s.messages.last_mut().unwrap()["turnId"] = json!(dt.id);
                        turn.direct_turn = Some(dt);
                    } else {
                        crate::attachments::bind_turn_attachments(&tx, &s.id, None, &attachments)
                            .map_err(|e| e.message)?;
                    }
                    tx.execute(
                        "INSERT INTO swarm_ops(id,actor,scope,op,intent,digest,state,target_id,result_json,updated_ms)
                         VALUES (?1,'desktop','workbench','send',?2,?3,'accepted',?4,NULL,?5)",
                        params![new_uuid(), intent, digest, id, now_ms()],
                    )
                    .map_err(|e| e.to_string())?;
                    launch = Some((id.to_owned(), intent.to_owned(), turn));
                }
            }
            "replaceRun" => {
                let mut request = body.clone();
                let intent = request.as_object_mut().and_then(|o|o.remove("intentId")).and_then(|v|v.as_str().map(str::to_owned)).ok_or("缺少 intentId")?;
                let q:ledger::ReplaceRequest=serde_json::from_value(request.clone()).map_err(|e|e.to_string())?;
                q.validate().map_err(|e|e.message)?;
                let digest=sha256_hex(&serde_json::to_vec(&request).map_err(|e|e.to_string())?);
                let prior:Option<(String,String)>=tx.query_row("SELECT digest,result_json FROM swarm_ops WHERE actor='desktop' AND scope='workbench' AND op='replaceRun' AND intent=?1",[&intent],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(|e|e.to_string())?;
                if let Some((before,reply))=prior {
                    if before!=digest { return Err("intentId 已用于其他替换".into()); }
                    return serde_json::from_str(&reply).map_err(|e|e.to_string());
                }
                let paths=self.paths.as_ref().ok_or("协作工作台未配置执行节点")?;
                let retry=ledger::retry(&tx,&state,&q).map_err(|e|e.to_string())?;
                ledger::verify_retry_inputs(&data_dir,&q.group_id,&retry.config["retryAssignment"]).map_err(|e|e.to_string())?;
                let id=retry.session.clone();
                if self.runs.lock().expect("workbench runs poisoned").contains_key(&id) { return Err("会话正在运行".into()); }
                let s=state.visible_session(&id).map_err(|e|e.to_string())?;
                if s.archived || s.kind!="group" || s.target_id!=q.group_id { return Err("原会话不可用".into()); }
                let files:Option<Vec<String>>=retry.config.pointer("/artifacts/scope/paths").cloned().map(serde_json::from_value).transpose().map_err(|e|e.to_string())?;
                let scope=files.as_ref().map(|files| {
                    let b=crate::workspace::review::current_binding(&data_dir,&q.group_id).map_err(|e|e.message)?;
                    crate::workspace::review::prepare_workspace_scope(&data_dir,&b,files).map_err(|e|e.message)
                }).transpose()?;
                if matches!(retry.bot["permissionMode"].as_str(), Some("agent" | "full")) && scope.is_none() { return Err("POLICY_REVOKED: 替换写入任务需要原轮冻结范围".into()); }
                let attachments=crate::attachments::parse(retry.input.get("attachments")).map_err(|e|e.message)?;
                // Freeze the history at the original request, excluding later turns and replies.
                let original = s.messages.iter().rposition(|m| m["role"] == "user" && m["turnId"] == q.turn_id)
                    .ok_or("无法定位原轮次，未重试")?;
                let subsequent = s.messages.split_off(original + 1);
                let mut turn=run::Turn::claim(&state,&id,Arc::clone(paths),None,run::SendOptions {
                    execution_v4: retry.config["executionV4"] == true,
                    execution_v5: retry.config["executionV5"] == true,
                    greeting,
                    dispatch_v4: retry.config["dispatchV4"] == true,
                    task_plan: None,
                    frozen_acceptance: retry.config.get("acceptance").cloned(),
                    retrying:true,
                    policy:retry.config.pointer("/artifacts/scope/policy")
                        .or_else(||retry.config.pointer("/retryAssignment/policy"))
                        .or_else(||retry.config.get("unscopedPolicy")).filter(|v|!v.is_null()).cloned(),publish_mode:crate::workspace::PublishMode::PatchOnly,scope,attachments,
                    comparison: None, peer_max_depth: None, fallback_bots: state.bots.clone(),
                    direct_runs: Some(Arc::clone(&self.direct_runs)),
                    group_engine_v2:retry.config["groupEngineV2"].as_bool().unwrap_or(group_engine_v2),
                    native_session_v4:retry.config["nativeSessionV4"].as_bool().unwrap_or(native_session_v4),
                    context_v4:retry.config["contextV4"].as_bool().unwrap_or(context_v4),
                }).map_err(|e|e.to_string())?;
                let s=state.session(&id).map_err(|e|e.to_string())?;
                s.messages.extend(subsequent);
                s.updated_at=now_ms();
                s.last_intent=Some(intent.clone());
                s.status="running".into();
                let reply=retry.begin(&tx,&q.run_id).map_err(|e|e.to_string())?;
                turn.group=Some(retry.group);
                turn.replacement=Some((retry.attempt,retry.bot,retry.task));
                tx.execute("INSERT INTO swarm_ops(id,actor,scope,op,intent,digest,state,target_id,result_json,updated_ms) VALUES(?1,'desktop','workbench','replaceRun',?2,?3,'accepted',?4,?5,?6)",params![new_uuid(),intent,digest,id,reply.to_string(),now_ms()]).map_err(|e|e.to_string())?;
                replacement=Some(reply);
                launch=Some((id,intent,turn));
            }
            "stop" => {
                let id = field(body, "id").map_err(|e| e.to_string())?;
                let intent = field(body, "intentId").map_err(|e| e.to_string())?;
                let s = state.session(id).map_err(|e| e.to_string())?;
                if s.last_intent.as_deref() != Some(intent) {
                    return Err("目标轮次已变化，未停止其他任务".into());
                }
                if let Some(r) = self.runs.lock().expect("workbench runs poisoned").get(id) {
                    s.status = "stopping".into();
                    if let Some(turn) = &r.turn_id {
                        r.fence.stop();
                        r.cancel.store(true, Ordering::SeqCst);
                        let _ = self.direct_runs.stop_turn(turn);
                        ledger::mark_stop(&tx, turn).map_err(|e| e.to_string())?;
                    }
                    stop = Some((Arc::clone(&r.cancel), r.fence.clone(), r.turn_id.clone()));
                } else if matches!(s.kind.as_str(), "group" | "bot") {
                    let active_turn: Option<String> = if s.kind == "group" {
                        tx.query_row(
                            "SELECT id FROM swarm_group_turns WHERE group_id=?1 AND status IN ('running','stopping') ORDER BY started_at_ms DESC, id DESC LIMIT 1",
                            [&s.target_id],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(|e| e.to_string())?
                    } else {
                        s.messages
                            .iter()
                            .rev()
                            .find_map(|m| m.get("turnId").and_then(Value::as_str))
                            .and_then(|tid| {
                                tx.query_row(
                                    "SELECT id FROM swarm_direct_turns WHERE id=?1 AND status IN ('pending','planning','running','stopping')",
                                    [tid],
                                    |r| r.get(0),
                                )
                                .optional()
                                .ok()
                                .flatten()
                            })
                    };
                    if let Some(turn) = active_turn {
                        let stopped_runs = self.direct_runs.stop_turn(&turn);
                        let has_slot: bool = tx
                            .query_row(
                                "SELECT EXISTS(SELECT 1 FROM swarm_slots WHERE turn_id=?1 AND phase IN ('active','replacing'))",
                                [&turn],
                                |r| r.get(0),
                            )
                            .map_err(|e| e.to_string())?;
                        if !stopped_runs.is_empty() || has_slot {
                            s.status = "stopping".into();
                            ledger::mark_stop(&tx, &turn).map_err(|e| e.to_string())?;
                            stop = Some((Arc::new(AtomicBool::new(true)), crate::workspace::RootFence::default(), Some(turn)));
                        }
                    }
                }
            }
            _ => {
                let ts = db_timestamp(&tx).map_err(|e| e.to_string())?;
                created = state.edit(op, body, ts).map_err(|e| e.to_string())?;
            }
        }

        if !matches!(op, "snapshot" | "readHistory") {
            save_state(&tx, &state, now_ms()).map_err(|e| e.to_string())?;
        }
        state.prepare_snapshot();
        state.normalize_native_titles(&data_dir, &tx);
        if paged {
            for s in &mut state.sessions {
                if s.kind == "group" {
                    s.messages.clear();
                } else {
                    // Only the most recent failed input is resubmittable from the UI.
                    let mut retry = s.status == "failed";
                    for message in s.messages.iter_mut().rev().filter(|m| m["role"] == "user") {
                        if std::mem::take(&mut retry) { continue; }
                        if let Some(items) = message.get_mut("attachments").and_then(Value::as_array_mut) {
                            for file in items.iter_mut().filter_map(Value::as_object_mut) {
                                file.remove("preview");
                            }
                        }
                    }
                }
            }
        }
        let mut reply = json!({"data": state});
        if op == "snapshot" {
            reply["data"]["settings"] = json!({"groupEngineV2": group_engine_v2, "nativeSessionV4":native_session_v4,"contextV4":context_v4,"dispatchV4":dispatch_v4,"executionV4":execution_v4,"executionV5":execution_v5,"greetingStrategy":greeting});
        }
        if let Some(sessions) = reply["data"]["sessions"].as_array_mut() {
            let runs = self.runs.lock().expect("workbench runs poisoned");
            for session in sessions {
                if paged && session["kind"] == "group" {
                    session["pagedHistory"] = json!(true);
                    if let Some(seq) = session["latestSeq"].as_i64() {
                        session["latestSeq"] = json!(seq.to_string());
                    }
                }
                if let Some(run) = session["id"].as_str().and_then(|id| runs.get(id)) {
                    session["liveActivity"] = run.activity.snapshot();
                }
            }
        }
        ledger::snapshot_groups(&tx, &state,&mut reply["data"]["groups"]).map_err(|e|e.to_string())?;
        if paged && op == "snapshot" && body["includeDetails"] != true {
            bound_initial_snapshot(&mut reply, 31 * 1024).map_err(|e|e.to_string())?;
        }
        if paged && op == "send" && serde_json::to_vec(&reply).map_err(|e|e.to_string())?.len() > crate::MAX_RESPONSE_BYTES - 1024 {
            // The acceptance receipt must not depend on the size of unrelated sessions.
            reply = json!({"accepted":true});
        }
        tx.commit().map_err(|e| e.to_string())?;

        if let Some((cancel, fence, turn_id)) = stop {
            fence.stop();
            cancel.store(true, Ordering::SeqCst);
            if let Some(tid) = turn_id {
                let _ = self.direct_runs.stop_turn(&tid);
            }
        }
        if let Some((id, intent_id, turn)) = launch {
            let cancel = Arc::clone(&turn.cancel);
            let fence = turn.fence.clone();
            let sender = self.tx.clone();
            let key = id.clone();
            let turn_id = turn
                .group
                .as_ref()
                .map(|g| g.id.clone())
                .or_else(|| turn.direct_turn.as_ref().map(|d| d.id.clone()));
            let root_run_id = turn
                .group
                .as_ref()
                .map(|g| g.root.clone())
                .or_else(|| turn.direct_turn.as_ref().map(|d| d.root.clone()));
            let worker_turn_id = turn_id.clone();
            let activity = turn.activity.clone();
            let native = turn.pending.clone();
            let intent = intent_id.clone();
            let worker_storage = Arc::clone(storage);
            // Hold `self.runs` lock across spawn+insert so a fast-completing thread
            // cannot emit Event::Finished and run `runs.remove` before insertion.
            let mut runs = self.runs.lock().expect("workbench runs poisoned");
            let handle = thread::Builder::new().spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    turn.execute(&worker_storage,&sender)
                }));
                let (messages, failed) =
                    result.unwrap_or_else(|_| (vec![msg("error", "系统", "执行线程异常")], true));
                let _ = sender.send(Event::Finished(key, intent_id, worker_turn_id, messages, failed));
            });
            match handle {
                Ok(handle) => {
                    runs.insert(
                        id,
                        Active {
                            native,
                            intent,
                            activity,
                            cancel,
                            fence,
                            handle,
                            turn_id,
                            root_run_id,
                        },
                    );
                }
                Err(e) => {
                    drop(runs);
                    if let Ok(tx) = st
                        .conn
                        .transaction_with_behavior(TransactionBehavior::Immediate)
                    {
                        if let Ok(mut s_state) = load_state(&tx) {
                            if let Ok(s) = s_state.session(&id) {
                                s.status = "failed".into();
                                let err_text = e.to_string();
                                if s.kind == "group" {
                                    let _ = ledger::append_group_system_message(
                                        &tx,
                                        &s.target_id,
                                        turn_id.as_deref().unwrap_or(""),
                                        "error",
                                        "系统",
                                        &err_text,
                                        None,
                                    );
                                } else {
                                    let mut err_msg = msg("error", "系统", &err_text);
                                    if let Some(tid) = &turn_id {
                                        err_msg["turnId"] = json!(tid);
                                    }
                                    s.messages.push(err_msg);
                                }
                                let saved = (|| -> Result<()> {
                                    if let Some(turn) = &turn_id { ledger::finish_turn(&tx,turn,true)?; }
                                    save_state(&tx, &s_state, now_ms())?;
                                    tx.commit()?;
                                    Ok(())
                                })();
                                if let Err(err) = saved { eprintln!("workbench spawn settlement: {err}"); }
                            }
                        }
                    }
                }
            }
        }

        if let Some(id) = created {
            reply["createdId"] = json!(id);
        }
        if deduplicated {
            reply["deduplicated"] = json!(true);
        }
        Ok(replacement.unwrap_or(reply))
    }
}
