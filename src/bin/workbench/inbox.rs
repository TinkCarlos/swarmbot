use super::*;
use std::collections::HashSet;

#[derive(Serialize, Deserialize)]
pub(super) struct Project {
    id: String,
    name: String,
    pub(super) path: String,
    pub(super) identity: String,
    pinned: bool,
    removed: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NativeSource {
    agent: String,
    id: String,
    resume: bool,
    updated_at: i64,
}

impl Session {
    pub(super) fn active(&self) -> bool {
        matches!(self.status.as_str(), "running" | "stopping")
    }

    pub(super) fn history(&self, db: &Connection) -> Result<Vec<Value>> {
        if self.native.is_none() {
            return Ok(self.messages.clone());
        }
        let data: String = db.query_row(
            "SELECT messages FROM native_history WHERE session_id=?",
            [&self.id],
            |r| r.get(0),
        )?;
        Ok(serde_json::from_str(&data)?)
    }
}

impl State {
    pub(super) fn project(&self, id: &str) -> Result<&Project> {
        let p = self
            .projects
            .iter()
            .find(|p| p.id == id && !p.removed)
            .ok_or("项目不存在或已移除")?;
        if directory_identity(Path::new(&p.path))? != p.identity {
            return Err("项目目录已被替换".into());
        }
        Ok(p)
    }

    pub(super) fn add_project(&mut self, body: &Value) -> Result<String> {
        let workspace = field(body, "workspace")?;
        let path = Path::new(workspace);
        let identity = directory_identity(path)?;
        if identity != field(body, "workspaceIdentity")? {
            return Err("目录已变化，请重新选择".into());
        }
        if let Some(p) = self
            .projects
            .iter_mut()
            .find(|p| Path::new(&p.path) == path || p.identity == identity)
        {
            if p.identity != identity || Path::new(&p.path) != path {
                return Err("项目路径或目录身份已变化，未重新绑定".into());
            }
            p.removed = false;
            return Ok(p.id.clone());
        }
        let id = new_uuid();
        self.projects.push(Project {
            id: id.clone(),
            name: path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("/")
                .into(),
            path: workspace.into(),
            identity,
            pinned: false,
            removed: false,
        });
        Ok(id)
    }

    pub(super) fn edit_project(&mut self, op: &str, body: &Value) -> Result<()> {
        let id = field(body, "id")?;
        let p = self
            .projects
            .iter_mut()
            .find(|p| p.id == id && !p.removed)
            .ok_or("项目不存在或已移除")?;
        if op == "removeProject" {
            if self
                .sessions
                .iter()
                .any(|s| s.project_id.as_deref() == Some(id) && s.active())
            {
                return Err("请先停止项目内运行中的会话".into());
            }
            p.removed = true;
        } else {
            if body.get("name").is_some() {
                p.name = field(body, "name")?.trim().into();
            }
            if let Some(value) = body.get("pinned") {
                p.pinned = value.as_bool().ok_or("置顶应为布尔值")?;
            }
        }
        Ok(())
    }

    pub(super) fn visible_session(&mut self, id: &str) -> Result<&mut Session> {
        let index = self
            .sessions
            .iter()
            .position(|s| s.id == id && !s.hidden)
            .ok_or("会话不存在")?;
        let s = &self.sessions[index];
        if let Some(pid) = &s.project_id {
            let p = self.project(pid)?;
            if s.workspace != p.path || s.workspace_identity.as_ref() != Some(&p.identity) {
                return Err("会话与项目目录不匹配".into());
            }
        }
        Ok(&mut self.sessions[index])
    }

    pub(super) fn prepare_snapshot(&mut self) {
        let visible: HashSet<_> = self
            .projects
            .iter()
            .filter(|p| !p.removed)
            .map(|p| &p.id)
            .collect();
        self.sessions
            .retain(|s| !s.hidden && s.project_id.as_ref().is_none_or(|id| visible.contains(id)));
        self.groups
            .retain(|g| g.project_id.as_ref().is_none_or(|id| visible.contains(id)));
        self.sessions
            .sort_by_key(|s| std::cmp::Reverse((s.pinned, s.updated_at)));
        self.projects.sort_by_key(|p| !p.pinned);
    }

    pub(super) fn update_sessions(&mut self, body: &Value) -> Result<()> {
        let action = field(body, "action")?;
        let ids: HashSet<String> = serde_json::from_value(body["ids"].clone())?;
        if ids.is_empty() {
            return Err("请选择会话".into());
        }
        let removed: HashSet<_> = self
            .projects
            .iter()
            .filter(|p| p.removed)
            .map(|p| &p.id)
            .collect();
        let mut found = 0;
        // All mutations stay in the request-local State until the entire batch succeeds.
        for s in self
            .sessions
            .iter_mut()
            .filter(|s| ids.contains(&s.id) && !s.hidden)
        {
            if s.project_id.as_ref().is_some_and(|id| removed.contains(id)) {
                return Err("项目已移除".into());
            }
            if s.active() && matches!(action, "archive" | "hide" | "delete") {
                return Err("请先停止运行中的会话".into());
            }
            match action {
                "rename" => {
                    s.title = field(body, "title")?.trim().into();
                    s.renamed = true;
                }
                "pin" | "unpin" => s.pinned = action == "pin",
                "favorite" | "unfavorite" => s.favorite = action == "favorite",
                "archive" | "restore" => s.archived = action == "archive",
                "hide" => s.hidden = true,
                "read" => s.unread = false,
                "delete" if s.native.is_some() => return Err("原生历史只能隐藏".into()),
                "delete" => (),
                _ => return Err("未知会话操作".into()),
            }
            found += 1;
        }
        if found != ids.len() {
            return Err("操作包含不存在的会话".into());
        }
        if action == "delete" {
            self.sessions.retain(|s| !ids.contains(&s.id));
        }
        Ok(())
    }

