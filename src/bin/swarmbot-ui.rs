#[path = "panels/access.rs"]
mod access;
#[path = "panels/admin.rs"]
mod admin;
#[path = "panels/attachments.rs"]
mod attachment_panel;
#[path = "panels/graph.rs"]
mod graph;
#[path = "panels/groups.rs"]
mod groups;
#[path = "panels/icons.rs"]
mod icons;
#[path = "panels/local_tools.rs"]
mod local_tools;
#[path = "panels/ui.rs"]
mod ui;
use icons::Icon;
use ui::HEADING;
#[path = "panels/personal_picker.rs"]
mod native_picker;
#[path = "panels/personal.rs"]
mod personal;
#[path = "panels/settings.rs"]
mod settings;
#[path = "panels/shell.rs"]
mod shell;
#[path = "panels/turn_tools.rs"]
mod turn_tools;
use shell::Read;
use turn_tools::Action as TurnAction;
#[derive(Default, Copy, Clone, PartialEq, Eq)]
enum Panel {
    #[default]
    Chat,
    Admin,
    LocalTools,
    Groups,
    Settings,
    Personal,
    Access,
}

use iced::futures::channel::{mpsc, oneshot};
use iced::futures::Stream;
use iced::keyboard::{self, key::Named, Key};
use iced::widget::{
    button, column, container, operation, row, rule, scrollable, text, text_editor,
};
use iced::{window, Element, Fill, Font, Point, Size, Subscription, Task};
use std::collections::HashMap;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use swarmbot::desktop::{
    run_status_label, turn_status_label, DesktopClient, DesktopClientConfig, DesktopState,
    ReadOrigin, SnapshotApplyOutcome, SubmitOperation,
};
use swarmbot::protocol::{
    ListGroupsResp, ReadSnapshotReq, ReadSnapshotResp, StopTurnResp, SubmitTurnResp,
};
use swarmbot::storage::{self, ApiError, ApiResult};

const HISTORY: &str = "history";
const COMPOSER: &str = "composer";

struct CliOptions {
    client_config: DesktopClientConfig,
    codex_bin: Option<PathBuf>,
    verify_log: Option<PathBuf>,
    window_pos: Option<Point>,
}

#[derive(Clone)]
struct VerifyLog {
    file: Arc<Mutex<File>>,
}

impl VerifyLog {
    fn open(raw_path: &Path, resolved_data_dir: &Path) -> Result<Self, String> {
        if !raw_path.is_absolute() {
            return Err("--verify-log 必须为绝对路径。".into());
        }
        let parent = raw_path
            .parent()
            .ok_or_else(|| "--verify-log 缺少父目录。".to_owned())?;
        let resolved_parent = storage::validate_data_dir(parent).map_err(|e| e.message)?;
        storage::reject_if_symlink(raw_path).map_err(|e| e.message)?;
        let file_name = raw_path
            .file_name()
            .ok_or_else(|| "--verify-log 缺少文件名。".to_owned())?;
        let candidate = resolved_parent.join(file_name);
        if candidate == resolved_data_dir || candidate.starts_with(resolved_data_dir) {
            return Err("--verify-log 不得置于 --data-dir 目录内。".into());
        }
        fs::create_dir_all(&resolved_parent).map_err(|e| format!("创建验证日志目录失败：{e}"))?;
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&candidate)
            .map_err(|e| format!("打开验证日志失败：{e}"))?;
        Ok(Self {
            file: Arc::new(Mutex::new(file)),
        })
    }

    fn record(&self, event: &str, detail: &str) {
        let escaped = detail
            .replace('\\', "\\\\")
            .replace('\r', "\\r")
            .replace('\n', "\\n");
        let mut guard = self.file.lock().expect("verification log mutex poisoned");
        if let Err(e) = writeln!(guard, "{event}\t{escaped}") {
            eprintln!("写入验证日志失败：{e}");
        }
    }
}

fn parse_cli_args() -> Result<CliOptions, String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut data_dir: Option<PathBuf> = None;
    let mut verify_log: Option<PathBuf> = None;
    let mut codex_bin = None;
    let mut allow_offline_stub = false;
    let mut offline_hold_until_finish = false;
    let mut window_pos: Option<Point> = None;

    let mut idx = 0;
    while idx < args.len() {
        let arg = &args[idx];
        if arg.starts_with("-psn_") {
            idx += 1;
            continue;
        }
        match arg.as_str() {
            "--data-dir" => {
                idx += 1;
                let val = args
                    .get(idx)
                    .ok_or_else(|| "缺少 --data-dir 参数值。".to_owned())?;
                let path = PathBuf::from(val);
                if !path.is_absolute() {
                    return Err("--data-dir 必须为绝对路径。".into());
                }
                data_dir = Some(path);
            }
            "--codex-bin" => {
                idx += 1;
                codex_bin = Some(PathBuf::from(
                    args.get(idx).ok_or("缺少 Codex 原生程序绝对路径。")?,
                ));
            }
            "--verify-log" => {
                idx += 1;
                let val = args
                    .get(idx)
                    .ok_or_else(|| "缺少 --verify-log 参数值。".to_owned())?;
                verify_log = Some(PathBuf::from(val));
            }
            "--window-pos" => {
                idx += 1;
                let val = args
                    .get(idx)
                    .ok_or_else(|| "缺少 --window-pos 参数值。".to_owned())?;
                let (xs, ys) = val
                    .split_once(',')
                    .ok_or_else(|| "--window-pos 格式须为 <x>,<y>。".to_owned())?;
                let x: f32 = xs
                    .trim()
                    .parse()
                    .map_err(|_| "--window-pos X 坐标无效。".to_owned())?;
                let y: f32 = ys
                    .trim()
                    .parse()
                    .map_err(|_| "--window-pos Y 坐标无效。".to_owned())?;
                if !x.is_finite() || !y.is_finite() {
                    return Err("--window-pos 坐标须为有限数值。".to_owned());
                }
                window_pos = Some(Point::new(x, y));
            }
            "--allow-offline-stub" => allow_offline_stub = true,
            "--offline-hold-until-finish" => offline_hold_until_finish = true,
            other => return Err(format!("未支持的启动参数：{other}")),
        }
        idx += 1;
    }

    let data_dir = match data_dir {
        Some(dir) => dir,
        None if codex_bin.is_some() => return Err("启用真实执行须显式指定独立 --data-dir。".into()),
        None => {
            allow_offline_stub = true;
            env::home_dir()
                .ok_or("无法定位当前用户主目录。")?
                .join("Library/Application Support/SwarmBot")
        }
    };
    Ok(CliOptions {
        codex_bin,
        client_config: DesktopClientConfig {
            data_dir,
            daemon_bin: None,
            allow_offline_stub,
            offline_hold_until_finish,
        },
        verify_log,
        window_pos,
    })
}

fn run_blocking<T: Send + 'static>(
    work: impl FnOnce() -> ApiResult<T> + Send + 'static,
) -> Task<ApiResult<T>> {
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    Task::future(async move {
        rx.await.unwrap_or_else(|_| {
            Err(ApiError::new(
                "BACKGROUND_TASK_LOST",
                "后台任务通道异常关闭。",
            ))
        })
    })
}

