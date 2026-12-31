//! Private, deterministic personal workbench; never dispatches a Swarm turn.
//! The daemon serializes `handle` and `tick` under its existing write lock.

pub mod files;
mod store;

use crate::storage::{ApiError, ApiResult};
use crate::{new_uuid, now_ms};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use uuid::Uuid;

pub const MAX_INPUT: usize = 4_096;
pub const MAX_NOTE: usize = 8_192;
const MAX_TITLE: usize = 80;
const MAX_SESSIONS: usize = 16;
const MAX_TURNS: usize = 120;
const MAX_SCHEDULES: usize = 12;
const PAGE_SIZE: usize = 10;
const ACTIVITY_SIZE: usize = 12;
const MINUTE_MS: i64 = 60_000;
const MAX_INTERVAL: u32 = 10_080;
const WORKBENCH: &str = "workbench.json";
const SCHEDULES: &str = "schedules.json";

#[derive(Debug, Copy, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    Personal,
    Team,
}

#[derive(Debug, Copy, Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    #[default]
    Outline,
    Checklist,
    Count,
}

impl Operation {
    pub const ALL: [Self; 3] = [Self::Outline, Self::Checklist, Self::Count];

    pub fn label(self) -> &'static str {
        match self {
            Self::Outline => "摘录要点",
            Self::Checklist => "整理清单",
            Self::Count => "文字统计",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Read {
        lane: Lane,
        session: Option<String>,
        before: Option<usize>,
    },
    CreateSession {
        lane: Lane,
        title: String,
    },
    Send {
        lane: Lane,
        session: String,
        client_turn: String,
        input: String,
        operation: Operation,
    },
    SaveNote {
        revision: u64,
        text: String,
    },
    CreateSchedule {
        title: String,
        interval_minutes: u32,
        input: String,
        operation: Operation,
    },
    SetScheduleEnabled {
        id: String,
        enabled: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub lane: Lane,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Turn {
    pub id: String,
    pub at_ms: i64,
    pub input: String,
    pub output: String,
    pub operation: Operation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Session {
    #[serde(flatten)]
    summary: SessionSummary,
    turns: Vec<Turn>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Conversation {
    pub session: SessionSummary,
    pub turns: Vec<Turn>,
    pub before: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Activity {
    pub title: String,
    pub operation: Operation,
    pub at_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Note {
    pub text: String,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleRun {
    pub at_ms: i64,
    pub output: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Schedule {
    pub id: String,
    pub title: String,
    pub operation: Operation,
    pub input: String,
    pub interval_minutes: u32,
    pub next_due_ms: Option<i64>,
    pub last_run: Option<ScheduleRun>,
    pub run_count: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub sessions: Vec<SessionSummary>,
    pub conversation: Option<Conversation>,
    pub activity: Vec<Activity>,
    pub note: Note,
    pub schedules: Vec<Schedule>,
}

#[derive(Default, Serialize, Deserialize)]
struct Workbench {
    sessions: Vec<Session>,
    note: Note,
}

fn invalid(message: &str) -> ApiError {
    ApiError::new("INVALID_REQUEST", message)
}

fn bounded(text: &str, max_bytes: usize, field: &str, allow_empty: bool) -> ApiResult<()> {
    if !allow_empty && text.trim().is_empty() {
        return Err(ApiError::new(
            "INVALID_REQUEST",
            format!("{field}不能为空。"),
        ));
    }
    if text.len() > max_bytes {
        return Err(ApiError::new(
            "INVALID_REQUEST",
            format!("{field}不得超过 {max_bytes} 字节。"),
        ));
    }
    if text
        .bytes()
        .any(|b| (b < 32 && !matches!(b, b'\n' | b'\r' | b'\t')) || b == 127)
    {
        return Err(ApiError::new(
            "INVALID_REQUEST",
            format!("{field}不能包含不可显示的控制符。"),
        ));
    }
    Ok(())
}

fn title(value: &str) -> ApiResult<String> {
    let value = value.trim();
    bounded(value, MAX_TITLE, "名称", false)?;
    if value.chars().any(char::is_control) {
        return Err(invalid("名称不能包含换行或控制符。"));
    }
    Ok(value.to_owned())
}

fn process(input: &str, operation: Operation) -> String {
    let lines = input.lines().map(str::trim).filter(|line| !line.is_empty());
    match operation {
        Operation::Count => format!(
            "字符（含空白）：{}\n非空白字符：{}\n非空行：{}",
            input.chars().count(),
            input.chars().filter(|c| !c.is_whitespace()).count(),
            lines.count()
        ),
        Operation::Outline => {
            let points = input
                .split(['。', '！', '？', '\n'])
                .map(str::trim)
                .filter(|s| !s.is_empty());
            list(points, 6, "• ", 250)
        }
        Operation::Checklist => list(lines, 12, "☐ ", 250),
    }
}

fn list<'a>(
    mut items: impl Iterator<Item = &'a str>,
    take: usize,
    prefix: &str,
    chars: usize,
) -> String {
    let mut result = String::new();
    for item in items.by_ref().take(take) {
        if !result.is_empty() {
            result.push('\n');
        }
        result.push_str(prefix);
        let mut rest = item.chars();
        result.extend(rest.by_ref().take(chars));
        if rest.next().is_some() {
            result.push('…');
        }
    }
    if items.next().is_some() {
        result.push_str("\n（其余条目未列出）");
    }
    if result.is_empty() {
        "没有可提取的内容。".into()
    } else {
        result
    }
}

fn snapshot(
    work: Workbench,
    schedules: Vec<Schedule>,
    lane: Lane,
    selected: Option<String>,
    before: Option<usize>,
) -> Snapshot {
    let conversation = work
        .sessions
        .iter()
        .rev()
        .find(|s| s.summary.lane == lane && selected.as_ref().is_none_or(|id| *id == s.summary.id))
        .map(|s| {
            let end = before.unwrap_or(s.turns.len()).min(s.turns.len());
            let start = end.saturating_sub(PAGE_SIZE);
            Conversation {
                session: s.summary.clone(),
                turns: s.turns[start..end].to_vec(),
                before: (start != 0).then_some(start),
            }
        });
    let mut activity: Vec<_> = work
        .sessions
        .iter()
        .filter(|s| s.summary.lane == Lane::Team)
        .flat_map(|s| {
            s.turns
                .iter()
                .rev()
                .take(ACTIVITY_SIZE)
                .map(|turn| Activity {
                    title: s.summary.title.clone(),
                    operation: turn.operation,
                    at_ms: turn.at_ms,
                })
        })
        .collect();
    activity.sort_by_key(|event| std::cmp::Reverse(event.at_ms));
    activity.truncate(ACTIVITY_SIZE);
    Snapshot {
        sessions: work.sessions.into_iter().rev().map(|s| s.summary).collect(),
        conversation,
        activity,
        note: work.note,
        schedules,
    }
}

/// UDS entry. Only named operations and typed values are accepted; no path or command fields.
pub fn handle(dir: &Path, body: Value) -> ApiResult<Value> {
    let request: Request = serde_json::from_value(body)
        .map_err(|err| ApiError::new("INVALID_REQUEST", format!("个人工作台请求无效：{err}")))?;
    let dir = crate::storage::validate_data_dir(dir)?;
    let vault = store::Vault::open(&dir)?;
    let mut work: Workbench = vault.load(WORKBENCH)?;
    let mut schedules: Vec<Schedule> = vault.load(SCHEDULES)?;
    let target = match request {
        Request::Read {
            lane,
            session,
            before,
        } => (lane, session, before),
        Request::CreateSession { lane, title: name } => {
            let title = title(&name)?;
            if work.sessions.len() >= MAX_SESSIONS {
                return Err(invalid("已达到个人工作台会话上限（16）。"));
            }
            let id = new_uuid();
            work.sessions.push(Session {
                summary: SessionSummary {
                    id: id.clone(),
                    lane,
                    title,
                },
                turns: vec![],
            });
            vault.save(WORKBENCH, &work)?;
            (lane, Some(id), None)
        }
        Request::Send {
            lane,
            session,
            client_turn,
            input,
            operation,
        } => {
            bounded(&input, MAX_INPUT, "内容", false)?;
            let turn_id = Uuid::parse_str(&client_turn)
                .map_err(|_| invalid("请求标识无效。"))?
                .to_string();
            let s = work
                .sessions
                .iter_mut()
                .find(|s| s.summary.id == session && s.summary.lane == lane)
                .ok_or_else(|| ApiError::new("NOT_FOUND", "所选会话不存在或不属于该页面。"))?;
            if let Some(prior) = s.turns.iter().find(|turn| turn.id == turn_id) {
                if prior.input != input || prior.operation != operation {
                    return Err(invalid("请求标识已绑定其它内容。"));
                }
            } else {
                if s.turns.len() >= MAX_TURNS {
                    return Err(invalid(
                        "该会话已达到 120 轮上限，请新建会话。旧记录仍保留。",
                    ));
                }
                let output = process(&input, operation);
                s.turns.push(Turn {
                    id: turn_id,
                    at_ms: now_ms(),
                    input,
                    output,
                    operation,
                });
                vault.save(WORKBENCH, &work)?;
            }
            (lane, Some(session), None)
        }
        Request::SaveNote { revision, text } => {
            bounded(&text, MAX_NOTE, "笔记", true)?;
            if work.note.revision != revision {
                return Err(ApiError::new(
                    "CONFLICT",
                    "另一窗口已保存笔记；请保留草稿并重新读取笔记。",
                ));
            }
            work.note.text = text;
            work.note.revision += 1;
            vault.save(WORKBENCH, &work)?;
            (Lane::Personal, None, None)
        }
        Request::CreateSchedule {
            title: name,
            interval_minutes,
            input,
            operation,
        } => {
            let title = title(&name)?;
            bounded(&input, MAX_INPUT, "内容", false)?;
            if !(1..=MAX_INTERVAL).contains(&interval_minutes) {
                return Err(invalid("执行间隔必须为 1 至 10080 分钟。"));
            }
            if schedules.len() >= MAX_SCHEDULES {
                return Err(invalid("已达到个人定时任务上限（12）。"));
            }
            schedules.push(Schedule {
                id: new_uuid(),
                title,
                operation,
                input,
                interval_minutes,
                next_due_ms: None,
                last_run: None,
                run_count: 0,
            });
            vault.save(SCHEDULES, &schedules)?;
            (Lane::Personal, None, None)
        }
        Request::SetScheduleEnabled { id, enabled } => {
            let schedule = schedules
                .iter_mut()
                .find(|s| s.id == id)
                .ok_or_else(|| ApiError::new("NOT_FOUND", "所选定时任务不存在。"))?;
            if enabled != schedule.next_due_ms.is_some() {
                schedule.next_due_ms =
                    enabled.then(|| now_ms() + i64::from(schedule.interval_minutes) * MINUTE_MS);
                vault.save(SCHEDULES, &schedules)?;
            }
            (Lane::Personal, None, None)
        }
    };
    Ok(json!({"ok":true, "snapshot": snapshot(work, schedules, target.0, target.1, target.2)}))
}

/// Call from the daemon timer under the same lock as `handle`. Does not create a store if unused.
pub fn tick(dir: &Path) -> ApiResult<()> {
    tick_at(dir, now_ms())
}

fn tick_at(dir: &Path, now: i64) -> ApiResult<()> {
    let dir = crate::storage::validate_data_dir(dir)?;
    let Some(vault) = store::Vault::open_existing(&dir)? else {
        return Ok(());
    };
    let mut schedules: Vec<Schedule> = vault.load(SCHEDULES)?;
    let mut changed = false;
    for schedule in &mut schedules {
        if schedule.next_due_ms.is_some_and(|due| due <= now) {
            schedule.last_run = Some(ScheduleRun {
                at_ms: now,
                output: process(&schedule.input, schedule.operation),
            });
            schedule.next_due_ms = Some(now + i64::from(schedule.interval_minutes) * MINUTE_MS);
            schedule.run_count = schedule.run_count.saturating_add(1);
            changed = true;
        }
    }
    if changed {
        vault.save(SCHEDULES, &schedules)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
