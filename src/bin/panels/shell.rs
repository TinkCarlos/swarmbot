use super::*;
use iced::widget::{column, space, text_input, tooltip::Position};
pub(super) const STRATEGIES: [(&str, &str); 5] = [
    ("outline", "提纲"),
    ("key_points", "要点"),
    ("facts", "数据"),
    ("risks", "风险"),
    ("actions", "行动清单"),
];

#[derive(Default)]
pub(super) struct Compare {
    pub open: bool,
    pub bot: Option<String>,
    pub models: Vec<String>,
    pub model_error: bool,
    pub selected: std::collections::BTreeSet<String>,
    pub strategies: std::collections::BTreeSet<&'static str>,
}
impl Compare {
    pub fn ready(&self, live: bool) -> bool {
        self.bot.is_none()
            || if live {
                !self.model_error && self.selected.len() >= 2
            } else {
                self.strategies.len() >= 2
            }
    }
    pub fn request(&self) -> Option<serde_json::Value> {
        if !self.models.is_empty() {
            return self
                .bot
                .as_ref()
                .map(|bot| serde_json::json!({"mode":"codex","botId":bot,"models":self.selected}));
        }
        self.bot.as_ref().map(
            |bot| serde_json::json!({"mode":"offline","botId":bot,"strategyKeys":self.strategies}),
        )
    }
}
use swarmbot::desktop::ConnectionMode;
use swarmbot::protocol::MessageView;
use swarmbot::storage::history::{History, Page, ReadMarker};

#[derive(Default)]
pub(super) struct Reading {
    pub archive: Option<History>,
    pub detail: Option<MessageView>,
    pub query_id: u64,
    pub marking: bool,
    pub focused: bool,
    pub anchor: f32,
    pub pending_mark: bool,
}

#[derive(Debug, Clone)]
pub(super) enum Read {
    Before(String),
    After(String),
    One(String),
    Node(String),
    Loaded {
        epoch: u64,
        id: u64,
        detail: bool,
        result: ApiResult<History>,
    },
    Done,
    Marked(u64, ApiResult<serde_json::Value>),
    Frame,
    Focus(bool),
}

impl App {
    pub(super) fn reading_event(&mut self, event: Read) -> Task<Message> {
        let epoch = self.state.view_epoch;
        let rd = &mut self.reading;
        match event {
            Read::Done => {
                rd.detail = None;
                rd.query_id += 1;
                if self.state.at_tail && rd.archive.is_none() {
                    return operation::snap_to_end(HISTORY);
                }
                return operation::scroll_to(
                    HISTORY,
                    operation::AbsoluteOffset {
                        x: 0.,
                        y: rd.anchor,
                    },
                );
            }
            Read::Focus(focused) => {
                rd.focused = focused;
                rd.pending_mark = focused;
                return Task::none();
            }
            Read::Frame => {
                rd.pending_mark = false;
                if !rd.focused
                    || rd.marking
                    || rd.archive.is_some()
                    || rd.detail.is_some()
                    || !self.state.at_tail
                    || self.panel != Panel::Chat
                    || self.state.connection_mode != ConnectionMode::DaemonConnected
                    || self.state.latest_seq <= self.state.last_read_seq
                {
                    return Task::none();
                }
                let Some(group_id) = self.state.selected_group_id.clone() else {
                    return Task::none();
                };
                let through_seq = self.state.latest_seq.to_string();
                let client = self.client.clone();
                rd.marking = true;
                return run_blocking(move || {
                    client.mark_read(&ReadMarker {
                        group_id,
                        through_seq,
                    })
                })
                .map(move |r| Message::Read(Read::Marked(epoch, r)));
            }
            Read::Marked(sent, r) => {
                if sent == epoch {
                    rd.marking = false;
                    match r {
                        Ok(json) => {
                            if let Some(seq) = json["lastReadSeq"]
                                .as_str()
                                .and_then(|s| s.parse::<u64>().ok())
                            {
                                self.state.last_read_seq = self.state.last_read_seq.max(seq);
                            }
                        }
                        Err(e) => self.state.status_banner = Some(e.message),
                    }
                }
                return Task::none();
            }
            Read::Loaded {
                epoch: sent,
                id,
                detail,
                result,
            } => {
                if sent != epoch || rd.query_id != id {
                    return Task::none();
                }
                match result {
                    Ok(mut h) if !h.items.is_empty() => {
                        if detail {
                            rd.detail = h.items.pop();
                            return operation::snap_to("detail", operation::RelativeOffset::START);
                        }
                        rd.detail = None;
                        rd.archive = Some(h);
                        self.state.at_tail = false;
                        return operation::snap_to(HISTORY, operation::RelativeOffset::START);
                    }
                    Ok(_) => self.state.status_banner = Some("已经到达这一端。".into()),
                    Err(e) => self.state.status_banner = Some(e.message),
                }
                return Task::none();
            }
            _ => {}
        }
        let Some(group_id) = self.state.selected_group_id.clone() else {
            return Task::none();
        };
        let mut q = Page {
            group_id,
            ..Page::default()
        };
        match event {
            Read::Before(seq) => q.before_seq = Some(seq),
            Read::After(seq) => q.after_seq = Some(seq),
            Read::One(seq) => q.seq = Some(seq),
            Read::Node(run) => q.run_id = Some(run),
            _ => unreachable!(),
        }
        let detail = q.seq.is_some() || q.run_id.is_some();
        rd.query_id += 1;
        let id = rd.query_id;
        let client = self.client.clone();
        run_blocking(move || client.history(&q)).map(move |result| {
            Message::Read(Read::Loaded {
                epoch,
                id,
                detail,
                result,
            })
        })
    }

