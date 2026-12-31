use super::*;
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub path: String,
    pub identity: String,
    /// Directory creation time (ns); survives reboots, unlike the st_dev inside `identity`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub birth: Option<i64>,
    pub pinned: bool,
    pub removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSource {
    pub agent: String,
    pub id: String,
    pub resume: bool,
    pub updated_at: i64,
}

impl Session {
    pub(super) fn active(&self) -> bool {
        matches!(self.status.as_str(), "running" | "stopping")
    }

    pub(super) fn history(&self, data_dir: &Path, db: &Connection) -> Result<Vec<Value>> {
        if self.kind == "group" {
            return Ok(ledger::load_group_messages(db, &self.target_id)?.0);
        }
        if self.native.is_none() {
            return Ok(self.messages.clone());
        }
        let rel: String = db.query_row(
            "SELECT relative_key FROM swarm_assets WHERE id=?1 AND kind='native_history' AND state='live'",
            [format!("nh:{}", self.id)],
            |r| r.get(0),
        )?;
        let path = resolve_private_asset_path(data_dir, &rel)?;
        let bytes = fs::read(path)?;
        Ok(serde_json::from_slice(&bytes)?)
    }
}

impl State {
    /// macOS can renumber st_dev after a reboot. Same path + inode (+ creation time once recorded) is still the
    /// same directory, so rebind the stored identity instead of reporting a replacement.
    pub(super) fn rebind_remounted_projects(&mut self) {
        for p in self.projects.iter_mut().filter(|p| !p.removed) {
            let path = Path::new(&p.path);
            let (Ok(live), Ok(m)) = (directory_identity(path), fs::symlink_metadata(path)) else {
                continue;
            };
            let birth = birth_ns(&m);
            let same_inode = p.identity.rsplit(':').next() == Some(m.ino().to_string().as_str());
            if live == p.identity || !same_inode || p.birth.is_some_and(|b| Some(b) != birth) {
                continue;
            }
            for s in self.sessions.iter_mut().filter(|s| s.project_id.as_deref() == Some(p.id.as_str())) {
                if s.workspace_identity.as_deref() == Some(p.identity.as_str()) {
                    s.workspace_identity = Some(live.clone());
                }
            }
            p.identity = live;
            p.birth = birth;
        }
    }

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
            // A removed project only matches when path and identity are both unchanged; otherwise it is stale.
            .find(|p| {
                if p.removed {
                    Path::new(&p.path) == path && p.identity == identity
                } else {
                    Path::new(&p.path) == path || p.identity == identity
                }
            })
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
            birth: birth_ns(&fs::symlink_metadata(path)?),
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
            if body.get("workspace").is_some() || body.get("workspaceIdentity").is_some() {
                let workspace = field(body,"workspace")?;
                let identity = directory_identity(Path::new(workspace))?;
                if identity != field(body,"workspaceIdentity")? { return Err("目录已变化，请重新选择".into()); }
                if self.sessions.iter().any(|s| s.project_id.as_deref()==Some(id) && s.active()) {
                    return Err("请先停止项目内运行中的会话".into());
                }
                p.path = workspace.into();
                p.identity = identity.clone();
                p.birth = birth_ns(&fs::symlink_metadata(workspace)?);
                for s in self.sessions.iter_mut().filter(|s| s.project_id.as_deref()==Some(id)) {
                    s.workspace = workspace.into();
                    s.workspace_identity = Some(identity.clone());
                }
            }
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

