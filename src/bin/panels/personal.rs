use super::{run_blocking, ui, Icon};
use iced::futures::channel::oneshot;
use iced::widget::{
    button, column, container, operation, row, scrollable, text, text_editor, text_input,
};
use iced::{Element, Fill, FillPortion, Task};
use serde_json::Value;
use std::collections::HashMap;
use swarmbot::desktop::{DesktopClient, DesktopState};
use swarmbot::personal::{files, Lane, Operation, Request, Snapshot, MAX_INPUT, MAX_NOTE};
use swarmbot::storage::ApiError;

const HISTORY: &str = "personal-conversation-history";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Solo,
    Team,
    Office,
    Schedules,
}

impl Tab {
    fn lane(self) -> Lane {
        if self == Self::Team {
            Lane::Team
        } else {
            Lane::Personal
        }
    }

    fn is_chat(self) -> bool {
        matches!(self, Self::Solo | Self::Team)
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Completion {
    Read,
    History,
    CreateSession,
    Send,
    SaveNote,
    ReloadNote,
    CreateSchedule,
    ToggleSchedule,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Open,
    Close,
    Switch(Tab),
    Refresh,
    Older(usize),
    NewName(String),
    CreateSession,
    Select(String),
    Compose(text_editor::Action),
    ChatOperation(Operation),
    Send,
    ChooseFile,
    PreviewReady(u64, Result<Option<files::Preview>, String>),
    NoteEdit(text_editor::Action),
    SaveNote,
    ReloadNote,
    ExportNote,
    ExportReady(u64, Result<Option<String>, String>),
    ScheduleName(String),
    ScheduleInterval(String),
    ScheduleEdit(text_editor::Action),
    ScheduleOperation(Operation),
    CreateSchedule,
    ToggleSchedule(String, bool),
    Reply(u64, Completion, Result<Box<Snapshot>, String>),
}

#[derive(Default)]
struct Draft {
    editor: text_editor::Content,
    operation: Operation,
    attempt: Option<String>,
}

pub struct Panel {
    tab: Tab,
    snapshot: Snapshot,
    ready: bool,
    busy: bool,
    // Bumped on Open/Switch/Close so replies of superseded requests are dropped.
    epoch: u64,
    status: String,
    sessions: [Option<String>; 2],
    session_names: [String; 2],
    drafts: HashMap<String, Draft>,
    empty_editor: text_editor::Content,
    note: text_editor::Content,
    note_revision: u64,
    note_dirty: bool,
    preview: Option<files::Preview>,
    schedule_title: String,
    schedule_interval: String,
    schedule: Draft,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            tab: Tab::Solo,
            snapshot: Snapshot::default(),
            ready: false,
            busy: false,
            epoch: 0,
            status: String::new(),
            sessions: Default::default(),
            session_names: Default::default(),
            drafts: HashMap::new(),
            empty_editor: text_editor::Content::new(),
            note: text_editor::Content::new(),
            note_revision: 0,
            note_dirty: false,
            preview: None,
            schedule_title: String::new(),
            schedule_interval: "60".into(),
            schedule: Draft::default(),
        }
    }
}

impl Panel {
    fn slot(&self) -> usize {
        usize::from(self.tab == Tab::Team)
    }

    fn request(
        &mut self,
        client: &DesktopClient,
        request: Request,
        completion: Completion,
    ) -> Task<Msg> {
        self.busy = true;
        self.status.clear();
        let client = client.clone();
        let epoch = self.epoch;
        // ensure_daemon_running may sleep-poll for seconds, so keep it off the UI executor.
        run_blocking(move || {
            let body = serde_json::to_value(request)
                .map_err(|err| ApiError::new("PERSONAL_FAILED", err.to_string()))?;
            client.ensure_daemon_running()?;
            let mut reply = swarmbot::runtime::call_uds(client.data_dir(), "Personal", body)?;
            if reply.get("ok").and_then(Value::as_bool) != Some(true) {
                let error = reply
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("个人工作台未收到有效响应。");
                return Err(ApiError::new("PERSONAL_FAILED", error));
            }
            serde_json::from_value(reply["snapshot"].take()).map_err(|err| {
                ApiError::new(
                    "PERSONAL_FAILED",
                    format!("读取个人工作台响应失败：{err}"),
                )
            })
        })
        .map(move |result| Msg::Reply(epoch, completion, result.map_err(|err| err.message)))
    }

