use super::ui;
use iced::futures::channel::oneshot;
use iced::widget::{
    button, checkbox, column, container, operation, row, scrollable, text, text_input,
};
use iced::{Element, Fill, Task};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::fmt;
use swarmbot::desktop::{DesktopClient, DesktopState};
use swarmbot::protocol::BotSummaryView;
use swarmbot::storage::groups::{ArchivedGroup, GroupDetails, GroupForm};
use swarmbot::{new_uuid, runtime, utf16_len, MAX_GROUP_MEMBERS, MAX_GROUP_NAME_UTF16};

// Keep the host window at or above this size while showing the group panel.
pub const MIN_SIZE: iced::Size = iced::Size::new(880.0, 560.0);

const NAME: &str = "group-settings-name";
const WORKSPACE: &str = "group-settings-workspace";

#[derive(Clone, Debug)]
pub enum Msg {
    Open(Option<String>),
    OpenArchive,
    Close(Option<String>),
    Cancel,
    Reload,
    Next(String),
    SuggestName(String),
    Name(String),
    Workspace(String),
    Coordinator(String),
    Member(String, bool),
    Save,
    Archive,
    Delete,
    Confirm,
    KeepEditing,
    Finished(Job, Result<Value, Failure>),
}

#[derive(Clone, Copy, Debug)]
pub enum Job {
    Bots,
    Group,
    Archived,
    Save,
    Hide,
}

#[derive(Clone, Debug)]
pub struct Failure {
    code: String,
    message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Draft {
    name: String,
    workspace: String,
    coordinator: String,
    members: Vec<String>,
}

impl From<&GroupForm> for Draft {
    fn from(form: &GroupForm) -> Self {
        Self {
            name: form.name.clone(),
            workspace: form.workspace_dir.clone().unwrap_or_default(),
            coordinator: form.coordinator_bot_id.clone(),
            members: form.member_bot_ids.clone(),
        }
    }
}

#[derive(Default)]
struct FieldErrors {
    name: Option<String>,
    workspace: Option<String>,
    coordinator: Option<String>,
    members: Option<String>,
}

#[derive(Clone, Copy)]
enum Confirm {
    Leave,
    Reload,
    Delete,
}

#[derive(Default)]
pub struct Panel {
    pub(super) suggested_name: String,
    archive_list: bool,
    target: Option<String>,
    detail: Option<GroupDetails>,
    create_id: String,
    draft: Draft,
    saved: Draft,
    bots: Option<Vec<BotSummaryView>>,
    archived: Vec<ArchivedGroup>,
    next: Option<String>,
    busy: bool,
    confirm: Option<Confirm>,
    error: Option<String>,
    fields: FieldErrors,
    saved_workspace: Option<(String, Option<String>)>,
}

impl Panel {
    fn reset(&mut self) {
        *self = Self {
            saved_workspace: self.saved_workspace.take(),
            suggested_name: std::mem::take(&mut self.suggested_name),
            ..Self::default()
        };
    }

