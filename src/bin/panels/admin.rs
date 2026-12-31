use super::ui;
use iced::futures::channel::oneshot;
use iced::widget::{
    button, checkbox, column, container, operation, pick_list, row, rule, scrollable, space, text,
    text_editor, text_input,
};
use iced::{Element, Fill, Task};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use swarmbot::admin::{
    BotBasics, BotDetails, BotOverview, Health, ImportReport, ImportStatus, ModelProfile, AGENTS,
    PERMISSIONS, SEATBELT_PROFILES,
};
use swarmbot::desktop::{DesktopClient, DesktopState};
use swarmbot::{runtime, OFFLINE_STUB_AGENT};

#[derive(Clone, Debug)]
pub enum Msg {
    Open,
    Close,
    DiscardChanges,
    KeepEditing,
    DiscardAndNavigate,
    Navigate(Destination),
    Id(String),
    Name(String),
    Agent(String),
    Enabled(bool),
    Permission(String),
    Duty(text_editor::Action),
    Detail(Field, String),
    Extra(usize, ModelField, String),
    AddExtra,
    RemoveExtra(usize),
    SaveBot,
    SaveDetails,
    SourceChanged(String),
    PreviewImport,
    ApplyImport,
    Finished(Result<Value, String>),
}

#[derive(Clone, Debug)]
pub enum Destination {
    List,
    New,
    Edit(String),
    Health(Vec<String>),
    Import,
}

#[derive(Clone, Copy, Debug)]
pub enum Field {
    Model(ModelField),
    Fallback,
    Peers,
    Tokens,
    Seatbelt,
}

#[derive(Clone, Copy, Debug)]
pub enum ModelField {
    Agent,
    Name,
    Context,
    Effort,
    Speed,
}

#[derive(Default, PartialEq)]
enum Screen {
    #[default]
    Directory,
    Health,
    Import,
}

enum Pending {
    List,
    Details(BotOverview),
    SaveBot,
    SaveDetails,
    Health,
    Preview,
    Apply,
}

impl Pending {
    fn writes(&self) -> bool {
        matches!(self, Self::SaveBot | Self::SaveDetails | Self::Apply)
    }
}

struct DetailEditor {
    stored: BotDetails,
    value: BotDetails,
    duty: text_editor::Content,
    fallback: String,
    peers: String,
    tokens: String,
}

impl DetailEditor {
    fn new(details: BotDetails) -> Self {
        Self {
            duty: text_editor::Content::with_text(&details.routing_prompt),
            fallback: details.fallback_bot_ids.join(", "),
            peers: details.allowed_peer_ids.join(", "),
            tokens: details
                .max_total_tokens
                .map_or_else(String::new, |n| n.to_string()),
            value: details.clone(),
            stored: details,
        }
    }

    fn dirty(&self) -> bool {
        self.value != self.stored
            || self.fallback != self.stored.fallback_bot_ids.join(", ")
            || self.peers != self.stored.allowed_peer_ids.join(", ")
            || self.tokens
                != self
                    .stored
                    .max_total_tokens
                    .map_or_else(String::new, |n| n.to_string())
    }

    fn payload(&self) -> Result<BotDetails, String> {
        let mut d = self.value.clone();
        d.fallback_bot_ids = list_ids(&self.fallback);
        d.allowed_peer_ids = list_ids(&self.peers);
        d.max_total_tokens = if self.tokens.trim().is_empty() {
            None
        } else {
            Some(
                self.tokens
                    .trim()
                    .parse()
                    .map_err(|_| "maxTotalTokens：单次 Token 上限须为正整数。")?,
            )
        };
        Ok(d)
    }
}

struct Editor {
    create: bool,
    blocked_command: bool,
    original: BotBasics,
    basics: BotBasics,
    details: DetailEditor,
}

impl Editor {
    fn new(basics: BotBasics, details: BotDetails, create: bool, blocked_command: bool) -> Self {
        Self {
            create,
            blocked_command,
            original: basics.clone(),
            basics,
            details: DetailEditor::new(details),
        }
    }

    fn dirty(&self) -> bool {
        self.original != self.basics || self.details.dirty()
    }
}

#[derive(Default)]
pub struct Panel {
    screen: Screen,
    items: Vec<BotOverview>,
    editor: Option<Editor>,
    close_prompt: bool,
    navigate_prompt: Option<Destination>,
    pending: Option<Pending>,
    notice: Option<(bool, String)>,
    health: BTreeMap<String, Health>,
    recent_health: Vec<Health>,
    source: String,
    report: Option<ImportReport>,
    applied: bool,
}

