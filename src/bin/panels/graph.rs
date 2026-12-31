use super::ui;
use iced::advanced::graphics::geometry::Renderer as _;
use iced::advanced::mouse::{self, click};
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::widget::{operation, tree, Tree};
use iced::advanced::{layout, Clipboard, Layout, Shell, Widget};
use iced::keyboard::{self, key::Named, Key};
use iced::widget::{button, canvas, column, container, row, scrollable, text};
use iced::{Color, Element, Event, Fill, Length, Point, Rectangle, Renderer, Size, Theme, Vector};
use std::collections::{HashMap, VecDeque};
use swarmbot::desktop::{run_status_label, DesktopState};
use swarmbot::protocol::{DispatchView, RunView, SelectedTurnView};

const WORLD_WIDTH: f32 = 330.0;
const CARD_WIDTH: f32 = 137.0;
const CLEARANCE: f32 = 6.0;
const MIN_SCALE: f32 = 0.35;
const MAX_SCALE: f32 = 2.5;

#[derive(Default)]
pub struct Graph {
    selected: Option<Selection>,
    reveal_receipts: bool,
    compact: bool,
    camera_request: Option<(u64, CameraRequest)>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Inspect(String),
    CloseDetails,
    ToggleReceipts,
    Locate(String),
    Zoom(f32),
    Reset,
    ToggleDensity,
}

enum Selection {
    Node(String),
    Run(String),
}

#[derive(Clone, Copy)]
enum CameraRequest {
    Reveal,
    Scale(f32),
    Reset,
}

impl Graph {
    pub fn update(&mut self, msg: Msg) -> Option<String> {
        match msg {
            Msg::Inspect(id) => {
                if !matches!(&self.selected, Some(Selection::Node(old)) if old == &id) {
                    self.reveal_receipts = false;
                }
                self.selected = Some(Selection::Node(id));
                self.request(CameraRequest::Reveal);
            }
            Msg::CloseDetails => self.selected = None,
            Msg::ToggleReceipts => self.reveal_receipts = !self.reveal_receipts,
            Msg::Locate(run_id) => return Some(run_id),
            Msg::Zoom(factor) => self.request(CameraRequest::Scale(factor)),
            Msg::Reset => self.request(CameraRequest::Reset),
            Msg::ToggleDensity => {
                self.compact = !self.compact;
                self.request(CameraRequest::Reset);
            }
        }
        None
    }

    pub fn focus(&mut self, run_id: String) {
        if !matches!(&self.selected, Some(Selection::Run(old)) if old == &run_id) {
            self.reveal_receipts = false;
        }
        self.selected = Some(Selection::Run(run_id));
        self.request(CameraRequest::Reveal);
    }

    fn request(&mut self, request: CameraRequest) {
        let serial = self
            .camera_request
            .map_or(1, |(last, _)| last.wrapping_add(1));
        self.camera_request = Some((serial, request));
    }

    pub fn view<'a>(&'a self, state: &'a DesktopState) -> Element<'a, Msg> {
        let snapshot = state.selected_turn.as_ref().filter(|snapshot| {
            Some(snapshot.turn.id.as_str()) == state.selected_turn_id.as_deref()
                && Some(snapshot.turn.group_id.as_str()) == state.selected_group_id.as_deref()
        });
        let Some(snapshot) = snapshot else {
            let (title, note) = if state.selected_turn_id.is_some() {
                ("等待轮次快照", "收到该轮的运行记录后，拓扑会自动更新。")
            } else if state.active_turns.is_empty() && state.recent_turns.is_empty() {
                ("暂无协作运行", "派发开始后，此处会显示运行节点。")
            } else {
                ("尚未选择轮次", "选择一个轮次即可查看它的协作路线。")
            };
            return roster(state, title, note);
        };

        let nodes = project(state, snapshot, self.compact);
        if nodes.is_empty() {
            return roster(
                state,
                "该轮暂无派发",
                "看不到尚未记录的节点；下次快照会更新此处。",
            );
        }
        let selected = nodes.iter().position(|node| match &self.selected {
            Some(Selection::Node(id)) => node.key == *id,
            Some(Selection::Run(id)) => node.run.is_some_and(|run| run.run_id == *id),
            None => false,
        });
        let details = selected.map(|i| self.details(state, snapshot, &nodes[i]));
        let edges = connections(&nodes);
        let toolbar = row![
            text(format!("{} 个节点", nodes.len())).size(12).width(Fill),
            small_button("缩小", Msg::Zoom(0.8)),
            small_button("放大", Msg::Zoom(1.25)),
            small_button("复位", Msg::Reset),
            small_button(
                if self.compact { "展开" } else { "紧凑" },
                Msg::ToggleDensity
            ),
        ]
        .spacing(4)
        .align_y(iced::Center);
        let stage = Element::new(Stage {
            snapshot,
            nodes,
            edges,
            selected,
            request: self.camera_request,
        });
        let mut content = column![toolbar, stage].spacing(7).height(Fill).width(Fill);
        if let Some(details) = details {
            content = content.push(details);
        }
        content
            .push(
                text("滚轮缩放 · 拖空白平移 · 双击复位 · 方向键 / 回车查看")
                    .size(11)
                    .style(ui::muted),
            )
            .into()
    }

