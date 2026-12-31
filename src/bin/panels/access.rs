use super::ui;
use iced::futures::channel::oneshot;
use iced::widget::{button, column, row, text};
use iced::{clipboard, Element, Task};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use swarmbot::desktop::{DesktopClient, DesktopState};
use swarmbot::storage::{ApiError, ApiResult};

#[derive(Clone)]
pub enum Msg {
    Open,
    Close,
    Disable,
    Refresh,
    Copy,
    Finished(u64, ApiResult<Value>),
}

impl fmt::Debug for Msg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Open => "Open",
            Self::Close => "Close",
            Self::Disable => "Disable",
            Self::Refresh => "Refresh",
            Self::Copy => "Copy",
            Self::Finished(..) => "Finished(…)",
        })
    }
}

#[derive(Default)]
pub struct Panel {
    busy: bool,
    // Bumped on Close so a reply issued before it cannot resurrect a discarded login code.
    epoch: u64,
    enabled: Option<bool>,
    proxy_seen: bool,
    origin: Option<String>,
    login: Option<(String, Instant)>,
    notice: String,
}

impl Panel {
    pub fn view<'a>(&'a self, _state: &'a DesktopState) -> Element<'a, Msg> {
        let status = match self.enabled {
            Some(true) if self.proxy_seen => "WebUI 已开启，反代已联系过主机",
            Some(true) => "WebUI 已开启，等待可信 HTTPS 反代",
            Some(false) => "WebUI 已关闭",
            None => "尚未确认 WebUI 状态",
        };
        let mut content = column![
            row![
                text("远程访问")
                    .size(24)
                    .font(ui::HEADING)
                    .width(iced::Fill),
                button("返回").style(ui::outline).on_press(Msg::Close)
            ]
            .spacing(12)
            .align_y(iced::Center),
            text(status).size(16).font(ui::HEADING),
            text("需先配置可信 HTTPS 反代。默认不监听；不会开启明文 LAN 端口。"),
            text("IM 已关闭：渠道身份和原始投递编号尚未验证。"),
            row![
                button(if self.enabled == Some(true) {
                    "更换登录码并撤销旧会话"
                } else {
                    "开启 WebUI"
                })
                .style(ui::primary)
                .on_press_maybe((!self.busy).then_some(Msg::Open)),
                button("关闭 WebUI").style(ui::outline).on_press_maybe(
                    (!self.busy && self.enabled != Some(false)).then_some(Msg::Disable)
                ),
                button("刷新状态")
                    .style(ui::outline)
                    .on_press_maybe((!self.busy).then_some(Msg::Refresh)),
            ]
            .spacing(8),
            text(&self.notice),
        ]
        .spacing(12)
        .padding(16);
        if let Some(origin) = &self.origin {
            content = content.push(text(format!("浏览器入口：{origin}")));
        }
        if let Some((code, _)) = self
            .login
            .as_ref()
            .filter(|(_, until)| Instant::now() < *until)
        {
            content = content
                .push(text(
                    "一次性登录码（2 分钟内有效，仅在受信 HTTPS 页面输入；不要分享）：",
                ))
                .push(text(code))
                .push(button("复制登录码").style(ui::outline).on_press(Msg::Copy));
        }
        content.into()
    }

    pub fn update(&mut self, msg: Msg, client: &DesktopClient) -> Task<Msg> {
        let action = match msg {
            Msg::Open => "open",
            Msg::Disable => "close",
            Msg::Refresh => "status",
            Msg::Close => {
                self.epoch += 1;
                self.busy = false;
                self.login = None;
                return Task::none();
            }
            Msg::Copy => {
                return if let Some((code, _)) = self
                    .login
                    .as_ref()
                    .filter(|(_, until)| Instant::now() < *until)
                {
                    clipboard::write(code.clone())
                } else {
                    Task::none()
                };
            }
            Msg::Finished(epoch, _) if epoch != self.epoch => return Task::none(),
            Msg::Finished(_, result) => {
                self.busy = false;
                match result {
                    Ok(value) => {
                        self.enabled = value["enabled"].as_bool();
                        self.proxy_seen = value["proxySeen"].as_bool().unwrap_or(false);
                        self.origin = value["origin"].as_str().map(str::to_owned);
                        if let (Some(code), Some(seconds)) = (
                            value["loginCode"].as_str(),
                            value["expiresInSeconds"].as_u64(),
                        ) {
                            self.login = Some((
                                code.to_owned(),
                                Instant::now() + Duration::from_secs(seconds.min(120)),
                            ));
                        } else if self.enabled != Some(true) {
                            self.login = None;
                        }
                        self.notice.clear();
                    }
                    Err(err) => {
                        self.enabled = None;
                        self.origin = None;
                        self.login = None;
                        self.notice = err.message;
                    }
                }
                return Task::none();
            }
        };
        if self.busy {
            return Task::none();
        }
        self.busy = true;
        self.notice = "正在读取主机…".into();
        if action != "status" {
            self.login = None;
        }
        let client = client.clone();
        let epoch = self.epoch;
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(request(&client, action));
        });
        Task::future(async move {
            Msg::Finished(
                epoch,
                rx.await.unwrap_or_else(|_| {
                    Err(ApiError::new("WEBUI_UNAVAILABLE", "远程访问状态未确认。"))
                }),
            )
        })
    }
}