    pub fn has_unsaved_changes(&self) -> bool {
        self.draft != self.saved
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn saved_workspace_label(&self, id: &str) -> Option<&str> {
        self.saved_workspace
            .as_ref()
            .filter(|(key, _)| key == id)
            .and_then(|(_, label)| label.as_deref())
    }

    pub fn update(&mut self, msg: Msg, state: &DesktopState, client: &DesktopClient) -> Task<Msg> {
        if let Msg::Finished(job, result) = msg {
            self.busy = false;
            if let Err(error) = result.and_then(|value| self.apply(job, value)) {
                return self.show_error(error, job);
            }
            return match job {
                Job::Save => self.close(self.detail.as_ref().map(|g| g.id.clone())),
                Job::Hide => self.close(None),
                Job::Bots if self.target.is_none() => operation::focus(NAME),
                _ => Task::none(),
            };
        }
        if self.busy {
            return Task::none();
        }
        if self.confirm.is_some() && !matches!(msg, Msg::Confirm | Msg::KeepEditing) {
            return Task::none();
        }
        match msg {
            Msg::SuggestName(value) => {
                self.suggested_name = value;
                Task::none()
            }
            Msg::Open(target) if !self.has_unsaved_changes() => {
                self.reset();
                if target.is_none() {
                    self.draft.name = std::mem::take(&mut self.suggested_name);
                }
                self.target = target;
                self.create_id = new_uuid();
                self.load(client)
            }
            Msg::OpenArchive if !self.has_unsaved_changes() => {
                self.reset();
                self.archive_list = true;
                self.load(client)
            }
            Msg::Next(after) if self.archive_list => self.send(
                client,
                Job::Archived,
                json!({"action":"listArchived", "after":after}),
            ),
            Msg::Cancel => {
                if self.has_unsaved_changes() {
                    self.confirm = Some(Confirm::Leave);
                    Task::none()
                } else {
                    self.close(None)
                }
            }
            Msg::Reload => {
                if self.has_unsaved_changes() && self.target.is_some() {
                    self.confirm = Some(Confirm::Reload);
                    Task::none()
                } else {
                    self.load(client)
                }
            }
            Msg::KeepEditing => {
                self.confirm = None;
                Task::none()
            }
            Msg::Confirm => match self.confirm.take() {
                Some(Confirm::Leave) => self.close(None),
                Some(Confirm::Reload) => self.load(client),
                Some(Confirm::Delete) => self.change_status(client, "delete"),
                None => Task::none(),
            },
            Msg::Name(value) => {
                self.draft.name = value;
                self.fields.name = None;
                Task::none()
            }
            Msg::Workspace(value) => {
                self.draft.workspace = value;
                self.fields.workspace = None;
                Task::none()
            }
            Msg::Coordinator(value) => {
                self.draft.members.retain(|id| id != &value);
                self.draft.coordinator = value;
                self.fields.coordinator = None;
                self.fields.members = None;
                Task::none()
            }
            Msg::Member(id, checked) => {
                if checked && !self.draft.members.contains(&id) {
                    self.draft.members.push(id);
                } else if !checked {
                    self.draft.members.retain(|member| member != &id);
                }
                self.fields.members = None;
                Task::none()
            }
            Msg::Save if !self.archive_list && (self.target.is_none() || self.detail.is_some()) => {
                self.save(state, client)
            }
            Msg::Archive
                if !self.has_unsaved_changes()
                    && self.detail.as_ref().is_some_and(|g| g.status == "active") =>
            {
                self.change_status(client, "archive")
            }
            Msg::Delete if self.detail.is_some() => {
                self.confirm = Some(Confirm::Delete);
                Task::none()
            }
            _ => Task::none(),
        }
    }

    fn load(&mut self, client: &DesktopClient) -> Task<Msg> {
        if self.archive_list {
            self.send(client, Job::Archived, json!({"action":"listArchived"}))
        } else if let Some(id) = &self.target {
            self.send(client, Job::Group, json!({"action":"get", "groupId":id}))
        } else {
            self.send(client, Job::Bots, json!({"action":"bots"}))
        }
    }

    fn apply(&mut self, job: Job, value: Value) -> Result<(), Failure> {
        match job {
            Job::Bots => self.bots = Some(decode(&value, "bots")?),
            Job::Group | Job::Save => {
                let group: GroupDetails = decode(&value, "group")?;
                self.draft = Draft::from(&group.form);
                self.saved = self.draft.clone();
                self.saved_workspace = Some((group.id.clone(), group.workspace_label.clone()));
                self.detail = Some(group);
                self.fields = FieldErrors::default();
            }
            Job::Archived => {
                let items = decode(&value, "items")?;
                let next = decode(&value, "next")?;
                self.archived = items;
                self.next = next;
            }
            Job::Hide => {}
        }
        Ok(())
    }

    fn show_error(&mut self, error: Failure, job: Job) -> Task<Msg> {
        let message = error.message;
        self.error = Some(
            if matches!(job, Job::Save | Job::Hide)
                && matches!(
                    error.code.as_str(),
                    "DAEMON_UNAVAILABLE" | "INVALID_RESPONSE"
                )
            {
                format!("未收到群设置的确认回执；请先核对群组状态再操作。{message}")
            } else {
                message.clone()
            },
        );
        match error.code.as_str() {
            "INVALID_GROUP_NAME" => {
                self.fields.name = Some(message);
                operation::focus(NAME)
            }
            "INVALID_WORKSPACE" => {
                self.fields.workspace = Some(message);
                operation::focus(WORKSPACE)
            }
            "INVALID_COORDINATOR" => {
                self.fields.coordinator = Some(message);
                Task::none()
            }
            "INVALID_MEMBERS" => {
                self.fields.members = Some(message);
                Task::none()
            }
            _ => Task::none(),
        }
    }

    fn close(&mut self, target: Option<String>) -> Task<Msg> {
        self.reset();
        Task::done(Msg::Close(target))
    }

    fn catalog<'a>(&'a self, state: &'a DesktopState) -> &'a [BotSummaryView] {
        self.bots.as_deref().unwrap_or(&state.bots)
    }

    fn save(&mut self, state: &DesktopState, client: &DesktopClient) -> Task<Msg> {
        let draft = &self.draft;
        let name = draft.name.trim();
        let workspace = (!draft.workspace.trim().is_empty()).then_some(draft.workspace.as_str());
        let fields = FieldErrors {
            name: (!(1..=MAX_GROUP_NAME_UTF16).contains(&utf16_len(name)))
                .then(|| "群名称须为 1～80 个 UTF-16 单元，不能全为空格。".into()),
            workspace: workspace
                .filter(|path| !std::path::Path::new(path).is_absolute())
                .map(|_| "请填写绝对目录，例如 /Users/name/Projects，或留空。".into()),
            coordinator: draft
                .coordinator
                .is_empty()
                .then(|| "请选择一个群主。".into()),
            members: if !(1..=MAX_GROUP_MEMBERS).contains(&draft.members.len()) {
                Some("请选择 1～20 个专职成员。".into())
            } else if draft.members.contains(&draft.coordinator) {
                Some("群主不能同时担任专职成员。".into())
            } else {
                let known_unavailable = draft.members.iter().any(|id| {
                    self.catalog(state)
                        .iter()
                        .any(|bot| bot.id == *id && !bot.enabled)
                });
                known_unavailable.then(|| "请移除已停用的成员。".into())
            },
        };
        self.fields = fields;
        if self.fields.name.is_some()
            || self.fields.workspace.is_some()
            || self.fields.coordinator.is_some()
            || self.fields.members.is_some()
        {
            self.error = Some("请检查下面标出的字段，已保留其余输入。".into());
            if self.fields.name.is_some() {
                return operation::focus(NAME);
            }
            if self.fields.workspace.is_some() {
                return operation::focus(WORKSPACE);
            }
            return Task::none();
        }
        let form = json!({"name":name,"workspaceDir":workspace,"coordinatorBotId":draft.coordinator,"memberBotIds":draft.members});
        let body = if let Some(group) = &self.detail {
            json!({"action":if group.status == "archived" {"restore"} else {"update"},"groupId":group.id,"expectedConfigRevision":group.config_revision,"form":form})
        } else {
            json!({"action":"create","createId":self.create_id,"form":form})
        };
        self.send(client, Job::Save, body)
    }

    fn change_status(&mut self, client: &DesktopClient, action: &str) -> Task<Msg> {
        let Some(group) = &self.detail else {
            return Task::none();
        };
        let mut body = json!({"action":action,"groupId":group.id,"expectedConfigRevision":group.config_revision});
        if action == "delete" {
            body["confirm"] = json!(true);
        }
        self.send(client, Job::Hide, body)
    }

    fn send(&mut self, client: &DesktopClient, job: Job, body: Value) -> Task<Msg> {
        self.busy = true;
        self.error = None;
        let client = client.clone();
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || {
            let result = client
                .ensure_daemon_running()
                .and_then(|()| runtime::call_uds(client.data_dir(), "ManageGroup", body));
            let result = match result {
                Ok(value) if value["ok"] == true => Ok(value),
                Ok(value) if value["ok"] == false => Err(Failure {
                    code: value["code"].as_str().unwrap_or("INVALID_RESPONSE").into(),
                    message: value["error"]
                        .as_str()
                        .unwrap_or("守护进程未返回可读的错误原因。")
                        .into(),
                }),
                Ok(_) => Err(invalid_response()),
                Err(e) => Err(Failure {
                    code: e.code.into(),
                    message: e.message,
                }),
            };
            // A dropped desktop receiver means the window has already gone away.
            drop(tx.send(result));
        });
        Task::perform(
            async move { rx.await.unwrap_or_else(|_| Err(invalid_response())) },
            move |result| Msg::Finished(job, result),
        )
    }