    fn read(
        &mut self,
        client: &DesktopClient,
        before: Option<usize>,
        completion: Completion,
    ) -> Task<Msg> {
        let session = self.sessions[self.slot()].clone();
        self.request(
            client,
            Request::Read {
                lane: self.tab.lane(),
                session,
                before,
            },
            completion,
        )
    }

    pub fn update(&mut self, msg: Msg, client: &DesktopClient) -> Task<Msg> {
        // Navigation supersedes any in-flight request so a pending one cannot swallow it.
        if matches!(msg, Msg::Open | Msg::Close | Msg::Switch(_)) {
            self.epoch += 1;
            self.busy = false;
        }
        let slot = self.slot();
        match msg {
            Msg::Close => {}
            Msg::PreviewReady(epoch, _) | Msg::ExportReady(epoch, _) | Msg::Reply(epoch, ..)
                if epoch != self.epoch => {}
            Msg::PreviewReady(_, result) => {
                self.busy = false;
                match result {
                    Ok(Some(preview)) => self.preview = Some(preview),
                    Ok(None) => {}
                    Err(err) => self.status = format!("未打开新预览：{err}"),
                }
            }
            Msg::ExportReady(_, result) => {
                self.busy = false;
                match result {
                    Ok(Some(name)) => self.status = format!("已导出：{name}"),
                    Ok(None) => {}
                    Err(err) => self.status = err,
                }
            }
            Msg::Reply(_, kind, result) => {
                self.busy = false;
                let snapshot = match result {
                    Ok(s) => *s,
                    Err(err) => {
                        self.status = err;
                        return Task::none();
                    }
                };
                self.ready = true;
                if self.tab.is_chat() {
                    self.sessions[slot] =
                        snapshot.conversation.as_ref().map(|s| s.session.id.clone());
                }
                if !self.note_dirty || matches!(kind, Completion::SaveNote | Completion::ReloadNote)
                {
                    self.note = text_editor::Content::with_text(&snapshot.note.text);
                    self.note_revision = snapshot.note.revision;
                    self.note_dirty = false;
                }
                match kind {
                    Completion::CreateSession => self.session_names[slot].clear(),
                    Completion::Send => {
                        if let Some(draft) = self.sessions[slot]
                            .as_ref()
                            .and_then(|id| self.drafts.get_mut(id))
                        {
                            draft.editor = text_editor::Content::new();
                            draft.attempt = None;
                        }
                    }
                    Completion::SaveNote => self.status = "笔记已保存到本机。".into(),
                    Completion::CreateSchedule => {
                        self.schedule_title.clear();
                        self.schedule.editor = text_editor::Content::new();
                        self.status = "已创建。启用后才会按间隔执行。".into();
                    }
                    _ => {}
                }
                self.snapshot = snapshot;
                if self.tab.is_chat() && !matches!(kind, Completion::History) {
                    return operation::snap_to_end(HISTORY);
                }
            }
            _ if self.busy => {}
            Msg::Open | Msg::Refresh => return self.read(client, None, Completion::Read),
            Msg::Switch(tab) => {
                self.tab = tab;
                self.snapshot.conversation = None;
                return self.read(client, None, Completion::Read);
            }
            Msg::Older(before) => return self.read(client, Some(before), Completion::History),
            Msg::NewName(value) => self.session_names[slot] = value,
            Msg::CreateSession => {
                let title = self.session_names[slot].clone();
                return self.request(
                    client,
                    Request::CreateSession {
                        lane: self.tab.lane(),
                        title,
                    },
                    Completion::CreateSession,
                );
            }
            Msg::Select(id) => {
                self.sessions[slot] = Some(id);
                self.snapshot.conversation = None;
                return self.read(client, None, Completion::Read);
            }
            Msg::Compose(action) => {
                if let Some(id) = self.sessions[slot].clone() {
                    let draft = self.drafts.entry(id).or_default();
                    let edited = matches!(&action, text_editor::Action::Edit(_));
                    draft.editor.perform(action);
                    if edited {
                        draft.attempt = None;
                    }
                }
            }
            Msg::ChatOperation(next) => {
                if let Some(id) = self.sessions[slot].clone() {
                    let draft = self.drafts.entry(id).or_default();
                    draft.operation = next;
                    draft.attempt = None;
                }
            }
            Msg::Send => {
                if let Some(session) = self.sessions[slot].clone() {
                    let draft = self.drafts.entry(session.clone()).or_default();
                    let input = draft.editor.text();
                    if input.trim().is_empty() || input.len() > MAX_INPUT {
                        return Task::none();
                    }
                    let operation = draft.operation;
                    let client_turn = draft.attempt.get_or_insert_with(swarmbot::new_uuid).clone();
                    return self.request(
                        client,
                        Request::Send {
                            lane: self.tab.lane(),
                            session,
                            input,
                            client_turn,
                            operation,
                        },
                        Completion::Send,
                    );
                }
            }
            Msg::ChooseFile => {
                self.status.clear();
                match picker(Choice::Preview) {
                    Ok(selected) => {
                        self.busy = true;
                        let dir = client.data_dir().to_owned();
                        let epoch = self.epoch;
                        return Task::perform(
                            async move {
                                let path = selected
                                    .await
                                    .map_err(|_| "系统选文件窗口未返回结果。".to_owned())??;
                                let Some(path) = path else { return Ok(None) };
                                offload(move || files::preview(&dir, &path).map_err(|e| e.message))
                                    .await?
                                    .map(Some)
                            },
                            move |result| Msg::PreviewReady(epoch, result),
                        );
                    }
                    Err(err) => self.status = err,
                }
            }
            Msg::NoteEdit(action) => {
                if matches!(&action, text_editor::Action::Edit(_)) {
                    self.note_dirty = true;
                }
                self.note.perform(action);
            }
            Msg::SaveNote => {
                return self.request(
                    client,
                    Request::SaveNote {
                        revision: self.note_revision,
                        text: self.note.text(),
                    },
                    Completion::SaveNote,
                )
            }
            Msg::ReloadNote => return self.read(client, None, Completion::ReloadNote),
            Msg::ExportNote => {
                let note = self.note.text();
                if note.trim().is_empty() || note.len() > MAX_NOTE {
                    return Task::none();
                }
                self.status.clear();
                match picker(Choice::Export) {
                    Ok(selected) => {
                        self.busy = true;
                        let dir = client.data_dir().to_owned();
                        let epoch = self.epoch;
                        return Task::perform(
                            async move {
                                let path = selected
                                    .await
                                    .map_err(|_| "系统导出窗口未返回结果。".to_owned())??;
                                let Some(path) = path else { return Ok(None) };
                                offload(move || {
                                    files::export_note(&dir, &path, &note).map_err(|e| e.message)?;
                                    Ok(path
                                        .file_name()
                                        .unwrap_or_default()
                                        .to_string_lossy()
                                        .into_owned())
                                })
                                .await?
                                .map(Some)
                            },
                            move |result| Msg::ExportReady(epoch, result),
                        );
                    }
                    Err(err) => self.status = err,
                }
            }
            Msg::ScheduleName(value) => self.schedule_title = value,
            Msg::ScheduleInterval(value) => self.schedule_interval = value,
            Msg::ScheduleEdit(action) => self.schedule.editor.perform(action),
            Msg::ScheduleOperation(next) => self.schedule.operation = next,
            Msg::CreateSchedule => {
                if let Ok(interval_minutes) = self.schedule_interval.trim().parse::<u32>() {
                    return self.request(
                        client,
                        Request::CreateSchedule {
                            title: self.schedule_title.clone(),
                            interval_minutes,
                            input: self.schedule.editor.text(),
                            operation: self.schedule.operation,
                        },
                        Completion::CreateSchedule,
                    );
                }
            }
            Msg::ToggleSchedule(id, enabled) => {
                return self.request(
                    client,
                    Request::SetScheduleEnabled { id, enabled },
                    Completion::ToggleSchedule,
                )
            }
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, _state: &'a DesktopState) -> Element<'a, Msg> {
        let tabs = [
            (Tab::Solo, Icon::Chat, "单人会话"),
            (Tab::Team, Icon::Team, "分栏团队"),
            (Tab::Office, Icon::File, "文件 / Office"),
            (Tab::Schedules, Icon::Clock, "定时任务"),
        ];
        let mut navigation = row![].spacing(4);
        for (tab, icon, name) in tabs {
            navigation = navigation.push(
                button(
                    row![icon.at(17), text(name)]
                        .spacing(7)
                        .align_y(iced::Center),
                )
                .padding([8, 13])
                .style(if self.tab == tab {
                    ui::selected
                } else {
                    ui::quiet
                })
                .on_press_maybe((self.tab != tab && !self.busy).then_some(Msg::Switch(tab))),
            );
        }
        let body = match self.tab {
            Tab::Solo | Tab::Team => self.chat(),
            Tab::Office => self.office(),
            Tab::Schedules => self.schedules(),
        };
        container(
            column![
                row![
                    text("个人工作台").font(ui::HEADING).size(18).width(Fill),
                    navigation,
                    iced::widget::space().width(Fill),
                    button("刷新")
                        .style(ui::tool)
                        .on_press_maybe((!self.busy).then_some(Msg::Refresh)),
                    button("返回群聊").style(ui::outline).on_press(Msg::Close),
                ]
                .spacing(6)
                .align_y(iced::Center),
                body,
                text(if self.busy {
                    "正在处理…"
                } else if self.status.is_empty() {
                    "离线文字工具 · 本机保存 · 与群聊分开"
                } else {
                    &self.status
                })
                .size(13)
                .style(ui::muted),
            ]
            .spacing(12)
            .height(Fill)
            .width(Fill),
        )
        .padding(16)
        .height(Fill)
        .width(Fill)
        .into()
    }

    fn chat(&self) -> Element<'_, Msg> {
        let slot = self.slot();
        let selected = self.sessions[slot].as_deref();
        let mut sessions = column![].spacing(6);
        for session in self
            .snapshot
            .sessions
            .iter()
            .filter(|s| s.lane == self.tab.lane())
        {
            sessions = sessions.push(
                button(text(&session.title).size(14))
                    .width(Fill)
                    .style(if Some(session.id.as_str()) == selected {
                        ui::selected
                    } else {
                        ui::quiet
                    })
                    .on_press_maybe((!self.busy).then(|| Msg::Select(session.id.clone()))),
            );
        }
        let new_session = column![
            text_input("新会话名称", &self.session_names[slot])
                .style(if self.snapshot.conversation.is_none() {
                    ui::inline_input
                } else {
                    ui::input
                })
                .padding(10)
                .on_input(Msg::NewName),
            button("新建会话")
                .style(ui::round)
                .padding([8, 15])
                .on_press_maybe(
                    (self.ready && !self.busy && !self.session_names[slot].trim().is_empty())
                        .then_some(Msg::CreateSession)
                )
        ]
        .align_x(iced::Right)
        .spacing(12);
        let list = column![
            text(if self.tab == Tab::Team {
                "独立队内会话"
            } else {
                "个人会话"
            })
            .font(ui::HEADING)
            .size(15),
            scrollable(sessions).style(ui::scroll).height(Fill),
        ]
        .spacing(10);
        let Some(conversation) = &self.snapshot.conversation else {
            let content = column![
                text("开始一段新会话").size(23).font(ui::HEADING),
                container(new_session).padding(13).style(ui::composer),
                text("可摘录要点、整理清单或统计字数。结果由本地规则生成，不调用模型。")
                    .size(13)
                    .style(ui::muted)
            ]
            .align_x(iced::Center)
            .spacing(18);
            let main = container(container(content).max_width(640).width(Fill))
                .padding(20)
                .center(Fill);
            return self.chat_layout(boxed(list).width(210).into(), main.into());
        };
        let side = boxed(list.push(new_session)).width(210);
        let mut history = column![].spacing(8).width(Fill);
        if let Some(before) = conversation.before {
            history = history.push(
                button("更早一页")
                    .style(ui::outline)
                    .on_press_maybe((!self.busy).then_some(Msg::Older(before))),
            );
        }
        if conversation.turns.is_empty() {
            history =
                history.push(text("暂无记录。可粘贴会议纪要，选择「整理清单」试试。").size(14));
        }
        for turn in &conversation.turns {
            history = history
                .push(
                    container(
                        container(text(&turn.input).size(15).line_height(1.55))
                            .padding([10, 16])
                            .style(|theme| ui::message(theme, true, false)),
                    )
                    .padding(iced::Padding::ZERO.left(36))
                    .align_right(Fill),
                )
                .push(
                    text(format!(
                        "本地规则 · {} · {}",
                        turn.operation.label(),
                        date(turn.at_ms)
                    ))
                    .font(ui::HEADING)
                    .style(ui::muted)
                    .size(13),
                )
                .push(text(&turn.output).size(15).line_height(1.55));
        }
        let draft = self.drafts.get(&conversation.session.id);
        let editor = draft.map_or(&self.empty_editor, |d| &d.editor);
        let input = editor.text();
        let operations = operation_buttons(
            draft.map_or(Operation::default(), |d| d.operation),
            !self.busy,
            Msg::ChatOperation,
        );
        let composer = column![
            text_editor(editor)
                .height(72)
                .size(15)
                .style(ui::editor)
                .padding(8)
                .placeholder("输入或粘贴文字，回车换行")
                .on_action(Msg::Compose),
            row![
                operations,
                iced::widget::space().width(Fill),
                text(format!("{} / {MAX_INPUT} 字节", input.len()))
                    .style(ui::muted)
                    .size(12),
                ui::hint(
                    button(Icon::Send.at(18))
                        .style(ui::round)
                        .padding(8)
                        .on_press_maybe(
                            (!self.busy && !input.trim().is_empty() && input.len() <= MAX_INPUT)
                                .then_some(Msg::Send)
                        ),
                    "发送",
                    iced::widget::tooltip::Position::Top
                )
            ]
            .align_y(iced::Center)
            .spacing(8)
        ]
        .spacing(6);
        let main = container(
            column![
                row![
                    text(&conversation.session.title)
                        .font(ui::HEADING)
                        .size(17)
                        .width(Fill),
                    button("最新记录")
                        .style(ui::tool)
                        .on_press_maybe((!self.busy).then_some(Msg::Refresh))
                ]
                .align_y(iced::Center),
                scrollable(history)
                    .style(ui::scroll)
                    .direction(ui::vertical())
                    .id(HISTORY)
                    .height(Fill)
                    .width(Fill),
                container(composer).padding(12).style(ui::composer)
            ]
            .spacing(12)
            .height(Fill)
            .width(Fill),
        )
        .padding([8, 16])
        .width(Fill);
        self.chat_layout(side.into(), main.into())
    }

    fn chat_layout<'a>(
        &'a self,
        side: Element<'a, Msg>,
        main: Element<'a, Msg>,
    ) -> Element<'a, Msg> {
        let mut layout = row![side, main].spacing(9).height(Fill);
        if self.tab == Tab::Team {
            let mut entries = column![].spacing(8).width(Fill);
            for event in &self.snapshot.activity {
                entries = entries.push(
                    column![
                        text(&event.title).size(13),
                        text(event.operation.label()).size(13),
                        text(date(event.at_ms)).size(12)
                    ]
                    .spacing(2),
                );
            }
            if self.snapshot.activity.is_empty() {
                entries = entries.push(text("暂无团队活动。").size(13));
            }
            layout = layout.push(
                boxed(
                    column![
                        text("团队活动 · 只读").size(15),
                        text("最近 12 条离线处理记录").size(12),
                        scrollable(entries).height(Fill)
                    ]
                    .spacing(8),
                )
                .width(195),
            );
        }
        layout.into()
    }

    fn office(&self) -> Element<'_, Msg> {
        let allow = !self.busy;
        let mut preview = column![
            text("原件预览 · 只读").size(17),
            text("支持 UTF-8 文本与 DOCX / PPTX / XLSX 文字；不运行宏、不修改原件。").size(12),
            button("选择文件…")
                .style(ui::outline)
                .on_press_maybe(allow.then_some(Msg::ChooseFile)),
        ]
        .spacing(8);
        if let Some(file) = &self.preview {
            preview = preview.push(text(&file.name).size(14));
            if file.truncated {
                preview = preview.push(text("仅显示文件的一部分。").size(12));
            }
            preview = preview.push(
                scrollable(
                    text(if file.text.trim().is_empty() {
                        "无可显示的文字。"
                    } else {
                        &file.text
                    })
                    .size(14),
                )
                .height(Fill),
            );
        } else {
            preview = preview.push(text("尚未选择文件。").size(13));
        }
        let note = self.note.text();
        let mut editor = text_editor(&self.note)
            .height(Fill)
            .placeholder("输入笔记；它与所选原件互不影响");
        if allow && self.ready {
            editor = editor.on_action(Msg::NoteEdit);
        }
        let notes = column![
            text("本地笔记").size(17),
            text(if self.note_dirty {
                "尚未保存"
            } else {
                "笔记保存至本机私有目录"
            })
            .size(12),
            editor,
            text(format!(
                "{} / {MAX_NOTE} 字节 · 导出不覆盖现有文件",
                note.len()
            ))
            .size(12),
            row![
                button("保存笔记").on_press_maybe(
                    (allow && self.ready && self.note_dirty && note.len() <= MAX_NOTE)
                        .then_some(Msg::SaveNote)
                ),
                button("导出 Markdown…").style(ui::outline).on_press_maybe(
                    (allow && self.ready && !note.trim().is_empty() && note.len() <= MAX_NOTE)
                        .then_some(Msg::ExportNote)
                ),
            ]
            .spacing(8),
            button("丢弃未保存改动并读回")
                .style(button::text)
                .on_press_maybe((allow && self.note_dirty).then_some(Msg::ReloadNote)),
        ]
        .spacing(8);
        row![
            boxed(preview).width(FillPortion(1)),
            boxed(notes).width(FillPortion(1))
        ]
        .spacing(9)
        .height(Fill)
        .into()
    }

    fn schedules(&self) -> Element<'_, Msg> {
        let input = self.schedule.editor.text();
        let interval_ok = self
            .schedule_interval
            .trim()
            .parse::<u32>()
            .is_ok_and(|n| (1..=10_080).contains(&n));
        let create = !self.busy
            && self.ready
            && interval_ok
            && !self.schedule_title.trim().is_empty()
            && !input.trim().is_empty()
            && input.len() <= MAX_INPUT;
        let form = boxed(
            column![
                text("新建个人定时任务").size(17),
                text("仅按固定规则处理下方文字。不会触发协作群、启动模型或运行命令。").size(13),
                text_input("名称", &self.schedule_title)
                    .style(ui::input)
                    .padding(8)
                    .on_input(Msg::ScheduleName),
                text("每隔多少分钟执行（1–10080）").size(12),
                text_input("例如：60", &self.schedule_interval)
                    .style(ui::input)
                    .padding(8)
                    .on_input(Msg::ScheduleInterval),
                operation_buttons(self.schedule.operation, !self.busy, Msg::ScheduleOperation),
                text_editor(&self.schedule.editor)
                    .height(Fill)
                    .placeholder("待处理的固定文本")
                    .on_action(Msg::ScheduleEdit),
                text(format!("{} / {MAX_INPUT} 字节", input.len())).size(12),
                button("创建（先停用）").on_press_maybe(create.then_some(Msg::CreateSchedule)),
            ]
            .spacing(9),
        )
        .width(FillPortion(1));
        let mut jobs = column![].spacing(8).width(Fill);
        for job in &self.snapshot.schedules {
            let enabled = job.next_due_ms.is_some();
            let mut details = column![
                row![
                    text(&job.title).size(15).width(Fill),
                    button(if enabled { "停用" } else { "启用" })
                        .style(if enabled { ui::outline } else { ui::primary })
                        .on_press_maybe(
                            (!self.busy).then(|| Msg::ToggleSchedule(job.id.clone(), !enabled))
                        )
                ]
                .align_y(iced::Center),
                text(format!(
                    "{} · 每 {} 分钟 · 已执行 {} 次",
                    job.operation.label(),
                    job.interval_minutes,
                    job.run_count
                ))
                .size(13),
                text(job.next_due_ms.map_or_else(
                    || "已停用".into(),
                    |next| format!("已启用 · 下次 {}", date(next))
                ))
                .size(13),
            ]
            .spacing(5);
            if let Some(run) = &job.last_run {
                details = details
                    .push(text(format!("最近执行 {}", date(run.at_ms))).size(12))
                    .push(text(&run.output).size(14));
            }
            jobs = jobs.push(container(details).style(ui::sheet).padding(8).width(Fill));
        }
        if self.snapshot.schedules.is_empty() {
            jobs = jobs.push(text("暂无定时任务。").size(14));
        }
        let list = boxed(column![
            text("个人任务").size(17),
            text("关闭工作台后，只要本机 SwarmBot 守护进程仍在运行就会继续。离线期间到期的任务下次只补一次，点「刷新」读取结果。 ").size(12),
            scrollable(jobs).height(Fill).width(Fill),
        ].spacing(8)).width(FillPortion(1));
        row![form, list].spacing(9).height(Fill).into()
    }
}