fn change_stream(key: &(PathBuf, String)) -> impl Stream<Item = Message> {
    let (dir, group) = key.clone();
    iced::stream::channel(2, move |mut tx: mpsc::Sender<Message>| async move {
        std::thread::spawn(move || {
            let mut cursor = String::new();
            while !tx.is_closed() {
                let reply = swarmbot::runtime::call_uds(
                    &dir,
                    "WaitDirty",
                    serde_json::json!({"groupId":group,"revision":cursor}),
                );
                let Ok(body) = reply else {
                    let _ = tx.try_send(Message::RefreshAll);
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                };
                if body["code"] == "NOT_FOUND" {
                    let _ = tx.try_send(Message::RefreshAll);
                    break;
                }
                if let Some(next) = body["revision"].as_str() {
                    if next != cursor
                        && tx
                            .try_send(Message::Dirty(group.clone(), next.into()))
                            .is_ok()
                    {
                        cursor = next.into()
                    } else if next != cursor {
                        std::thread::sleep(Duration::from_millis(80))
                    }
                } else {
                    let _ = tx.try_send(Message::RefreshAll);
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
        });
        iced::futures::future::pending::<()>().await;
    })
}

#[derive(Debug, Clone)]
enum Message {
    Frame,
    FocusComposer,
    DismissBanner,
    ConnectDaemon,
    RefreshAll,
    GroupListLoaded(u64, ApiResult<(ListGroupsResp, ReadOrigin, bool)>),
    SelectGroup(String),
    SelectTurn(String),
    SnapshotLoaded {
        epoch: u64,
        result: Box<ApiResult<(ReadSnapshotResp, ReadOrigin)>>,
    },
    Dirty(String, String),
    Scroll(scrollable::Viewport),
    JumpToBottom,
    Edit(text_editor::Action),
    ImeOpened,
    ImePreedit(String),
    ImeCommit(String),
    ImeClosed,
    Send,
    AskNewSend,
    CancelNewSend,
    ConfirmNewSend,
    Attachment(attachment_panel::Msg),
    SendFinished {
        group_id: String,
        epoch: u64,
        submitted_text: String,
        result: ApiResult<SubmitTurnResp>,
    },
    StopSelectedTurn,
    StopFinished {
        group_id: String,
        epoch: u64,
        turn_id: String,
        result: ApiResult<StopTurnResp>,
    },
    Install,
    Installed(ApiResult<ListGroupsResp>),
    ToggleSidebar,
    ToggleDrawer,
    Receipts,
    Mentions,
    Compare,
    Files,
    Target(u64, ApiResult<(String, String)>),
    CompareBot(Option<String>),
    Strategy(&'static str),
    WorkspacePaths(String),
    Models(u64, u64, String, ApiResult<Vec<String>>),
    SelectModel(String, bool),
    Prefix(String),
    Copy,
    Locate(String, Option<String>),
    Tab(bool),
    Read(Read),
    Turn(TurnAction),
    Graph(graph::Msg),
    Admin(admin::Msg),
    LocalTools(local_tools::Msg),
    Groups(groups::Msg),
    Settings(settings::Msg),
    Personal(personal::Msg),
    Access(access::Msg),
}

struct App {
    panel: Panel,
    compact: Option<bool>,
    drawer: bool,
    receipts: bool,
    mentions: bool,
    compare: shell::Compare,
    model_query: u64,
    file_target: Option<(String, String)>,
    workspace_paths: String,
    confirm_new_send: bool,
    attachments: attachment_panel::Draft,
    highlight: Option<String>,
    tools: turn_tools::Tools,
    graph: graph::Graph,
    reading: shell::Reading,
    admin: admin::Panel,
    local_tools: local_tools::Panel,
    groups: groups::Panel,
    settings: settings::Panel,
    personal: personal::Panel,
    access: access::Panel,
    client: DesktopClient,
    state: DesktopState,
    editor: text_editor::Content,
    draft_text: String,
    drafts: HashMap<String, String>,
    ready: bool,
    list_in_flight: bool,
    snapshot_in_flight: bool,
    snapshot_pending: bool,
    verify_log: Option<VerifyLog>,
}

impl App {
    fn boot(client: DesktopClient, verify_log: Option<VerifyLog>) -> Self {
        let mut state = DesktopState::new();
        state.status_banner = storage::settings::check_volume(client.data_dir())
            .err()
            .map(|e| e.message);
        Self {
            client,
            panel: Panel::Chat,
            compact: None,
            drawer: false,
            receipts: false,
            mentions: false,
            compare: Default::default(),
            model_query: 0,
            file_target: None,
            workspace_paths: String::new(),
            confirm_new_send: false,
            attachments: Default::default(),
            highlight: None,
            tools: Default::default(),
            graph: graph::Graph::default(),
            reading: shell::Reading::default(),
            admin: Default::default(),
            local_tools: Default::default(),
            groups: Default::default(),
            settings: Default::default(),
            personal: Default::default(),
            access: Default::default(),
            state,
            editor: text_editor::Content::new(),
            draft_text: String::new(),
            drafts: HashMap::new(),
            ready: false,
            list_in_flight: false,
            snapshot_in_flight: false,
            snapshot_pending: false,
            verify_log,
        }
    }

    fn log_event(&self, event: &str, detail: &str) {
        if let Some(ref logger) = self.verify_log {
            logger.record(event, detail);
        }
    }

    fn fetch_groups_task(&mut self, connect: bool) -> Task<Message> {
        if self.list_in_flight {
            return Task::none();
        }
        self.list_in_flight = true;
        let client = self.client.clone();
        let epoch = self.state.view_epoch;
        run_blocking(move || {
            let (resp, origin) = if connect {
                (client.connect_daemon()?, ReadOrigin::DaemonUds)
            } else {
                client.list_groups()?
            };
            Ok((resp, origin, client.db_exists()))
        })
        .map(move |result| Message::GroupListLoaded(epoch, result))
    }

    fn fetch_snapshot_task(&mut self, force: bool) -> Task<Message> {
        let Some(group_id) = self.state.selected_group_id.clone() else {
            return Task::none();
        };
        let epoch = self.state.view_epoch;
        if self.snapshot_in_flight {
            self.snapshot_pending |= force;
            return Task::none();
        }
        self.snapshot_in_flight = true;
        let req = ReadSnapshotReq {
            group_id,
            turn_id: self.state.selected_turn_id.clone(),
            watch_seqs: Some(self.state.watch_seqs_for_request()),
            limit: None,
        };
        let client = self.client.clone();
        run_blocking(move || client.read_snapshot(&req)).map(move |result| {
            Message::SnapshotLoaded {
                epoch,
                result: Box::new(result),
            }
        })
    }

    fn bot_name<'a>(&'a self, bot_id: &'a str) -> &'a str {
        self.state
            .bots
            .iter()
            .find(|b| b.id == bot_id)
            .map(|b| b.name.as_str())
            .unwrap_or(bot_id)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let previous = self.state.selected_group_id.clone();
        let prev_turn = self.state.view_epoch;
        let task = self.handle(message);
        if prev_turn != self.state.view_epoch {
            self.confirm_new_send = false;
            self.attachments = Default::default();
            self.tools = Default::default();
            self.reading.marking = false;
        }
        // Selection can also change through creation or a refreshed group list.
        if previous != self.state.selected_group_id {
            self.file_target = None;
            self.workspace_paths.clear();
            self.mentions = false;
            self.compare = Default::default();
            self.graph = graph::Graph::default();
            self.highlight = None;
            self.reading = shell::Reading {
                focused: self.reading.focused,
                ..Default::default()
            };
            if let Some(id) = previous {
                if !self.draft_text.is_empty() {
                    self.drafts.insert(id, std::mem::take(&mut self.draft_text));
                }
            }
            self.draft_text = self
                .state
                .selected_group_id
                .as_ref()
                .and_then(|id| self.drafts.remove(id))
                .unwrap_or_default();
            self.editor = text_editor::Content::with_text(&self.draft_text);
        }
        task
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Frame if !self.ready => {
                self.ready = true;
                self.log_event("ui", "ready");
                let scan = if !self.client.data_dir().join("swarm.db").exists() {
                    self.local_tools
                        .update(local_tools::Msg::Scan)
                        .map(Message::LocalTools)
                } else {
                    Task::none()
                };
                Task::batch([
                    operation::focus(COMPOSER),
                    self.fetch_groups_task(false),
                    scan,
                ])
            }
            Message::Frame => Task::none(),
            Message::FocusComposer => operation::focus(COMPOSER),
            Message::DismissBanner => {
                self.state.status_banner = None;
                Task::none()
            }
            Message::ConnectDaemon => self.fetch_groups_task(true),
            Message::RefreshAll => self.fetch_groups_task(false),
            Message::GroupListLoaded(epoch, res) => {
                self.list_in_flight = false;
                if epoch != self.state.view_epoch {
                    return self.fetch_groups_task(false);
                }
                match res {
                    Ok((resp, origin, db_exists)) => {
                        self.state.apply_group_list(resp, origin, db_exists);
                        self.log_event(
                            "groups_loaded",
                            &format!(
                                "mode={} count={}",
                                self.state.connection_mode.label(),
                                self.state.groups.len()
                            ),
                        );
                        if self.state.selected_group_id.is_some() {
                            return self.fetch_snapshot_task(true);
                        }
                        Task::none()
                    }
                    Err(err) => {
                        self.log_event("error", err.code);
                        self.state.status_banner = Some(err.message);
                        Task::none()
                    }
                }
            }
            Message::SelectGroup(group_id) => {
                if self.state.selected_group_id.as_deref() == Some(group_id.as_str()) {
                    return Task::none();
                }
                self.state.select_group(Some(group_id));
                self.state.status_banner = None;
                self.fetch_snapshot_task(true)
            }
            Message::SelectTurn(turn_id) => {
                self.graph = graph::Graph::default();
                self.highlight = None;
                self.reading.detail = None;
                self.state.select_turn(Some(turn_id));
                self.fetch_snapshot_task(true)
            }
            Message::SnapshotLoaded { epoch, result } => {
                self.snapshot_in_flight = false;
                if std::mem::take(&mut self.snapshot_pending) {
                    return self.fetch_snapshot_task(true);
                }
                match *result {
                    Ok((resp, origin)) => {
                        let outcome = self.state.apply_snapshot(epoch, resp, origin);
                        if let SnapshotApplyOutcome::Applied { should_snap_to_end } = outcome {
                            self.log_event(
                                "snapshot_applied",
                                &format!(
                                    "rev={} msgs={} turns={}",
                                    self.state.applied_revision,
                                    self.state.messages_by_seq.len(),
                                    self.state.merged_turns().len()
                                ),
                            );
                            if self.state.messages_by_seq.len() > 100 && self.state.at_tail {
                                while self.state.messages_by_seq.len() > 100 {
                                    self.state.messages_by_seq.pop_first();
                                }
                            }
                            self.reading.pending_mark =
                                self.state.latest_seq > self.state.last_read_seq;
                            let mut tasks = Vec::new();
                            if should_snap_to_end
                                && self.reading.archive.is_none()
                                && self.reading.detail.is_none()
                            {
                                tasks.push(operation::snap_to_end(HISTORY));
                            }
                            if self.state.selected_turn_id.is_none() {
                                if let Some(first) = self.state.recent_turns.first() {
                                    self.state.select_turn(Some(first.id.clone()));
                                    tasks.push(self.fetch_snapshot_task(true));
                                }
                            }
                            return Task::batch(tasks);
                        }
                        Task::none()
                    }
                    Err(err) => {
                        if epoch == self.state.view_epoch {
                            if err.code == "NOT_FOUND" && self.state.selected_turn_id.is_some() {
                                self.state.select_turn(None);
                            }
                            self.state.status_banner = Some(err.message);
                        }
                        Task::none()
                    }
                }
            }
            Message::Dirty(group, rev) => {
                if self.state.selected_group_id.as_ref() == Some(&group)
                    && rev
                        .parse::<u64>()
                        .is_ok_and(|n| n > self.state.applied_revision)
                {
                    return self.fetch_snapshot_task(true);
                }
                Task::none()
            }
            Message::Scroll(viewport) => {
                self.reading.anchor = viewport.absolute_offset().y;
                if self.reading.archive.is_some() {
                    return Task::none();
                }
                self.reading.pending_mark = true;
                self.state.on_scroll(
                    viewport.content_bounds().height,
                    viewport.bounds().height,
                    viewport.absolute_offset().y,
                );
                Task::none()
            }
            Message::JumpToBottom => {
                self.reading.archive = None;
                self.reading.query_id += 1;
                self.reading.pending_mark = true;
                self.state.at_tail = true;
                operation::snap_to_end(HISTORY)
            }
            Message::Edit(_) if self.state.unresolved_submission().is_some() => Task::none(),
            Message::Edit(action) => {
                let before = self.draft_text.clone();
                self.editor.perform(action);
                let after = self.editor.text();
                if before != after {
                    self.draft_text = after.clone();
                    self.state.on_draft_changed(&self.draft_text);
                    self.log_event(
                        "input",
                        &format!(
                            "chars={} lines={}",
                            after.chars().count(),
                            after.split('\n').count()
                        ),
                    );
                }
                Task::none()
            }
            Message::ImeOpened => {
                self.log_event("ime", "opened");
                Task::none()
            }
            Message::ImePreedit(value) => {
                self.state.on_ime_preedit(&value);
                self.log_event(
                    "compose",
                    &format!("preedit chars={}", value.chars().count()),
                );
                Task::none()
            }
            Message::ImeCommit(value) => {
                self.state.on_ime_commit(&value);
                self.log_event(
                    "compose",
                    &format!("commit chars={}", value.chars().count()),
                );
                Task::none()
            }
            Message::ImeClosed => {
                self.state.on_ime_closed();
                self.log_event("ime", "closed");
                Task::none()
            }
            Message::Attachment(message) => self.attachment_event(message),
            Message::AskNewSend => {
                self.confirm_new_send = self.state.unresolved_submission().is_some()
                    && !self.state.is_submitting()
                    && !self.state.is_composing();
                Task::none()
            }
            Message::CancelNewSend => {
                self.confirm_new_send = false;
                Task::none()
            }
            Message::ConfirmNewSend => {
                if self.confirm_new_send && self.state.confirm_new_submission() {
                    self.confirm_new_send = false;
                    self.file_target = None;
                    self.compare = Default::default();
                    self.state.status_banner =
                        Some("已开始新草稿，尚未发送；上一条的结果仍可能已受理。".into());
                    return operation::focus(COMPOSER);
                }
                Task::none()
            }
            Message::Send if self.confirm_new_send || self.attachments.awaiting_confirmation() => {
                Task::none()
            }
            Message::Send => {
                if self.state.unresolved_submission().is_none()
                    && (!self.compare.ready(self.codex_group())
                        || (self.codex_group()
                            && self.file_target.is_some()
                            && self.paths().is_empty()))
                {
                    self.state.status_banner = Some("请补全对比模型或授权文件。".into());
                    return Task::none();
                }
                let draft = self.editor.text();
                self.draft_text = draft.clone();
                let operation =
                    self.file_target
                        .as_ref()
                        .map_or(SubmitOperation::Chat, |(revision, path)| {
                            if self.codex_group() {
                                return SubmitOperation::Workspace {
                                    config_revision: revision.clone(),
                                    workspace_dir: path.clone(),
                                    paths: self.paths(),
                                };
                            }
                            SubmitOperation::Files {
                                config_revision: revision.clone(),
                                workspace_dir: path.clone(),
                            }
                        });
                match self
                    .state
                    .prepare_submission(&draft, self.compare.request(), operation)
                {
                    Ok(envelope) => {
                        self.state.status_banner = None;
                        let group_id = envelope.request.group_id.clone();
                        let epoch = self.state.view_epoch;
                        let submitted_text = envelope.request.text.clone();
                        let client = self.client.clone();
                        run_blocking(move || client.submit_envelope(&envelope)).map(move |result| {
                            Message::SendFinished {
                                group_id: group_id.clone(),
                                epoch,
                                submitted_text: submitted_text.clone(),
                                result,
                            }
                        })
                    }
                    Err(msg) => {
                        self.state.status_banner = Some(msg);
                        Task::none()
                    }
                }
            }
            Message::SendFinished {
                group_id,
                epoch,
                submitted_text,
                result,
            } => match result {
                Ok(resp) => {
                    self.log_event(
                        "send",
                        &format!(
                            "group={group_id} turn={} seq={}",
                            resp.turn_id, resp.user_message_seq
                        ),
                    );
                    self.state.on_submit_success(&group_id, epoch, &resp);
                    if self.state.selected_group_id.as_deref() == Some(group_id.as_str()) {
                        self.file_target = None;
                        self.workspace_paths.clear();
                        if self.draft_text == submitted_text {
                            self.compare = Default::default();
                            self.editor = text_editor::Content::new();
                            self.draft_text.clear();
                        }
                        self.reading.archive = None;
                        self.reading.detail = None;
                        self.reading.query_id += 1;
                        self.state.at_tail = true;
                        Task::batch([operation::focus(COMPOSER), self.fetch_snapshot_task(true)])
                    } else {
                        if self.drafts.get(&group_id) == Some(&submitted_text) {
                            self.drafts.remove(&group_id);
                        }
                        Task::none()
                    }
                }
                Err(err) => {
                    self.log_event("error", err.code);
                    self.state.on_submit_error(&group_id, &err);
                    Task::none()
                }
            },
            Message::StopSelectedTurn => match self.state.begin_stop_selected_turn() {
                Ok(req) => {
                    self.state.status_banner = None;
                    let group_id = req.group_id.clone();
                    let epoch = self.state.view_epoch;
                    let turn_id = req.turn_id.clone();
                    self.log_event("stop_requested", &turn_id);
                    let client = self.client.clone();
                    run_blocking(move || client.stop_turn(&req)).map(move |result| {
                        Message::StopFinished {
                            group_id: group_id.clone(),
                            epoch,
                            turn_id: turn_id.clone(),
                            result,
                        }
                    })
                }
                Err(msg) => {
                    self.state.status_banner = Some(msg);
                    Task::none()
                }
            },
            Message::StopFinished {
                group_id,
                epoch,
                turn_id,
                result,
            } => match result {
                Ok(resp) => {
                    self.log_event(
                        "stop_ack",
                        &format!("group={group_id} {} status={}", resp.turn_id, resp.status),
                    );
                    self.state.on_stop_ack(&group_id, epoch, &resp);
                    if self.state.selected_group_id.as_deref() == Some(group_id.as_str()) {
                        self.fetch_snapshot_task(true)
                    } else {
                        Task::none()
                    }
                }
                Err(err) => {
                    self.log_event("error", err.code);
                    self.state.on_stop_error(&turn_id, &err);
                    Task::none()
                }
            },
            Message::Install if !self.list_in_flight => {
                self.list_in_flight = true;
                let client = self.client.clone();
                run_blocking(move || client.install_offline_team()).map(Message::Installed)
            }
            Message::Install => Task::none(),
            Message::Installed(r) => {
                self.list_in_flight = false;
                match r {
                    Ok(resp) => {
                        self.state
                            .apply_group_list(resp, ReadOrigin::DaemonUds, true);
                        self.handle(Message::Groups(groups::Msg::Open(None)))
                    }
                    Err(err) => {
                        self.state.status_banner = Some(err.message);
                        self.fetch_groups_task(false)
                    }
                }
            }
            Message::Read(ev) => self.reading_event(ev),
            Message::Tab(back) => {
                if back {
                    operation::focus_previous()
                } else {
                    operation::focus_next()
                }
            }
            Message::ToggleSidebar => {
                self.compact = Some(!self.compact_sidebar());
                Task::none()
            }
            Message::ToggleDrawer | Message::Receipts
                if self.panel != Panel::Chat || self.state.selected_group_id.is_none() =>
            {
                Task::none()
            }
            Message::ToggleDrawer => {
                self.drawer = !self.drawer;
                self.receipts = false;
                Task::none()
            }
            Message::Receipts => {
                self.receipts = !self.drawer || !self.receipts;
                self.drawer = true;
                Task::none()
            }
            Message::WorkspacePaths(s) => {
                if self.file_target.is_some() && !self.state.composer_locked() {
                    self.state.discard_submit_key();
                    self.workspace_paths = s;
                }
                Task::none()
            }
            Message::Files => {
                if self.state.composer_locked()
                    || (self.codex_group() && !self.client.codex_enabled())
                {
                    return Task::none();
                }
                self.state.discard_submit_key();
                self.state.status_banner = None;
                self.workspace_paths.clear();
                if self.file_target.take().is_some() {
                    return Task::none();
                }
                let Some(group) = self.state.selected_group_id.clone() else {
                    return Task::none();
                };
                let epoch = self.state.view_epoch;
                let client = self.client.clone();
                run_blocking(move || client.artifact_target(&group))
                    .map(move |r| Message::Target(epoch, r))
            }
            Message::Target(epoch, result) => {
                if epoch == self.state.view_epoch && !self.state.composer_locked() {
                    match result {
                        Ok(target) => {
                            self.workspace_paths.clear();
                            self.file_target = Some(target)
                        }
                        Err(e) => self.state.status_banner = Some(e.message),
                    }
                }
                Task::none()
            }
            Message::Compare | Message::Mentions if self.state.composer_locked() => Task::none(),
            Message::Compare => {
                self.mentions = false;
                self.compare.open = !self.compare.open;
                Task::none()
            }
            Message::Models(epoch, query, bot, r) => {
                if epoch == self.state.view_epoch
                    && query == self.model_query
                    && self.compare.bot.as_ref() == Some(&bot)
                    && !self.state.composer_locked()
                {
                    match r {
                        Ok(models) => {
                            self.compare.model_error = false;
                            self.compare.selected = models.iter().take(2).cloned().collect();
                            self.compare.models = models;
                        }
                        Err(e) => {
                            self.compare.model_error = true;
                            self.compare.models.clear();
                            self.compare.selected.clear();
                            self.state.status_banner = Some(e.message)
                        }
                    }
                }
                Task::none()
            }
            Message::SelectModel(m, select) => {
                if !self.state.composer_locked()
                    && self.compare.models.iter().skip(1).any(|s| *s == m)
                {
                    if select {
                        self.compare.selected.insert(m);
                    } else {
                        self.compare.selected.remove(&m);
                    }
                    self.log_event(
                        "comparison",
                        &format!("models={}", self.compare.selected.len()),
                    );
                }
                Task::none()
            }
            Message::CompareBot(bot) => {
                if !self.state.composer_locked() {
                    if bot.is_none() {
                        self.compare = Default::default()
                    } else {
                        self.compare.bot = bot;
                        if self.codex_group() {
                            let id = self.compare.bot.clone().expect("selected bot");
                            self.compare.models.clear();
                            self.compare.selected.clear();
                            self.compare.strategies.clear();
                            self.compare.model_error = false;
                            self.state.status_banner = None;
                            let epoch = self.state.view_epoch;
                            let client = self.client.clone();
                            let key = id.clone();
                            self.model_query += 1;
                            let query = self.model_query;
                            return run_blocking(move || client.codex_models(&key))
                                .map(move |res| Message::Models(epoch, query, id.clone(), res));
                        }
                        if self.compare.strategies.is_empty() {
                            self.compare.strategies.extend(["outline", "actions"])
                        }
                    }
                }
                Task::none()
            }
            Message::Strategy(key) => {
                if !self.state.composer_locked() && !self.compare.strategies.remove(key) {
                    self.compare.strategies.insert(key);
                }
                Task::none()
            }
            Message::Mentions => {
                self.compare.open = false;
                self.mentions = !self.mentions;
                Task::none()
            }
            Message::Prefix(prefix)
                if !self.state.is_composing() && self.state.unresolved_submission().is_none() =>
            {
                self.mentions = false;
                self.reading.detail = None;
                if self.draft_text.starts_with(&prefix) {
                    return operation::focus(COMPOSER);
                }
                self.draft_text.insert_str(0, &prefix);
                self.editor = text_editor::Content::with_text(&self.draft_text);
                self.editor
                    .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
                self.state.on_draft_changed(&self.draft_text);
                operation::focus(COMPOSER)
            }
            Message::Prefix(_) => Task::none(),
            Message::Copy => self
                .reading
                .detail
                .as_ref()
                .map_or_else(Task::none, |m| iced::clipboard::write(m.content_md.clone())),
            Message::Turn(ev) => self.turn_action(ev),
            Message::Graph(msg) => {
                if let Some(run) = self.graph.update(msg) {
                    self.highlight = Some(run.clone());
                    return self.reading_event(Read::Node(run));
                }
                Task::none()
            }
            Message::Locate(turn, run) => {
                self.drawer = true;
                self.receipts = false;
                if self.state.selected_turn_id.as_ref() != Some(&turn) {
                    self.graph = graph::Graph::default();
                }
                self.highlight = run.clone();
                if let Some(id) = run {
                    self.graph.focus(id);
                }
                self.state.select_turn(Some(turn));
                self.fetch_snapshot_task(true)
            }
            Message::Groups(groups::Msg::Close(target)) => {
                if let Some(id) = target {
                    self.state.select_group(Some(id));
                }
                self.close_panel()
            }
            Message::Groups(msg) => {
                if matches!(msg, groups::Msg::Open(_) | groups::Msg::OpenArchive) {
                    self.panel = Panel::Groups
                }
                self.groups
                    .update(msg, &self.state, &self.client)
                    .map(Message::Groups)
            }
            Message::Admin(msg) => {
                if matches!(msg, admin::Msg::Open) {
                    self.panel = Panel::Admin;
                }
                let close = matches!(msg, admin::Msg::Close | admin::Msg::DiscardChanges);
                let task = self.admin.update(msg, &self.client).map(Message::Admin);
                if close && self.admin.can_close() {
                    Task::batch([task, self.close_panel()])
                } else {
                    task
                }
            }
            Message::LocalTools(local_tools::Msg::Close) => self.close_panel(),
            Message::LocalTools(msg) => {
                if matches!(msg, local_tools::Msg::Open) {
                    self.panel = Panel::LocalTools;
                }
                self.local_tools.update(msg).map(Message::LocalTools)
            }
            Message::Settings(settings::Msg::Close) => self.close_panel(),
            Message::Settings(msg) => {
                if matches!(msg, settings::Msg::Open) {
                    self.panel = Panel::Settings;
                }
                self.settings
                    .update(msg, &self.client)
                    .map(Message::Settings)
            }
            Message::Personal(personal::Msg::Close) => self.close_panel(),
            Message::Personal(msg) => {
                if matches!(msg, personal::Msg::Open | personal::Msg::Switch(_)) {
                    self.panel = Panel::Personal;
                }
                self.personal
                    .update(msg, &self.client)
                    .map(Message::Personal)
            }
            Message::Access(access::Msg::Close) => {
                let _ = self.access.update(access::Msg::Close, &self.client);
                self.close_panel()
            }
            Message::Access(msg) => {
                if matches!(msg, access::Msg::Refresh) {
                    self.panel = Panel::Access;
                }
                self.access.update(msg, &self.client).map(Message::Access)
            }
        }
    }

    fn close_panel(&mut self) -> Task<Message> {
        self.panel = Panel::Chat;
        self.state.on_ime_closed();
        self.state.status_banner = None;
        self.state.view_epoch += 1;
        self.reading.marking = false;
        let restore = if self.reading.detail.is_some() {
            Task::none()
        } else if self.state.at_tail && self.reading.archive.is_none() {
            operation::snap_to_end(HISTORY)
        } else {
            operation::scroll_to(
                HISTORY,
                operation::AbsoluteOffset {
                    x: 0.,
                    y: self.reading.anchor,
                },
            )
        };
        Task::batch([self.fetch_groups_task(false), restore])
    }

    fn subscriptions(&self) -> Subscription<Message> {
        let keys = keyboard::listen().filter_map(|event| match event {
            keyboard::Event::KeyPressed {
                key: Key::Named(Named::F8),
                ..
            } => Some(Message::FocusComposer),
            keyboard::Event::KeyPressed {
                key: Key::Named(Named::Tab),
                modifiers,
                ..
            } => Some(Message::Tab(modifiers.shift())),
            keyboard::Event::KeyPressed {
                key: Key::Named(Named::F6),
                ..
            } => Some(Message::ToggleDrawer),
            keyboard::Event::KeyPressed {
                key: Key::Named(Named::F7),
                ..
            } => Some(Message::Receipts),
            _ => None,
        });
        let ime = iced::event::listen_with(|event, _, _| match event {
            iced::Event::Window(window::Event::Focused) => Some(Message::Read(Read::Focus(true))),
            iced::Event::Window(window::Event::Unfocused) => {
                Some(Message::Read(Read::Focus(false)))
            }
            iced::Event::InputMethod(im) => match im {
                iced::advanced::input_method::Event::Opened => Some(Message::ImeOpened),
                iced::advanced::input_method::Event::Preedit(val, _) => {
                    Some(Message::ImePreedit(val))
                }
                iced::advanced::input_method::Event::Commit(val) => Some(Message::ImeCommit(val)),
                iced::advanced::input_method::Event::Closed => Some(Message::ImeClosed),
            },
            _ => None,
        });

        let mut subs = vec![keys, ime];
        if self.state.connection_mode == swarmbot::desktop::ConnectionMode::DaemonConnected {
            if let Some(id) = &self.state.selected_group_id {
                subs.push(Subscription::run_with(
                    (self.client.data_dir().to_owned(), id.clone()),
                    change_stream,
                ))
            }
        }
        if self.reading.pending_mark {
            subs.push(window::frames().map(|_| Message::Read(Read::Frame)));
        }
        if !self.ready {
            subs.push(window::frames().map(|_| Message::Frame));
        }
        Subscription::batch(subs)
    }

    fn view(&self) -> Element<'_, Message> {
        let workspace: Option<Element<'_, Message>> = match self.panel {
            Panel::Chat => None,
            Panel::LocalTools => Some(
                self.local_tools
                    .view(self.client.codex_enabled())
                    .map(Message::LocalTools),
            ),
            Panel::Admin => Some(
                self.admin
                    .view(&self.state, self.client.codex_enabled())
                    .map(Message::Admin),
            ),
            Panel::Groups => Some(self.groups.view(&self.state).map(Message::Groups)),
            Panel::Settings => Some(self.settings.view(&self.state).map(Message::Settings)),
            Panel::Personal => Some(self.personal.view(&self.state).map(Message::Personal)),
            Panel::Access => Some(self.access.view(&self.state).map(Message::Access)),
        };
        if let Some(body) = workspace {
            return container(body).padding(18).width(Fill).height(Fill).into();
        }
        let mut heading = column![];
        if let Some(msg) = &self.state.status_banner {
            heading = heading.push(
                container(
                    row![
                        text(msg).size(13).width(Fill),
                        button("关闭")
                            .style(ui::tool)
                            .on_press(Message::DismissBanner)
                    ]
                    .align_y(iced::Center),
                )
                .width(Fill)
                .style(ui::rail)
                .padding([8, 20]),
            );
        }
        let mut body = row![self.view_left_panel(), self.conversation()].height(Fill);
        if self.drawer && self.state.selected_group().is_some() {
            body = body
                .push(rule::vertical(1).style(ui::divider))
                .push(self.view_right_panel());
        }
        // Keep the chat subtree at the same index when a banner appears or clears.
        column![container(heading), body]
            .width(Fill)
            .height(Fill)
            .into()
    }

    fn compact_sidebar(&self) -> bool {
        self.compact
            .unwrap_or(self.drawer && self.state.selected_group().is_some())
    }

    fn view_left_panel(&self) -> Element<'_, Message> {
        use iced::widget::{space, tooltip};
        use swarmbot::desktop::ConnectionMode;
        let compact = self.compact_sidebar();
        let item =
            |icon: Icon, label: &str, action: Message, selected: bool| -> Element<'_, Message> {
                let mut line = row![icon.at(18)].align_y(iced::Center).spacing(11);
                if !compact {
                    line = line.push(text(label.to_owned()).size(14).width(Fill));
                }
                let entry = button(line)
                    .padding([8, 10])
                    .width(Fill)
                    .style(if selected { ui::selected } else { ui::quiet })
                    .on_press(action);
                if compact {
                    ui::hint(entry, label.to_owned(), tooltip::Position::Right)
                } else {
                    entry.into()
                }
            };
        let toggle = ui::hint(
            button(Icon::Sidebar.at(18))
                .style(ui::tool)
                .padding(7)
                .on_press(Message::ToggleSidebar),
            if compact {
                "展开侧栏"
            } else {
                "收起侧栏"
            },
            tooltip::Position::Right,
        );
        let mut top = column![].spacing(3);
        if compact {
            top = top
                .push(container(Icon::Brand.at(28)).center_x(Fill))
                .push(container(toggle).center_x(Fill));
        } else {
            top = top.push(
                container(
                    row![
                        Icon::Brand.at(30),
                        text("SwarmBot").font(HEADING).size(17).width(Fill),
                        toggle
                    ]
                    .spacing(10)
                    .align_y(iced::Center),
                )
                .padding(iced::Padding::new(6.).bottom(10.)),
            );
        }
        let create = if self.state.bots.is_empty() && self.state.selected_group().is_none() {
            Message::FocusComposer
        } else {
            Message::Groups(groups::Msg::Open(None))
        };
        top = top
            .push(item(Icon::Plus, "新建群聊", create.clone(), false))
            .push(item(
                Icon::Desk,
                "个人工作台",
                Message::Personal(personal::Msg::Open),
                false,
            ))
            .push(item(
                Icon::Clock,
                "定时任务",
                Message::Personal(personal::Msg::Switch(personal::Tab::Schedules)),
                false,
            ));
        let mut list = column![].spacing(2).width(Fill);
        if !compact {
            list = list.push(
                container(
                    row![
                        text("协作群组").size(13).style(ui::muted).width(Fill),
                        button(Icon::Plus.at(16))
                            .style(ui::tool)
                            .padding(5)
                            .on_press(create)
                    ]
                    .align_y(iced::Center),
                )
                .padding([1, 9]),
            );
            if self.state.groups.is_empty() {
                list = list
                    .push(container(text("暂无群聊").size(13).style(ui::muted)).padding([7, 10]));
            }
        }
        for group in &self.state.groups {
            let selected = self.state.selected_group_id.as_ref() == Some(&group.id);
            list = list.push(item(
                Icon::Team,
                &group.name,
                Message::SelectGroup(group.id.clone()),
                selected,
            ));
        }
        if !compact {
            list = list.push(
                container(text("管理").size(13).style(ui::muted))
                    .padding(iced::Padding::new(10.).top(20.).bottom(4.)),
            );
        }
        list = list
            .push(item(
                Icon::Bot,
                "助手与导入",
                Message::Admin(admin::Msg::Open),
                false,
            ))
            .push(item(
                Icon::Network,
                "本机工具",
                Message::LocalTools(local_tools::Msg::Open),
                false,
            ))
            .push(item(
                Icon::Archive,
                "已归档群组",
                Message::Groups(groups::Msg::OpenArchive),
                false,
            ))
            .push(item(
                Icon::Monitor,
                "远程访问",
                Message::Access(access::Msg::Refresh),
                false,
            ));
        let mode = self.state.connection_mode;
        let engine = if self.client.codex_enabled() {
            "Codex"
        } else {
            "离线"
        };
        let mut status = row![].align_y(iced::Center).spacing(3);
        if !compact {
            let label = if mode == ConnectionMode::IdleEmpty {
                "未连接"
            } else {
                mode.label()
            };
            status = status
                .push(
                    text(format!("{engine}模式 · {label}"))
                        .size(12)
                        .style(ui::muted),
                )
                .push(space().width(Fill));
        }
        if mode != ConnectionMode::DaemonConnected {
            status = status.push(
                button(text("连接").size(12))
                    .padding([5, 6])
                    .style(ui::tool)
                    .on_press_maybe((!self.list_in_flight).then_some(Message::ConnectDaemon)),
            );
        }
        let refresh = ui::hint(
            button(Icon::Refresh.at(16))
                .padding(7)
                .style(ui::tool)
                .on_press_maybe((!self.list_in_flight).then_some(Message::RefreshAll)),
            "刷新",
            tooltip::Position::Top,
        );
        let controls: Element<'_, Message> = if compact {
            column![text(engine).size(12).style(ui::muted), status, refresh]
                .align_x(iced::Center)
                .width(Fill)
                .spacing(2)
                .into()
        } else {
            container(status.push(refresh)).padding([0, 9]).into()
        };
        let navigation = column![
            top,
            rule::horizontal(1).style(ui::divider),
            scrollable(list)
                .style(ui::scroll)
                .direction(ui::vertical())
                .height(Fill),
            controls,
            rule::horizontal(1).style(ui::divider),
            item(
                Icon::Sliders,
                "设置与诊断",
                Message::Settings(settings::Msg::Open),
                false
            )
        ]
        .spacing(9);
        container(navigation)
            .width(if compact { 62 } else { 260 })
            .height(Fill)
            .padding([14, 12])
            .style(ui::rail)
            .into()
    }

    fn view_right_panel(&self) -> Element<'_, Message> {
        let mut col = column![
            row![
                button("协作拓扑")
                    .style(if self.receipts {
                        ui::tool
                    } else {
                        ui::selected
                    })
                    .on_press_maybe(self.receipts.then_some(Message::Receipts)),
                button("运行收据")
                    .style(if self.receipts {
                        ui::selected
                    } else {
                        ui::tool
                    })
                    .on_press_maybe((!self.receipts).then_some(Message::Receipts)),
                iced::widget::space().width(Fill),
                button("收起")
                    .style(ui::tool)
                    .on_press(Message::ToggleDrawer)
            ]
            .spacing(5)
            .height(36)
            .align_y(iced::Center),
            rule::horizontal(1).style(ui::divider)
        ]
        .spacing(10);
        let turns = self.state.merged_turns();
        let mut turn_list = column![]
            .spacing(3)
            .width(Fill)
            .padding(iced::Padding::ZERO.right(10));
        if turns.is_empty() {
            turn_list = turn_list.push(text("暂无轮次").size(13).style(ui::muted));
        } else {
            for turn in &turns {
                let submitting = self.state.stop_submitting_turn_ids.contains(&turn.id);
                let label = format!(
                    "#{} · {}",
                    turn.user_message_seq,
                    turn_status_label(turn, submitting)
                );
                let selected = self.state.selected_turn_id.as_deref() == Some(turn.id.as_str());
                turn_list = turn_list.push(
                    button(text(label).size(13))
                        .width(Fill)
                        .padding([7, 10])
                        .style(if selected { ui::selected } else { ui::quiet })
                        .on_press(Message::SelectTurn(turn.id.clone())),
                );
            }
        }
        col = col.push(
            scrollable(turn_list)
                .direction(ui::vertical())
                .style(ui::scroll)
                .height(if turns.len() > 1 { 66 } else { 32 }),
        );

        let mut detail = column![].spacing(6);
        if let Some(turn) = self.state.selected_turn_summary() {
            let submitting = self.state.stop_submitting_turn_ids.contains(&turn.id);
            let status_text = turn_status_label(turn, submitting);
            let stop_btn_text = if submitting {
                "正在提交停止".to_owned()
            } else {
                format!("停止 #{}", turn.user_message_seq)
            };
            col = col.push(
                row![
                    text(format!("轮次 #{}", turn.user_message_seq))
                        .font(HEADING)
                        .size(14),
                    text(format!("状态：{status_text}"))
                        .style(ui::muted)
                        .size(13)
                        .width(Fill),
                    button(text(stop_btn_text).size(13))
                        .style(ui::stop)
                        .on_press_maybe(
                            self.state
                                .can_stop_selected_turn()
                                .then_some(Message::StopSelectedTurn)
                        ),
                ]
                .spacing(8)
                .align_y(iced::Center),
            );
            detail = detail.push(text(format!("取消代次：{}", turn.cancel_epoch)).size(12));
            if let Some(ref sid) = turn.stop_id {
                detail = detail.push(text(format!("停止编号：{sid}")).size(12));
            }
            if let Some(ref msg) = turn.error_message {
                detail = detail.push(text(format!("说明：{msg}")).size(12));
            }
            if let Some(ref summary) = turn.summary_text {
                detail = detail.push(text(format!("摘要：{summary}")).size(12));
            }

            if let Some(ref st) = self.state.selected_turn {
                if st.turn.id == turn.id {
                    if !st.dispatches.is_empty() {
                        detail = detail.push(text("派发").font(HEADING).size(14));
                        for d in &st.dispatches {
                            detail = detail.push(
                                text(format!(
                                    "· {}{} [{}] {}",
                                    self.bot_name(&d.root_bot_id),
                                    model_suffix(
                                        d.model_key
                                            .as_deref()
                                            .and_then(|k| k.strip_prefix("codex:"))
                                    ),
                                    match d.phase.as_str() {
                                        "planner" => "规划",
                                        "member" => "成员",
                                        "summary" => "汇总",
                                        _ => "未知阶段",
                                    },
                                    dispatch_state_label(&d.dispatch_state)
                                ))
                                .size(12),
                            );
                        }
                    }
                    if !st.runs.is_empty() {
                        detail = detail.push(text("运行与收据").font(HEADING).size(14));
                        for r in &st.runs {
                            let (r_label, diag) = run_status_label(r, turn);
                            detail = detail.push(
                                text(format!(
                                    "· {}{}：{}",
                                    self.bot_name(&r.bot_id),
                                    model_suffix(r.sender_model.as_deref()),
                                    r_label
                                ))
                                .size(12),
                            );
                            if let Some(d_text) = diag {
                                detail =
                                    detail.push(text(format!("  诊断详情：{d_text}")).size(12));
                            }
                        }
                    }
                }
            }
        } else {
            detail = detail.push(text("未选择轮次").size(13));
        }

        if let Some(body) = self.tools_view() {
            col = col.push(body)
        } else {
            if let Some(turn) = self.state.selected_turn_summary() {
                let mut cmds = row![].spacing(6);
                if matches!(turn.status.as_str(), "completed" | "partial") {
                    cmds = cmds.push(
                        button(text("交付为 Markdown").size(13))
                            .style(ui::outline)
                            .on_press(Message::Turn(TurnAction::Preview(None))),
                    );
                    if let Some(selected) = &self.state.selected_turn {
                        let mut options = row![].spacing(4);
                        for d in &selected.dispatches {
                            let Some(label) = d.model_key.as_deref().and_then(branch_label) else {
                                continue;
                            };
                            if let Some(run) = selected.runs.iter().find(|r| {
                                r.dispatch_id == d.id
                                    && r.terminal_receipt
                                        .as_ref()
                                        .is_some_and(|t| t.status == "completed")
                            }) {
                                options = options.push(
                                    button(text(label).size(12)).style(ui::outline).on_press(
                                        Message::Turn(TurnAction::Preview(Some(
                                            run.run_id.clone(),
                                        ))),
                                    ),
                                );
                            }
                        }
                        if selected
                            .dispatches
                            .iter()
                            .any(|d| d.model_key.as_deref().and_then(branch_label).is_some())
                        {
                            col = col.push(text("单独预览方案补丁").size(12)).push(options);
                        }
                    }
                }
                if matches!(turn.status.as_str(), "completed" | "partial" | "failed") {
                    if let Some(selected) = &self.state.selected_turn {
                        for r in &selected.runs {
                            if !r
                                .terminal_receipt
                                .as_ref()
                                .is_some_and(|t| t.output_ref.as_ref() == Some(&r.run_id))
                            {
                                continue;
                            }
                            let Some(label) = self.workspace_label(&r.run_id) else {
                                continue;
                            };
                            col = col.push(
                                button(text(format!("查看工作区补丁 · {label}")).size(13))
                                    .style(ui::outline)
                                    .on_press(Message::Turn(TurnAction::Workspace(
                                        r.run_id.clone(),
                                    ))),
                            );
                        }
                    }
                }
                if matches!(turn.status.as_str(), "waiting_user" | "failed" | "partial") {
                    cmds = cmds.push(
                        button(text("失败与替换").size(13))
                            .style(ui::outline)
                            .on_press(Message::Turn(TurnAction::Reports)),
                    );
                }
                col = col.push(cmds)
            }
            if !self.receipts {
                col = col.push(self.graph.view(&self.state).map(Message::Graph));
            } else {
                col = col.push(
                    scrollable(detail.padding(iced::Padding::ZERO.right(12)))
                        .style(ui::scroll)
                        .width(Fill)
                        .height(Fill),
                );
            }
        }
        container(col)
            .width(372)
            .height(Fill)
            .padding(16)
            .style(ui::paper)
            .into()
    }
}

