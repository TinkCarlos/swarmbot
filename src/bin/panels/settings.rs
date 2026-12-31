use super::ui;
use iced::futures::channel::oneshot;
use iced::widget::{button, checkbox, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Element, Fill, Task};
use serde_json::{json, Value};
use swarmbot::desktop::{DesktopClient, DesktopState};
use swarmbot::storage::{
    settings::{CleanupSummary, Diagnostics, Settings},
    ApiError, ApiResult,
};

#[derive(Debug, Clone, Copy)]
pub enum Operation {
    Load,
    Save,
    Diagnose,
    Preview,
    Confirm,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Open,
    Close,
    Refresh,
    Enabled(bool),
    Global(String),
    Engine(String),
    Bot(String),
    Retention(String),
    Save,
    Diagnose,
    Preview,
    Confirm,
    CancelPreview,
    Done(u64, Operation, ApiResult<Value>),
}

#[derive(Default)]
pub struct Panel {
    epoch: u64,
    pending: Option<Operation>,
    loaded: bool,
    enabled: bool,
    global: String,
    engine: String,
    bot: String,
    retention: String,
    diagnostics: Option<Diagnostics>,
    preview: Option<(CleanupSummary, Option<String>)>,
    error: Option<String>,
    notice: Option<String>,
}

impl Panel {
    fn request(&mut self, client: &DesktopClient, operation: Operation, body: Value) -> Task<Msg> {
        self.pending = Some(operation);
        self.error = None;
        self.notice = None;
        let epoch = self.epoch;
        let client = client.clone();
        let (sender, receiver) = oneshot::channel();
        std::thread::spawn(move || {
            let result = (|| {
                client.ensure_daemon_running()?;
                let response = swarmbot::runtime::call_uds(client.data_dir(), "Settings", body)?;
                match response.get("ok").and_then(Value::as_bool) {
                    Some(true) => Ok(response),
                    Some(false) => Err(ApiError::new(
                        "SETTINGS_FAILED",
                        format!(
                            "{}：{}",
                            response
                                .get("code")
                                .and_then(Value::as_str)
                                .unwrap_or("UNKNOWN"),
                            response
                                .get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("设置操作未完成。")
                        ),
                    )),
                    None => Err(ApiError::new("INVALID_RESPONSE", "设置响应缺少状态。")),
                }
            })();
            let _ = sender.send(result);
        });
        Task::perform(
            async move {
                receiver.await.unwrap_or_else(|_| {
                    Err(ApiError::new("INTERNAL_ERROR", "设置后台通道异常关闭。"))
                })
            },
            move |result| Msg::Done(epoch, operation, result),
        )
    }

    fn form(&self) -> ApiResult<Settings> {
        fn number(value: &str, label: &str, range: &str) -> ApiResult<usize> {
            value.trim().parse().map_err(|_| {
                ApiError::new("INVALID_SETTINGS", format!("{label}须为 {range} 的整数。"))
            })
        }
        let settings = Settings {
            enabled: self.enabled,
            global_limit: number(&self.global, "全局并发上限", "1–50")?,
            engine_limit: number(&self.engine, "每引擎并发上限", "1–30")?,
            bot_limit: number(&self.bot, "每 Bot 并发上限", "1–5")?,
            retention: number(&self.retention, "历史保留窗口", "20–5000")?,
        };
        settings.validate()?;
        Ok(settings)
    }

    fn read_response(&mut self, operation: Operation, response: Value) -> ApiResult<()> {
        fn field<T: serde::de::DeserializeOwned>(response: &Value, key: &str) -> ApiResult<T> {
            serde_json::from_value(response[key].clone()).map_err(|e| {
                ApiError::new("INVALID_RESPONSE", format!("设置响应字段 {key} 无效：{e}"))
            })
        }
        match operation {
            Operation::Load | Operation::Save => {
                let settings: Settings = field(&response, "settings")?;
                self.loaded = true;
                self.enabled = settings.enabled;
                self.global = settings.global_limit.to_string();
                self.engine = settings.engine_limit.to_string();
                self.bot = settings.bot_limit.to_string();
                self.retention = settings.retention.to_string();
                if matches!(operation, Operation::Save) {
                    self.notice = Some("独立设置已保存。".into());
                }
            }
            Operation::Diagnose => self.diagnostics = Some(field(&response, "diagnostics")?),
            Operation::Preview => {
                self.preview = Some((field(&response, "preview")?, field(&response, "token")?))
            }
            Operation::Confirm => {
                let removed: CleanupSummary = field(&response, "removed")?;
                self.notice = Some(format!(
                    "已清理 {} 棵运行树的 {} 个辅助文件（{} B）；数据库历史未变。",
                    removed.trees, removed.files, removed.bytes
                ));
            }
        }
        Ok(())
    }