    pub(super) fn copy_session(
        &mut self,
        data_dir: &Path,
        db: &Transaction<'_>,
        body: &Value,
    ) -> Result<String> {
        let (s_kind, s_target, s_title, s_renamed, s_native, s_project_id, s_workspace, s_workspace_identity, mut messages) = {
            let s = self.visible_session(field(body, "id")?)?;
            let msgs = s.history(data_dir, db)?;
            (
                s.kind.clone(),
                s.target_id.clone(),
                s.title.clone(),
                s.renamed,
                s.native.clone(),
                s.project_id.clone(),
                s.workspace.clone(),
                s.workspace_identity.clone(),
                msgs,
            )
        };
        let target_agent = match body.get("targetAgent") {
            None | Some(Value::Null) => None,
            Some(v) => {
                if s_kind != "solo" {
                    return Err("仅单工具会话支持切换目标 Agent".into());
                }
                let agent = v.as_str().filter(|a| config::local_solo(a)).ok_or("不支持的目标 Agent")?;
                Some(agent.to_owned())
            }
        };
        if let Some(index) = body.get("through") {
            let index = if s_kind == "group" && index.is_object() {
                let seq = field(index, "seq")?.parse::<i64>()?;
                let role = field(index, "role")?;
                messages.iter().position(|m| m["seq"] == seq && m["role"] == role)
            } else {
                index.as_u64().filter(|i| *i < messages.len() as u64).map(|i| i as usize)
            }.ok_or("分叉位置无效")?;
            messages.truncate(index + 1);
        }
        let id = new_uuid();
        let switched = target_agent.as_deref().is_some_and(|a| a != s_target);
        let base_title = if s_native.is_some() && !s_renamed {
            resolve_native_title(&s_title, &s_target, &messages)
        } else {
            s_title
        };
        let copy_title = if switched {
            format!("{base_title}（{} 接力）", target_agent.as_deref().unwrap_or(""))
        } else {
            format!("{base_title}（副本）")
        };
        let (next_target, latest_seq, last_preview) = if s_kind == "group" {
            let src_group = self
                .groups
                .iter()
                .find(|g| g.id == s_target)
                .ok_or("群不存在")?
                .clone();
            let new_group_id = new_uuid();
            let mut fork_name = format!("{}（副本）", src_group.name);
            if fork_name.encode_utf16().count() > crate::MAX_GROUP_NAME_UTF16 {
                fork_name = src_group.name;
            }
            self.groups.push(Group {
                id: new_group_id.clone(),
                name: fork_name,
                owner_id: src_group.owner_id,
                member_ids: src_group.member_ids,
                project_id: src_group.project_id,
            });
            // Strip original turnId/runId references so forked messages belong cleanly to the cloned group ledger.
            let settled_runs: HashSet<String> = messages
                .iter()
                .filter(|m| matches!(m["role"].as_str(), Some("assistant" | "error")))
                .filter_map(|m| m["runId"].as_str().map(str::to_owned))
                .collect();
            let mut run_meta: HashMap<String, Value> = HashMap::new();
            for m in &messages {
                if m["role"] == "system" {
                    if let Some(rid) = m["runId"].as_str() {
                        let mut meta = json!({});
                        for k in ["activity", "counts", "changedPaths"] {
                            if let Some(v) = m.get(k) {
                                meta[k] = v.clone();
                            }
                        }
                        run_meta.insert(rid.to_owned(), meta);
                    }
                }
            }
            let mut detached = Vec::with_capacity(messages.len());
            for mut m in messages {
                if m["role"] == "system" {
                    if let Some(rid) = m["runId"].as_str() {
                        if settled_runs.contains(rid) {
                            continue;
                        }
                    }
                }
                if let Some(rid) = m["runId"].as_str().map(str::to_owned) {
                    if let Some(meta) = run_meta.get(&rid) {
                        for k in ["activity", "counts", "changedPaths"] {
                            if m.get(k).is_none() {
                                if let Some(v) = meta.get(k) {
                                    m[k] = v.clone();
                                }
                            }
                        }
                    }
                }
                if let Some(obj) = m.as_object_mut() {
                    obj.remove("turnId");
                    obj.remove("runId");
                    obj.remove("rootRunId");
                    obj.remove("seq");
                }
                detached.push(m);
            }
            ledger::reconcile_group_messages(ledger::HistorySource::Fork, db, &id, &new_group_id, &detached)?;
            let (projected, l_seq, l_prev) = ledger::load_group_messages(db, &new_group_id)?;
            messages = projected;
            (new_group_id, l_seq, l_prev)
        } else {
            (target_agent.unwrap_or(s_target), None, None)
        };
        let copy = Session {
            id: id.clone(),
            title: copy_title,
            renamed: true,
            project_id: s_project_id,
            workspace: s_workspace,
            workspace_identity: s_workspace_identity,
            kind: s_kind,
            target_id: next_target,
            solo_profile: None,
            updated_at: now_ms(),
            status: "idle".into(),
            latest_seq,
            last_preview,
            messages,
            ..Session::default()
        };
        self.sessions.push(copy);
        Ok(id)
    }