impl Panel {
    /// The host routes Close first, and hides/refreshes only when this returns true.
    pub fn can_close(&self) -> bool {
        self.pending.is_none() && !self.editor.as_ref().is_some_and(Editor::dirty)
    }

    fn request(&mut self, client: &DesktopClient, pending: Pending, body: Value) -> Task<Msg> {
        let client = client.clone();
        let writes = pending.writes();
        self.pending = Some(pending);
        self.notice = None;
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || {
            let response = client
                .ensure_daemon_running()
                .map_err(|e| e.to_string())
                .and_then(|_| {
                    let value =
                        runtime::call_uds(client.data_dir(), "Admin", body).map_err(|e| {
                            if writes {
                                format!(
                                    "写入结果待核实。请刷新列表或重开管理页确认，不会自动重试。{e}"
                                )
                            } else {
                                e.to_string()
                            }
                        })?;
                    match value.get("ok").and_then(Value::as_bool) {
                        Some(true) => Ok(value),
                        Some(false) => Err(value
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("守护进程拒绝请求。")
                            .to_owned()),
                        None => Err("守护进程响应缺少 ok 字段，请刷新核对结果。".into()),
                    }
                });
            let _ = tx.send(response);
        });
        Task::perform(
            async move {
                rx.await
                    .unwrap_or_else(|_| Err("请求无回执，请刷新核对结果。".into()))
            },
            Msg::Finished,
        )
    }

    fn load(&mut self, client: &DesktopClient) -> Task<Msg> {
        self.request(client, Pending::List, json!({"action":"list"}))
    }

    fn navigate(&mut self, next: Destination, client: &DesktopClient) -> Task<Msg> {
        self.screen = Screen::Directory;
        self.notice = None;
        self.editor = None;
        match next {
            Destination::List => self.load(client),
            Destination::New => {
                let bot = BotBasics {
                    id: String::new(),
                    name: String::new(),
                    agent: OFFLINE_STUB_AGENT.into(),
                    enabled: true,
                };
                self.editor = Some(Editor::new(bot, BotDetails::default(), true, false));
                operation::focus("admin-id")
            }
            Destination::Edit(id) => {
                if let Some(bot) = self.items.iter().find(|bot| bot.basics.id == id).cloned() {
                    self.request(
                        client,
                        Pending::Details(bot),
                        json!({"action":"details","id":id}),
                    )
                } else {
                    Task::none()
                }
            }
            Destination::Health(ids) => {
                self.screen = Screen::Health;
                self.recent_health.clear();
                let paths = swarmbot::tool_update::search_dirs();
                self.request(
                    client,
                    Pending::Health,
                    json!({"action":"health","ids":ids,"searchDirs":paths}),
                )
            }
            Destination::Import => {
                self.screen = Screen::Import;
                self.report = None;
                self.applied = false;
                Task::none()
            }
        }
    }

    pub fn update(&mut self, msg: Msg, client: &DesktopClient) -> Task<Msg> {
        if let Msg::Finished(result) = msg {
            if let Some(pending) = self.pending.take() {
                if let Err(error) = result.and_then(|reply| self.receive(pending, reply)) {
                    return self.form_error(error);
                }
            }
            return Task::none();
        }
        if self.pending.is_some() {
            return Task::none();
        }
        match msg {
            Msg::Open => {
                if !self.can_close() {
                    return Task::none();
                }
                self.screen = Screen::Directory;
                self.editor = None;
                self.items.clear();
                self.health.clear();
                return self.load(client);
            }
            Msg::Close => {
                self.navigate_prompt = None;
                self.close_prompt = !self.can_close();
                if self.can_close() {
                    self.editor = None;
                    self.report = None;
                }
            }
            Msg::DiscardChanges if self.close_prompt => {
                self.close_prompt = false;
                self.editor = None;
                self.report = None;
            }
            Msg::KeepEditing => {
                self.close_prompt = false;
                self.navigate_prompt = None;
            }
            Msg::DiscardAndNavigate => {
                if let Some(next) = self.navigate_prompt.take() {
                    return self.navigate(next, client);
                }
            }
            Msg::Navigate(next) => {
                if self.editor.as_ref().is_some_and(Editor::dirty) {
                    self.navigate_prompt = Some(next);
                } else {
                    return self.navigate(next, client);
                }
            }
            Msg::SourceChanged(path) => {
                self.source = path;
                self.report = None;
                self.applied = false;
                self.notice = None;
            }
            Msg::PreviewImport if self.screen == Screen::Import => {
                self.report = None;
                self.applied = false;
                let path = (!self.source.trim().is_empty()).then(|| self.source.trim());
                return self.request(
                    client,
                    Pending::Preview,
                    json!({"action":"preview_import","source":path}),
                );
            }
            Msg::ApplyImport if self.screen == Screen::Import => {
                if let Some(preview_id) = self
                    .report
                    .as_mut()
                    .and_then(|report| report.preview_id.take())
                {
                    return self.request(
                        client,
                        Pending::Apply,
                        json!({"action":"apply_import","previewId":preview_id}),
                    );
                }
            }
            other => {
                if self.close_prompt || self.navigate_prompt.is_some() {
                    return Task::none();
                }
                let Some(editor) = &mut self.editor else {
                    return Task::none();
                };
                match other {
                    Msg::Id(value) if editor.create => editor.basics.id = value,
                    Msg::Name(value) => editor.basics.name = value,
                    Msg::Agent(value) => editor.basics.agent = value,
                    Msg::Enabled(value) => editor.basics.enabled = value,
                    Msg::Permission(value) => editor.details.value.permission_mode = value,
                    Msg::Duty(action) => {
                        let edited = action.is_edit();
                        editor.details.duty.perform(action);
                        if !edited {
                            return Task::none();
                        }
                        editor.details.value.routing_prompt = editor.details.duty.text();
                    }
                    Msg::Detail(field, value) => match field {
                        Field::Model(ModelField::Name) => {
                            editor.details.value.model = optional(value)
                        }
                        Field::Model(ModelField::Context) => {
                            editor.details.value.context_window = optional(value)
                        }
                        Field::Model(ModelField::Effort) => {
                            editor.details.value.reasoning_effort = optional(value)
                        }
                        Field::Model(ModelField::Speed) => {
                            editor.details.value.speed_mode = optional(value)
                        }
                        Field::Model(ModelField::Agent) => {}
                        Field::Fallback => editor.details.fallback = value,
                        Field::Peers => editor.details.peers = value,
                        Field::Tokens => editor.details.tokens = value,
                        Field::Seatbelt => {
                            editor.details.value.seatbelt_profile =
                                (value != "默认").then_some(value)
                        }
                    },
                    Msg::Extra(index, field, value) => {
                        if let Some(p) = editor.details.value.extra_models.get_mut(index) {
                            match field {
                                ModelField::Agent => p.agent = value,
                                ModelField::Name => p.model = optional(value),
                                ModelField::Context => p.context_window = optional(value),
                                ModelField::Effort => p.reasoning_effort = optional(value),
                                ModelField::Speed => p.speed_mode = optional(value),
                            }
                        }
                    }
                    Msg::AddExtra if editor.details.value.extra_models.len() < 4 => {
                        let agent = if editor.basics.agent == OFFLINE_STUB_AGENT {
                            "pi"
                        } else {
                            &editor.basics.agent
                        };
                        editor.details.value.extra_models.push(ModelProfile {
                            agent: agent.into(),
                            model: None,
                            context_window: None,
                            reasoning_effort: None,
                            speed_mode: None,
                        });
                    }
                    Msg::RemoveExtra(i) if i < editor.details.value.extra_models.len() => {
                        editor.details.value.extra_models.remove(i);
                    }
                    Msg::SaveBot => {
                        let body =
                            json!({"action":"save_bot","bot":editor.basics,"create":editor.create});
                        return self.request(client, Pending::SaveBot, body);
                    }
                    Msg::SaveDetails
                        if !editor.create && editor.basics.agent == editor.original.agent =>
                    {
                        match editor.details.payload() {
                            Ok(value) => {
                                let body = json!({"action":"save_details","id":editor.basics.id,"details":value});
                                return self.request(client, Pending::SaveDetails, body);
                            }
                            Err(err) => {
                                self.notice = Some((true, err));
                                return Task::none();
                            }
                        }
                    }
                    _ => return Task::none(),
                }
                self.notice = None;
            }
        }
        Task::none()
    }

    fn form_error(&mut self, error: String) -> Task<Msg> {
        let focus = error.split_once('：').and_then(|(field, _)| match field {
            "id" => Some("admin-id"),
            "name" => Some("admin-name"),
            "routingPrompt" => Some("admin-duty"),
            _ => None,
        });
        self.notice = Some((true, error));
        focus.map_or_else(Task::none, operation::focus)
    }

    fn field_error(&self, field: &str) -> Option<&str> {
        let (true, error) = self.notice.as_ref()? else {
            return None;
        };
        let (key, message) = error.split_once('：')?;
        (key == field).then_some(message)
    }

    fn receive(&mut self, pending: Pending, reply: Value) -> Result<(), String> {
        match pending {
            Pending::List => self.items = payload(reply, "items")?,
            Pending::Details(item) => {
                self.editor = Some(Editor::new(
                    item.basics,
                    payload(reply, "details")?,
                    false,
                    item.has_blocked_command,
                ));
            }
            Pending::SaveBot => {
                let item: BotOverview = payload(reply, "item")?;
                if let Some(e) = &mut self.editor {
                    e.create = false;
                    e.original = item.basics.clone();
                    e.basics = item.basics.clone();
                }
                self.health.remove(&item.basics.id);
                if let Some(old) = self
                    .items
                    .iter_mut()
                    .find(|b| b.basics.id == item.basics.id)
                {
                    *old = item;
                } else {
                    self.items.push(item);
                    self.items.sort_by(|a, b| a.basics.id.cmp(&b.basics.id));
                }
                self.notice = Some((false, "基本配置已保存。".into()));
            }
            Pending::SaveDetails => {
                let details: BotDetails = payload(reply, "details")?;
                if let Some(e) = &mut self.editor {
                    self.health.remove(&e.basics.id);
                    if let Some(b) = self.items.iter_mut().find(|b| b.basics.id == e.basics.id) {
                        b.permission_mode = details.permission_mode.clone();
                    }
                    e.details = DetailEditor::new(details);
                }
                self.notice = Some((
                    false,
                    "职责与权限已保存。收回的写权限不会随重新授权恢复到旧轮次。".into(),
                ));
            }
            Pending::Health => {
                self.recent_health = payload(reply, "health")?;
                self.health
                    .extend(self.recent_health.iter().map(|h| (h.id.clone(), h.clone())));
            }
            Pending::Preview => self.report = Some(payload(reply, "report")?),
            Pending::Apply => {
                self.report = Some(payload(reply, "report")?);
                self.applied = true;
            }
        }
        Ok(())
    }

    pub fn view<'a>(&'a self, state: &'a DesktopState, codex_enabled: bool) -> Element<'a, Msg> {
        let enabled =
            self.pending.is_none() && !self.close_prompt && self.navigate_prompt.is_none();
        let title = match self.screen {
            Screen::Directory => "Bot 管理",
            Screen::Health => "Bot 健康检查",
            Screen::Import => "导入 Antigravity Bot 配置",
        };
        let mut contents = column![row![
            text(title).font(ui::HEADING).size(24),
            space::horizontal(),
            secondary("关闭", enabled, Msg::Close)
        ]
        .align_y(iced::Center)]
        .spacing(12);
        if self.screen == Screen::Directory {
            contents = contents.push(
                text(if codex_enabled {
                    "仅 Codex 可在登录和订阅额度核验通过后运行。其他 CLI 只能保存配置，不执行自定义命令。"
                } else {
                    "当前为离线模式。七类 CLI 只能保存配置，不执行真实 CLI 或自定义命令。"
                })
                .size(13),
            );
        }
        if self.close_prompt || self.navigate_prompt.is_some() {
            contents = contents.push(
                container(
                    row![
                        text("有未保存的改动。").width(Fill),
                        secondary("继续编辑", true, Msg::KeepEditing),
                        button(if self.close_prompt {
                            "放弃并关闭"
                        } else {
                            "放弃并继续"
                        })
                        .style(button::danger)
                        .on_press(if self.close_prompt {
                            Msg::DiscardChanges
                        } else {
                            Msg::DiscardAndNavigate
                        }),
                    ]
                    .spacing(8)
                    .align_y(iced::Center),
                )
                .style(ui::sheet)
                .padding(8),
            );
        } else if let Some((error, message)) = &self.notice {
            contents = contents.push(
                container(text(message).size(14).style(if *error {
                    text::danger
                } else {
                    text::success
                }))
                .padding(8)
                .style(ui::sheet)
                .width(Fill),
            );
        } else if let Some(pending) = &self.pending {
            contents = contents.push(
                text(if pending.writes() {
                    "正在保存，请等待回执…"
                } else {
                    "正在读取…"
                })
                .size(13),
            );
        }
        let body = match self.screen {
            Screen::Directory => self.view_directory(state, enabled),
            Screen::Health => self.view_health(enabled),
            Screen::Import => self.view_import(enabled),
        };
        container(contents.push(rule::horizontal(1)).push(body))
            .padding(18)
            .width(Fill)
            .height(Fill)
            .into()
    }

    fn view_directory<'a>(&'a self, state: &'a DesktopState, enabled: bool) -> Element<'a, Msg> {
        let group = state.selected_group();
        let group_ids = group.map(|g| {
            let mut ids = vec![g.coordinator_bot_id.clone()];
            ids.extend(
                g.member_bot_ids
                    .iter()
                    .filter(|id| **id != g.coordinator_bot_id)
                    .cloned(),
            );
            ids
        });
        let toolbar = row![
            button("新建 Bot")
                .style(ui::primary)
                .on_press_maybe(enabled.then_some(Msg::Navigate(Destination::New))),
            secondary("导入配置", enabled, Msg::Navigate(Destination::Import)),
            button("检查当前群全部成员")
                .style(ui::outline)
                .on_press_maybe(
                    group_ids
                        .filter(|_| enabled)
                        .map(|ids| Msg::Navigate(Destination::Health(ids)))
                ),
            space::horizontal(),
            secondary("刷新列表", enabled, Msg::Navigate(Destination::List)),
        ]
        .spacing(8)
        .align_y(iced::Center);
        let mut bots = column![].spacing(5).width(Fill);
        for bot in &self.items {
            let b = &bot.basics;
            let selected = self
                .editor
                .as_ref()
                .is_some_and(|e| !e.create && e.basics.id == b.id);
            let real_cli = b.agent != OFFLINE_STUB_AGENT;
            let state = if !b.enabled {
                "已停用"
            } else if bot.has_blocked_command {
                "命令被阻止"
            } else if real_cli {
                "仅配置"
            } else {
                "已启用"
            };
            let health = self
                .health
                .get(&b.id)
                .map(|h| {
                    if h.path.is_some() {
                        " · 登录未知"
                    } else if real_cli {
                        " · 路径不可用"
                    } else {
                        " · 已检查"
                    }
                })
                .unwrap_or("");
            bots = bots.push(
                button(
                    column![
                        text(&b.name).font(ui::HEADING).size(14),
                        text(format!("{} · {}", b.id, b.agent)).size(12),
                        text(format!("{state} · {}{health}", bot.permission_mode)).size(12)
                    ]
                    .spacing(2),
                )
                .padding([6, 8])
                .width(Fill)
                .style(if selected { ui::selected } else { ui::outline })
                .on_press_maybe(
                    (enabled && !selected).then(|| Msg::Navigate(Destination::Edit(b.id.clone()))),
                ),
            );
        }
        let sidebar = column![
            text(format!("Bot 列表 · {} 个", self.items.len())).size(14),
            scrollable(bots).style(ui::scroll).height(Fill)
        ]
        .width(246)
        .spacing(8);
        let details: Element<'_, Msg> = match &self.editor {
            Some(editor) => self.view_editor(editor, enabled),
            None => column![
                text(if self.items.is_empty() {
                    "开始配置 Bot"
                } else {
                    "选择一个 Bot"
                })
                .size(18),
                text(if self.items.is_empty() {
                    "新建可用于本地测试的离线 Bot，或先预览现有 Antigravity 配置。"
                } else {
                    "从左侧选择一个 Bot，编辑职责和权限，或只读检查 CLI 路径。"
                })
                .size(14),
            ]
            .padding(12)
            .spacing(8)
            .into(),
        };
        column![
            toolbar,
            text(group.map_or_else(
                || "尚未选中群组。选中群组后可检查群主与全部成员。".into(),
                |g| format!("当前群：{}（含群主）", g.name)
            ))
            .size(13),
            row![
                sidebar,
                rule::vertical(1),
                container(details).width(Fill).height(Fill)
            ]
            .height(Fill)
            .spacing(14),
        ]
        .spacing(12)
        .height(Fill)
        .into()
    }

    fn view_editor<'a>(&'a self, e: &'a Editor, enabled: bool) -> Element<'a, Msg> {
        let editor_title = if e.create { "新建 Bot" } else { "编辑 Bot" };
        let mut base = column![
            text(editor_title).size(18),
            row![
                validated_field(
                    "Bot ID（保存后不可改）",
                    self.field_error("id"),
                    input(
                        "例如 review-bot",
                        &e.basics.id,
                        enabled && e.create,
                        Msg::Id
                    )
                    .id("admin-id"),
                ),
                validated_field(
                    "名称",
                    self.field_error("name"),
                    input("例如 代码审查员", &e.basics.name, enabled, Msg::Name).id("admin-name"),
                ),
            ]
            .spacing(10),
            row![
                field(
                    "引擎",
                    choices(&AGENTS, &e.basics.agent, enabled, Msg::Agent)
                ),
                checkbox(e.basics.enabled)
                    .label("启用此 Bot")
                    .on_toggle_maybe(enabled.then_some(Msg::Enabled)),
            ]
            .spacing(12)
            .align_y(iced::Center),
        ]
        .spacing(8);
        if e.blocked_command {
            base = base.push(
                text("此 Bot 有旧自定义命令：已禁止执行，管理界面不显示或编辑该命令。")
                    .size(13)
                    .style(text::danger),
            );
        }
        base = base.push(
            row![
                button(if e.create {
                    "创建 Bot"
                } else {
                    "保存基本配置"
                })
                .on_press_maybe(
                    (enabled && (e.create || e.basics != e.original)).then_some(Msg::SaveBot)
                ),
                secondary(
                    "检查该 Bot",
                    enabled && !e.create,
                    Msg::Navigate(Destination::Health(vec![e.original.id.clone()]))
                ),
            ]
            .spacing(8),
        );
        if e.create {
            return scrollable(base.push(
                text("创建后可继续填写职责、权限和模型配置。停用不会删除现有群历史。").size(13),
            ))
            .height(Fill)
            .into();
        }
        let d = &e.details.value;
        let mut editing_duty = text_editor(&e.details.duty)
            .id("admin-duty")
            .placeholder("说明何时调用该 Bot，以及它负责什么")
            .height(84)
            .padding(8)
            .size(14);
        if enabled {
            editing_duty = editing_duty.on_action(Msg::Duty);
        }
        let seatbelt = [
            "默认",
            SEATBELT_PROFILES[0],
            SEATBELT_PROFILES[1],
            SEATBELT_PROFILES[2],
        ];
        let mut detail = column![
            text("职责与能力配置").size(17),
            text("agent 或 full 配合 workspace_write 可参与文件交付。每轮仍需明确授权，不运行外部命令。").size(13),
            row![
                field(
                    "权限模式",
                    choices(&PERMISSIONS, &d.permission_mode, enabled, Msg::Permission)
                ),
                field(
                    "macOS Seatbelt",
                    choices(
                        &seatbelt,
                        d.seatbelt_profile.as_deref().unwrap_or("默认"),
                        enabled,
                        |v| Msg::Detail(Field::Seatbelt, v)
                    )
                )
            ]
            .spacing(10),
            validated_field("路由职责", self.field_error("routingPrompt"), editing_duty),
            field(
                "主模型",
                model_input(ModelField::Name, &d.model, enabled, |f, v| Msg::Detail(
                    Field::Model(f),
                    v
                ))
            ),
            row![
                field(
                    "上下文档位",
                    model_input(ModelField::Context, &d.context_window, enabled, |f, v| {
                        Msg::Detail(Field::Model(f), v)
                    })
                ),
                field(
                    "推理档位",
                    model_input(ModelField::Effort, &d.reasoning_effort, enabled, |f, v| {
                        Msg::Detail(Field::Model(f), v)
                    })
                ),
                field(
                    "速度档位",
                    model_input(ModelField::Speed, &d.speed_mode, enabled, |f, v| {
                        Msg::Detail(Field::Model(f), v)
                    })
                ),
            ]
            .spacing(8),
            row![
                field(
                    "备援 Bot ID（逗号分隔）",
                    input("留空表示无", &e.details.fallback, enabled, |v| {
                        Msg::Detail(Field::Fallback, v)
                    })
                ),
                field(
                    "允许协作 Bot ID（逗号分隔）",
                    input("留空表示未配置", &e.details.peers, enabled, |v| {
                        Msg::Detail(Field::Peers, v)
                    })
                ),
            ]
            .spacing(10),
            field(
                "单次 Token 上限",
                input("留空表示未设置", &e.details.tokens, enabled, |v| {
                    Msg::Detail(Field::Tokens, v)
                })
            ),
            row![
                text(format!("附加模型 · {} / 4", d.extra_models.len())).size(14),
                space::horizontal(),
                secondary(
                    "添加附加模型",
                    enabled && d.extra_models.len() < 4,
                    Msg::AddExtra
                )
            ]
            .align_y(iced::Center),
        ]
        .spacing(9);
        for (index, p) in d.extra_models.iter().enumerate() {
            detail = detail
                .push(rule::horizontal(1))
                .push(
                    row![
                        field(
                            "CLI 引擎",
                            choices(&AGENTS[1..], &p.agent, enabled, move |v| Msg::Extra(
                                index,
                                ModelField::Agent,
                                v
                            ))
                        ),
                        field(
                            "模型",
                            model_input(ModelField::Name, &p.model, enabled, move |f, v| {
                                Msg::Extra(index, f, v)
                            })
                        ),
                        secondary("移除", enabled, Msg::RemoveExtra(index)),
                    ]
                    .align_y(iced::Center)
                    .spacing(6),
                )
                .push(
                    row![
                        field(
                            "上下文档位",
                            model_input(
                                ModelField::Context,
                                &p.context_window,
                                enabled,
                                move |f, v| Msg::Extra(index, f, v)
                            )
                        ),
                        field(
                            "推理档位",
                            model_input(
                                ModelField::Effort,
                                &p.reasoning_effort,
                                enabled,
                                move |f, v| Msg::Extra(index, f, v)
                            )
                        ),
                        field(
                            "速度档位",
                            model_input(ModelField::Speed, &p.speed_mode, enabled, move |f, v| {
                                Msg::Extra(index, f, v)
                            })
                        ),
                    ]
                    .spacing(6),
                );
        }
        let agent_changed = e.basics.agent != e.original.agent;
        column![
            scrollable(base.push(rule::horizontal(1)).push(detail).padding([0, 10])).height(Fill),
            row![
                button("保存职责与能力").on_press_maybe(
                    (enabled && !agent_changed && e.details.dirty()).then_some(Msg::SaveDetails)
                ),
                text(if agent_changed {
                    "请先保存新的引擎。"
                } else {
                    "两区独立保存。"
                })
                .size(13),
            ]
            .spacing(10)
            .align_y(iced::Center),
        ]
        .spacing(9)
        .height(Fill)
        .into()
    }

    fn view_health(&self, enabled: bool) -> Element<'_, Msg> {
        let mut list = column![].spacing(10).width(Fill);
        for h in &self.recent_health {
            list = list.push(
                column![
                    text(format!("{} · {} · {}", h.name, h.id, h.agent)).size(16),
                    text(&h.path_status).size(14),
                    text(
                        h.path
                            .as_ref()
                            .map_or_else(|| "路径：—".into(), |p| format!("路径：{}", p.display()))
                    )
                    .size(13),
                    text(format!(
                        "登录态：{}　能力：{}",
                        h.login_status, h.capability
                    ))
                    .size(13),
                    rule::horizontal(1),
                ]
                .spacing(5),
            );
        }
        column![
            row![secondary("返回 Bot 列表", enabled, Msg::Navigate(Destination::List)), secondary("重新检查", enabled && !self.recent_health.is_empty(), Msg::Navigate(Destination::Health(self.recent_health.iter().map(|h| h.id.clone()).collect())))].spacing(8),
            text("健康检查不启动 CLI。Codex 模式还会检查本机登录配置，实际调用前才在线核实。找到程序不代表可以运行。").size(14),
            text("权限档位：chat（对话） · plan（计划） · ask（需审批） · agent（工作区） · full（完全权限）").size(13),
            scrollable(list).height(Fill),
        ].spacing(10).height(Fill).into()
    }

    fn view_import(&self, enabled: bool) -> Element<'_, Msg> {
        let mut page = column![
            secondary("返回 Bot 列表", enabled, Msg::Navigate(Destination::List)),
            text("先预览，再确认导入。只读原文件，不读取 settings.json；命令、参数和凭据字段不会导入。已有 ID 不覆盖。" ).size(14),
            row![field("手动指定 JSON（绝对路径，可留空）", input("留空使用 Antigravity 的默认 bots.json", &self.source, enabled, Msg::SourceChanged)),
                button("只读预览").style(ui::outline).on_press_maybe(enabled.then_some(Msg::PreviewImport)),
            ].spacing(8).align_y(iced::Center),
        ].spacing(10);
        let Some(report) = &self.report else {
            return page.into();
        };
        if !report.found {
            return page
                .push(
                    text(if self.source.trim().is_empty() {
                        "未检测到 Antigravity 插件配置。可指定导出文件或直接新建 Bot。"
                    } else {
                        "未找到该导出文件，请检查路径后重新预览。"
                    })
                    .size(14),
                )
                .into();
        }
        let count = |status| report.rows.iter().filter(|r| r.status == status).count();
        let conflicts =
            count(ImportStatus::SkippedExisting) + count(ImportStatus::SkippedDuplicate);
        page = page.push(
            text(if self.applied {
                format!(
                    "已导入 {} 个 · 冲突跳过 {conflicts} 个 · 异常跳过 {} 个。原目录未修改。",
                    count(ImportStatus::Imported),
                    count(ImportStatus::Invalid)
                )
            } else {
                format!(
                    "待导入 {} 个 · 冲突跳过 {conflicts} 个 · 异常跳过 {} 个",
                    count(ImportStatus::Ready),
                    count(ImportStatus::Invalid)
                )
            })
            .size(15),
        );
        let mut rows = column![].spacing(6);
        for r in &report.rows {
            let status = match r.status {
                ImportStatus::Ready => "待确认",
                ImportStatus::Imported => "已导入",
                ImportStatus::SkippedExisting => "跳过 · 本地已存在",
                ImportStatus::SkippedDuplicate => "跳过 · 源重复 ID",
                ImportStatus::Invalid => "跳过 · 格式异常",
            };
            let label = format!(
                "#{}　{}　{}",
                r.number,
                r.id.as_deref().unwrap_or("无合法 ID"),
                status
            );
            rows = rows.push(
                column![
                    text(label).size(14),
                    text(r.reason.clone().unwrap_or_else(|| format!(
                        "{} · {} · {}",
                        r.name.as_deref().unwrap_or(""),
                        r.agent.as_deref().unwrap_or(""),
                        r.permission_mode.as_deref().unwrap_or("")
                    )))
                    .size(13),
                    rule::horizontal(1)
                ]
                .spacing(3),
            );
        }
        page = page.push(scrollable(rows).height(Fill));
        if self.applied {
            page = page.push(
                button("完成并查看 Bot 列表")
                    .on_press_maybe(enabled.then_some(Msg::Navigate(Destination::List))),
            );
        } else if report.preview_id.is_some() {
            page = page.push(
                button(text(format!(
                    "确认导入 {} 个 Bot",
                    count(ImportStatus::Ready)
                )))
                .on_press_maybe(enabled.then_some(Msg::ApplyImport)),
            );
        }
        page.height(Fill).into()
    }
}

