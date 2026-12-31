use crate::{utf16_len, MAX_GROUP_MEMBERS, MAX_TEXT_UTF16};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub(crate) const MAX_OUTPUT_BYTES: u64 = 64 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Work {
    Planner {
        text: String,
        member_ids: Vec<String>,
        #[serde(default)]
        attachment_text: String,
        #[serde(default)]
        comparison_bot_id: Option<String>,
    },
    Member {
        text: String,
        order: usize,
        #[serde(default)]
        strategy: Option<Strategy>,
    },
    Summary {
        outcomes: Vec<(String, bool, String)>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Plan {
    DirectAnswer {
        v: u32,
        text: String,
    },
    Assign {
        v: u32,
        items: Vec<PlanItem>,
        #[serde(
            rename = "comparisonPlanItemId",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        comparison_plan_item_id: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Strategy {
    Outline,
    KeyPoints,
    Facts,
    Risks,
    Actions,
}

impl Strategy {
    pub fn key(self) -> &'static str {
        match self {
            Self::Outline => "outline",
            Self::KeyPoints => "key_points",
            Self::Facts => "facts",
            Self::Risks => "risks",
            Self::Actions => "actions",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Outline => "提纲",
            Self::KeyPoints => "要点",
            Self::Facts => "数据",
            Self::Risks => "风险",
            Self::Actions => "行动清单",
        }
    }

    fn render(self, text: &str) -> String {
        let body = match self {
            Self::Outline => {
                let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
                let first = lines.next().unwrap_or_default();
                let rest: Vec<_> = lines.take(3).collect();
                format!(
                    "\n主题：{}\n分段：{}",
                    excerpt(first, 72),
                    rest.iter()
                        .map(|line| excerpt(line, 48))
                        .collect::<Vec<_>>()
                        .join(" / ")
                )
            }
            Self::KeyPoints => bullets(text, false, 4),
            Self::Facts => {
                let lines = text.lines().filter(|line| !line.trim().is_empty()).count();
                let chars = text.chars().filter(|ch| !ch.is_whitespace()).count();
                let digits = text.chars().filter(char::is_ascii_digit).count();
                format!("\n非空行：{lines}；非空白字符：{chars}；数字字符：{digits}。")
            }
            Self::Risks => {
                let candidates = text
                    .split(['\n', '。', '！', '？', '；', ';'])
                    .filter(|part| {
                        ["风险", "失败", "延期", "未确认", "阻塞", "不确定"]
                            .iter()
                            .any(|key| part.contains(key))
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                if candidates.is_empty() {
                    "\n未命中内置风险关键词；不代表没有风险。".into()
                } else {
                    bullets(&candidates, false, 4)
                }
            }
            Self::Actions => bullets(text, true, 6).replace("\n- ", "\n- [ ] "),
        };
        format!("离线方案，不是模型｜{}{body}", self.label())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PlanItem {
    pub item_id: String,
    pub bot_id: String,
    pub summary: String,
    pub task: String,
}

impl Plan {
    pub fn parse(raw: &str) -> Option<Self> {
        if raw.len() as u64 > MAX_OUTPUT_BYTES {
            return None;
        }
        let plan: Self = serde_json::from_str(raw).ok()?;
        match &plan {
            Plan::DirectAnswer { v, text } => {
                if *v != 1 || text.trim().is_empty() || utf16_len(text) > MAX_TEXT_UTF16 {
                    return None;
                }
            }
            Plan::Assign { v, items, .. } => {
                let mut ids = BTreeSet::new();
                let mut assignments = BTreeSet::new();
                if *v != 1
                    || items.is_empty()
                    || items.len() > MAX_GROUP_MEMBERS
                    || !items.iter().all(|item| {
                        !item.item_id.is_empty()
                            && item.item_id.len() <= 64
                            && item
                                .item_id
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                            && ids.insert(&item.item_id)
                            && assignments.insert((&item.bot_id, item.task.trim()))
                            && !item.summary.trim().is_empty()
                            && utf16_len(&item.summary) <= 1500
                            && !item.task.trim().is_empty()
                            && item.task.len() <= 8 * 1024
                    })
                {
                    return None;
                }
            }
        }
        Some(plan)
    }
}

fn task_for(order: usize, comparing: bool) -> (&'static str, &'static str) {
    if comparing {
        return (
            "比较离线方案",
            "使用用户明确选择的不同离线方案对同一冻结文本分别处理。",
        );
    }
    match order % 3 {
        0 => ("提取要点", "按句读原文，摘取前几条要点。"),
        1 => ("统计字词", "统计原文的非空白字符、中文汉字和英文单词。"),
        _ => ("整理清单", "按分隔符整理原文条目，去除重复。"),
    }
}

pub(crate) fn matches_task(order: usize, comparing: bool, task: &str) -> bool {
    task_for(order, comparing).1 == task
}

pub(crate) fn excerpt(text: &str, limit: usize) -> String {
    let mut chars = text.trim().chars();
    let mut bounded: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        bounded.push('…');
    }
    bounded
}

fn bullets(text: &str, checklist: bool, count: usize) -> String {
    let mut seen = BTreeSet::new();
    text.split(|ch: char| {
        matches!(ch, '\n' | '。' | '！' | '？' | '；' | ';')
            || (checklist && matches!(ch, '、' | '，' | ','))
    })
    .map(str::trim)
    .filter(|part| !part.is_empty() && seen.insert(*part))
    .take(count)
    .map(|part| format!("\n- {}", excerpt(part, 120)))
    .collect()
}

impl Work {
    pub fn run(self) -> serde_json::Result<String> {
        Ok(match self {
            Work::Planner {
                text,
                member_ids,
                attachment_text,
                comparison_bot_id,
            } => {
                let text = text.trim();
                let action = if let Some(body) = text
                    .strip_prefix("/直答")
                    .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
                {
                    let points = bullets(&format!("{body}{attachment_text}"), false, 4);
                    Plan::DirectAnswer {
                        v: 1,
                        text: if points.is_empty() {
                            "离线直答（未调用模型）：请输入要整理的文字。".into()
                        } else {
                            format!("离线直答（未调用模型）：原文要点{points}")
                        },
                    }
                } else {
                    let items: Vec<_> = member_ids
                        .into_iter()
                        .enumerate()
                        .map(|(order, bot_id)| {
                            let (summary, task) = task_for(
                                order,
                                comparison_bot_id.as_deref() == Some(bot_id.as_str()),
                            );
                            PlanItem {
                                item_id: format!("item-{}", order + 1),
                                bot_id,
                                summary: summary.into(),
                                task: task.into(),
                            }
                        })
                        .collect();
                    let comparison_plan_item_id = comparison_bot_id.as_deref().and_then(|target| {
                        items
                            .iter()
                            .find(|item| item.bot_id == target)
                            .map(|item| item.item_id.clone())
                    });
                    Plan::Assign {
                        v: 1,
                        items,
                        comparison_plan_item_id,
                    }
                };
                serde_json::to_string(&action)?
            }
            Work::Member {
                text,
                strategy: Some(strategy),
                ..
            } => strategy.render(&text),
            Work::Member {
                text,
                order,
                strategy: None,
            } => match order % 3 {
                0 => format!("离线要点（未调用模型）{}", bullets(&text, false, 4)),
                1 => {
                    let chars = text.chars().filter(|c| !c.is_whitespace()).count();
                    let han = text.chars().filter(|c| matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{20000}'..='\u{323af}')).count();
                    let words = text
                        .split(|c: char| !c.is_ascii_alphabetic())
                        .filter(|s| !s.is_empty())
                        .count();
                    format!("离线字词统计（未调用模型）：非空白字符 {chars}，汉字 {han}，英文单词 {words}。")
                }
                _ => format!("离线清单（未调用模型）{}", bullets(&text, true, 6)),
            },
            Work::Summary { outcomes } => aggregate("离线协作汇总（未调用模型）", &outcomes),
        })
    }
}

pub(crate) fn aggregate(title: &str, outcomes: &[(String, bool, String)]) -> String {
    let completed = outcomes.iter().filter(|(_, ok, _)| *ok).count();
    let mut text = format!("{title}：{completed}/{} 项完成。", outcomes.len());
    for (name, _, result) in outcomes {
        text.push_str(&format!(
            "\n\n{}：{}",
            excerpt(name, 64),
            excerpt(result, 600)
        ));
    }
    text
}