    pub(super) fn import_history(
        &mut self,
        data_dir: &Path,
        db: &Connection,
        body: &Value,
    ) -> Result<()> {
        let pid = field(body, "projectId")?;
        let project = self.project(pid)?;
        let path = project.path.clone();
        let identity = project.identity.clone();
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
        let mut write_asset = db.prepare(
            "INSERT INTO swarm_assets(id,run_id,turn_id,kind,relative_key,seal_sha,state,proof_json,updated_ms)
             VALUES (?1,NULL,?2,'native_history',?3,?4,'live','{}',?5)
             ON CONFLICT(id) DO UPDATE SET seal_sha=excluded.seal_sha, updated_ms=excluded.updated_ms",
        )?;
        for record in body["records"].as_array().ok_or("历史记录应为数组")? {
            let agent = field(record, "agent")?;
            if !config::solo(agent) {
                return Err("不支持的历史来源".into());
            }
            let id = field(record, "id")?;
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
            let payload = serde_json::to_vec(messages)?;
            let digest = sha256_hex(&payload);
            let rel_key = format!("native-history/{}.json", s.id);
            let existing_sha: Option<String> = db
                .query_row(
                    "SELECT seal_sha FROM swarm_assets WHERE id=?1",
                    [format!("nh:{}", s.id)],
                    |r| r.get(0),
                )
                .optional()?;
            if existing_sha.as_deref() != Some(digest.as_str()) {
                let target = resolve_private_asset_path(data_dir, &rel_key)?;
                write_private_file(&target, &payload)?;
                write_asset.execute(params![
                    format!("nh:{}", s.id),
                    s.id,
                    rel_key,
                    digest,
                    now_ms()
                ])?;
                if s.native.is_some() {
                    s.unread = true;
                }
            }
            if !s.renamed {
                s.title = resolve_native_title(title, agent, messages);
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

    pub(super) fn normalize_native_titles(&mut self, data_dir: &Path, db: &Connection) {
        for s in &mut self.sessions {
            let Some(native) = &s.native else { continue };
            if s.renamed {
                continue;
            }
            let cleaned = strip_session_id_title(&s.title);
            if !cleaned.is_empty() {
                if cleaned != s.title {
                    s.title = cleaned;
                }
                continue;
            }
            let from_history = s
                .history(data_dir, db)
                .ok()
                .map(|msgs| first_message_title(&msgs))
                .filter(|t| !t.is_empty());
            s.title = from_history.unwrap_or_else(|| {
                let from_preview = first_message_title(&s.messages);
                if !from_preview.is_empty() {
                    from_preview
                } else {
                    tool_display_name(&native.agent).to_owned()
                }
            });
        }
    }
}

fn is_uuid_str(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit())
}

fn is_ses_id(s: &str) -> bool {
    s.len() > 4
        && s.starts_with("ses_")
        && s[4..]
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

fn is_hex_id(s: &str, min_len: usize, max_len: usize) -> bool {
    (min_len..=max_len).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_hexdigit())
}

fn is_agent_prefix(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "codex" | "claude" | "pi" | "cursor" | "opencode" | "antigravity" | "acp" | "sdk" | "ide"
    )
}

fn is_id_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, ',' | ';' | ':' | '：' | '|' | '·' | '—' | '-')
}

fn strip_one_leading_id(s: &str) -> Option<&str> {
    let trimmed = s.trim_start();
    if let Some((prefix, after_colon)) = trimmed.split_once(':') {
        if is_agent_prefix(prefix.trim()) {
            let after = after_colon.trim_start();
            let id_end = after
                .find(|c: char| is_id_separator(c) && c != '-')
                .unwrap_or(after.len());
            let id = after[..id_end].trim_end_matches('-');
            if is_uuid_str(id) || is_hex_id(id, 8, 32) || is_ses_id(id) {
                return Some(after[id.len()..].trim_start_matches(is_id_separator));
            }
        }
    }
    let end = trimmed
        .find(|c: char| is_id_separator(c) && c != '-')
        .unwrap_or(trimmed.len());
    let token = trimmed[..end].trim_end_matches('-');
    if is_uuid_str(token) || is_ses_id(token) {
        return Some(trimmed[token.len()..].trim_start_matches(is_id_separator));
    }
    None
}