    fn details<'a>(
        &self,
        state: &'a DesktopState,
        snapshot: &'a SelectedTurnView,
        node: &Node<'a>,
    ) -> Element<'a, Msg> {
        let jump = node
            .run
            .map(|run| small_button("定位群聊", Msg::Locate(run.run_id.clone())));
        let mut header = row![
            text(node.phase.label())
                .size(12)
                .style(ui::muted)
                .width(Fill),
            small_button(
                if self.reveal_receipts {
                    "收起收据"
                } else {
                    "展开收据"
                },
                Msg::ToggleReceipts
            ),
        ]
        .spacing(4)
        .align_y(iced::Center);
        if let Some(jump) = jump {
            header = header.push(jump);
        }
        header = header.push(small_button("关闭", Msg::CloseDetails));

        let mut body = column![
            text(node.name).font(ui::HEADING).size(15),
            text(format!("状态：{}", node.status)).size(13),
        ]
        .spacing(5);
        if let Some(epoch) = node.run.and_then(|r| r.slot_epoch).filter(|n| *n > 1) {
            body = body.push(text(format!("接替代数：ep.{epoch}")).size(13));
        }
        if let Some(key) = node.dispatch.and_then(|d| d.model_key.as_deref()) {
            if let Some(model) = key.strip_prefix("codex:") {
                body = body.push(text(format!("对比模型：{model}")).size(13));
            } else if let Some(label) = super::branch_label(key) {
                body = body.push(text(format!("离线对比：{label}")).size(13));
            }
        }
        let latest = node.run.and_then(|run| {
            state.messages_by_seq.values().rev().find(|msg| {
                msg.turn_id == snapshot.turn.id
                    && msg.run_id.as_deref() == Some(run.run_id.as_str())
                    && matches!(
                        msg.msg_kind.as_str(),
                        "progress" | "handoff" | "summary" | "error"
                    )
            })
        });
        if let Some(msg) = latest.filter(|msg| !msg.content_md.trim().is_empty()) {
            let heading = match msg.msg_kind.as_str() {
                "handoff" => "交接",
                "summary" => "汇报",
                "error" => "错误",
                _ => "最新进度",
            };
            body = body.push(text(format!("{heading}：{}", msg.content_md)).size(12));
        } else if let Some(summary) = node
            .run
            .and_then(|run| run.terminal_receipt.as_ref())
            .and_then(|receipt| receipt.summary.as_deref())
            .filter(|summary| !summary.trim().is_empty())
        {
            body = body.push(text(format!("回执摘要：{summary}")).size(12));
        } else {
            body = body.push(
                text("当前快照未包含该节点的进度消息。")
                    .size(12)
                    .style(ui::muted),
            );
        }
        if self.reveal_receipts {
            if let Some(run) = node.run {
                body = body.push(text(format!("运行 ID：{}", run.run_id)).size(12));
                if let Some(receipt) = &run.terminal_receipt {
                    let exit = receipt
                        .exit_code
                        .map_or_else(|| "未上报".into(), |code| code.to_string());
                    body = body.push(
                        text(format!(
                            "终态收据：{} · {} · 退出码 {exit}",
                            receipt.status, receipt.reason_code
                        ))
                        .size(12),
                    );
                    if let Some(output) = &receipt.output_ref {
                        body = body.push(text(format!("输出引用：{output}")).size(12));
                    }
                } else {
                    body = body.push(text("暂无终态收据").size(12));
                }
                if let Some(receipt) = &run.drain_receipt {
                    let verdict = match receipt.verdict.as_str() {
                        "never_started" => "未启动已撤销",
                        "tree_exited" => "进程树已退出",
                        _ => "待核实",
                    };
                    body = body.push(text(format!("出清收据：{verdict}")).size(12));
                }
                if let Some(diagnostic) = &node.diagnostic {
                    body = body.push(text(diagnostic.clone()).size(12));
                }
            } else {
                body = body.push(text("尚无对应运行及收据").size(12));
            }
            if let Some(dispatch) = node.dispatch {
                body = body.push(
                    text(format!(
                        "派发 ID：{} · 代次 {}",
                        dispatch.id, dispatch.observed_epoch
                    ))
                    .size(12),
                );
            }
            body = body.push(
                text("本快照未上报 Token、步数或工具调用清单。")
                    .size(12)
                    .style(ui::muted),
            );
        }
        container(column![header, scrollable(body).height(Fill)].spacing(5))
            .padding(8)
            .height(122)
            .width(Fill)
            .style(ui::sheet)
            .into()
    }
}