/// Runs blocking file work on its own thread so the UI executor never stalls.
async fn offload<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<Result<T, String>, String> {
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx.await.map_err(|_| "后台任务通道异常关闭。".to_owned())
}

fn boxed<'a>(contents: impl Into<Element<'a, Msg>>) -> iced::widget::Container<'a, Msg> {
    container(contents)
        .padding(14)
        .height(Fill)
        .style(|theme| ui::rail(theme).border(iced::border::rounded(12)))
}

fn operation_buttons(
    active: Operation,
    enabled: bool,
    message: impl Fn(Operation) -> Msg,
) -> iced::widget::Row<'static, Msg> {
    let mut buttons = row![].spacing(6);
    for op in Operation::ALL {
        buttons = buttons.push(
            button(text(op.label()).size(13))
                .style(if op == active {
                    ui::selected
                } else {
                    ui::outline
                })
                .on_press_maybe((enabled && op != active).then(|| message(op))),
        );
    }
    buttons
}

fn date(stamp: i64) -> String {
    let seconds = (stamp / 1000) as libc::time_t;
    let mut parts = std::mem::MaybeUninit::<libc::tm>::uninit();
    // localtime_r writes into our own tm, which we read only when conversion succeeded.
    if unsafe { libc::localtime_r(&seconds, parts.as_mut_ptr()) }.is_null() {
        return "时间不可用".into();
    }
    let parts = unsafe { parts.assume_init() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        parts.tm_year + 1900,
        parts.tm_mon + 1,
        parts.tm_mday,
        parts.tm_hour,
        parts.tm_min,
        parts.tm_sec
    )
}

use crate::native_picker::{picker, Choice};

#[cfg(test)]
mod tests {
    use super::*;
    use swarmbot::desktop::DesktopClientConfig;

    fn client() -> DesktopClient {
        DesktopClient::new(DesktopClientConfig {
            data_dir: std::env::temp_dir().join("swarmbot-personal-panel-test"),
            ..Default::default()
        })
        .unwrap()
    }

    fn reply(epoch: u64) -> Msg {
        Msg::Reply(epoch, Completion::Read, Ok(Box::default()))
    }

    #[test]
    fn close_discards_in_flight_reply_and_unblocks_panel() {
        let (mut panel, client) = (Panel::default(), client());
        panel.busy = true;
        let _ = panel.update(Msg::Close, &client);
        assert!(!panel.busy);
        let _ = panel.update(reply(0), &client);
        assert!(!panel.ready);
    }

    #[test]
    fn current_reply_is_applied() {
        let (mut panel, client) = (Panel::default(), client());
        panel.busy = true;
        let _ = panel.update(reply(0), &client);
        assert!(panel.ready && !panel.busy);
    }
}