    fn welcome(&self) -> Element<'_, Message> {
        let install = self.state.bots.is_empty();
        let mut team = row![container(
            row![
                Icon::Brand.at(21),
                text(if install {
                    "离线团队"
                } else {
                    "本机助手"
                })
                .font(HEADING)
            ]
            .spacing(6)
            .align_y(iced::Center)
        )
        .style(ui::capsule)
        .padding([7, 12])]
        .align_y(iced::Center)
        .spacing(14);
        if install {
            for (icon, role) in [
                (Icon::Lead, "群主"),
                (Icon::File, "记录员"),
                (Icon::Check, "复核员"),
            ] {
                team = team.push(rule::vertical(1).style(ui::divider)).push(
                    row![icon.at(19), text(role).size(13)]
                        .spacing(6)
                        .align_y(iced::Center),
                );
            }
        } else {
            team = team.push(text(format!("已配置 {} 位助手", self.state.bots.len())).size(13));
        }
        team = team.push(ui::hint(
            button(Icon::Plus.at(18))
                .padding(6)
                .style(ui::quiet)
                .on_press(Message::Admin(admin::Msg::Open)),
            "管理或导入助手",
            Position::Top,
        ));
        let setup = column![
            text_input(
                "给新群聊起个名字，例如「产品讨论组」",
                &self.groups.suggested_name
            )
            .id(COMPOSER)
            .padding(8)
            .size(15)
            .style(ui::inline_input)
            .on_input(|value| Message::Groups(groups::Msg::SuggestName(value))),
            row![
                button(
                    row![Icon::Bot.at(17), text("导入助手").size(13)]
                        .spacing(6)
                        .align_y(iced::Center)
                )
                .style(ui::tool)
                .on_press(Message::Admin(admin::Msg::Open)),
                space().width(Fill),
                button(
                    row![
                        text(if install {
                            "启用离线团队"
                        } else {
                            "新建群聊"
                        })
                        .size(14),
                        Icon::Send.at(16)
                    ]
                    .spacing(7)
                    .align_y(iced::Center)
                )
                .style(ui::round)
                .padding([8, 15])
                .on_press_maybe((!self.list_in_flight).then_some(if install {
                    Message::Install
                } else {
                    Message::Groups(groups::Msg::Open(None))
                }))
            ]
            .align_y(iced::Center)
        ]
        .spacing(20);
        let start = column![
            container(setup).padding(13).style(ui::composer),
            button(
                row![
                    Icon::Network.at(16),
                    text(self.local_tools.summary()).size(13),
                    text("查看版本 ›").size(13).font(HEADING)
                ]
                .spacing(8)
                .align_y(iced::Center)
            )
            .padding([10, 21])
            .style(ui::quiet)
            .on_press(Message::LocalTools(local_tools::Msg::Open)),
            container(
                row![
                    Icon::Team.at(16),
                    text("下一步选择群主和成员，确认后建群")
                        .size(13)
                        .style(ui::muted)
                ]
                .align_y(iced::Center)
                .spacing(8)
            )
            .padding([10, 21])
        ];
        let mut shortcuts = row![].spacing(12);
        for (icon, title, hint, tab) in [
            (Icon::Chat, "单人会话", "整理一段文字", personal::Tab::Solo),
            (Icon::Team, "分栏团队", "查看团队活动", personal::Tab::Team),
            (
                Icon::File,
                "文件与笔记",
                "预览文档，记下要点",
                personal::Tab::Office,
            ),
        ] {
            shortcuts = shortcuts.push(
                button(
                    row![
                        container(icon.at(20))
                            .center(34)
                            .style(|theme| ui::rail(theme).border(iced::border::rounded(20))),
                        column![
                            text(title).font(HEADING),
                            text(hint).size(12).style(ui::muted)
                        ]
                        .spacing(3)
                    ]
                    .align_y(iced::Center)
                    .spacing(10),
                )
                .padding(13)
                .width(Fill)
                .style(ui::card)
                .on_press(Message::Personal(personal::Msg::Switch(tab))),
            );
        }
        let content = column![
            text("今天想一起做点什么？").font(HEADING).size(24),
            container(team.height(36)).style(ui::strip).padding([6, 8]),
            container(start)
                .style(|theme| ui::rail(theme).border(iced::border::rounded(24)))
                .width(Fill),
            container(text("个人工作台").size(13).style(ui::muted))
                .padding(iced::Padding::ZERO.top(16)),
            shortcuts,
            space().height(40)
        ]
        .align_x(iced::Center)
        .spacing(18);
        container(container(content).width(Fill).max_width(768))
            .padding(32)
            .center(Fill)
            .into()
    }

    pub(super) fn codex_group(&self) -> bool {
        self.state.selected_group().is_some_and(|g| {
            self.state
                .bots
                .iter()
                .any(|b| b.id == g.coordinator_bot_id && b.agent == "codex")
        })
    }

    pub(super) fn paths(&self) -> Vec<String> {
        self.workspace_paths
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect()
    }

    pub(super) fn conversation(&self) -> Element<'_, Message> {
        let live = self.codex_group();
        let Some(group) = self.state.selected_group() else {
            return self.welcome();
        };
        let manage = Message::Groups(groups::Msg::Open(Some(group.id.clone())));
        let mut header = row![
            text(&group.name).font(HEADING).size(17).width(Fill),
            ui::hint(
                button(
                    row![
                        Icon::Team.at(16),
                        text(format!("{} 人", group.member_bot_ids.len() + 1)).size(13)
                    ]
                    .align_y(iced::Center)
                    .spacing(5)
                )
                .style(ui::tool)
                .on_press(manage.clone()),
                format!(
                    "群设置 · 群主：{}",
                    self.bot_name(&group.coordinator_bot_id)
                ),
                Position::Bottom
            ),
            button(
                row![
                    Icon::Network.at(16),
                    text(if self.drawer {
                        "收起面板"
                    } else {
                        "协作拓扑"
                    })
                    .size(13)
                ]
                .align_y(iced::Center)
                .spacing(6)
            )
            .style(if self.drawer { ui::selected } else { ui::tool })
            .on_press(Message::ToggleDrawer),
        ]
        .spacing(6)
        .align_y(iced::Center);
        if let Some(turn) = self
            .state
            .selected_turn_summary()
            .filter(|_| self.state.can_stop_selected_turn())
        {
            header = header.push(
                button(text(format!("停止 #{}", turn.user_message_seq)).size(13))
                    .style(ui::stop)
                    .on_press(Message::StopSelectedTurn),
            );
        }
        let header = container(header).padding([10, 16]);
        let mut col = column![].width(Fill).height(Fill).spacing(7);
        if let Some(msg) = &self.reading.detail {
            let mut toolbar = row![
                button("返回消息")
                    .style(ui::outline)
                    .on_press(Message::Read(Read::Done)),
                text(format!(
                    "#{}  ·  {}{}",
                    msg.seq,
                    self.state.display_sender_name(msg),
                    model_suffix(msg.sender_model.as_deref())
                ))
                .size(13)
                .width(Fill),
                button("复制").style(ui::tool).on_press(Message::Copy)
            ]
            .spacing(10)
            .align_y(iced::Center);
            if let Some(run_id) = &msg.run_id {
                toolbar = toolbar.push(
                    button("定位节点")
                        .style(ui::outline)
                        .on_press(Message::Locate(msg.turn_id.clone(), Some(run_id.clone()))),
                );
            }
            let mut detail = column![text(&msg.content_md).size(15).line_height(1.6).width(Fill)]
                .padding(iced::Padding::ZERO.right(14))
                .spacing(10);
            for item in &msg.attachments {
                detail = detail.push(attachment_panel::preview(item));
            }
            col = col.push(toolbar).push(
                scrollable(detail)
                    .style(ui::scroll)
                    .height(Fill)
                    .id("detail"),
            );
            if msg.sender_type == "user" && !msg.content_md.trim().is_empty() {
                col = col.push(
                    button("载入草稿").style(ui::outline).on_press_maybe(
                        (self.draft_text.is_empty()
                            && !self.state.is_composing()
                            && self.state.unresolved_submission().is_none())
                        .then(|| Message::Prefix(msg.content_md.clone())),
                    ),
                );
            }
            return column![header, container(col).width(Fill).height(Fill).padding(20)].into();
        }
        let mut history = column![]
            .width(Fill)
            .spacing(21)
            .padding(iced::Padding::new(8.).bottom(20.));
        let items: Vec<_> = match &self.reading.archive {
            Some(h) => h.items.iter().collect(),
            None => self.state.messages_by_seq.values().collect(),
        };
        if let Some(first) = items.first() {
            let mut nav = row![button(text("较早消息").size(12))
                .style(ui::tool)
                .on_press(Message::Read(Read::Before(first.seq.clone())))]
            .spacing(6);
            if self.reading.archive.is_some() {
                if let Some(last) = items.last() {
                    nav = nav.push(
                        button(text("较新消息").size(12))
                            .style(ui::tool)
                            .on_press(Message::Read(Read::After(last.seq.clone()))),
                    );
                }
            }
            history = history.push(container(nav).center_x(Fill));
        }
        let empty = items.is_empty();
        for msg in items {
            let mine = msg.sender_type == "user";
            let sender = if mine {
                "我"
            } else {
                self.state.display_sender_name(msg)
            };
            let kind = msg_kind_label(&msg.msg_kind);
            let selected = msg.run_id.is_some() && msg.run_id == self.highlight;
            let mut title = row![].align_y(iced::Center).spacing(7);
            if !mine {
                let owner = msg.sender_bot_id.as_ref() == Some(&group.coordinator_bot_id);
                let initial = sender.trim().chars().next().unwrap_or('助');
                title = title
                    .push(
                        container(text(initial.to_string()).size(12).font(HEADING))
                            .center(24)
                            .style(move |theme| ui::avatar(theme, owner)),
                    )
                    .push(text(sender).font(HEADING).size(14));
                if let Some(model) = &msg.sender_model {
                    title = title.push(text(model).size(12).style(ui::muted));
                }
            }
            title = title.push(text(format!("{kind} #{}", msg.seq)).size(12).style(
                if msg.msg_kind == "error" {
                    text::danger
                } else {
                    ui::muted
                },
            ));
            let meta = row![
                ui::hint(
                    button(title.wrap())
                        .style(ui::quiet)
                        .padding([2, 0])
                        .on_press(Message::Locate(msg.turn_id.clone(), msg.run_id.clone())),
                    "定位协作轮次",
                    Position::Top
                ),
                button(text("全文").size(12))
                    .padding([3, 5])
                    .style(ui::tool)
                    .on_press(Message::Read(Read::One(msg.seq.clone())))
            ]
            .align_y(iced::Center)
            .spacing(6);
            let mut body = column![].spacing(4);
            if !msg.content_md.trim().is_empty() {
                body = body.push(text(&msg.content_md).size(15).line_height(1.55));
            }
            for item in &msg.attachments {
                body = body.push(
                    text(attachment_panel::label(item))
                        .style(ui::muted)
                        .size(13),
                );
            }
            let bubble = container(body)
                .padding(if mine { [10, 16] } else { [2, 0] })
                .style(move |theme| ui::message(theme, mine, selected));
            if mine {
                history = history.push(
                    container(column![bubble, meta].align_x(iced::Right).spacing(3))
                        .padding(iced::Padding::ZERO.left(42))
                        .align_right(Fill),
                );
            } else {
                history = history.push(column![meta, bubble].spacing(5));
            }
        }
        let pending = self.state.unresolved_submission();
        let locked = self.state.composer_locked();
        let mut tools = row![
            ui::hint(
                button(Icon::Clip.at(18))
                    .padding(7)
                    .style(ui::tool)
                    .on_press_maybe(
                        (!locked && !self.attachments.awaiting_confirmation())
                            .then_some(Message::Attachment(attachment_panel::Msg::Toggle))
                    ),
                "添加附件",
                Position::Top
            ),
            button(text("@ 成员").size(13))
                .padding([6, 7])
                .style(if self.mentions {
                    ui::selected
                } else {
                    ui::tool
                })
                .on_press_maybe((!locked).then_some(Message::Mentions)),
            button(text("群主直答").size(13))
                .padding([6, 7])
                .style(ui::tool)
                .on_press_maybe(
                    (!locked
                        && !self.state.is_composing()
                        && !self.draft_text.starts_with("/直答"))
                    .then(|| Message::Prefix("/直答\n".into()))
                ),
            button(
                row![
                    Icon::Compare.at(15),
                    text(if self.compare.bot.is_some() {
                        "对比中"
                    } else {
                        "对比"
                    })
                    .size(13)
                ]
                .align_y(iced::Center)
                .spacing(5)
            )
            .padding([6, 7])
            .on_press_maybe((!locked).then_some(Message::Compare))
            .style(if self.compare.open || self.compare.bot.is_some() {
                ui::selected
            } else {
                ui::tool
            }),
            space().width(Fill)
        ]
        .spacing(3)
        .align_y(iced::Center);
        let intro = empty
            && pending.is_none()
            && self.file_target.is_none()
            && !self.drawer
            && !self.mentions
            && !self.compare.open
            && !self.attachments.awaiting_confirmation()
            && self.state.draft_attachments().is_empty();
        col = if intro {
            let mut members = row![container(
                row![
                    Icon::Brand.at(20),
                    text(ui::short_label(
                        self.bot_name(&group.coordinator_bot_id),
                        10
                    ))
                    .font(HEADING)
                ]
                .align_y(iced::Center)
                .spacing(6)
            )
            .style(ui::capsule)
            .padding([7, 12])]
            .align_y(iced::Center)
            .spacing(6);
            for id in group.member_bot_ids.iter().take(3) {
                members = members.push(
                    button(text(format!("@ {}", ui::short_label(self.bot_name(id), 8))).size(13))
                        .style(ui::quiet)
                        .padding([6, 9])
                        .on_press_maybe(
                            (!locked && !self.state.is_composing())
                                .then(|| Message::Prefix(format!("@{id} "))),
                        ),
                );
            }
            members = members.push(ui::hint(
                button(Icon::Plus.at(18))
                    .style(ui::quiet)
                    .padding(7)
                    .on_press(manage.clone()),
                "管理成员",
                Position::Top,
            ));
            let hero = column![
                text("今天想一起做点什么？").size(24).font(HEADING),
                container(members).style(ui::strip).padding([6, 8])
            ]
            .spacing(18)
            .align_x(iced::Center);
            col.push(space().height(Fill))
                .push(container(hero).center_x(Fill))
        } else if empty {
            col.push(container(text("暂无消息").style(ui::muted)).center(Fill))
        } else {
            col.push(
                scrollable(history)
                    .style(ui::scroll)
                    .direction(ui::vertical())
                    .width(Fill)
                    .height(Fill)
                    .id(HISTORY)
                    .on_scroll(Message::Scroll),
            )
        };
        if self.state.should_show_jump_to_bottom() || self.reading.archive.is_some() {
            col = col.push(
                container(
                    button(text("回到底部").size(13))
                        .style(ui::selected)
                        .on_press(Message::JumpToBottom),
                )
                .center_x(Fill),
            );
        }
        col = col.push(self.attachment_draft());
        if self.mentions && !locked {
            let mut choices = column![].spacing(3);
            for id in &group.member_bot_ids {
                choices = choices.push(
                    button(text(format!("@{}    {}", self.bot_name(id), id)).size(13))
                        .style(ui::quiet)
                        .on_press_maybe(
                            (!self.state.is_composing())
                                .then(|| Message::Prefix(format!("@{id} "))),
                        ),
                );
            }
            col = col.push(scrollable(choices).style(ui::scroll).height(80))
        }
        if self.compare.open && !locked {
            let mut options = column![row![
                text(if live {
                    "只对比一位成员，默认主模型和首个附加模型"
                } else {
                    "离线方案，不是模型"
                })
                .size(13)
                .width(Fill),
                button(text("取消对比").size(12))
                    .style(ui::tool)
                    .on_press(Message::CompareBot(None))
            ]
            .align_y(iced::Center)]
            .spacing(4);
            let mut bots = column![].spacing(2);
            for id in &group.member_bot_ids {
                if self.state.bots.iter().any(|b| {
                    b.id == *id
                        && if live {
                            b.enabled && b.agent == "codex"
                        } else {
                            b.executable_offline_stub
                        }
                }) {
                    bots = bots.push(
                        button(text(format!("{} · {}", self.bot_name(id), id)).size(13))
                            .on_press(Message::CompareBot(Some(id.clone())))
                            .style(if self.compare.bot.as_ref() == Some(id) {
                                ui::selected
                            } else {
                                ui::quiet
                            }),
                    );
                }
            }
            options = options.push(scrollable(bots).style(ui::scroll).height(58));
            if live {
                if self.compare.bot.is_some() && self.compare.models.is_empty() {
                    options = options.push(
                        text(if self.compare.model_error {
                            "未读到模型配置，请重新选择成员或取消对比。"
                        } else {
                            "正在读取模型配置…"
                        })
                        .size(12),
                    )
                }
                if self.compare.models.len() == 1 {
                    options =
                        options.push(text("请先在成员设置中添加一个不同的 Codex 模型。").size(12))
                }
                if !self.compare.models.is_empty() {
                    let mut choices = column![].spacing(2);
                    for (i, m) in self.compare.models.iter().enumerate() {
                        choices = choices.push(
                            button(
                                text(if i == 0 {
                                    format!("主模型 · {m}")
                                } else {
                                    m.clone()
                                })
                                .size(13),
                            )
                            .style(if self.compare.selected.contains(m) {
                                ui::selected
                            } else {
                                ui::outline
                            })
                            .on_press_maybe((!locked && i > 0).then(|| {
                                Message::SelectModel(m.clone(), !self.compare.selected.contains(m))
                            })),
                        );
                    }
                    options = options.push(scrollable(choices).height(76).style(ui::scroll));
                }
                col = col.push(options)
            } else {
                let mut choices = row![].spacing(3);
                for (key, label) in STRATEGIES {
                    choices = choices.push(
                        button(text(label).size(12))
                            .on_press(Message::Strategy(key))
                            .style(if self.compare.strategies.contains(key) {
                                ui::selected
                            } else {
                                ui::outline
                            }),
                    );
                }
                col = col.push(options.push(choices))
            }
        }
        let delivery_path = match pending.map(|p| &p.operation) {
            Some(
                SubmitOperation::Files { workspace_dir, .. }
                | SubmitOperation::Workspace { workspace_dir, .. },
            ) => Some(workspace_dir.as_str()),
            Some(SubmitOperation::Chat) => None,
            None => self.file_target.as_ref().map(|(_, path)| path.as_str()),
        };
        if let Some(path) = delivery_path {
            if let Some(SubmitOperation::Workspace { paths, .. }) = pending.map(|p| &p.operation) {
                col = col.push(text(format!("已授权：{path} · {}", paths.join("；"))).size(13))
            } else if live && pending.is_none() {
                col=col.push(text(format!("本轮会把以下文件内容发给 Codex，允许在 {path} 修改或新建。对比分支只生成补丁。")).size(13))
                    .push(text_input("相对文件路径，用英文分号分隔",&self.workspace_paths).size(14).padding(7).on_input_maybe((!locked).then_some(Message::WorkspacePaths)));
            } else {
                col = col.push(text(format!(
                "仅授权本轮有权限的成员在 {path} 新建 Markdown，不覆盖已有文件。对比分支只生成待确认补丁。"
            )).size(13));
            }
        }
        let ready =
            self.state.can_submit(&self.draft_text) && !self.attachments.awaiting_confirmation();
        if let Some(original) = pending {
            col = col.push(tools).push(text("上一条发送结果待核实。重试沿用原正文、附件、对比和交付授权（如有），不另起一轮。").size(13));
            let body = if original.request.text.trim().is_empty() {
                "（仅附件）"
            } else {
                &original.request.text
            };
            col = col.push(scrollable(text(body).size(15).width(Fill)).height(78));
            if self.confirm_new_send {
                col = col
                    .push(text("上一条可能已经受理，再发送可能重复。另起只保留正文和附件草稿，不会立即发送，也不沿用交付授权。").size(13))
                    .push(row![
                        button("取消").style(ui::outline).on_press(Message::CancelNewSend),
                        button("确认另起新草稿").style(ui::primary).on_press_maybe(ready.then_some(Message::ConfirmNewSend)),
                    ].spacing(6));
            } else {
                col = col.push(
                    row![
                        text(if self.state.is_submitting() {
                            "正在重试…"
                        } else {
                            ""
                        })
                        .size(12)
                        .width(Fill),
                        button("另起一条…")
                            .style(ui::outline)
                            .on_press_maybe(ready.then_some(Message::AskNewSend)),
                        button("重试上一条")
                            .style(ui::primary)
                            .padding([6, 22])
                            .on_press_maybe(ready.then_some(Message::Send)),
                    ]
                    .align_y(iced::Center),
                );
            }
        } else {
            let compare_ready = self.compare.ready(live);
            let paths_ready = !live || delivery_path.is_none() || !self.paths().is_empty();
            let status = if !compare_ready {
                if live {
                    "请选择附加模型"
                } else {
                    "至少选择两项方案"
                }
            } else if !paths_ready {
                "请填写授权文件"
            } else if self.state.is_composing() {
                "组字中"
            } else if self.state.is_submitting() {
                "发送中…"
            } else {
                "回车换行"
            };
            let compare_info = if live && self.compare.bot.is_some() && compare_ready {
                format!("{} 个模型 · {}", self.compare.selected.len(), status)
            } else {
                status.to_string()
            };
            let send = (ready && paths_ready && compare_ready).then_some(Message::Send);
            tools = if delivery_path.is_some() {
                tools.push(
                    button("取消写入")
                        .style(ui::tool)
                        .on_press_maybe((!locked).then_some(Message::Files)),
                )
            } else {
                tools.push(ui::hint(
                    button(Icon::Send.at(18))
                        .style(ui::round)
                        .padding(8)
                        .on_press_maybe(send.clone()),
                    "发送",
                    Position::Top,
                ))
            };
            let composer = column![
                text_editor(&self.editor)
                    .id(COMPOSER)
                    .height(62)
                    .padding(7)
                    .size(15)
                    .style(ui::editor)
                    .placeholder("输入消息，或用 @ 指定成员…")
                    .on_action(Message::Edit),
                tools
            ]
            .spacing(3);
            let mut footer = row![button(
                row![
                    Icon::Team.at(15),
                    text(ui::short_label(
                        self.groups
                            .saved_workspace_label(&group.id)
                            .unwrap_or("群设置"),
                        8
                    ))
                    .size(12)
                ]
                .align_y(iced::Center)
                .spacing(5)
            )
            .style(ui::tool)
            .on_press(manage)]
            .spacing(8)
            .align_y(iced::Center);
            if delivery_path.is_none() {
                footer = footer.push(
                    button(
                        text(if live {
                            "授权工作区…"
                        } else {
                            "成员交付…"
                        })
                        .size(12),
                    )
                    .style(ui::tool)
                    .on_press_maybe(
                        (!locked && (!live || self.client.codex_enabled()))
                            .then_some(Message::Files),
                    ),
                );
            }
            footer = footer
                .push(space().width(Fill))
                .push(text(compare_info).style(ui::muted).size(12));
            if delivery_path.is_some() {
                footer = footer.push(
                    button(if live {
                        "确认授权并发送"
                    } else {
                        "确认发送并交付"
                    })
                    .style(ui::round)
                    .padding([7, 14])
                    .on_press_maybe(send),
                );
            }
            let dock = column![
                container(composer).padding(12).style(ui::composer),
                container(footer).padding([5, 12])
            ];
            col = col.push(
                container(dock).style(|theme| ui::rail(theme).border(iced::border::rounded(24))),
            );
            if intro {
                col = col.push(space().height(Fill));
            }
        }
        let surface = container(col)
            .width(Fill)
            .max_width(if intro { 768 } else { 900 });
        column![
            header,
            container(surface)
                .center_x(Fill)
                .height(Fill)
                .padding(iced::Padding::new(16.).top(0.).bottom(18.))
        ]
        .into()
    }
}