    pub fn view<'a>(&'a self, state: &'a DesktopState) -> Element<'a, Msg> {
        let saving = self.is_busy();
        let available = !saving && self.confirm.is_none();
        let title = if self.archive_list {
            "已归档的群组"
        } else if self.target.is_none() {
            "新建协作群组"
        } else {
            "群设置与成员管理"
        };
        let mut screen = column![row![
            text(title).font(ui::HEADING).size(24).width(Fill),
            action("关闭", available.then_some(Msg::Cancel))
        ]
        .align_y(iced::Center)]
        .spacing(20);
        if saving {
            screen = screen.push(text("正在读取或保存群组，请稍候…"));
        }
        if let Some(message) = &self.error {
            screen = screen.push(text(message).style(text::danger));
        }
        if self.archive_list {
            let mut list =
                column![text("归档的群组不出现在群聊列表。恢复不会重启旧任务。")].spacing(9);
            if self.archived.is_empty() && !saving {
                list = list.push(text("当前页没有归档群组。"));
            }
            for group in &self.archived {
                list = list.push(
                    row![
                        text(&group.name).width(Fill),
                        action(
                            "查看 / 恢复",
                            available.then(|| Msg::Open(Some(group.id.clone())))
                        )
                    ]
                    .align_y(iced::Center),
                );
            }
            screen = screen.push(scrollable(list).width(Fill).height(Fill)).push(
                row![
                    action("刷新 / 回到首页", available.then_some(Msg::Reload)),
                    action(
                        "下一页",
                        self.next.clone().filter(|_| available).map(Msg::Next)
                    ),
                ]
                .spacing(12),
            );
        } else if self.target.is_some() && self.detail.is_none() {
            screen = screen.push(action("重新读取", available.then_some(Msg::Reload)));
        } else {
            let archived = self
                .detail
                .as_ref()
                .is_some_and(|group| group.status == "archived");
            screen = screen.push(
                scrollable(self.editor(state, available))
                    .width(Fill)
                    .height(Fill),
            );
            if archived {
                screen = screen.push(text(
                    "这是归档群组。可调整无效成员或解绑目录，再恢复到群聊列表。",
                ));
            }
            let footer = if let Some(confirm) = self.confirm {
                self.confirmation(confirm)
            } else {
                let mut actions = row![action(
                    if archived {
                        "恢复并进入群聊"
                    } else {
                        "保存并进入群聊"
                    },
                    available.then_some(Msg::Save)
                )
                .style(ui::primary)]
                .spacing(10);
                if self.detail.is_some() {
                    actions = actions.push(action("重新读取", available.then_some(Msg::Reload)));
                    if !archived {
                        actions = actions.push(action(
                            "归档群组",
                            (available && !self.has_unsaved_changes()).then_some(Msg::Archive),
                        ));
                    }
                    actions = actions.push(
                        button("删除群组")
                            .style(button::danger)
                            .on_press_maybe(available.then_some(Msg::Delete)),
                    );
                }
                actions.into()
            };
            screen = screen.push(footer);
        }
        container(
            container(screen)
                .padding(26)
                .max_width(1000)
                .width(Fill)
                .height(Fill),
        )
        .center_x(Fill)
        .into()
    }