fn small_button(label: &'static str, message: Msg) -> iced::widget::Button<'static, Msg> {
    button(text(label).size(12))
        .style(ui::outline)
        .padding([4, 7])
        .on_press(message)
}

fn bot_name<'a>(state: &'a DesktopState, id: &'a str) -> &'a str {
    state
        .bots
        .iter()
        .find(|bot| bot.id == id)
        .map_or(id, |bot| bot.name.as_str())
}

fn roster<'a>(
    state: &'a DesktopState,
    title: &'static str,
    note: &'static str,
) -> Element<'a, Msg> {
    let content = column![
        text(title).font(ui::HEADING).size(16),
        text(note).size(12).style(ui::muted)
    ]
    .spacing(8);
    let content = if let Some(group) = state.selected_group() {
        let mut team = column![
            text("当前阵容").size(13).style(ui::muted),
            text(format!(
                "群主  {}",
                bot_name(state, &group.coordinator_bot_id)
            ))
            .size(14),
        ]
        .spacing(8);
        for member in &group.member_bot_ids {
            team = team.push(text(format!("成员  {}", bot_name(state, member))).size(13));
        }
        content.push(container(team).style(ui::sheet).padding(12).width(Fill))
    } else {
        content
    };
    container(scrollable(content).height(Fill))
        .padding(10)
        .height(Fill)
        .width(Fill)
        .into()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Planner,
    Member,
    Summary,
    Other,
}

impl Phase {
    fn from_dispatch(dispatch: Option<&DispatchView>) -> Self {
        match dispatch.map(|d| d.phase.as_str()) {
            Some("planner") => Self::Planner,
            Some("member") => Self::Member,
            Some("summary") => Self::Summary,
            _ => Self::Other,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Planner => "规划",
            Self::Member => "成员",
            Self::Summary => "汇总",
            Self::Other => "运行",
        }
    }
}

struct Node<'a> {
    key: String,
    dispatch: Option<&'a DispatchView>,
    run: Option<&'a RunView>,
    name: &'a str,
    phase: Phase,
    bounds: Rectangle,
    status: &'static str,
    diagnostic: Option<String>,
    primary: bool,
}

fn project<'a>(
    state: &'a DesktopState,
    snapshot: &'a SelectedTurnView,
    compact: bool,
) -> Vec<Node<'a>> {
    let mut nodes = Vec::new();
    let mut dispatches: Vec<_> = snapshot
        .dispatches
        .iter()
        .filter(|d| d.turn_id == snapshot.turn.id)
        .collect();
    dispatches.sort_by_key(|d| d.plan_order);
    let mut runs: HashMap<&str, Vec<_>> = HashMap::new();
    for run in snapshot
        .runs
        .iter()
        .filter(|run| run.turn_id == snapshot.turn.id)
    {
        runs.entry(&run.dispatch_id).or_default().push(run);
    }
    let mut push = |dispatch: Option<&'a DispatchView>, run: Option<&'a RunView>, primary: bool| {
        let Some(id) = run
            .map(|r| r.bot_id.as_str())
            .or_else(|| dispatch.map(|d| d.root_bot_id.as_str()))
        else {
            return;
        };
        let key = match (dispatch, run) {
            (Some(d), _) if primary => format!("dispatch:{}", d.id),
            (_, Some(r)) => format!("run:{}", r.run_id),
            _ => return,
        };
        let (status, diagnostic) = if let Some(run) = run {
            run_status_label(run, &snapshot.turn)
        } else {
            let label = match dispatch.map(|d| d.dispatch_state.as_str()) {
                Some("queued") => "待启动",
                Some("starting") => "启动中",
                Some("cancelled") => "已撤销",
                _ => "待核实",
            };
            (label, None)
        };
        nodes.push(Node {
            key,
            dispatch,
            run,
            name: bot_name(state, id),
            phase: Phase::from_dispatch(dispatch),
            bounds: Rectangle::default(),
            status,
            diagnostic,
            primary,
        });
    };
    for dispatch in dispatches {
        let mut attached = runs.remove(dispatch.id.as_str()).unwrap_or_default();
        attached.sort_by_key(|run| {
            (
                run.slot_epoch.unwrap_or(1),
                run.root_run_id != run.run_id,
                &run.run_id,
            )
        });
        push(Some(dispatch), attached.first().copied(), true);
        for run in attached.into_iter().skip(1) {
            push(Some(dispatch), Some(run), false);
        }
    }
    let mut detached: Vec<_> = runs.into_values().flatten().collect();
    detached.sort_by_key(|run| &run.run_id);
    for run in detached {
        push(None, Some(run), true);
    }
    nodes.sort_by_key(|node| match (node.phase, node.primary) {
        (Phase::Planner, true) => 0,
        (Phase::Summary, true) => 2,
        _ => 1,
    });

    let height = if compact { 40.0 } else { 50.0 };
    let row_step = height + if compact { 20.0 } else { 28.0 };
    let middle = nodes
        .iter()
        .filter(|n| !(n.primary && matches!(n.phase, Phase::Planner | Phase::Summary)))
        .count();
    let mut y = 14.0;
    let mut index = 0;
    for node in &mut nodes {
        let x = if node.primary && matches!(node.phase, Phase::Planner | Phase::Summary) {
            if node.phase == Phase::Summary && index % 2 != 0 {
                y += row_step;
            }
            (WORLD_WIDTH - CARD_WIDTH) / 2.0
        } else if middle == 1 {
            (WORLD_WIDTH - CARD_WIDTH) / 2.0
        } else if index % 2 == 0 {
            14.0
        } else {
            WORLD_WIDTH - CARD_WIDTH - 14.0
        };
        node.bounds = Rectangle {
            x,
            y,
            width: CARD_WIDTH,
            height,
        };
        if node.primary && matches!(node.phase, Phase::Planner | Phase::Summary) {
            y += row_step;
        } else {
            index += 1;
            if index % 2 == 0 {
                y += row_step;
            }
        }
    }
    nodes
}