fn model_suffix(model: Option<&str>) -> String {
    model.map(|m| format!(" · {m}")).unwrap_or_default()
}

fn branch_label(key: &str) -> Option<&'static str> {
    let key = key.strip_prefix("offline:")?;
    shell::STRATEGIES
        .iter()
        .find_map(|(id, name)| (*id == key).then_some(*name))
}

fn msg_kind_label(kind: &str) -> &'static str {
    match kind {
        "chat" => "",
        "plan" => "计划",
        "progress" => "进度",
        "handoff" => "交接",
        "summary" => "汇总",
        "error" => "错误",
        "system" => "系统",
        _ => "",
    }
}

fn dispatch_state_label(state: &str) -> &'static str {
    match state {
        "queued" => "待启动",
        "starting" => "启动中",
        "accepted" => "已受理",
        "settled" => "已收口",
        "cancelled" => "已撤销",
        "unknown" => "待核实",
        _ => "未知",
    }
}

fn main() -> Result<(), String> {
    let opts = parse_cli_args()?;
    let mut client = DesktopClient::new(opts.client_config).map_err(|e| e.to_string())?;
    if let Some(path) = opts.codex_bin {
        client = client.with_codex(path).map_err(|e| e.to_string())?;
    }
    let verify_log = match opts.verify_log {
        Some(ref log_path) => {
            if client.codex_enabled() {
                storage::require_isolated_root(log_path).map_err(|e| e.to_string())?;
            }
            Some(VerifyLog::open(log_path, client.data_dir())?)
        }
        None => None,
    };

    let position = match opts.window_pos {
        Some(pt) => window::Position::Specific(pt),
        None => window::Position::Centered,
    };
    let app_client = client.clone();
    iced::application(
        move || App::boot(app_client.clone(), verify_log.clone()),
        App::update,
        App::view,
    )
    .title("SwarmBot")
    .settings(iced::Settings {
        default_text_size: 14.into(),
        ..Default::default()
    })
    .default_font(Font::with_name("PingFang SC"))
    .style(|_, theme| ui::base(theme))
    .subscription(App::subscriptions)
    .window(window::Settings {
        size: Size::new(1220.0, 778.0),
        min_size: Some(Size::new(
            groups::MIN_SIZE.width + 170.,
            groups::MIN_SIZE.height + 100.,
        )),
        position,
        ..window::Settings::default()
    })
    .run()
    .map_err(|e| format!("图形界面运行失败：{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_compare_keeps_primary_and_retries_exact_workspace_authorization() {
        let client = DesktopClient::new(DesktopClientConfig {
            data_dir: env::temp_dir()
                .canonicalize()
                .unwrap()
                .join(swarmbot::new_uuid()),
            ..Default::default()
        })
        .unwrap();
        let mut app = App::boot(client, None);
        app.state.select_group(Some("g1".into()));
        app.compare.bot = Some("dev".into());
        let _ = app.update(Message::Models(
            app.state.view_epoch,
            0,
            "dev".into(),
            Err(ApiError::new("DAEMON_UNAVAILABLE", "失联")),
        ));
        assert_eq!(app.compare.bot.as_deref(), Some("dev"));
        assert!(app.compare.selected.is_empty());
        assert!(!app.compare.ready(true));
        assert!(!app.compare.ready(false));
        app.model_query = 2;
        let main = swarmbot::agent::DEFAULT_MODEL.to_owned();
        let extra = "gpt-6.2-astra".to_owned();
        let _ = app.update(Message::Models(
            app.state.view_epoch,
            2,
            "dev".into(),
            Ok(vec![main.clone(), extra.clone()]),
        ));
        for _ in 0..2 {
            let _ = app.update(Message::SelectModel(extra.clone(), false));
        }
        assert_eq!(app.compare.selected.len(), 1);
        let _ = app.update(Message::Models(
            app.state.view_epoch,
            1,
            "dev".into(),
            Ok(vec![main.clone(), extra.clone()]),
        ));
        assert!(
            !app.compare.ready(true),
            "stale response must not select a model"
        );
        let _ = app.update(Message::SelectModel(main.clone(), false));
        assert!(app.compare.selected.contains(&main));
        let _ = app.update(Message::Models(
            app.state.view_epoch.wrapping_sub(1),
            2,
            "dev".into(),
            Ok(vec![]),
        ));
        let _ = app.update(Message::Models(
            app.state.view_epoch,
            2,
            "other".into(),
            Ok(vec![]),
        ));
        assert_eq!(app.compare.models.len(), 2);
        let _ = app.update(Message::SelectModel(extra, true));
        let req = app.compare.request().unwrap();
        assert_eq!(req["models"].as_array().unwrap().len(), 2);
        app.workspace_paths = "Cargo.toml; src/lib.rs".into();
        let op = SubmitOperation::Workspace {
            config_revision: "a".into(),
            workspace_dir: env!("CARGO_MANIFEST_DIR").into(),
            paths: app.paths(),
        };
        let first = app
            .state
            .prepare_submission("仅检查", Some(req), op)
            .unwrap();
        app.state
            .on_submit_error("g1", &ApiError::new("SUBMIT_OUTCOME_UNKNOWN", "reply lost"));
        let retry = app
            .state
            .prepare_submission("已改变", None, SubmitOperation::Chat)
            .unwrap();
        assert_eq!(first.operation, retry.operation);
        assert_eq!(first.request.comparison, retry.request.comparison);
        assert_eq!(
            first.request.client_message_id,
            retry.request.client_message_id
        );
    }

    #[test]
    fn lost_delivery_requires_second_confirmation_without_sending_a_new_turn() {
        let root = env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(swarmbot::new_uuid());
        let client = DesktopClient::new(DesktopClientConfig {
            data_dir: root,
            ..Default::default()
        })
        .unwrap();
        let mut app = App::boot(client, None);
        app.state.select_group(Some("g1".into()));
        let _ = app.update(Message::Prefix("交付原文".into()));
        let first = app
            .state
            .prepare_submission(
                &app.draft_text,
                None,
                SubmitOperation::Files {
                    config_revision: "revision-a".into(),
                    workspace_dir: "/workspace/a".into(),
                },
            )
            .unwrap();
        app.file_target = Some(("revision-a".into(), "/workspace/a".into()));
        let epoch = app.state.view_epoch;
        let _ = app.update(Message::SelectGroup("g2".into()));
        let _ = app.update(Message::Prefix("另一群草稿".into()));
        let _ = app.update(Message::SendFinished {
            group_id: "g1".into(),
            epoch,
            submitted_text: first.request.text.clone(),
            result: Err(ApiError::new("SUBMIT_OUTCOME_UNKNOWN", "reply lost")),
        });
        assert_eq!(app.editor.text(), "另一群草稿");
        assert!(app.state.unresolved_submission().is_none());
        let _ = app.update(Message::SelectGroup("g1".into()));
        assert!(app.file_target.is_none());
        assert_eq!(app.editor.text(), first.request.text);
        assert_eq!(
            app.state.unresolved_submission().unwrap().operation,
            first.operation
        );
        let _ = app.update(Message::ConfirmNewSend);
        assert!(app.state.unresolved_submission().is_some());
        let _ = app.update(Message::AskNewSend);
        assert!(app.confirm_new_send);
        let _ = app.update(Message::ImePreedit("zu".into()));
        let _ = app.update(Message::ConfirmNewSend);
        assert!(app.state.unresolved_submission().is_some());
        let _ = app.update(Message::ImeClosed);
        let _ = app.update(Message::CancelNewSend);
        assert!(app.state.unresolved_submission().is_some());
        let _ = app.update(Message::AskNewSend);
        let _ = app.update(Message::ConfirmNewSend);
        assert!(app.state.unresolved_submission().is_none());
        assert!(!app.state.is_submitting());
        assert!(app.file_target.is_none());
        assert_eq!(app.editor.text(), first.request.text);
    }

    #[test]
    fn drawer_shortcuts_and_member_buttons_preserve_the_draft() {
        let client = DesktopClient::new(DesktopClientConfig {
            data_dir: env::temp_dir()
                .canonicalize()
                .unwrap()
                .join(swarmbot::new_uuid()),
            ..Default::default()
        })
        .unwrap();
        let mut app = App::boot(client, None);
        assert!(!app.drawer && !app.compact_sidebar());
        let _ = app.update(Message::Receipts);
        assert!(!app.drawer);
        app.state.select_group(Some("g1".into()));
        for _ in 0..2 {
            let _ = app.update(Message::Prefix("@notes ".into()));
        }
        let _ = app.update(Message::Receipts);
        assert!(app.drawer && app.receipts);
        let _ = app.update(Message::Receipts);
        assert!(app.drawer && !app.receipts);
        let _ = app.update(Message::ToggleDrawer);
        assert!(!app.drawer);
        assert_eq!(app.editor.text(), "@notes ");
    }

    #[test]
    fn private_drafts_and_redacted_trace() {
        let root = env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(swarmbot::new_uuid());
        let client = DesktopClient::new(DesktopClientConfig {
            data_dir: root.join("data"),
            ..Default::default()
        })
        .unwrap();
        let path = root.join("trace");
        let log = VerifyLog::open(&path, client.data_dir()).unwrap();
        let mut app = App::boot(client, Some(log));
        app.state.select_group(Some("g1".into()));
        let _ = app.update(Message::ImePreedit("qunzhu".into()));
        let _ = app.update(Message::ImeCommit("群主".into()));
        let _ = app.update(Message::Edit(text_editor::Action::Edit(
            text_editor::Edit::Paste(Arc::new("群主".into())),
        )));
        assert_eq!(app.editor.text(), "群主");
        let trace = fs::read_to_string(&path).unwrap();
        let reused = VerifyLog::open(&path, app.client.data_dir()).is_ok();
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
        let _ = app.update(Message::SelectGroup("g2".into()));
        assert!(app.editor.text().is_empty(), "draft crossed group boundary");
        assert!(!trace.contains("qunzhu") && !trace.contains("群主"));
        assert!(!reused);
        let _ = app.update(Message::SelectGroup("g1".into()));
        assert_eq!(app.editor.text(), "群主");
    }
}