fn is_id_placeholder(s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.is_empty() || is_uuid_str(trimmed) || is_ses_id(trimmed) {
        return true;
    }
    if let Some((prefix, id)) = trimmed.split_once(':') {
        if matches!(prefix.to_ascii_lowercase().as_str(), "sdk" | "ide")
            && !id.is_empty()
            && id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')
        {
            return true;
        }
    }
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    if parts.len() == 2 && is_hex_id(parts[1], 6, 32) {
        return matches!(
            parts[0].to_ascii_lowercase().as_str(),
            "antigravity" | "codex" | "claude" | "cursor" | "opencode" | "pi"
        );
    }
    parts.len() == 3
        && parts[0].eq_ignore_ascii_case("claude")
        && parts[1].eq_ignore_ascii_case("code")
        && is_hex_id(parts[2], 6, 32)
}

pub(super) fn strip_session_id_title(raw: &str) -> String {
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut cur = normalized.as_str();
    while let Some(rest) = strip_one_leading_id(cur) {
        cur = rest.trim();
    }
    if is_id_placeholder(cur) {
        String::new()
    } else {
        cur.chars().take(80).collect()
    }
}

fn tool_display_name(agent: &str) -> &str {
    match agent {
        "pi" => "Pi",
        "codex" => "Codex",
        "claude" => "Claude Code",
        "cursor" => "Cursor",
        "opencode" => "OpenCode",
        "antigravity" => "Antigravity",
        _ => agent,
    }
}

fn first_message_title(messages: &[Value]) -> String {
    for role_only_user in [true, false] {
        for m in messages {
            if role_only_user && m["role"].as_str() != Some("user") {
                continue;
            }
            if let Some(text) = m["text"].as_str() {
                let cleaned = strip_session_id_title(text);
                if !cleaned.is_empty() {
                    return cleaned;
                }
            }
        }
    }
    String::new()
}