    fn editor<'a>(&'a self, state: &'a DesktopState, enabled: bool) -> Element<'a, Msg> {
        let catalog = self.catalog(state);
        let bot_options: Vec<BotOption> = catalog
            .iter()
            .filter(|b| b.enabled)
            .map(BotOption::from)
            .collect();
        let current = bot_options
            .iter()
            .find(|option| option.id == self.draft.coordinator)
            .cloned();
        let mut fields = column![
            text("群名称 · 必填").font(ui::HEADING).size(15),
            text_input("例如：代码评审组", &self.draft.name)
                .id(NAME)
                .padding(10)
                .style(ui::input)
                .on_input_maybe(enabled.then_some(Msg::Name)),
        ]
        .spacing(8)
        .width(Fill);
        fields = field_error(fields, &self.fields.name)
            .push(text("工作区目录 · 可选").font(ui::HEADING).size(15))
            .push(
                text_input("/Users/name/Projects", &self.draft.workspace)
                    .id(WORKSPACE)
                    .padding(10)
                    .style(ui::input)
                    .on_input_maybe(enabled.then_some(Msg::Workspace)),
            );
        fields = field_error(fields, &self.fields.workspace).push(
            text("只保存目录及其身份，不授予文件写入权限。")
                .size(13)
                .style(ui::muted),
        );
        fields = fields.push(text("主控群主 · 必选一位").font(ui::HEADING).size(15));
        if enabled {
            for bot in bot_options {
                let selected = self.draft.coordinator == bot.id;
                fields = fields.push(
                    button(text(bot.to_string()))
                        .padding([10, 12])
                        .width(Fill)
                        .style(if selected { ui::selected } else { ui::outline })
                        .on_press(Msg::Coordinator(bot.id)),
                );
            }
        } else if let Some(option) = current.as_ref() {
            fields = fields.push(text(option.to_string()));
        }
        if !self.draft.coordinator.is_empty()
            && !catalog
                .iter()
                .any(|bot| bot.id == self.draft.coordinator && bot.enabled)
        {
            fields = fields.push(
                text(format!(
                    "已保存群主：{}（当前不可用）",
                    self.draft.coordinator
                ))
                .style(text::danger),
            );
        }
        fields = field_error(fields, &self.fields.coordinator);
        let mut members = column![text(format!(
            "专职成员 · 已选 {} 位（至少 1 位）",
            self.draft.members.len()
        ))
        .font(ui::HEADING)
        .size(15)]
        .spacing(8)
        .width(Fill);
        members = field_error(members, &self.fields.members);
        if catalog.is_empty() {
            members = members.push(text(
                "还没有助手。请返回首页启用离线团队，或在「助手与导入」里添加助手。",
            ));
        }
        for bot in catalog {
            let selected = self.draft.members.contains(&bot.id);
            if bot.enabled || selected {
                let label = format!(
                    "{}{}",
                    BotOption::from(bot),
                    if bot.enabled { "" } else { "（已停用）" }
                );
                let id = bot.id.clone();
                members = members.push(
                    checkbox(selected).spacing(10).label(label).on_toggle_maybe(
                        (enabled && id != self.draft.coordinator && (bot.enabled || selected))
                            .then_some(move |checked| Msg::Member(id.clone(), checked)),
                    ),
                );
            }
        }
        for missing in self
            .draft
            .members
            .iter()
            .filter(|id| !catalog.iter().any(|bot| &bot.id == *id))
        {
            let id = missing.clone();
            members = members.push(
                checkbox(true)
                    .label(format!("{id}（当前不可用）"))
                    .on_toggle_maybe(
                        enabled.then_some(move |checked| Msg::Member(id.clone(), checked)),
                    ),
            );
        }
        row![
            fields,
            container(members).padding(18).style(ui::sheet).width(Fill)
        ]
        .spacing(32)
        .width(Fill)
        .into()
    }