    pub fn update(&mut self, msg: Msg, client: &DesktopClient) -> Task<Msg> {
        match msg {
            Msg::Open => {
                *self = Self {
                    epoch: self.epoch.wrapping_add(1),
                    ..Self::default()
                };
                return self.request(client, Operation::Load, json!({"action":"get"}));
            }
            Msg::Close => {
                *self = Self {
                    epoch: self.epoch.wrapping_add(1),
                    ..Self::default()
                };
            }
            Msg::Done(epoch, operation, result) if epoch == self.epoch => {
                self.pending = None;
                if let Err(error) =
                    result.and_then(|response| self.read_response(operation, response))
                {
                    self.error = Some(if matches!(operation, Operation::Confirm) {
                        format!("{} 请重新预览核对，不要直接重复确认。", error.message)
                    } else {
                        error.message
                    });
                }
            }
            _ if self.pending.is_some() => {}
            Msg::Refresh => {
                self.preview = None;
                return self.request(client, Operation::Load, json!({"action":"get"}));
            }
            Msg::Enabled(value) => self.enabled = value,
            Msg::Global(value) => self.global = value,
            Msg::Engine(value) => self.engine = value,
            Msg::Bot(value) => self.bot = value,
            Msg::Retention(value) => self.retention = value,
            Msg::Save if self.loaded => {
                self.notice = None;
                match self.form() {
                    Ok(settings) => {
                        self.preview = None;
                        return self.request(
                            client,
                            Operation::Save,
                            json!({"action":"save","settings":settings}),
                        );
                    }
                    Err(e) => self.error = Some(e.message),
                }
            }
            Msg::Diagnose => {
                self.diagnostics = None;
                return self.request(client, Operation::Diagnose, json!({"action":"diagnose"}));
            }
            Msg::Preview if self.loaded => {
                self.preview = None;
                return self.request(
                    client,
                    Operation::Preview,
                    json!({"action":"previewCleanup"}),
                );
            }
            Msg::Confirm => {
                if let Some((_, Some(token))) = self.preview.take() {
                    return self.request(
                        client,
                        Operation::Confirm,
                        json!({"action":"confirmCleanup","token":token}),
                    );
                }
            }
            Msg::CancelPreview => self.preview = None,
            _ => {}
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, state: &'a DesktopState) -> Element<'a, Msg> {
        let ready = self.pending.is_none();
        let editable = ready && self.loaded;
        let number = |title, hint, value, change: fn(String) -> Msg| {
            let input = text_input(hint, value)
                .style(ui::input)
                .padding(8)
                .width(Fill);
            column![
                text(title).size(15),
                if editable {
                    input.on_input(change)
                } else {
                    input
                }
            ]
            .spacing(5)
            .width(Fill)
        };
        let header = row![
            column![
                text("设置与诊断").font(ui::HEADING).size(24),
                text("SwarmBot · 仅修改独立应用状态")
                    .size(13)
                    .style(ui::muted)
            ]
            .spacing(4)
            .width(Fill),
            button("返回群聊")
                .style(ui::outline)
                .padding([8, 14])
                .on_press(Msg::Close)
        ]
        .align_y(Alignment::Center);
        let mut layout = column![header].spacing(16).padding(24).max_width(1050);
        if let Some(operation) = self.pending {
            let status = match operation {
                Operation::Load => "正在读取独立设置…",
                Operation::Save => "正在保存…",
                Operation::Diagnose => "正在检查本机存储…",
                Operation::Preview => "正在核对超窗运行树…",
                Operation::Confirm => "正在清理已确认的辅助文件…",
            };
            layout = layout.push(text(status).size(15));
        }
        if let Some(error) = &self.error {
            layout = layout.push(
                container(text(error).size(15))
                    .style(container::bordered_box)
                    .padding(10)
                    .width(Fill),
            );
        }
        if let Some(notice) = &self.notice {
            layout = layout.push(text(notice).size(15));
        }
        if self.loaded {
            let enabled = checkbox(self.enabled).label("允许提交新轮次");
            layout = layout.push(
                column![
                    text("运行设置").size(20),
                    if editable {
                        enabled.on_toggle(Msg::Enabled)
                    } else {
                        enabled
                    },
                    text("关闭后仍可查看历史、停止已有运行；不会更改原插件。").size(14),
                    row![
                        number("全局并发", "1–50", &self.global, Msg::Global),
                        number("每引擎并发", "1–30", &self.engine, Msg::Engine),
                        number("每 Bot 并发", "1–5", &self.bot, Msg::Bot),
                        number("历史保留窗口", "20–5000", &self.retention, Msg::Retention),
                    ]
                    .spacing(12),
                    row![
                        button("保存设置")
                            .style(ui::primary)
                            .padding([8, 16])
                            .on_press_maybe(editable.then_some(Msg::Save)),
                        button("重新读取")
                            .style(ui::outline)
                            .padding([8, 14])
                            .on_press_maybe(ready.then_some(Msg::Refresh))
                    ]
                    .spacing(10),
                ]
                .spacing(9),
            );
        } else if ready {
            layout = layout.push(
                row![
                    text(state.connection_mode.label()).size(14),
                    button("重试读取").on_press(Msg::Refresh)
                ]
                .spacing(10),
            );
        }
        let mut diagnosis = column![
            text("本机诊断").font(ui::HEADING).size(18),
            button("检查本机存储")
                .style(ui::outline)
                .padding([8, 14])
                .on_press_maybe(ready.then_some(Msg::Diagnose))
        ]
        .spacing(7);
        if let Some(info) = &self.diagnostics {
            let apfs = match info.apfs {
                Some(true) => "检测到 APFS，未验证或启用 CoW 执行",
                Some(false) => "数据目录不在 APFS 卷上，不能据此启用 CoW 写入",
                None => "非 macOS，未检测 APFS",
            };
            diagnosis = diagnosis.push(text(format!("{} · 卷格式 {} · {apfs}", info.platform, info.filesystem)).size(14))
                .push(text(format!("SQLite {} · 日志 {} · 同步级别 {} · 外键 {} · 数据库及旁文件 {} B · 占用/待核实派发 {}",
                    info.sqlite_version, info.journal_mode, info.synchronous, if info.foreign_keys { "开启" } else { "关闭" }, info.database_bytes, info.active_dispatches)).size(14));
        }
        layout = layout.push(diagnosis);
        let mut cleanup = column![
            text("手动清理辅助文件").size(20),
            text("按已保存的保留窗口预览。只处理已确认终态且超窗整树的本应用辅助文件，不删群聊、数据库历史或未知现场。" ).size(14),
            button("预览清理范围").style(ui::outline).padding([8, 14]).on_press_maybe(editable.then_some(Msg::Preview)),
        ].spacing(7);
        if let Some((preview, token)) = &self.preview {
            cleanup = cleanup.push(text(format!("可清理 {} 棵运行树、{} 个文件（{} B）。另有 {} 棵超窗树的目录或内容无法安全确认，已跳过。", preview.trees, preview.files, preview.bytes, preview.skipped_trees)).size(15));
            if token.is_some() {
                cleanup = cleanup.push(
                    row![
                        button("确认清理（不可撤销）")
                            .style(button::danger)
                            .on_press_maybe(ready.then_some(Msg::Confirm)),
                        button("取消")
                            .style(ui::outline)
                            .padding([8, 14])
                            .on_press_maybe(ready.then_some(Msg::CancelPreview)),
                    ]
                    .spacing(10),
                );
            }
        }
        container(scrollable(
            container(layout.push(cleanup)).width(Fill).center_x(Fill),
        ))
        .width(Fill)
        .height(Fill)
        .into()
    }
}
