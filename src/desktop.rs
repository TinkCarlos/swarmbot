use crate::protocol::{
    BotSummaryView, CreateGroupReq, CreateGroupResp, ErrorBody, GroupView, ListGroupsReq,
    ListGroupsResp, MessageView, ReadSnapshotReq, ReadSnapshotResp, RunView, ShutdownReq,
    StopTurnReq, StopTurnResp, SubmitTurnReq, SubmitTurnResp, TurnSummaryView,
};
use crate::runtime;
use crate::storage::{self, ApiError, ApiResult};
use crate::{
    new_uuid, utf16_len, MAX_GROUP_MEMBERS, MAX_GROUP_NAME_UTF16, MAX_TEXT_UTF16, MAX_WATCH_SEQS,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const DAEMON_READY_TIMEOUT: Duration = Duration::from_secs(5);
const DAEMON_POLL_INTERVAL: Duration = Duration::from_millis(40);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOrigin {
    DaemonUds,
    ReadonlySqlite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionMode {
    IdleEmpty,
    DaemonConnected,
    ReadonlyOffline,
}

impl ConnectionMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::IdleEmpty => "空态",
            Self::DaemonConnected => "已连接",
            Self::ReadonlyOffline => "只读离线",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotApplyOutcome {
    Applied { should_snap_to_end: bool },
    IgnoredStaleEpoch,
    IgnoredGroupMismatch,
    IgnoredStaleRevision,
    IgnoredInvalidRevision,
}

#[derive(Debug, Clone, Default)]
pub struct DesktopClientConfig {
    pub data_dir: PathBuf,
    pub daemon_bin: Option<PathBuf>,
    pub allow_offline_stub: bool,
    pub offline_hold_until_finish: bool,
}

#[derive(Debug, Clone)]
pub struct DesktopClient {
    config: DesktopClientConfig,
    data_dir: PathBuf,
    launch_lock: Arc<Mutex<()>>,
    codex_bin: Option<PathBuf>,
}

impl DesktopClient {
    /// Validates configuration and data directory without creating directories, DBs, or processes.
    pub fn new(config: DesktopClientConfig) -> ApiResult<Self> {
        if config.offline_hold_until_finish && !config.allow_offline_stub {
            return Err(ApiError::new(
                "INVALID_CONFIG",
                "离线保持模式仅允许与 --allow-offline-stub 同时开启。",
            ));
        }
        let data_dir = storage::validate_data_dir(&config.data_dir)?;
        if let Some(ref bin) = config.daemon_bin {
            storage::reject_if_symlink(bin)?;
        }
        Ok(Self {
            config,
            data_dir,
            launch_lock: Arc::new(Mutex::new(())),
            codex_bin: None,
        })
    }

    pub fn with_codex(mut self, path: PathBuf) -> ApiResult<Self> {
        if !path.is_absolute() || self.config.offline_hold_until_finish {
            return Err(ApiError::new(
                "INVALID_CONFIG",
                "请提供 Codex 原生程序绝对路径，不能与离线保持模式合用。",
            ));
        }
        storage::require_isolated_root(&self.data_dir)?;
        self.codex_bin = Some(path);
        Ok(self)
    }

    pub fn codex_enabled(&self) -> bool {
        self.codex_bin.is_some()
    }

    fn check_mode(&self, ping: &Value) -> ApiResult<()> {
        if ping
            .get("codexEnabled")
            .map_or(!self.codex_enabled(), |v| v == self.codex_enabled())
        {
            return Ok(());
        }
        Err(ApiError::new(
            "EXECUTION_MODE_MISMATCH",
            "当前目录已有不同执行模式的守护进程，请核对启动方式或更换数据目录。",
        ))
    }

    pub fn codex_models(&self, bot: &str) -> ApiResult<Vec<String>> {
        self.ensure_daemon_running()?;
        let response: Value =
            self.call_uds_typed("Admin", &serde_json::json!({"action":"details","id":bot}))?;
        let details: crate::admin::BotDetails = serde_json::from_value(response["details"].clone())
            .map_err(|_| ApiError::new("INVALID_RESPONSE", "无法读取成员模型配置。"))?;
        let mut models = vec![details
            .model
            .unwrap_or_else(|| crate::agent::DEFAULT_MODEL.into())];
        for m in details
            .extra_models
            .into_iter()
            .filter(|m| m.agent == "codex")
            .filter_map(|m| m.model)
        {
            if !models.contains(&m) {
                models.push(m)
            }
        }
        Ok(models)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn db_exists(&self) -> bool {
        matches!(
            fs::symlink_metadata(self.data_dir.join("swarm.db")),
            Ok(meta) if meta.is_file()
        )
    }

    fn resolve_daemon_bin(&self) -> ApiResult<PathBuf> {
        let candidate = match &self.config.daemon_bin {
            Some(explicit) => explicit.clone(),
            None => {
                let exe = std::env::current_exe().map_err(|e| {
                    ApiError::new("DAEMON_UNAVAILABLE", format!("无法定位当前程序路径：{e}"))
                })?;
                let dir = exe.parent().ok_or_else(|| {
                    ApiError::new("DAEMON_UNAVAILABLE", "无法定位同级守护进程目录。")
                })?;
                dir.join("swarmbot")
            }
        };
        storage::reject_if_symlink(&candidate)?;
        let meta = fs::symlink_metadata(&candidate).map_err(|e| {
            ApiError::new(
                "DAEMON_UNAVAILABLE",
                format!("找不到同包执行进程 swarmbot：{e}"),
            )
        })?;
        if !meta.is_file() {
            return Err(ApiError::new(
                "DAEMON_UNAVAILABLE",
                "同包执行进程 swarmbot 不是普通可执行文件。",
            ));
        }
        Ok(candidate)
    }

    fn call_uds_typed<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        op: &str,
        req: &Req,
    ) -> ApiResult<Resp> {
        let body = serde_json::to_value(req)
            .map_err(|e| ApiError::new("INVALID_REQUEST", format!("请求序列化失败：{e}")))?;
        let val = runtime::call_uds(&self.data_dir, op, body)?;
        let ok = val.get("ok").and_then(Value::as_bool);
        if ok == Some(false) {
            let err: ErrorBody = serde_json::from_value(val)
                .map_err(|e| ApiError::new("INVALID_RESPONSE", format!("解析错误响应失败：{e}")))?;
            return Err(ApiError::new(static_error_code(&err.code), err.error));
        }
        if ok != Some(true) {
            return Err(ApiError::new(
                "INVALID_RESPONSE",
                "守护进程响应缺少 ok=true 字段。",
            ));
        }
        serde_json::from_value(val)
            .map_err(|e| ApiError::new("INVALID_RESPONSE", format!("解析响应结构失败：{e}")))
    }

    /// Reads groups and bot summaries via UDS first, falling back to readonly SQLite only on DAEMON_UNAVAILABLE.
    pub fn list_groups(&self) -> ApiResult<(ListGroupsResp, ReadOrigin)> {
        match self.call_uds_typed::<_, ListGroupsResp>("ListGroups", &ListGroupsReq {}) {
            Ok(resp) => Ok((resp, ReadOrigin::DaemonUds)),
            Err(err) if err.code == "DAEMON_UNAVAILABLE" => {
                let resp = storage::open_readonly_group_list(&self.data_dir)?;
                Ok((resp, ReadOrigin::ReadonlySqlite))
            }
            Err(err) => Err(err),
        }
    }

    /// Reads group snapshot via UDS first, falling back to readonly SQLite only on DAEMON_UNAVAILABLE.
    pub fn read_snapshot(
        &self,
        req: &ReadSnapshotReq,
    ) -> ApiResult<(ReadSnapshotResp, ReadOrigin)> {
        match self.call_uds_typed::<_, ReadSnapshotResp>("ReadSnapshot", req) {
            Ok(resp) => Ok((resp, ReadOrigin::DaemonUds)),
            Err(err) if err.code == "DAEMON_UNAVAILABLE" => {
                let resp = storage::open_readonly_snapshot(&self.data_dir, req)?;
                Ok((resp, ReadOrigin::ReadonlySqlite))
            }
            Err(err) => Err(err),
        }
    }

    /// Ensures the same-package daemon is running, detaching it via setsid so closing UI keeps it alive.
    pub fn ensure_daemon_running(&self) -> ApiResult<()> {
        let _guard = self.launch_lock.lock().expect("launch mutex poisoned");
        match self.call_uds_typed::<_, Value>("Ping", &ListGroupsReq {}) {
            Ok(ping) => return self.check_mode(&ping),
            Err(err) if err.code == "DAEMON_UNAVAILABLE" => {}
            Err(err) => return Err(err),
        }

        let bin = self.resolve_daemon_bin()?;
        let mut cmd = Command::new(&bin);
        cmd.arg("daemon").arg("--data-dir").arg(&self.data_dir);
        if let Some(path) = &self.codex_bin {
            cmd.arg("--codex-bin").arg(path);
        }
        if self.config.allow_offline_stub {
            cmd.arg("--allow-offline-stub");
            if self.config.offline_hold_until_finish {
                cmd.arg("--offline-hold-until-finish");
            }
        }
        cmd.env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Detach daemon into its own session so closing the UI window does not kill active turns.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().map_err(|e| {
            ApiError::new("DAEMON_UNAVAILABLE", format!("启动私有执行进程失败：{e}"))
        })?;

        let deadline = Instant::now() + DAEMON_READY_TIMEOUT;
        while Instant::now() < deadline {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(ApiError::new(
                    "DAEMON_UNAVAILABLE",
                    format!("私有执行进程提前退出（{status}）。"),
                ));
            }
            match self.call_uds_typed::<_, Value>("Ping", &ListGroupsReq {}) {
                Ok(ping) => {
                    thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return self.check_mode(&ping);
                }
                Err(err) if err.code == "DAEMON_UNAVAILABLE" => {
                    thread::sleep(DAEMON_POLL_INTERVAL);
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(err);
                }
            }
        }

        let _ = child.kill();
        let _ = child.wait();
        Err(ApiError::new(
            "DAEMON_UNAVAILABLE",
            "等待私有执行进程就绪超时。",
        ))
    }

    pub fn install_offline_team(&self) -> ApiResult<ListGroupsResp> {
        self.ensure_daemon_running()?;
        self.call_uds_typed::<_, Value>("InstallOfflineTeam", &ListGroupsReq {})?;
        self.call_uds_typed("ListGroups", &ListGroupsReq {})
    }

    pub fn history(&self, q: &storage::history::Page) -> ApiResult<storage::history::History> {
        match self.call_uds_typed("ReadHistory", q) {
            Err(e) if e.code == "DAEMON_UNAVAILABLE" => storage::history::read(&self.data_dir, q),
            r => r,
        }
    }

    pub fn mark_read(&self, q: &storage::history::ReadMarker) -> ApiResult<Value> {
        self.call_uds_typed("MarkRead", q)
    }

    pub fn connect_daemon(&self) -> ApiResult<ListGroupsResp> {
        self.ensure_daemon_running()?;
        self.call_uds_typed("ListGroups", &ListGroupsReq {})
    }

    pub fn attachment_group(&self, group_id: &str) -> ApiResult<storage::groups::GroupDetails> {
        storage::groups::read_for_attachment(&self.data_dir, group_id)
    }

    pub fn create_group(&self, req: &CreateGroupReq) -> ApiResult<CreateGroupResp> {
        self.ensure_daemon_running()?;
        self.call_uds_typed("CreateGroup", req)
    }

    pub fn submit_turn(&self, req: &SubmitTurnReq) -> ApiResult<SubmitTurnResp> {
        self.submit_via_uds("SubmitTurn", req)
    }

    pub fn submit_envelope(&self, envelope: &SubmitEnvelope) -> ApiResult<SubmitTurnResp> {
        match &envelope.operation {
            SubmitOperation::Chat => self.submit_turn(&envelope.request),
            SubmitOperation::Workspace{config_revision,paths,..}=> self.submit_via_uds("SubmitWorkspaceTurn",&serde_json::json!({
                "request":envelope.request, "configRevision":config_revision,
                "scope":{"paths":paths,"policy":{"write_scope_globs":paths,"forbidden_patterns":[],"objective_gates":[]}}
            })),
            SubmitOperation::Files {
                config_revision, ..
            } => self.submit_files(&envelope.request, config_revision),
        }
    }

    fn submit_via_uds(&self, op: &str, body: &impl Serialize) -> ApiResult<SubmitTurnResp> {
        // Startup failure is known not to have sent this request; losing the exchange is not.
        self.ensure_daemon_running()?;
        match self.call_uds_typed::<_, SubmitTurnResp>(op, body) {
            Ok(reply) if reply.accepted => Ok(reply),
            Ok(_) => Err(ApiError::new(
                "SUBMIT_OUTCOME_UNKNOWN",
                "未收到明确的受理回执。",
            )),
            Err(err)
                if matches!(
                    err.code,
                    "DAEMON_UNAVAILABLE" | "INVALID_RESPONSE" | "RESPONSE_TOO_LARGE"
                ) =>
            {
                Err(ApiError::new("SUBMIT_OUTCOME_UNKNOWN", err.message))
            }
            Err(err) => Err(err),
        }
    }

    pub fn artifact_target(&self, group: &str) -> ApiResult<(String, String)> {
        self.ensure_daemon_running()?;
        let result: Value = self.call_uds_typed(
            "ManageGroup",
            &serde_json::json!({"action":"get","groupId":group}),
        )?;
        let details = &result["group"];
        let path = details["form"]["workspaceDir"]
            .as_str()
            .ok_or_else(|| ApiError::new("NO_WORKSPACE", "请先在群管理中绑定交付目录。"))?;
        let revision = details["configRevision"]
            .as_str()
            .ok_or_else(|| ApiError::new("INVALID_RESPONSE", "群配置版本不可用。"))?;
        Ok((revision.to_owned(), path.to_owned()))
    }
    pub fn submit_files(&self, req: &SubmitTurnReq, revision: &str) -> ApiResult<SubmitTurnResp> {
        self.submit_via_uds(
            "SubmitArtifactTurn",
            &serde_json::json!({"request":req,"configRevision":revision}),
        )
    }

    pub fn stop_turn(&self, req: &StopTurnReq) -> ApiResult<StopTurnResp> {
        if !self.data_dir.join("stop.sock").try_exists().unwrap_or(true) {
            self.ensure_daemon_running()?;
        }
        self.call_uds_typed("StopTurn", req)
    }

    pub fn shutdown_daemon(&self) -> ApiResult<()> {
        let val = runtime::call_uds(
            &self.data_dir,
            "Shutdown",
            serde_json::to_value(ShutdownReq {})
                .map_err(|e| ApiError::new("INVALID_REQUEST", format!("请求编码失败：{e}")))?,
        )?;
        if val.get("ok").and_then(Value::as_bool) == Some(true) {
            return Ok(());
        }
        let err: ErrorBody = serde_json::from_value(val)
            .map_err(|e| ApiError::new("INVALID_RESPONSE", format!("解析停止响应失败：{e}")))?;
        Err(ApiError::new(static_error_code(&err.code), err.error))
    }
}

#[derive(Debug, Clone, Default)]
pub struct CreateGroupForm {
    pub open: bool,
    pub name: String,
    pub coordinator_bot_id: Option<String>,
    pub member_bot_ids: BTreeSet<String>,
    pub submitting: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitOperation {
    Chat,
    Workspace {
        config_revision: String,
        workspace_dir: String,
        paths: Vec<String>,
    },
    Files {
        config_revision: String,
        workspace_dir: String,
    },
}

#[derive(Debug, Clone)]
pub struct SubmitEnvelope {
    pub request: SubmitTurnReq,
    pub operation: SubmitOperation,
}

#[derive(Debug, Clone, Copy)]
enum SubmitPhase {
    Retryable,
    Sending {
        was_unknown: bool,
        discard_on_failure: bool,
    },
    Unknown,
}

#[derive(Debug, Clone)]
struct PendingSubmit {
    envelope: SubmitEnvelope,
    phase: SubmitPhase,
}

#[derive(Debug, Clone)]
pub struct DesktopState {
    pub connection_mode: ConnectionMode,
    pub groups: Vec<GroupView>,
    pub bots: Vec<BotSummaryView>,
    pub selected_group_id: Option<String>,
    pub view_epoch: u64,
    pub applied_revision: u64,
    pub last_read_seq: u64,
    pub latest_seq: u64,
    pub messages_by_seq: BTreeMap<i64, MessageView>,
    pub active_turns: Vec<TurnSummaryView>,
    pub recent_turns: Vec<TurnSummaryView>,
    pub selected_turn_id: Option<String>,
    pub selected_turn: Option<crate::protocol::SelectedTurnView>,
    pub at_tail: bool,
    pub content_overflows: bool,
    pub ime_preedit: Option<String>,
    draft_attachments: HashMap<String, Vec<crate::attachments::Attachment>>,
    pending_intents: HashMap<String, PendingSubmit>,
    pub stop_submitting_turn_ids: HashSet<String>,
    pub create_form: CreateGroupForm,
    pub status_banner: Option<String>,
}

impl Default for DesktopState {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopState {
    pub fn new() -> Self {
        Self {
            connection_mode: ConnectionMode::IdleEmpty,
            groups: Vec::new(),
            bots: Vec::new(),
            selected_group_id: None,
            view_epoch: 1,
            applied_revision: 0,
            last_read_seq: 0,
            latest_seq: 0,
            messages_by_seq: BTreeMap::new(),
            active_turns: Vec::new(),
            recent_turns: Vec::new(),
            selected_turn_id: None,
            selected_turn: None,
            at_tail: true,
            content_overflows: false,
            ime_preedit: None,
            draft_attachments: HashMap::new(),
            pending_intents: HashMap::new(),
            stop_submitting_turn_ids: HashSet::new(),
            create_form: CreateGroupForm::default(),
            status_banner: None,
        }
    }

    pub fn selected_group(&self) -> Option<&GroupView> {
        let gid = self.selected_group_id.as_deref()?;
        self.groups.iter().find(|g| g.id == gid)
    }

    pub fn select_group(&mut self, group_id: Option<String>) -> u64 {
        self.view_epoch += 1;
        if self.selected_pending_submit().is_some_and(|pending| {
            pending.envelope.operation == SubmitOperation::Chat
                && pending.envelope.request.attachments.is_none()
        }) {
            // Keep the old plain-draft key rotation on a known failure, not on a lost reply.
            self.discard_submit_key();
        }
        self.selected_group_id = group_id;
        self.ime_preedit = None;
        self.status_banner = None;
        self.applied_revision = 0;
        self.last_read_seq = 0;
        self.latest_seq = 0;
        self.messages_by_seq.clear();
        self.active_turns.clear();
        self.recent_turns.clear();
        self.selected_turn_id = None;
        self.selected_turn = None;
        self.at_tail = true;
        self.content_overflows = false;
        self.view_epoch
    }

    pub fn select_turn(&mut self, turn_id: Option<String>) -> u64 {
        self.view_epoch += 1;
        self.selected_turn_id = turn_id;
        if self
            .selected_turn
            .as_ref()
            .is_some_and(|st| Some(st.turn.id.as_str()) != self.selected_turn_id.as_deref())
        {
            self.selected_turn = None;
        }
        self.view_epoch
    }

    pub fn apply_group_list(
        &mut self,
        resp: ListGroupsResp,
        origin: ReadOrigin,
        db_exists: bool,
    ) -> bool {
        self.connection_mode = match origin {
            ReadOrigin::DaemonUds => ConnectionMode::DaemonConnected,
            ReadOrigin::ReadonlySqlite => {
                if db_exists {
                    ConnectionMode::ReadonlyOffline
                } else {
                    ConnectionMode::IdleEmpty
                }
            }
        };
        self.groups = resp.items;
        self.bots = resp.bots;

        let mut selection_changed = false;
        if let Some(ref current) = self.selected_group_id {
            if !self.groups.iter().any(|g| g.id == *current) {
                self.select_group(None);
                selection_changed = true;
            }
        }
        if self.selected_group_id.is_none() {
            if let Some(first) = self.groups.first() {
                self.select_group(Some(first.id.clone()));
                selection_changed = true;
            }
        }
        selection_changed
    }

    pub fn apply_snapshot(
        &mut self,
        epoch: u64,
        resp: ReadSnapshotResp,
        origin: ReadOrigin,
    ) -> SnapshotApplyOutcome {
        if epoch != self.view_epoch {
            return SnapshotApplyOutcome::IgnoredStaleEpoch;
        }
        if self.selected_group_id.as_deref() != Some(resp.group.id.as_str()) {
            return SnapshotApplyOutcome::IgnoredGroupMismatch;
        }
        let Ok(rev) = resp.revision.parse::<u64>() else {
            return SnapshotApplyOutcome::IgnoredInvalidRevision;
        };
        if rev < self.applied_revision {
            return SnapshotApplyOutcome::IgnoredStaleRevision;
        }

        self.connection_mode = match origin {
            ReadOrigin::DaemonUds => ConnectionMode::DaemonConnected,
            ReadOrigin::ReadonlySqlite => ConnectionMode::ReadonlyOffline,
        };
        self.applied_revision = rev;
        if let Ok(v) = resp.last_read_seq.parse::<u64>() {
            self.last_read_seq = v;
        }
        if let Ok(v) = resp.latest_seq.parse::<u64>() {
            self.latest_seq = v;
        }
        if let Some(existing) = self.groups.iter_mut().find(|g| g.id == resp.group.id) {
            *existing = resp.group.clone();
        }

        let mut content_changed = false;
        for msg in resp
            .watched_messages
            .into_iter()
            .chain(resp.recent_messages)
        {
            if let Ok(seq) = msg.seq.parse::<i64>() {
                content_changed |= self
                    .messages_by_seq
                    .get(&seq)
                    .is_none_or(|old| old.content_md != msg.content_md);
                self.messages_by_seq.insert(seq, msg);
            }
        }
        let should_snap_to_end = self.at_tail && content_changed;

        self.active_turns = resp.active_turns;
        self.recent_turns = resp.recent_turns;
        if let Some(ref st) = resp.selected_turn {
            if matches!(
                st.turn.status.as_str(),
                "stopping" | "stopped" | "completed" | "partial" | "failed"
            ) {
                self.stop_submitting_turn_ids.remove(&st.turn.id);
            }
        }
        for turn in self.active_turns.iter().chain(self.recent_turns.iter()) {
            if matches!(
                turn.status.as_str(),
                "stopping" | "stopped" | "completed" | "partial" | "failed"
            ) {
                self.stop_submitting_turn_ids.remove(&turn.id);
            }
        }
        if self.selected_turn_id.as_deref()
            == resp.selected_turn.as_ref().map(|st| st.turn.id.as_str())
        {
            self.selected_turn = resp.selected_turn;
        } else if self.selected_turn_id.is_none() {
            self.selected_turn = None;
        }

        SnapshotApplyOutcome::Applied { should_snap_to_end }
    }

    pub fn watch_seqs_for_request(&self) -> Vec<String> {
        let mut chosen = BTreeSet::new();
        for (&seq, msg) in self.messages_by_seq.iter().rev() {
            if msg.msg_kind == "progress" {
                chosen.insert(seq);
                if chosen.len() >= MAX_WATCH_SEQS {
                    break;
                }
            }
        }
        if chosen.len() < MAX_WATCH_SEQS {
            for &seq in self.messages_by_seq.keys().rev() {
                chosen.insert(seq);
                if chosen.len() >= MAX_WATCH_SEQS {
                    break;
                }
            }
        }
        chosen.into_iter().map(|s| s.to_string()).collect()
    }

    pub fn merged_turns(&self) -> Vec<TurnSummaryView> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for t in self.active_turns.iter().chain(self.recent_turns.iter()) {
            if seen.insert(t.id.clone()) {
                out.push(t.clone());
            }
        }
        out
    }

    pub fn selected_turn_summary(&self) -> Option<&TurnSummaryView> {
        let tid = self.selected_turn_id.as_deref()?;
        if let Some(ref st) = self.selected_turn {
            if st.turn.id == tid {
                return Some(&st.turn);
            }
        }
        self.active_turns
            .iter()
            .chain(self.recent_turns.iter())
            .find(|t| t.id == tid)
    }

    pub fn has_in_flight_turns(&self) -> bool {
        !self.active_turns.is_empty() || !self.stop_submitting_turn_ids.is_empty()
    }

    pub fn on_scroll(&mut self, content_height: f32, viewport_height: f32, offset_y: f32) {
        self.content_overflows = content_height - viewport_height > 2.0;
        self.at_tail =
            !self.content_overflows || (content_height - viewport_height - offset_y <= 2.0);
    }

    pub fn should_show_jump_to_bottom(&self) -> bool {
        self.content_overflows && !self.at_tail
    }

    pub fn on_ime_preedit(&mut self, text: &str) {
        if text.is_empty() {
            self.ime_preedit = None;
        } else {
            self.ime_preedit = Some(text.to_owned());
        }
    }

    pub fn on_ime_commit(&mut self, _text: &str) {
        self.ime_preedit = None;
    }

    pub fn on_ime_closed(&mut self) {
        self.ime_preedit = None;
    }

    pub fn is_composing(&self) -> bool {
        self.ime_preedit.as_deref().is_some_and(|s| !s.is_empty())
    }

    pub fn on_draft_changed(&mut self, new_draft: &str) {
        if self
            .selected_pending_submit()
            .is_some_and(|pending| pending.envelope.request.text != new_draft)
        {
            self.discard_submit_key();
        }
    }

    pub fn draft_attachments(&self) -> &[crate::attachments::Attachment] {
        self.selected_group_id
            .as_ref()
            .and_then(|id| self.draft_attachments.get(id))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub fn add_attachment(&mut self, item: crate::attachments::Attachment) -> ApiResult<()> {
        item.validate()?;
        let group = self
            .selected_group_id
            .as_ref()
            .filter(|_| !self.composer_locked())
            .ok_or_else(|| ApiError::new("INVALID_ATTACHMENT", "请先选择群组并处理上一次发送。"))?;
        let items = self.draft_attachments.entry(group.clone()).or_default();
        if items.len() >= crate::attachments::MAX_ATTACHMENTS {
            return Err(ApiError::new(
                "INVALID_ATTACHMENT",
                format!("每条消息最多 {} 个附件。", crate::attachments::MAX_ATTACHMENTS),
            ));
        }
        items.push(item);
        self.discard_submit_key();
        Ok(())
    }

    pub fn remove_attachment(&mut self, index: usize) {
        if self.composer_locked() {
            return;
        }
        if let Some(group) = &self.selected_group_id {
            if let Some(items) = self
                .draft_attachments
                .get_mut(group)
                .filter(|items| index < items.len())
            {
                items.remove(index);
                self.discard_submit_key();
            }
        }
    }

    pub fn discard_submit_key(&mut self) {
        if let Some(group) = &self.selected_group_id {
            if let Some(pending) = self.pending_intents.get_mut(group) {
                match &mut pending.phase {
                    SubmitPhase::Retryable => {
                        self.pending_intents.remove(group);
                    }
                    SubmitPhase::Sending {
                        discard_on_failure, ..
                    } => *discard_on_failure = true,
                    SubmitPhase::Unknown => {}
                }
            }
        }
    }

    fn selected_pending_submit(&self) -> Option<&PendingSubmit> {
        self.pending_intents.get(self.selected_group_id.as_ref()?)
    }

    pub fn is_submitting(&self) -> bool {
        self.selected_pending_submit()
            .is_some_and(|pending| matches!(pending.phase, SubmitPhase::Sending { .. }))
    }

    pub fn unresolved_submission(&self) -> Option<&SubmitEnvelope> {
        self.selected_pending_submit()
            .filter(|p| {
                matches!(
                    p.phase,
                    SubmitPhase::Unknown
                        | SubmitPhase::Sending {
                            was_unknown: true,
                            ..
                        }
                )
            })
            .map(|p| &p.envelope)
    }

    pub fn composer_locked(&self) -> bool {
        self.is_submitting() || self.unresolved_submission().is_some()
    }

    /// Only call after the user explicitly accepts the risk of duplicating an unknown submission.
    pub fn confirm_new_submission(&mut self) -> bool {
        if self.is_submitting() || self.is_composing() || self.unresolved_submission().is_none() {
            return false;
        }
        if let Some(group) = &self.selected_group_id {
            self.pending_intents.remove(group);
        }
        true
    }

    pub fn can_submit(&self, draft: &str) -> bool {
        self.selected_group_id.is_some()
            && !self.is_submitting()
            && !self.is_composing()
            && (self.unresolved_submission().is_some()
                || ((!draft.trim().is_empty() || !self.draft_attachments().is_empty())
                    && utf16_len(draft) <= MAX_TEXT_UTF16))
    }

    pub fn prepare_submit(&mut self, draft: &str) -> Result<SubmitTurnReq, String> {
        self.prepare_submit_with_comparison(draft, None)
    }

    pub fn prepare_submit_with_comparison(
        &mut self,
        draft: &str,
        comparison: Option<Value>,
    ) -> Result<SubmitTurnReq, String> {
        if self
            .unresolved_submission()
            .is_some_and(|pending| pending.operation != SubmitOperation::Chat)
        {
            return Err("上一条交付结果待核实，须按原发送方式重试。".into());
        }
        self.prepare_submission(draft, comparison, SubmitOperation::Chat)
            .map(|envelope| envelope.request)
    }

    pub fn prepare_submission(
        &mut self,
        draft: &str,
        comparison: Option<Value>,
        operation: SubmitOperation,
    ) -> Result<SubmitEnvelope, String> {
        if self.is_composing() {
            return Err("输入法组字尚未完成。".into());
        }
        let Some(group_id) = self.selected_group_id.clone() else {
            return Err("请先选择或创建群组。".into());
        };
        if let Some(pending) = self.pending_intents.get_mut(&group_id) {
            match pending.phase {
                SubmitPhase::Sending { .. } => return Err("正在发送消息，请稍候。".into()),
                SubmitPhase::Unknown => {
                    pending.phase = SubmitPhase::Sending {
                        was_unknown: true,
                        discard_on_failure: false,
                    };
                    return Ok(pending.envelope.clone());
                }
                SubmitPhase::Retryable => {}
            }
        }
        if draft.trim().is_empty() && self.draft_attachments().is_empty() {
            return Err("消息正文和附件至少需要一项。".into());
        }
        if utf16_len(draft) > MAX_TEXT_UTF16 {
            return Err("消息正文超过 32768 字符上限。".into());
        }

        let items = self.draft_attachments();
        let attachments = (!items.is_empty()).then(|| serde_json::json!(items));
        let client_message_id = self
            .pending_intents
            .get(&group_id)
            .filter(|pending| {
                let request = &pending.envelope.request;
                pending.envelope.operation == operation
                    && request.text == draft
                    && request.attachments == attachments
                    && request.comparison == comparison
            })
            .map_or_else(new_uuid, |pending| {
                pending.envelope.request.client_message_id.clone()
            });
        let envelope = SubmitEnvelope {
            request: SubmitTurnReq {
                group_id: group_id.clone(),
                client_message_id,
                text: draft.to_owned(),
                mentions: None,
                attachments,
                comparison,
            },
            operation,
        };
        self.pending_intents.insert(
            group_id,
            PendingSubmit {
                envelope: envelope.clone(),
                phase: SubmitPhase::Sending {
                    was_unknown: false,
                    discard_on_failure: false,
                },
            },
        );
        Ok(envelope)
    }

    pub fn on_submit_success(&mut self, group_id: &str, epoch: u64, resp: &SubmitTurnResp) {
        self.pending_intents.remove(group_id);
        self.draft_attachments.remove(group_id);
        if epoch == self.view_epoch && self.selected_group_id.as_deref() == Some(group_id) {
            self.connection_mode = ConnectionMode::DaemonConnected;
            self.select_turn(Some(resp.turn_id.clone()));
        }
    }

    pub fn on_submit_error(&mut self, group_id: &str, err: &ApiError) {
        if let Some(pending) = self.pending_intents.get_mut(group_id) {
            if let SubmitPhase::Sending {
                was_unknown,
                discard_on_failure,
            } = pending.phase
            {
                if was_unknown
                    || matches!(err.code, "SUBMIT_OUTCOME_UNKNOWN" | "BACKGROUND_TASK_LOST")
                {
                    pending.phase = SubmitPhase::Unknown;
                } else if discard_on_failure || err.code == "IDEMPOTENCY_CONFLICT" {
                    self.pending_intents.remove(group_id);
                } else {
                    pending.phase = SubmitPhase::Retryable;
                }
            }
        }
        if self.selected_group_id.as_deref() == Some(group_id) {
            self.status_banner = Some(err.message.clone());
        }
    }

    pub fn can_stop_selected_turn(&self) -> bool {
        let Some(turn) = self.selected_turn_summary() else {
            return false;
        };
        !self.stop_submitting_turn_ids.contains(&turn.id) && is_turn_stoppable(&turn.status)
    }

    pub fn begin_stop_selected_turn(&mut self) -> Result<StopTurnReq, String> {
        let Some(group_id) = self.selected_group_id.clone() else {
            return Err("请先选择群组。".into());
        };
        let Some(turn) = self.selected_turn_summary().cloned() else {
            return Err("请先选中一个运行轮次。".into());
        };
        if self.stop_submitting_turn_ids.contains(&turn.id) {
            return Err("该轮次正在提交停止请求。".into());
        }
        if !is_turn_stoppable(&turn.status) {
            return Err("当前轮次状态不支持停止。".into());
        }
        self.stop_submitting_turn_ids.insert(turn.id.clone());
        Ok(StopTurnReq {
            group_id,
            turn_id: turn.id,
        })
    }

    pub fn on_stop_ack(&mut self, group_id: &str, epoch: u64, resp: &StopTurnResp) {
        self.stop_submitting_turn_ids.remove(&resp.turn_id);
        if epoch != self.view_epoch || self.selected_group_id.as_deref() != Some(group_id) {
            return;
        }
        let Ok(rev) = resp.revision.parse::<u64>() else {
            return;
        };
        if rev < self.applied_revision {
            return;
        }
        self.applied_revision = rev;
        self.connection_mode = ConnectionMode::DaemonConnected;
        for turn in self
            .active_turns
            .iter_mut()
            .chain(self.recent_turns.iter_mut())
        {
            if turn.id == resp.turn_id {
                turn.status = resp.status.clone();
                turn.stop_id = resp.stop_id.clone();
                turn.cancel_epoch = resp.cancel_epoch;
            }
        }
        if let Some(ref mut st) = self.selected_turn {
            if st.turn.id == resp.turn_id {
                st.turn.status = resp.status.clone();
                st.turn.stop_id = resp.stop_id.clone();
                st.turn.cancel_epoch = resp.cancel_epoch;
            }
        }
    }

    pub fn on_stop_error(&mut self, turn_id: &str, err: &ApiError) {
        self.stop_submitting_turn_ids.remove(turn_id);
        if self.selected_turn_id.as_deref() != Some(turn_id) {
            return;
        }
        self.status_banner = Some(if err.code == "STOP_OUTCOME_UNKNOWN" {
            format!("停止结果待核实：{}", err.message)
        } else {
            err.message.clone()
        });
    }

    pub fn display_sender_name<'a>(&'a self, msg: &'a MessageView) -> &'a str {
        if let Some(bot_id) = msg.sender_bot_id.as_deref() {
            if msg.sender_name == bot_id {
                if let Some(bot) = self.bots.iter().find(|b| b.id == bot_id) {
                    return &bot.name;
                }
            }
        }
        &msg.sender_name
    }

    pub fn open_create_form(&mut self) {
        self.create_form.open = true;
        self.status_banner = None;
    }

    pub fn cancel_create_form(&mut self) {
        self.create_form = CreateGroupForm::default();
    }

    pub fn set_create_name(&mut self, name: String) {
        self.create_form.name = name;
    }

    pub fn select_create_coordinator(&mut self, bot_id: String) {
        self.create_form.member_bot_ids.remove(&bot_id);
        self.create_form.coordinator_bot_id = Some(bot_id);
    }

    pub fn toggle_create_member(&mut self, bot_id: String) {
        if self.create_form.coordinator_bot_id.as_deref() == Some(bot_id.as_str()) {
            self.status_banner = Some("群主不能同时列入专职成员。".into());
            return;
        }
        if !self.create_form.member_bot_ids.remove(&bot_id) {
            self.create_form.member_bot_ids.insert(bot_id);
        }
    }

    pub fn prepare_create_group(&mut self) -> Result<CreateGroupReq, String> {
        if self.create_form.submitting {
            return Err("正在创建群组，请稍候。".into());
        }
        let trimmed = self.create_form.name.trim();
        let len = utf16_len(trimmed);
        if len == 0 || len > MAX_GROUP_NAME_UTF16 {
            return Err("群名称去首尾空白后须为 1..80 字符。".into());
        }
        let Some(coord_id) = self.create_form.coordinator_bot_id.clone() else {
            return Err("请选择 1 位群主 Bot。".into());
        };
        let enabled_ids: HashSet<&str> = self
            .bots
            .iter()
            .filter(|b| b.enabled)
            .map(|b| b.id.as_str())
            .collect();
        if !enabled_ids.contains(coord_id.as_str()) {
            return Err("所选群主 Bot 不存在或未启用。".into());
        }
        if self.create_form.member_bot_ids.is_empty()
            || self.create_form.member_bot_ids.len() > MAX_GROUP_MEMBERS
        {
            return Err("专职成员数量须为 1..20。".into());
        }
        let mut member_bot_ids: Vec<String> = self
            .bots
            .iter()
            .filter(|b| self.create_form.member_bot_ids.contains(&b.id))
            .map(|b| b.id.clone())
            .collect();
        if member_bot_ids.len() != self.create_form.member_bot_ids.len() {
            member_bot_ids = self.create_form.member_bot_ids.iter().cloned().collect();
        }
        for mid in &member_bot_ids {
            if *mid == coord_id {
                return Err("群主不能同时列入专职成员。".into());
            }
            if !enabled_ids.contains(mid.as_str()) {
                return Err(format!("成员 Bot 不存在或未启用：{mid}"));
            }
        }
        self.create_form.submitting = true;
        Ok(CreateGroupReq {
            name: trimmed.to_owned(),
            coordinator_bot_id: coord_id,
            member_bot_ids,
            workspace_ref: None,
            default_multi_model_enabled: Some(false),
        })
    }

    pub fn on_create_group_error(&mut self, err: &ApiError) {
        self.create_form.submitting = false;
        self.status_banner = Some(err.message.clone());
    }

    pub fn on_create_group_success(&mut self, resp: &CreateGroupResp) {
        self.create_form = CreateGroupForm::default();
        self.connection_mode = ConnectionMode::DaemonConnected;
        if !self.groups.iter().any(|g| g.id == resp.group.id) {
            self.groups.insert(0, resp.group.clone());
        }
        self.select_group(Some(resp.group.id.clone()));
    }
}

pub fn is_turn_stoppable(status: &str) -> bool {
    matches!(
        status,
        "pending" | "planning" | "running" | "verifying" | "recovering" | "waiting_user"
    )
}

pub fn turn_status_label(turn: &TurnSummaryView, submitting_stop: bool) -> &'static str {
    if submitting_stop {
        return "正在提交停止";
    }
    match turn.status.as_str() {
        "pending" => "已受理排队",
        "planning" => "规划中",
        "running" | "verifying" | "recovering" => "执行中",
        "stopping" => {
            if turn.error_code.as_deref() == Some("OUTCOME_UNKNOWN") {
                "停止结果待核实"
            } else {
                "正在停止"
            }
        }
        "stopped" => "已手动停止",
        "waiting_user" => match turn.error_code.as_deref() {
            Some("OUTCOME_UNKNOWN") => "待核实",
            Some("COMPARISON_PLAN_MISSING") => "缺少有效对比计划",
            Some("PLAN_INVALID") => "计划无效（待处理）",
            _ => "待确认",
        },
        "completed" => "已完成",
        "partial" => "部分完成",
        "failed" => "执行失败",
        _ => "状态未知",
    }
}

pub fn run_status_label(run: &RunView, turn: &TurnSummaryView) -> (&'static str, Option<String>) {
    let stopped_context =
        turn.stop_id.is_some() || matches!(turn.status.as_str(), "stopping" | "stopped");
    let drain_note = run
        .drain_receipt
        .as_ref()
        .map(|d| match d.verdict.as_str() {
            "never_started" => "出清：未启动已撤销",
            "tree_exited" => "出清：进程树已退出",
            _ => "出清：待核实",
        });

    if let Some(ref receipt) = run.terminal_receipt {
        let stop_label = if turn.status == "stopped"
            && run
                .drain_receipt
                .as_ref()
                .is_some_and(|d| matches!(d.verdict.as_str(), "tree_exited" | "never_started"))
        {
            "已手动停止"
        } else if turn.error_code.as_deref() == Some("OUTCOME_UNKNOWN") || turn.status == "stopped"
        {
            "停止结果待核实"
        } else {
            "正在停止"
        };
        return match receipt.status.as_str() {
            "completed" => ("已完成", drain_note.map(str::to_owned)),
            "cancelled" => (
                stop_label,
                Some(match drain_note {
                    Some(drain) => format!("取消诊断：{}（{drain}）", receipt.reason_code),
                    None => format!("取消诊断：{}", receipt.reason_code),
                }),
            ),
            "failed" if stopped_context => (
                stop_label,
                Some(format!("停止后退出诊断：{}", receipt.reason_code)),
            ),
            "failed" => (
                "执行失败",
                Some(format!("失败原因：{}", receipt.reason_code)),
            ),
            _ => ("待核实", drain_note.map(str::to_owned)),
        };
    }

    match run.drain_receipt.as_ref().map(|d| d.verdict.as_str()) {
        Some("never_started") => ("未启动已撤销", None),
        Some("tree_exited") => ("待核实（进程树已退出）", None),
        _ if stopped_context => ("正在停止", None),
        _ => match run.process_stage.as_deref() {
            Some("accepted") => ("执行中", None),
            Some("guard_registered") | Some("claimed") => ("准备启动", None),
            _ => ("待核实", None),
        },
    }
}

fn static_error_code(code: &str) -> &'static str {
    match code {
        "AMBIGUOUS_MENTION" => "AMBIGUOUS_MENTION",
        "BOTS_CONFIG_INVALID" => "BOTS_CONFIG_INVALID",
        "BOTS_CONFIG_MISSING" => "BOTS_CONFIG_MISSING",
        "BUSY" => "BUSY",
        "EXECUTION_DISABLED" => "EXECUTION_DISABLED",
        "CAPABILITY_NOT_ENABLED" => "CAPABILITY_NOT_ENABLED",
        "DAEMON_UNAVAILABLE" => "DAEMON_UNAVAILABLE",
        "EMPTY_MESSAGE" => "EMPTY_MESSAGE",
        "EXECUTION_GUARD_UNAVAILABLE" => "EXECUTION_GUARD_UNAVAILABLE",
        "FORBIDDEN" => "FORBIDDEN",
        "FORBIDDEN_SYMLINK" => "FORBIDDEN_SYMLINK",
        "GROUP_LIMIT" => "GROUP_LIMIT",
        "IDEMPOTENCY_CONFLICT" => "IDEMPOTENCY_CONFLICT",
        "INTERNAL_ERROR" => "INTERNAL_ERROR",
        "INVALID_ATTACHMENT" => "INVALID_ATTACHMENT",
        "INVALID_BOT" => "INVALID_BOT",
        "INVALID_CLIENT_MESSAGE_ID" => "INVALID_CLIENT_MESSAGE_ID",
        "INVALID_CONFIG" => "INVALID_CONFIG",
        "INVALID_DATA_DIR" => "INVALID_DATA_DIR",
        "INVALID_FRAME" => "INVALID_FRAME",
        "INVALID_GROUP_NAME" => "INVALID_GROUP_NAME",
        "INVALID_LIMIT" => "INVALID_LIMIT",
        "INVALID_MEMBERS" => "INVALID_MEMBERS",
        "INVALID_MENTION" => "INVALID_MENTION",
        "INVALID_REQUEST" => "INVALID_REQUEST",
        "INVALID_RESPONSE" => "INVALID_RESPONSE",
        "INVALID_WATCH_SEQS" => "INVALID_WATCH_SEQS",
        "MESSAGE_TOO_LONG" => "MESSAGE_TOO_LONG",
        "NOT_FOUND" => "NOT_FOUND",
        "OS_IDENTITY_ERROR" => "OS_IDENTITY_ERROR",
        "PERMIT_DENIED_BY_FENCE" => "PERMIT_DENIED_BY_FENCE",
        "POLICY_REVOKED" => "POLICY_REVOKED",
        "PROTECTED_PATH_FORBIDDEN" => "PROTECTED_PATH_FORBIDDEN",
        "RESPONSE_TOO_LARGE" => "RESPONSE_TOO_LARGE",
        "SCHEMA_MISMATCH" => "SCHEMA_MISMATCH",
        "SCHEMA_VERSION_UNSUPPORTED" => "SCHEMA_VERSION_UNSUPPORTED",
        "STATE_CONFLICT" => "STATE_CONFLICT",
        "STOP_OUTCOME_UNKNOWN" => "STOP_OUTCOME_UNKNOWN",
        "STORAGE_BUSY" => "STORAGE_BUSY",
        "STORAGE_UNAVAILABLE" => "STORAGE_UNAVAILABLE",
        "UNKNOWN_OP" => "UNKNOWN_OP",
        "UNSUPPORTED_PROTOCOL_VERSION" => "UNSUPPORTED_PROTOCOL_VERSION",
        "WRITER_LOCK_HELD" => "WRITER_LOCK_HELD",
        "COMPARISON_PLAN_MISSING" => "COMPARISON_PLAN_MISSING",
        "COMPARISON_TASK_CONFLICT" => "COMPARISON_TASK_CONFLICT",
        "COMPARISON_TARGET_INVALID" => "COMPARISON_TARGET_INVALID",
        "WORKSPACE_UNKNOWN" => "WORKSPACE_UNKNOWN",
        "NO_WORKSPACE" => "NO_WORKSPACE",
        "DESTINATION_EXISTS" => "DESTINATION_EXISTS",
        "STALE_PREVIEW" => "STALE_PREVIEW",
        "DELIVERY_NOT_CONFIRMED" => "DELIVERY_NOT_CONFIRMED",
        "AUDIT_FAILED" => "AUDIT_FAILED",
        "IM_DISABLED" => "IM_DISABLED",
        _ => "DAEMON_ERROR",
    }
}