    fn confirmation(&self, choice: Confirm) -> Element<'_, Msg> {
        let (warn, confirm) = match choice {
            Confirm::Leave => ("这份群设置有尚未保存的修改。退出后会丢弃这些修改。", "放弃修改并关闭"),
            Confirm::Reload => ("重新读取成功后会用已保存内容替换当前输入。", "确认重新读取"),
            Confirm::Delete => ("删除后不能恢复。仅隐藏群聊并解除工作区绑定，不会删除目录或文件。未保存的修改也会丢弃。", "确认删除群组"),
        };
        column![
            text(warn).style(text::danger),
            row![
                action("返回表单", Some(Msg::KeepEditing)),
                button(confirm).style(button::danger).on_press(Msg::Confirm)
            ]
            .spacing(10)
        ]
        .spacing(8)
        .into()
    }
}

fn action(label: &str, message: Option<Msg>) -> button::Button<'_, Msg> {
    button(label)
        .padding([8, 16])
        .style(ui::outline)
        .on_press_maybe(message)
}

fn field_error<'a>(
    column: iced::widget::Column<'a, Msg>,
    message: &'a Option<String>,
) -> iced::widget::Column<'a, Msg> {
    match message {
        Some(message) => column.push(text(message).size(14).style(text::danger)),
        None => column,
    }
}

#[derive(Clone, PartialEq, Eq)]
struct BotOption {
    id: String,
    display: String,
}

impl From<&BotSummaryView> for BotOption {
    fn from(bot: &BotSummaryView) -> Self {
        Self {
            id: bot.id.clone(),
            display: format!(
                "{} · {} · {}",
                bot.name,
                bot.id,
                if bot.executable_offline_stub {
                    "离线替身".into()
                } else {
                    if bot.agent == "codex" {
                        "Codex（需订阅授权）".into()
                    } else {
                        format!("{}（执行未开放）", bot.agent)
                    }
                }
            ),
        }
    }
}

impl fmt::Display for BotOption {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display)
    }
}

fn invalid_response() -> Failure {
    Failure {
        code: "INVALID_RESPONSE".into(),
        message: "没有收到有效的群设置回执。".into(),
    }
}

fn decode<T: DeserializeOwned>(value: &Value, key: &str) -> Result<T, Failure> {
    serde_json::from_value(value.get(key).cloned().ok_or_else(invalid_response)?).map_err(|e| {
        Failure {
            code: "INVALID_RESPONSE".into(),
            message: format!("群设置回执的 {key} 字段无效：{e}"),
        }
    })
}
