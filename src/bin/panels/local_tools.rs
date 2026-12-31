use super::*;
use iced::widget::{column, space};
use swarmbot::tool_update as probe;
use probe::{Installation, Tool};

#[derive(Clone, Debug)]
pub enum Msg {
    Open,
    Close,
    Scan,
    Upgrade(Tool),
    Located(ApiResult<Vec<Installation>>),
    Finished(ApiResult<(Vec<Installation>, String)>),
}

#[derive(Default)]
pub struct Panel {
    items: Vec<Installation>,
    pending: bool,
    notice: String,
}

impl Panel {
    pub fn summary(&self) -> String {
        if self.pending {
            return self.notice.clone();
        }
        if self.items.is_empty() {
            return "检查本机工具".into();
        }
        let found = self.items.iter().filter(|i| i.path.is_some()).count();
        let updates = self.items.iter().filter(|i| i.can_upgrade()).count();
        format!("本机工具：已找到 {found} 项，{updates} 项可升级")
    }

    pub fn update(&mut self, msg: Msg) -> Task<Msg> {
        if let Msg::Located(result) = msg {
            return match result {
                Ok(mut items) => {
                    self.items.clone_from(&items);
                    self.notice = format!(
                        "已找到 {} 项工具，正在核对最新版本…",
                        items.iter().filter(|i| i.path.is_some()).count()
                    );
                    run_blocking(move || {
                        probe::check_updates(&mut items);
                        Ok((items, String::new()))
                    })
                    .map(Msg::Finished)
                }
                Err(e) => self.update(Msg::Finished(Err(e))),
            };
        }
        if let Msg::Finished(result) = msg {
            self.pending = false;
            match result {
                Ok((items, note)) => {
                    self.items = items;
                    self.notice = note;
                }
                Err(e) => {
                    self.items.clear();
                    self.notice = e.message;
                }
            }
            return Task::none();
        }
        if self.pending {
            return Task::none();
        }
        let update = match msg {
            Msg::Scan => None,
            Msg::Open if self.items.is_empty() => None,
            Msg::Upgrade(tool) => {
                let Some(item) = self
                    .items
                    .iter()
                    .find(|i| i.tool == tool && i.can_upgrade())
                else {
                    return Task::none();
                };
                Some(item.clone())
            }
            _ => return Task::none(),
        };
        self.pending = true;
        let Some(item) = update else {
            self.notice = "正在检测本机工具…".into();
            return run_blocking(|| Ok(probe::scan())).map(Msg::Located);
        };
        self.notice = format!("正在升级 {}…", item.tool.name());
        run_blocking(move || {
            let note = format!("{}：{}", item.tool.name(), probe::upgrade(&item));
            let mut items = probe::scan();
            probe::check_updates(&mut items);
            Ok((items, note))
        })
        .map(Msg::Finished)
    }

    pub fn view(&self, codex: bool) -> Element<'_, Msg> {
        let header = row![
            text("本机工具").font(HEADING).size(24),
            space::horizontal(),
            button("重新检测")
                .style(ui::outline)
                .on_press_maybe((!self.pending).then_some(Msg::Scan)),
            button("返回").style(ui::outline).on_press(Msg::Close)
        ]
        .spacing(10)
        .align_y(iced::Center);
        let mode = if codex {
            "仅 Codex 已接入。执行前仍需核验登录和订阅额度；ACP 与 Antigravity 共用 agy。"
        } else {
            "当前为离线模式。版本检测不验证登录或模型调用；ACP 与 Antigravity 共用 agy。"
        };
        let mut layout=column![
            header,
            text(mode).size(14).style(ui::muted),
            text("仅点击「升级」才会更新下方路径对应的工具，可能影响其他应用。请先结束该工具的任务。").size(14),
        ].spacing(14).padding(24).max_width(1060);
        if !self.notice.is_empty() {
            layout = layout.push(text(&self.notice).size(14).font(HEADING));
        }
        let mut rows = column![]
            .spacing(11)
            .padding(iced::Padding::new(0.).right(14.));
        for i in &self.items {
            let action: Element<'_, Msg> = if i.can_upgrade() {
                button("升级")
                    .style(ui::primary)
                    .padding([6, 18])
                    .on_press_maybe((!self.pending).then_some(Msg::Upgrade(i.tool)))
                    .into()
            } else {
                let status = if self.pending && i.current.is_some() && i.latest.is_none() {
                    "正在核对…"
                } else {
                    i.status()
                };
                text(status).size(14).style(ui::muted).into()
            };
            let mut info = column![text(i.tool.name()).font(HEADING).size(16)].spacing(6);
            if let Some(path) = &i.path {
                info = info
                    .push(
                        text(format!(
                            "当前 {}     最新 {}",
                            i.current.as_deref().unwrap_or("未知"),
                            i.latest.as_deref().unwrap_or("未知")
                        ))
                        .size(14),
                    )
                    .push(
                        text(path.display().to_string())
                            .size(12)
                            .style(ui::muted)
                            .wrapping(iced::widget::text::Wrapping::Glyph),
                    );
            }
            rows = rows.push(rule::horizontal(1).style(ui::divider)).push(
                row![info.width(Fill), action]
                    .spacing(18)
                    .align_y(iced::Center),
            );
        }
        container(
            layout
                .push(
                    scrollable(rows)
                        .style(ui::scroll)
                        .direction(ui::vertical())
                        .height(Fill),
                )
                .height(Fill),
        )
        .center_x(Fill)
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "manual: checks installed programs and contacts public version feeds"]
    fn inspect_local_tools() {
        let mut tools = probe::scan();
        probe::check_updates(&mut tools);
        for i in &tools {
            println!(
                "{} {:?} {:?} {} {:?}",
                i.tool.name(),
                i.current,
                i.latest,
                i.status(),
                i.path
            );
        }
        assert_eq!(tools.len(), probe::ALL.len());
        for i in tools.iter().filter(|i| i.path.is_some()) {
            assert!(
                i.current.is_some() && i.latest.is_some(),
                "未验证：{}",
                i.tool.name()
            );
        }
    }
}