    pub(super) fn copy_session(&mut self, db: &Connection, body: &Value) -> Result<String> {
        let s = self.visible_session(field(body, "id")?)?;
        let mut messages = s.history(db)?;
        if let Some(index) = body.get("through") {
            let index = index
                .as_u64()
                .filter(|i| *i < messages.len() as u64)
                .ok_or("分叉位置无效")?;
            messages.truncate(index as usize + 1);
        }
        let id = new_uuid();
        let copy = Session {
            id: id.clone(),
            title: format!("{}（副本）", s.title),
            renamed: true,
            project_id: s.project_id.clone(),
            workspace: s.workspace.clone(),
            workspace_identity: s.workspace_identity.clone(),
            kind: s.kind.clone(),
            target_id: s.target_id.clone(),
            updated_at: now_ms(),
            status: "idle".into(),
            messages,
            ..Session::default()
        };
        self.sessions.push(copy);
        Ok(id)
    }

    pub(super) fn import_history(&mut self, db: &Connection, body: &Value) -> Result<()> {
        let pid = field(body, "projectId")?;
        let project = self.project(pid)?;
        let path = project.path.clone();
        let identity = project.identity.clone();
        // Include hidden rows so a rescan cannot recreate them.
        let mut index: HashMap<_, _> = self
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| s.project_id.as_deref() == Some(pid))
            .filter_map(|(i, s)| {
                s.native
                    .as_ref()
                    .map(|n| ((n.agent.clone(), n.id.clone()), i))
            })
            .collect();
        let mut write = db.prepare("INSERT INTO native_history(session_id,messages) VALUES(?,?)
            ON CONFLICT(session_id) DO UPDATE SET messages=excluded.messages WHERE messages<>excluded.messages")?;
        for record in body["records"].as_array().ok_or("历史记录应为数组")? {
            let agent = field(record, "agent")?;
            if !config::solo(agent) {
                return Err("不支持的历史来源".into());
            }
            let id = field(record, "id")?;
            // Filesystem timestamps from Node can include fractional milliseconds.
            let updated_at = record["updatedAt"]
                .as_f64()
                .filter(|ms| ms.abs() <= 8_640_000_000_000_000.0)
                .ok_or("历史更新时间无效")? as i64;
            let resume = record["resume"].as_bool().ok_or("历史恢复标记无效")?;
            let title = field(record, "title")?;
            let messages = record["messages"].as_array().ok_or("历史消息应为数组")?;
            let key = (agent.to_owned(), id.to_owned());
            let i = *index.entry(key).or_insert_with(|| {
                self.sessions.push(Session {
                    id: new_uuid(),
                    kind: "solo".into(),
                    target_id: agent.into(),
                    project_id: Some(pid.into()),
                    workspace: path.clone(),
                    workspace_identity: Some(identity.clone()),
                    status: "idle".into(),
                    ..Session::default()
                });
                self.sessions.len() - 1
            });
            let s = &mut self.sessions[i];
            if s.hidden || s.native.as_ref().is_some_and(|n| n.updated_at > updated_at) {
                continue;
            }
            // An index-only or transiently unreadable source cannot erase a previously read body.
            if (messages.is_empty() || record["partial"] == true) && !s.messages.is_empty() {
                if let Some(native) = s.native.as_mut() {
                    native.resume = resume;
                }
                continue;
            }
            for m in messages {
                if !matches!(
                    m["role"].as_str(),
                    Some("user" | "assistant" | "system" | "error")
                ) || !m["text"].is_string()
                    || !m["name"].is_string()
                    || !m["at"].is_number()
                {
                    return Err("历史消息格式无效".into());
                }
            }
            let changed = write.execute(params![s.id, serde_json::to_string(messages)?])?;
            if changed != 0 && s.native.is_some() {
                s.unread = true;
            }
            if !s.renamed {
                s.title = title.into();
            }
            s.native = Some(NativeSource {
                agent: agent.into(),
                id: id.into(),
                updated_at,
                resume,
            });
            s.updated_at = updated_at;
            s.messages.clear();
            if let Some(last) = messages.last() {
                let name = last["name"].as_str().ok_or("历史消息名称无效")?;
                let text = last["text"].as_str().ok_or("历史消息正文无效")?;
                s.messages.push(json!({
                    "role":last["role"], "at":last["at"],
                    "name":name.chars().take(100).collect::<String>(),
                    "text":text.chars().take(240).collect::<String>()
                }));
            }
        }
        self.project(pid)?;
        Ok(())
    }
}