fn payload<T: DeserializeOwned>(mut reply: Value, field: &str) -> Result<T, String> {
    serde_json::from_value(reply[field].take())
        .map_err(|_| format!("守护进程的 {field} 响应无法解析，请刷新核对。"))
}

fn list_ids(value: &str) -> Vec<String> {
    value
        .split([',', '，'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

fn optional(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

fn secondary(label: &str, enabled: bool, msg: Msg) -> iced::widget::Button<'_, Msg> {
    button(label)
        .style(ui::outline)
        .on_press_maybe(enabled.then_some(msg))
}

fn input<'a>(
    placeholder: &'a str,
    value: &'a str,
    enabled: bool,
    on_input: impl Fn(String) -> Msg + 'a,
) -> iced::widget::TextInput<'a, Msg> {
    let input = text_input(placeholder, value)
        .style(ui::input)
        .padding(7)
        .size(14);
    if enabled {
        input.on_input(on_input)
    } else {
        input
    }
}

fn model_input<'a>(
    which: ModelField,
    value: &'a Option<String>,
    enabled: bool,
    on_input: impl Fn(ModelField, String) -> Msg + 'a,
) -> iced::widget::TextInput<'a, Msg> {
    input(
        "留空使用默认",
        value.as_deref().unwrap_or(""),
        enabled,
        move |v| on_input(which, v),
    )
}

fn field<'a>(label: &'a str, widget: impl Into<Element<'a, Msg>>) -> iced::widget::Column<'a, Msg> {
    column![text(label).size(13), widget.into()]
        .spacing(4)
        .width(Fill)
}

fn choices<'a>(
    options: &[&str],
    selected: &str,
    enabled: bool,
    action: impl Fn(String) -> Msg + 'a,
) -> Element<'a, Msg> {
    if enabled {
        pick_list(
            options.iter().map(|&s| s.to_owned()).collect::<Vec<_>>(),
            Some(selected.to_owned()),
            action,
        )
        .padding(7)
        .width(Fill)
        .text_size(14)
        .into()
    } else {
        text(selected.to_owned()).size(14).into()
    }
}

fn validated_field<'a>(
    label: &'a str,
    error: Option<&'a str>,
    widget: impl Into<Element<'a, Msg>>,
) -> iced::widget::Column<'a, Msg> {
    let field = field(label, widget);
    if let Some(error) = error {
        field.push(text(error).size(12).style(text::danger))
    } else {
        field
    }
}