#[derive(Clone, Copy)]
enum EdgeKind {
    Dispatch,
    Return,
    Child,
}

fn connections(nodes: &[Node<'_>]) -> Vec<(usize, usize, EdgeKind)> {
    let planner = nodes
        .iter()
        .position(|n| n.primary && n.phase == Phase::Planner);
    let summary = nodes
        .iter()
        .position(|n| n.primary && n.phase == Phase::Summary);
    let mut edges = Vec::new();
    let mut members = false;
    for (i, node) in nodes.iter().enumerate() {
        if node.primary && node.phase == Phase::Member {
            members = true;
            if let Some(planner) = planner {
                edges.push((planner, i, EdgeKind::Dispatch));
            }
            if let Some(summary) = summary {
                edges.push((i, summary, EdgeKind::Return));
            }
        }
        if let Some(run) = node.run {
            if run.root_run_id != run.run_id {
                if let Some(root) = nodes
                    .iter()
                    .position(|n| n.run.is_some_and(|r| r.run_id == run.root_run_id))
                {
                    edges.push((root, i, EdgeKind::Child));
                }
            }
        }
    }
    if !members {
        if let (Some(planner), Some(summary)) = (planner, summary) {
            edges.push((planner, summary, EdgeKind::Return));
        }
    }
    edges
}

#[derive(Clone, Copy)]
struct Camera {
    scale: f32,
    pan: Vector,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            scale: 1.0,
            pan: Vector::ZERO,
        }
    }
}

impl Camera {
    fn origin(self, size: Size) -> Point {
        Point::new((size.width - WORLD_WIDTH) / 2.0 + self.pan.x, self.pan.y)
    }

    fn screen(self, size: Size, point: Point) -> Point {
        self.origin(size) + Vector::new(point.x * self.scale, point.y * self.scale)
    }

    fn world(self, size: Size, point: Point) -> Point {
        let offset = point - self.origin(size);
        Point::new(offset.x / self.scale, offset.y / self.scale)
    }

    fn zoom(&mut self, size: Size, anchor: Point, factor: f32) {
        let world = self.world(size, anchor);
        self.scale = (self.scale * factor).clamp(MIN_SCALE, MAX_SCALE);
        self.pan += anchor - self.screen(size, world);
    }

    fn reveal(&mut self, size: Size, card: Rectangle) {
        let top_left = self.screen(size, card.position());
        let bottom_right = self.screen(size, Point::new(card.x + card.width, card.y + card.height));
        if top_left.x < 6.0
            || bottom_right.x > size.width - 6.0
            || top_left.y < 6.0
            || bottom_right.y > size.height - 6.0
        {
            let center = Point::new(size.width / 2.0, size.height / 2.0);
            self.pan += center - self.screen(size, card.center());
        }
    }
}

#[derive(Default)]
struct Local {
    scope: (String, String),
    camera: Camera,
    applied: Option<u64>,
    shifts: HashMap<String, Vector>,
    keyboard_node: Option<String>,
    last_click: Option<mouse::Click>,
    hovered: Option<usize>,
    drag: Option<Drag>,
    focused: bool,
}

struct Drag {
    key: Option<String>,
    start: Point,
    pan: Vector,
    original: Point,
    moving: bool,
}

impl operation::Focusable for Local {
    fn is_focused(&self) -> bool {
        self.focused
    }
    fn focus(&mut self) {
        self.focused = true;
    }
    fn unfocus(&mut self) {
        self.focused = false;
    }
}

struct Stage<'a> {
    snapshot: &'a SelectedTurnView,
    nodes: Vec<Node<'a>>,
    edges: Vec<(usize, usize, EdgeKind)>,
    selected: Option<usize>,
    request: Option<(u64, CameraRequest)>,
}