pub(super) fn resolve_native_title(raw_title: &str, agent: &str, messages: &[Value]) -> String {
    let cleaned = strip_session_id_title(raw_title);
    if !cleaned.is_empty() {
        return cleaned;
    }
    let from_msg = first_message_title(messages);
    if !from_msg.is_empty() {
        return from_msg;
    }
    tool_display_name(agent).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebinds_project_when_only_st_dev_changed() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("swarm-rebind-{}", new_uuid()));
        fs::create_dir(&dir)?;
        let dir = dir.canonicalize()?;
        let live = directory_identity(&dir)?;
        let ino = live.rsplit(':').next().unwrap().to_owned();
        let birth = birth_ns(&fs::symlink_metadata(&dir)?);
        let project = |identity: String, birth| Project {
            id: new_uuid(),
            name: "p".into(),
            path: dir.to_string_lossy().into_owned(),
            identity,
            birth,
            pinned: false,
            removed: false,
        };
        let mut state = State::default();
        state.projects = vec![
            project(format!("1:{ino}"), None),
            project(format!("1:{ino}"), birth),
            project(format!("1:{}", ino.parse::<u64>()? + 1), None),
            project(format!("1:{ino}"), birth.map(|b| b + 1)),
        ];
        state.rebind_remounted_projects();
        let ids: Vec<_> = state.projects.iter().map(|p| p.identity == live).collect();
        fs::remove_dir(&dir)?;
        assert_eq!(ids, [true, true, false, false]);
        assert_eq!(state.projects[0].birth, birth);
        Ok(())
    }

    #[test]
    fn strips_session_id_prefixes_and_placeholders_without_corrupting_titles() {
        assert_eq!(
            strip_session_id_title(
                "codex:7bb5a48a-279b-4e1d-b0be-50fb8f15a884\n结合这个对话中的内容思考如何优化"
            ),
            "结合这个对话中的内容思考如何优化"
        );
        assert_eq!(strip_session_id_title("Antigravity 10576ac9"), "");
        assert_eq!(
            strip_session_id_title("7bb5a48a-279b-4e1d-b0be-50fb8f15a884"),
            ""
        );
        assert_eq!(strip_session_id_title("ses_abc123_def"), "");
        assert_eq!(
            strip_session_id_title("Antigravity 2026 年总结"),
            "Antigravity 2026 年总结"
        );
        assert_eq!(
            strip_session_id_title("排查 7bb5a48a-279b-4e1d-b0be-50fb8f15a884 失败原因"),
            "排查 7bb5a48a-279b-4e1d-b0be-50fb8f15a884 失败原因"
        );
        assert_eq!(
            resolve_native_title(
                "Antigravity 10576ac9",
                "antigravity",
                &[json!({"role": "user", "text": "/plan Lmemory 2.5.2 发布验收"})]
            ),
            "/plan Lmemory 2.5.2 发布验收"
        );
        assert_eq!(
            resolve_native_title("Antigravity 10576ac9", "antigravity", &[]),
            "Antigravity"
        );
    }

    #[test]
    fn normalize_native_titles_repairs_legacy_id_titles_from_history_and_keeps_renames() {
        let dir = std::env::temp_dir().join(format!("swarm-inbox-title-test-{}", new_uuid()));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let db = Connection::open_in_memory().unwrap();
        db.execute(
            "CREATE TABLE swarm_assets(id TEXT PRIMARY KEY, run_id TEXT, turn_id TEXT, kind TEXT, relative_key TEXT, seal_sha TEXT, state TEXT, proof_json TEXT, updated_ms INTEGER)",
            [],
        )
        .unwrap();
        let sid = new_uuid();
        let rel = format!("native-history/{sid}.json");
        let asset_path = resolve_private_asset_path(&dir, &rel).unwrap();
        let history = serde_json::to_vec(&json!([
            {"role": "user", "name": "我", "text": "/plan 核实 Lmemory 2.5.2 发布记录", "at": 1700000000000i64},
            {"role": "assistant", "name": "Antigravity", "text": "已核实", "at": 1700000001000i64}
        ]))
        .unwrap();
        write_private_file(&asset_path, &history).unwrap();
        db.execute(
            "INSERT INTO swarm_assets(id, kind, relative_key, seal_sha, state, proof_json, updated_ms) VALUES (?1, 'native_history', ?2, 'sha', 'live', '{}', 1)",
            params![format!("nh:{sid}"), rel],
        )
        .unwrap();

        let mut state = State {
            sessions: vec![
                Session {
                    id: sid.clone(),
                    title: "Antigravity 10576ac9".into(),
                    kind: "solo".into(),
                    target_id: "antigravity".into(),
                    native: Some(NativeSource {
                        agent: "antigravity".into(),
                        id: "10576ac9-7622-4ee9-81df-9f2e20f8da44".into(),
                        resume: true,
                        updated_at: 1700000001000,
                    }),
                    ..Session::default()
                },
                Session {
                    id: new_uuid(),
                    title: "codex:7bb5a48a-279b-4e1d-b0be-50fb8f15a884 结合对话优化工具".into(),
                    kind: "solo".into(),
                    target_id: "codex".into(),
                    native: Some(NativeSource {
                        agent: "codex".into(),
                        id: "01a2962d-2c41-7f51-8c0d-43d3c8b0acb0".into(),
                        resume: true,
                        updated_at: 1700000002000,
                    }),
                    ..Session::default()
                },
                Session {
                    id: new_uuid(),
                    title: "Antigravity 10576ac9".into(),
                    renamed: true,
                    kind: "solo".into(),
                    target_id: "antigravity".into(),
                    native: Some(NativeSource {
                        agent: "antigravity".into(),
                        id: "10576ac9-0000-0000-0000-000000000000".into(),
                        resume: true,
                        updated_at: 1700000003000,
                    }),
                    ..Session::default()
                },
            ],
            ..State::default()
        };

        state.normalize_native_titles(&dir, &db);
        assert_eq!(state.sessions[0].title, "/plan 核实 Lmemory 2.5.2 发布记录");
        assert_eq!(state.sessions[1].title, "结合对话优化工具");
        assert_eq!(state.sessions[2].title, "Antigravity 10576ac9");

        let _ = fs::remove_dir_all(&dir);
    }
}