/// Mirrors `runtime::socket_dir_path` (crate-private): long data dirs keep their socket under /tmp.
fn runtime_socket(dir: &Path) -> PathBuf {
    let socket = dir.join("runtime.sock");
    if socket.as_os_str().as_encoded_bytes().len() <= 96 {
        return socket;
    }
    let digest = Sha256::digest(dir.as_os_str().as_encoded_bytes());
    let hex16: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    // SAFETY: geteuid has no preconditions and cannot fail.
    let euid = unsafe { libc::geteuid() };
    PathBuf::from(format!("/tmp/swarmbot-s-{euid}-{hex16}/runtime.sock"))
}

fn request(client: &DesktopClient, action: &str) -> ApiResult<Value> {
    let unavailable = || {
        ApiError::new(
            "WEBUI_UNAVAILABLE",
            "没有收到主机确认。请刷新状态；无法确认关闭时请在本机检查守护进程。",
        )
    };
    if action == "open" {
        client.ensure_daemon_running().map_err(|_| unavailable())?;
    }
    let value =
        match swarmbot::runtime::call_uds(client.data_dir(), "Access", json!({"action":action})) {
            Ok(value) => value,
            Err(err)
                if action != "open"
                    && err.code == "DAEMON_UNAVAILABLE"
                    && !runtime_socket(client.data_dir()).exists() =>
            {
                return Ok(json!({"ok":true,"enabled":false}));
            }
            Err(_) => return Err(unavailable()),
        };
    match (value["ok"].as_bool(), value["code"].as_str()) {
        (Some(true), _) => Ok(value),
        (_, Some("WEBUI_PROXY_REQUIRED")) => Err(ApiError::new(
            "WEBUI_PROXY_REQUIRED",
            "未开启：请先配置 0600 的 webui-proxy.json 与可信 HTTPS 反代（见 docs/webui.md）。",
        )),
        (_, Some("WEBUI_UNAVAILABLE")) => Err(ApiError::new(
            "WEBUI_UNAVAILABLE",
            "未开启：本地入口不安全或端口文件不可用（见 docs/webui.md）。",
        )),
        _ => Err(unavailable()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use swarmbot::desktop::DesktopClientConfig;

    fn client() -> DesktopClient {
        DesktopClient::new(DesktopClientConfig {
            data_dir: std::env::temp_dir().join("swarmbot-access-panel-test"),
            ..Default::default()
        })
        .unwrap()
    }

    fn code() -> ApiResult<Value> {
        Ok(json!({"enabled":true,"loginCode":"abc","expiresInSeconds":120}))
    }

    #[test]
    fn reply_issued_before_close_is_discarded() {
        let (mut panel, client) = (Panel::default(), client());
        panel.busy = true;
        let _ = panel.update(Msg::Close, &client);
        assert!(!panel.busy);
        let _ = panel.update(Msg::Finished(0, code()), &client);
        assert!(panel.login.is_none() && panel.enabled.is_none());
    }

    #[test]
    fn current_reply_is_applied() {
        let (mut panel, client) = (Panel::default(), client());
        panel.busy = true;
        let _ = panel.update(Msg::Finished(0, code()), &client);
        assert!(panel.login.is_some() && !panel.busy);
    }

    #[test]
    fn long_data_dir_socket_is_under_tmp() {
        assert_eq!(
            runtime_socket(Path::new("/a")),
            PathBuf::from("/a/runtime.sock")
        );
        let long = PathBuf::from(format!("/{}", "d".repeat(120)));
        assert!(runtime_socket(&long)
            .to_string_lossy()
            .starts_with("/tmp/swarmbot-s-"));
    }
}