impl Stage<'_> {
    fn in_scope(&self, local: &Local) -> bool {
        local.scope.0 == self.snapshot.turn.group_id && local.scope.1 == self.snapshot.turn.id
    }

    fn cards(&self, local: &Local) -> Vec<Rectangle> {
        let mut cards: Vec<_> = self.nodes.iter().map(|n| n.bounds).collect();
        if self.in_scope(local) {
            for (i, node) in self.nodes.iter().enumerate() {
                if let Some(&offset) = local.shifts.get(&node.key) {
                    let candidate = cards[i] + offset;
                    if clear_card(&cards, i, candidate) {
                        cards[i] = candidate;
                    }
                }
            }
        }
        cards
    }

    fn sync(&self, local: &mut Local, size: Size) {
        if !self.in_scope(local) {
            *local = Local {
                scope: (
                    self.snapshot.turn.group_id.clone(),
                    self.snapshot.turn.id.clone(),
                ),
                focused: local.focused,
                applied: self
                    .request
                    .filter(|(_, cmd)| !matches!(cmd, CameraRequest::Reveal))
                    .map(|(serial, _)| serial),
                ..Local::default()
            };
        }
        if let Some((serial, command)) = self
            .request
            .filter(|(serial, _)| local.applied != Some(*serial))
        {
            match command {
                CameraRequest::Reveal => {
                    let Some(i) = self.selected else { return };
                    local.camera.reveal(size, self.cards(local)[i]);
                    local.keyboard_node = Some(self.nodes[i].key.clone());
                }
                CameraRequest::Scale(factor) => local.camera.zoom(
                    size,
                    Point::new(size.width / 2.0, size.height / 2.0),
                    factor,
                ),
                CameraRequest::Reset => self.reset(local),
            }
            local.applied = Some(serial);
        }
    }

    fn reset(&self, local: &mut Local) {
        local.camera = Camera::default();
        local.shifts.clear();
    }

    fn hit(&self, local: &Local, size: Size, point: Point) -> Option<usize> {
        let point = local.camera.world(size, point);
        self.cards(local)
            .iter()
            .position(|card| card.contains(point))
    }

    fn event(
        &self,
        local: &mut Local,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
        shell: &mut Shell<'_, Msg>,
    ) {
        let size = bounds.size();
        self.sync(local, size);
        let inside = cursor.position_in(bounds);
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let focused = inside.is_some() && !shell.is_event_captured();
                if local.focused != focused {
                    local.focused = focused;
                    shell.request_redraw();
                }
                let Some(point) = inside else { return };
                if shell.is_event_captured() {
                    return;
                }
                let node = self.hit(local, size, point);
                if node.is_none() {
                    let click = mouse::Click::new(point, mouse::Button::Left, local.last_click);
                    if click.kind() == click::Kind::Double {
                        self.reset(local);
                        local.last_click = None;
                        shell.capture_event();
                        shell.request_redraw();
                        return;
                    }
                    local.last_click = Some(click);
                } else {
                    local.last_click = None;
                }
                local.drag = Some(Drag {
                    key: node.map(|i| self.nodes[i].key.clone()),
                    start: point,
                    pan: local.camera.pan,
                    original: node.map_or(Point::ORIGIN, |i| self.cards(local)[i].position()),
                    moving: false,
                });
                shell.capture_event();
                shell.request_redraw();
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let Some(mut drag) = local.drag.take() else {
                    let hovered = inside.and_then(|p| self.hit(local, size, p));
                    if hovered != local.hovered {
                        local.hovered = hovered;
                        shell.request_redraw();
                    }
                    return;
                };
                let delta = Point::new(position.x - bounds.x, position.y - bounds.y) - drag.start;
                if drag.moving || delta.x.hypot(delta.y) > 4.0 {
                    drag.moving = true;
                    local.last_click = None;
                    if let Some(key) = &drag.key {
                        if let Some(i) = self.nodes.iter().position(|node| node.key == *key) {
                            let cards = self.cards(local);
                            let candidate = Rectangle::new(
                                drag.original + delta / local.camera.scale,
                                cards[i].size(),
                            );
                            if clear_card(&cards, i, candidate) {
                                local.shifts.insert(
                                    key.clone(),
                                    candidate.position() - self.nodes[i].bounds.position(),
                                );
                            }
                        }
                    } else {
                        local.camera.pan = drag.pan + delta;
                    }
                    shell.capture_event();
                    shell.request_redraw();
                }
                local.drag = Some(drag);
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if let Some(drag) = local.drag.take() {
                    if let Some(key) = drag.key.filter(|_| !drag.moving && inside.is_some()) {
                        local.keyboard_node = Some(key.clone());
                        shell.publish(Msg::Inspect(key));
                    }
                    shell.capture_event();
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if !shell.is_event_captured() => {
                let Some(anchor) = inside else { return };
                if local.drag.is_none() {
                    let delta = match delta {
                        mouse::ScrollDelta::Lines { y, .. } => *y,
                        mouse::ScrollDelta::Pixels { y, .. } => *y / 42.0,
                    };
                    local
                        .camera
                        .zoom(size, anchor, (delta * 0.13).clamp(-2.0, 2.0).exp());
                    shell.request_redraw();
                }
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                if local.hovered.take().is_some() {
                    shell.request_redraw();
                }
            }
            Event::Window(iced::window::Event::Unfocused) => {
                local.drag = None;
                local.last_click = None;
                local.hovered = None;
                shell.request_redraw();
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                modified_key,
                modifiers,
                ..
            }) if local.focused
                && !shell.is_event_captured()
                && !modifiers.command()
                && !modifiers.control()
                && !modifiers.alt() =>
            {
                let index = local
                    .keyboard_node
                    .as_ref()
                    .and_then(|id| self.nodes.iter().position(|n| n.key == *id))
                    .or(self.selected);
                match key {
                    Key::Named(
                        Named::ArrowDown | Named::ArrowRight | Named::ArrowUp | Named::ArrowLeft,
                    ) => {
                        let next = match (index, key) {
                            (None, _) => 0,
                            (Some(i), Key::Named(Named::ArrowUp | Named::ArrowLeft)) => {
                                i.saturating_sub(1)
                            }
                            (Some(i), _) => (i + 1).min(self.nodes.len() - 1),
                        };
                        local.keyboard_node = Some(self.nodes[next].key.clone());
                        local.camera.reveal(size, self.cards(local)[next]);
                    }
                    Key::Named(Named::Enter | Named::Space) => {
                        shell.publish(Msg::Inspect(self.nodes[index.unwrap_or(0)].key.clone()));
                    }
                    Key::Named(Named::Escape) if self.selected.is_some() => {
                        shell.publish(Msg::CloseDetails)
                    }
                    Key::Character(value) if value.eq_ignore_ascii_case("j") => {
                        if let Some(run) = self.selected.and_then(|i| self.nodes[i].run) {
                            shell.publish(Msg::Locate(run.run_id.clone()));
                        } else {
                            return;
                        }
                    }
                    Key::Character(_) => match modified_key.as_ref() {
                        Key::Character("+" | "=") => local.camera.zoom(
                            size,
                            Point::new(size.width / 2.0, size.height / 2.0),
                            1.25,
                        ),
                        Key::Character("-") => local.camera.zoom(
                            size,
                            Point::new(size.width / 2.0, size.height / 2.0),
                            0.8,
                        ),
                        Key::Character("0") => self.reset(local),
                        _ => return,
                    },
                    _ => return,
                }
                shell.capture_event();
                shell.request_redraw();
            }
            _ => {}
        }
    }
}

impl Widget<Msg, Theme, Renderer> for Stage<'_> {
    fn size(&self) -> Size<Length> {
        Size::new(Fill, Fill)
    }

    fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::atomic(limits, Fill, Fill)
    }

    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Local>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Local::default())
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _: &Renderer,
        operation: &mut dyn operation::Operation,
    ) {
        operation.focusable(None, layout.bounds(), tree.state.downcast_mut::<Local>());
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, Msg>,
        _: &Rectangle,
    ) {
        self.event(
            tree.state.downcast_mut::<Local>(),
            event,
            layout.bounds(),
            cursor,
            shell,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Rectangle,
        _: &Renderer,
    ) -> mouse::Interaction {
        let bounds = layout.bounds();
        let local = tree.state.downcast_ref::<Local>();
        if !self.in_scope(local) {
            return mouse::Interaction::None;
        }
        if local.drag.as_ref().is_some_and(|d| d.moving) {
            return mouse::Interaction::Grabbing;
        }
        match cursor.position_in(bounds) {
            Some(point) if self.hit(local, bounds.size(), point).is_some() => {
                mouse::Interaction::Pointer
            }
            Some(_) => mouse::Interaction::Grab,
            None => mouse::Interaction::None,
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let Some(clip) = bounds.intersection(viewport) else {
            return;
        };
        let local = tree.state.downcast_ref::<Local>();
        let fresh = Local::default();
        let local = if self.in_scope(local) { local } else { &fresh };
        let geometry = self.paint(local, renderer, theme, bounds, cursor);
        renderer.with_layer(clip, |renderer| {
            renderer.with_translation(Vector::new(bounds.x, bounds.y), |renderer| {
                renderer.draw_geometry(geometry)
            });
        });
    }
}

fn padded(card: Rectangle, amount: f32) -> Rectangle {
    Rectangle {
        x: card.x - amount,
        y: card.y - amount,
        width: card.width + 2.0 * amount,
        height: card.height + 2.0 * amount,
    }
}

fn clear_card(cards: &[Rectangle], index: usize, candidate: Rectangle) -> bool {
    cards
        .iter()
        .enumerate()
        .all(|(i, other)| i == index || !padded(candidate, 2.0 * CLEARANCE + 2.0).intersects(other))
}

fn clear_segment(a: Point, b: Point, obstacles: &[Rectangle]) -> bool {
    obstacles.iter().all(|r| {
        if a.x == b.x {
            !(a.x > r.x
                && a.x < r.x + r.width
                && a.y.min(b.y) < r.y + r.height
                && a.y.max(b.y) > r.y)
        } else {
            !(a.y > r.y
                && a.y < r.y + r.height
                && a.x.min(b.x) < r.x + r.width
                && a.x.max(b.x) > r.x)
        }
    })
}

fn route(start: Point, end: Point, obstacles: &[Rectangle]) -> Vec<Point> {
    let mid = (start.y + end.y) / 2.0;
    let direct = [start, Point::new(start.x, mid), Point::new(end.x, mid), end];
    if end.y >= start.y
        && direct
            .windows(2)
            .all(|p| clear_segment(p[0], p[1], obstacles))
    {
        return direct.to_vec();
    }
    // Card sides define a small visibility grid, so turns hug gutters even after dragging.
    let mut xs = vec![start.x, end.x];
    let mut ys = vec![start.y, end.y];
    for r in obstacles {
        xs.extend([r.x, r.x + r.width]);
        ys.extend([r.y, r.y + r.height]);
    }
    for values in [&mut xs, &mut ys] {
        values.sort_by(f32::total_cmp);
        values.dedup();
    }
    let w = xs.len();
    let locate = |p: Point| {
        ys.iter().position(|y| *y == p.y).unwrap() * w + xs.iter().position(|x| *x == p.x).unwrap()
    };
    let point = |node: usize| Point::new(xs[node % w], ys[node / w]);
    let (first, last) = (locate(start), locate(end));
    let mut parents = vec![usize::MAX; w * ys.len()];
    parents[first] = first;
    let mut queue = VecDeque::from([first]);
    while let Some(i) = queue.pop_front() {
        if i == last {
            let mut nodes = vec![end];
            let mut current = i;
            while current != first {
                current = parents[current];
                nodes.push(point(current));
            }
            nodes.reverse();
            return nodes;
        }
        let (x, y) = (i % w, i / w);
        let next = [
            (x + 1 < w).then_some(i + 1),
            (x > 0).then(|| i - 1),
            (y + 1 < ys.len()).then_some(i + w),
            (y > 0).then(|| i - w),
        ];
        for j in next.into_iter().flatten() {
            if parents[j] == usize::MAX && clear_segment(point(i), point(j), obstacles) {
                parents[j] = i;
                queue.push_back(j);
            }
        }
    }
    Vec::new()
}

impl Stage<'_> {
    fn paint(
        &self,
        local: &Local,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> canvas::Geometry {
        let palette = theme.extended_palette();
        let dark = palette.is_dark;
        let accent = if dark {
            Color::from_rgb8(165, 171, 255)
        } else {
            Color::from_rgb8(77, 77, 190)
        };
        let return_ink = if dark {
            Color::from_rgb8(190, 153, 231)
        } else {
            Color::from_rgb8(119, 78, 162)
        };
        let dark_blue = if dark {
            Color::from_rgb8(24, 27, 40)
        } else {
            Color::from_rgb8(247, 248, 253)
        };
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let size = bounds.size();
        let background = canvas::Path::rounded_rectangle(Point::ORIGIN, size, 9.0.into());
        frame.fill(&background, dark_blue);
        let dots = Color {
            a: if dark { 0.16 } else { 0.15 },
            ..accent
        };
        for x in (10..size.width as u32).step_by(14) {
            for y in (10..size.height as u32).step_by(14) {
                if x as f32 + 4.0 < size.width && y as f32 + 4.0 < size.height {
                    frame.fill_rectangle(Point::new(x as f32, y as f32), Size::new(1.2, 1.2), dots);
                }
            }
        }
        let cards = self.cards(local);
        let obstacles: Vec<_> = cards.iter().map(|&r| padded(r, CLEARANCE)).collect();
        let hover = cursor
            .position_in(bounds)
            .and_then(|point| self.hit(local, size, point));
        let origin = local.camera.origin(size);
        frame.with_save(|frame| {
            frame.translate(Vector::new(origin.x, origin.y));
            frame.scale(local.camera.scale);
            for &(from, to, kind) in &self.edges {
                let source = cards[from];
                let target = cards[to];
                let a = Point::new(source.center_x(), source.y + source.height);
                let b = Point::new(target.center_x(), target.y);
                let points = route(
                    Point::new(a.x, obstacles[from].y + obstacles[from].height),
                    Point::new(b.x, obstacles[to].y),
                    &obstacles,
                );
                if points.is_empty() {
                    continue;
                }
                let line = canvas::Path::new(|path| {
                    path.move_to(a);
                    for p in points {
                        path.line_to(p);
                    }
                    path.line_to(b);
                    path.move_to(Point::new(b.x - 3.5, b.y - 4.0));
                    path.line_to(b);
                    path.line_to(Point::new(b.x + 3.5, b.y - 4.0));
                });
                let color = match kind {
                    EdgeKind::Dispatch => accent,
                    EdgeKind::Return => return_ink,
                    EdgeKind::Child => palette.background.base.text,
                };
                let highlighted = self.selected.is_some_and(|i| i == from || i == to);
                frame.stroke(
                    &line,
                    canvas::Stroke::default()
                        .with_color(Color {
                            a: if highlighted { 0.95 } else { 0.5 },
                            ..color
                        })
                        .with_width(if highlighted { 1.8 } else { 1.2 })
                        .with_line_join(canvas::LineJoin::Round),
                );
            }
            for (i, (node, &card)) in self.nodes.iter().zip(&cards).enumerate() {
                let selected = self.selected == Some(i);
                let keyboard =
                    local.focused && local.keyboard_node.as_deref() == Some(node.key.as_str());
                let edge = match node.phase {
                    Phase::Summary => return_ink,
                    _ => accent,
                };
                let shape =
                    canvas::Path::rounded_rectangle(card.position(), card.size(), 8.0.into());
                let fill = if selected || hover == Some(i) {
                    if dark {
                        Color::from_rgb8(43, 46, 74)
                    } else {
                        Color::from_rgb8(233, 234, 254)
                    }
                } else {
                    palette.background.base.color
                };
                frame.fill(&shape, fill);
                frame.stroke(
                    &shape,
                    canvas::Stroke::default()
                        .with_color(Color {
                            a: if selected || keyboard { 1.0 } else { 0.36 },
                            ..edge
                        })
                        .with_width(if keyboard || selected { 2.0 } else { 1.0 }),
                );
                let status_color = match node.status {
                    "已完成" => palette.success.strong.color,
                    "执行失败" => palette.danger.strong.color,
                    "执行中" | "启动中" | "准备启动" => edge,
                    _ => palette.background.base.text,
                };
                let x = card.x + 12.0;
                let y = card.y + (card.height - 32.0) / 2.0;
                label(
                    frame,
                    compact_label(node.name),
                    Point::new(x, y),
                    13.0,
                    ui::ink(theme),
                );
                frame.fill(
                    &canvas::Path::circle(Point::new(x + 2.5, y + 23.5), 2.5),
                    status_color,
                );
                label(
                    frame,
                    format!("{} / {}", node.phase.label(), compact_label(node.status)),
                    Point::new(x + 9.0, y + 16.0),
                    10.5,
                    ui::ink(theme),
                );
            }
        });
        frame.stroke(
            &background,
            canvas::Stroke::default()
                .with_color(Color {
                    a: if local.focused { 0.95 } else { 0.13 },
                    ..accent
                })
                .with_width(if local.focused { 2.0 } else { 1.0 }),
        );
        frame.into_geometry()
    }
}

fn compact_label(label: &str) -> String {
    let mut output = String::new();
    let mut cells = 0;
    for ch in label.chars() {
        if ch.is_control() {
            continue;
        }
        cells += if ch.is_ascii() && !matches!(ch, 'M' | 'W' | '@' | 'm' | 'w') {
            1
        } else {
            2
        };
        if cells > 16 {
            output.push('…');
            break;
        }
        output.push(ch);
    }
    output
}

fn label(frame: &mut canvas::Frame, content: String, position: Point, size: f32, color: Color) {
    frame.fill_text(canvas::Text {
        content,
        position,
        color,
        size: size.into(),
        shaping: iced::advanced::text::Shaping::Advanced,
        ..canvas::Text::default()
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_keeps_pointer_anchor_even_at_limits() {
        let size = Size::new(380.0, 360.0);
        let pointer = Point::new(63.0, 200.0);
        let mut camera = Camera::default();
        let original = camera.world(size, pointer);
        for factor in [1.42, 100.0, 0.001] {
            camera.zoom(size, pointer, factor);
            assert!(camera.screen(size, original).distance(pointer) < 0.001);
        }
        assert_eq!(camera.scale, MIN_SCALE);
    }

    #[test]
    fn routing_does_not_cross_intervening_card_after_drag() {
        let blocker = Rectangle::new(Point::new(68.0, 96.0), Size::new(142.0, 54.0));
        let start = Point::new(140.0, 73.0);
        let end = Point::new(133.0, 193.0);
        assert!(!clear_segment(
            start,
            Point::new(start.x, end.y),
            &[blocker]
        ));
        let path = route(start, end, &[blocker]);
        assert_eq!(path.first(), Some(&start));
        assert_eq!(path.last(), Some(&end));
        assert!(path.windows(2).all(
            |p| (p[0].x == p[1].x || p[0].y == p[1].y) && clear_segment(p[0], p[1], &[blocker])
        ));
    }
}
