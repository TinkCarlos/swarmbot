//! Four-mode, three-tier group chat intent router with `social_rollcall` fast-filter,
//! Single-Owner Fast Path, staged multi-domain DAG planning, and `max_stalls = 2` circuit breaking.
use super::{field, run::Worker, Paths};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

pub const MAX_STALLS: usize = 2;
pub const MAX_SOCIAL_SPEAKERS: usize = 5;
pub const SOCIAL_ACTIVE_WHEN_CAPPED: usize = 4;
pub const TIER1_TIMEOUT_MS: u64 = 1500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteMode {
    /// Explicit `@member` mention(s) or explicit single-bot model comparison.
    Direct { targets: Vec<usize> },
    /// Pure social greeting / rollcall ("大家好", "hello team") -> tool-less `chat`, 0 CoW sandboxes.
    SocialRollcall {
        speakers: Vec<usize>,
        standby: Vec<usize>,
    },
    /// Single-Owner Fast Path: 1 primary specialist, optional post-stage read-only reviewers,
    /// and ordered fallback candidates invoked only if primary outputs `[PASS]`.
    FocusedTask {
        primary: usize,
        reviewers: Vec<usize>,
        fallback_candidates: Vec<usize>,
    },
    /// Multi-domain staged DAG: sequential stages (`Stage 1 -> Stage 2 -> ...`), parallel within each stage.
    /// `self_triage == true` when undifferentiated roster self-triages via `[PASS]` or `groupEngineV2 == false`.
    StagedDag {
        stages: Vec<Vec<usize>>,
        self_triage: bool,
    },
}

#[derive(Debug, Clone)]
pub struct RoutePlan {
    pub mode: RouteMode,
    pub tier: u8,
    pub legacy_rollback: bool,
}

impl RoutePlan {
    pub fn mode_label(&self) -> &'static str {
        if self.legacy_rollback {
            return "legacy_broadcast";
        }
        match &self.mode {
            RouteMode::Direct { .. } => "direct",
            RouteMode::SocialRollcall { .. } => "social_rollcall",
            RouteMode::FocusedTask { .. } => "focused_task",
            RouteMode::StagedDag { .. } => "staged_dag",
        }
    }
}

#[derive(Clone, Copy)]
pub struct RouterWorker<'a> {
    pub paths: &'a Paths,
    pub cancel: &'a AtomicBool,
    pub receipt: &'a std::cell::Cell<Option<Value>>,
    pub observe: bool,
}

pub struct RouteContext<'a> {
    pub session_id: &'a str,
    pub query: &'a str,
    pub members: &'a [Value],
    pub direct_mentions: &'a [usize],
    pub comparison_bot_id: Option<&'a str>,
    pub attachment_labels: &'a [&'a str],
    pub scope_paths: Option<&'a [&'a str]>,
    pub group_engine_v2: bool,
    pub worker: Option<RouterWorker<'a>>,
}

pub fn build_social_rollcall(enabled_indices: &[usize]) -> RouteMode {
    if enabled_indices.len() <= MAX_SOCIAL_SPEAKERS {
        RouteMode::SocialRollcall {
            speakers: enabled_indices.to_vec(),
            standby: Vec::new(),
        }
    } else {
        RouteMode::SocialRollcall {
            speakers: enabled_indices[..SOCIAL_ACTIVE_WHEN_CAPPED].to_vec(),
            standby: enabled_indices[SOCIAL_ACTIVE_WHEN_CAPPED..].to_vec(),
        }
    }
}

pub fn detect_social_rollcall(
    query: &str,
    has_attachments: bool,
    has_comparison: bool,
    has_direct: bool,
) -> bool {
    if has_direct || has_comparison || has_attachments {
        return false;
    }
    let trimmed = query.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 48 {
        return false;
    }
    if trimmed.chars().any(|c| {
        matches!(
            c,
            '/' | '\\' | '`' | '{' | '}' | '[' | ']' | '=' | ';' | '$' | '@' | '<' | '>'
        )
    }) {
        return false;
    }
    let lower = trimmed.to_lowercase();
    const TECH_TOKENS: &[&str] = &[
        ".rs",
        ".ts",
        ".tsx",
        ".js",
        ".jsx",
        ".py",
        ".go",
        ".java",
        ".sql",
        ".json",
        ".toml",
        ".yaml",
        ".yml",
        ".md",
        ".css",
        ".html",
        ".sh",
        "http",
        "bug",
        "fix",
        "error",
        "panic",
        "diff",
        "patch",
        "merge",
        "commit",
        "test",
        "build",
        "cargo",
        "npm",
        "node",
        "api",
        "sql",
        "cow",
        "mcp",
        "修改",
        "修复",
        "实现",
        "编写",
        "重构",
        "优化",
        "排查",
        "检查",
        "审查",
        "评审",
        "测试",
        "调研",
        "设计",
        "分析",
        "代码",
        "文件",
        "接口",
        "模块",
        "函数",
        "数据库",
        "配置",
        "部署",
        "报错",
        "错误",
        "异常",
        "冲突",
        "性能",
        "方案",
        "需求",
        "文档",
        "为什么",
        "怎么",
        "如何",
        "帮我",
        "请把",
        "处理",
    ];
    if TECH_TOKENS.iter().any(|tok| lower.contains(tok)) {
        return false;
    }

    let mut ascii_words = String::new();
    let mut cjk_clean = String::new();
    let mut prev_space = true;
    for ch in lower.chars() {
        if ch.is_ascii_alphanumeric() {
            ascii_words.push(ch);
            prev_space = false;
        } else if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
            if !matches!(
                ch,
                '呀' | '啊' | '哦' | '呢' | '哈' | '啦' | '嘛' | '哟' | '喔'
            ) {
                cjk_clean.push(ch);
            }
        } else if !prev_space && !ascii_words.is_empty() {
            ascii_words.push(' ');
            prev_space = true;
        }
    }
    let en = ascii_words.trim();
    const EN_GREETINGS: &[&str] = &[
        "hi",
        "hello",
        "hey",
        "yo",
        "hi all",
        "hi team",
        "hi everyone",
        "hi guys",
        "hi folks",
        "hello all",
        "hello team",
        "hello everyone",
        "hey all",
        "hey team",
        "hey everyone",
        "good morning",
        "good afternoon",
        "good evening",
        "morning team",
        "who is here",
        "anyone here",
        "roll call",
        "introduce yourselves",
        "say hi",
    ];
    if cjk_clean.is_empty() && EN_GREETINGS.contains(&en) {
        return true;
    }
    if !en.is_empty() && !EN_GREETINGS.contains(&en) {
        return false;
    }

    const ZH_EXACT: &[&str] = &[
        "大家好",
        "大家早上好",
        "大家早",
        "大家下午好",
        "大家晚上好",
        "早上好",
        "下午好",
        "晚上好",
        "早安",
        "晚安",
        "嗨",
        "嗨大家",
        "嗨大家好",
        "嗨各位",
        "哈喽",
        "哈喽大家",
        "哈喽大家好",
        "你好",
        "你们好",
        "各位好",
        "各位老师好",
        "在吗",
        "大家在吗",
        "都在吗",
        "有人吗",
        "群里有人吗",
        "报个到",
        "来报个到",
        "打个招呼",
        "跟大家打个招呼",
        "自我介绍",
        "自我介绍一下",
        "大家自我介绍一下",
        "请大家自我介绍一下",
        "介绍一下自己",
        "介绍一下你们自己",
        "认识一下",
        "大家认识一下",
    ];
    if ZH_EXACT.contains(&cjk_clean.as_str()) {
        return true;
    }
    if cjk_clean.chars().count() <= 16 {
        let has_audience = ["大家", "各位", "你们", "群里", "伙伴", "同事"]
            .iter()
            .any(|a| cjk_clean.contains(a));
        let has_greet = ["好", "早", "在吗", "报到", "报个到", "打个招呼", "自我介绍"]
            .iter()
            .any(|g| cjk_clean.contains(g));
        if has_audience && has_greet {
            // Strip only allowed pure greeting/audience/courtesy tokens (longest first);
            // any leftover non-greeting character (e.g. "大家好，改一下前端按钮样式") MUST return false!
            const ALLOWED_GREET_PARTS: &[&str] = &[
                "自我介绍一下",
                "介绍一下",
                "自我介绍",
                "打个招呼",
                "打招呼",
                "认识一下",
                "来报个到",
                "报个到",
                "都在吗",
                "有人吗",
                "在不在",
                "老师们",
                "同学们",
                "伙伴们",
                "同事们",
                "朋友们",
                "各位",
                "大家",
                "你们",
                "群里",
                "伙伴",
                "同事",
                "老师",
                "同学",
                "所有",
                "成员",
                "早上",
                "上午",
                "中午",
                "下午",
                "晚上",
                "早安",
                "午安",
                "晚安",
                "你好",
                "您好",
                "哈喽",
                "报到",
                "在吗",
                "自己",
                "一下",
                "请",
                "跟",
                "来",
                "的",
                "嗨",
                "好",
                "早",
            ];
            let mut rem = cjk_clean;
            loop {
                let mut stripped_any = false;
                for &part in ALLOWED_GREET_PARTS {
                    if let Some(rest) = rem.strip_prefix(part) {
                        rem = rest.to_owned();
                        stripped_any = true;
                        break;
                    }
                }
                if !stripped_any || rem.is_empty() {
                    break;
                }
            }
            if rem.is_empty() {
                return true;
            }
        }
    }
    false
}

pub fn plan_group_route(ctx: &RouteContext<'_>) -> RoutePlan {
    let enabled: Vec<usize> = ctx
        .members
        .iter()
        .enumerate()
        .filter_map(|(idx, b)| (b["enabled"] == true).then_some(idx))
        .collect();

    // Tier 0.1: Explicit @mention or single-bot comparison always wins deterministically (0ms).
    if !ctx.direct_mentions.is_empty() {
        return RoutePlan {
            mode: RouteMode::Direct {
                targets: ctx.direct_mentions.to_vec(),
            },
            tier: 0,
            legacy_rollback: false,
        };
    }
    if let Some(cmp_id) = ctx.comparison_bot_id {
        let targets: Vec<usize> = ctx
            .members
            .iter()
            .enumerate()
            .filter_map(|(idx, b)| (b["id"].as_str() == Some(cmp_id)).then_some(idx))
            .collect();
        return RoutePlan {
            mode: RouteMode::Direct { targets },
            tier: 0,
            legacy_rollback: false,
        };
    }

    // Tier 0.2: `prefs_json.groupEngineV2 == false` full legacy broadcast rollback.
    if !ctx.group_engine_v2 {
        return RoutePlan {
            mode: RouteMode::StagedDag {
                stages: vec![enabled],
                self_triage: true,
            },
            tier: 0,
            legacy_rollback: true,
        };
    }

    // Tier 0.3: Social greeting / rollcall fast-filter ("大家好" -> 0 CoW sandboxes).
    if detect_social_rollcall(
        ctx.query,
        !ctx.attachment_labels.is_empty(),
        ctx.comparison_bot_id.is_some(),
        !ctx.direct_mentions.is_empty(),
    ) {
        return RoutePlan {
            mode: build_social_rollcall(&enabled),
            tier: 0,
            legacy_rollback: false,
        };
    }

    // Tier 0.4: Single enabled member shortcut.
    if enabled.len() <= 1 {
        return match enabled.first().copied() {
            Some(only) => RoutePlan {
                mode: RouteMode::FocusedTask {
                    primary: only,
                    reviewers: Vec::new(),
                    fallback_candidates: Vec::new(),
                },
                tier: 0,
                legacy_rollback: false,
            },
            None => RoutePlan {
                mode: RouteMode::StagedDag {
                    stages: Vec::new(),
                    self_triage: false,
                },
                tier: 0,
                legacy_rollback: false,
            },
        };
    }

    let single_owner = ctx
        .scope_paths
        .is_some_and(|paths| (1..=2).contains(&paths.len()))
        && detect_write_vs_readonly_intent(&ctx.query.to_lowercase()).0;
    if !single_owner {
        // Tier 1: Local direct micro-router via SWARM_PROVIDER_PORT.
        if let Some(plan) = try_tier1_route(ctx, &enabled) {
            return plan;
        }
    }

    // Reuse the local scorer for both bounded writes and the Tier 2 fallback.
    tier2_score_route(ctx, &enabled, single_owner)
}

fn discover_tier1_provider_model(port: u16) -> Option<(String, String)> {
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(200)).ok()?;
    stream
        .set_write_timeout(Some(Duration::from_millis(200)))
        .ok()?;
    let req = format!(
        "GET /api/providers HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).ok()?;
    // A per-read timeout alone lets a trickling provider stall the entire turn.
    let deadline = Instant::now() + Duration::from_millis(300);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        stream
            .set_read_timeout(Some(deadline.checked_duration_since(Instant::now())?))
            .ok()?;
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        if buf.len() + n > 256 * 1024 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let raw = std::str::from_utf8(&buf).ok()?;
    let (head, body) = raw.split_once("\r\n\r\n")?;
    if !head.starts_with("HTTP/1.1 200") && !head.starts_with("HTTP/1.0 200") {
        return None;
    }
    let parsed: Value = serde_json::from_str(body.trim()).ok()?;
    let list = parsed
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| parsed.as_array())?;

    let fast_rank = |m: &str| -> u8 {
        let ml = m.to_lowercase();
        if ["flash", "mini", "haiku", "lite", "instant", "nano", "small"]
            .iter()
            .any(|k| ml.contains(k))
        {
            0
        } else {
            1
        }
    };

    let mut best: Option<(u8, String, String)> = None;
    for p in list {
        if p.get("enabled") == Some(&json!(false)) {
            continue;
        }
        let Some(pid) = p
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let has_key = p.get("api_key").and_then(Value::as_str).is_some_and(|k| {
            k.split([',', '\r', '\n'])
                .map(str::trim)
                .any(|part| !part.is_empty() && !part.contains("***"))
        });
        if !has_key {
            continue;
        }
        let Some(models) = p.get("models").and_then(Value::as_array) else {
            continue;
        };
        let enabled_map = p.get("model_enabled").and_then(Value::as_object);
        for m in models.iter().filter_map(Value::as_str) {
            if m.is_empty() {
                continue;
            }
            if enabled_map
                .and_then(|em| em.get(m))
                .and_then(Value::as_bool)
                == Some(false)
            {
                continue;
            }
            let rank = fast_rank(m);
            if best.as_ref().is_none_or(|(b_rank, _, _)| rank < *b_rank) {
                best = Some((rank, pid.to_owned(), m.to_owned()));
                if rank == 0 {
                    break;
                }
            }
        }
        if best.as_ref().is_some_and(|(r, _, _)| *r == 0) {
            break;
        }
    }
    best.map(|(_, pid, mid)| (pid, mid))
}

fn try_tier1_route(ctx: &RouteContext<'_>, enabled: &[usize]) -> Option<RoutePlan> {
    let RouterWorker { paths, cancel, receipt, observe } = ctx.worker?;
    let port: u16 = std::env::var("SWARM_PROVIDER_PORT")
        .ok()?
        .trim()
        .parse()
        .ok()
        .filter(|&p| p > 0)?;
    let started = Instant::now();
    let (provider_id, model_id) = discover_tier1_provider_model(port)?;
    let remaining_ms = TIER1_TIMEOUT_MS.saturating_sub(started.elapsed().as_millis() as u64);
    // The direct adapter accepts nonzero timeoutMs only from 1000 ms.
    if remaining_ms < 1000 {
        return None;
    }

    let mut id_to_idx = BTreeMap::new();
    let mut roster = Vec::with_capacity(enabled.len());
    for &idx in enabled {
        let b = &ctx.members[idx];
        let id = field(b, "id").ok()?;
        let name = b["name"].as_str().unwrap_or(id);
        let mode = b["permissionMode"].as_str().unwrap_or("chat");
        let duty = b["routingPrompt"].as_str().unwrap_or("");
        let duty_clip: String = duty.chars().take(120).collect();
        id_to_idx.insert(id, idx);
        roster.push(json!({
            "id": id,
            "name": name,
            "mode": mode,
            "duty": duty_clip,
        }));
    }
    let query_clip: String = ctx.query.chars().take(600).collect();
    let router_prompt = format!(
        "你是群聊极速意图路由器。仅输出一行严格 JSON，禁止输出 Markdown 或解释。\n\
         候选成员：{}\n\
         附件列表：{}\n\
         用户消息：{}\n\
         规则：\n\
         1. 纯打招呼/点名/无任务寒暄 -> {{\"mode\":\"social_rollcall\"}}\n\
         2. 单一领域任务（优先仅选 1 位最匹配主责专家，除非明确要求额外评审才填 reviewers）-> {{\"mode\":\"focused_task\",\"primary\":\"<id>\",\"reviewers\":[]}}\n\
         3. 跨多领域协作任务（同模块或先写后验串行分阶段，互不冲突模块可同阶段并行）-> {{\"mode\":\"staged_dag\",\"stages\":[[\"<id1>\"],[\"<id2>\"]]}}",
        json!(roster),
        json!(ctx.attachment_labels),
        json!(query_clip)
    );
    let payload = serde_json::to_vec(&json!({
        "bot": {
            "id": "tier1-router",
            "name": "Router",
            "agent": "direct",
            "providerId": provider_id,
            "model": model_id,
            "permissionMode": "chat",
            "routingPrompt": "群聊意图分类",
            "enabled": true,
            "timeoutMs": remaining_ms.min(1400),
        },
        "sessionId": ctx.session_id,
        "prompt": router_prompt,
    }))
    .ok()?;

    let mut cmd = Command::new(&paths.node);
    let trace = super::activity::start_trace(&mut cmd, observe, None);
    let child = cmd.arg(&paths.worker)
        .arg("--activity")
        .env("ELECTRON_RUN_AS_NODE", "1")
        .env("SWARM_DATA_DIR", &paths.root)
        .env("SWARM_PROVIDER_PORT", port.to_string())
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH")
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let worker = Worker(Some(child));
    // Leave time to reap the worker before the classification deadline.
    let budget = (TIER1_TIMEOUT_MS - 100).checked_sub(started.elapsed().as_millis() as u64)?;
    if budget == 0 {
        return None;
    }
    let mut metrics = json!({"routingUsage":null});
    if observe {
        metrics["routingTraceV5"]=json!({"granularity":"unavailable","partial":true});
    }
    receipt.set(Some(metrics.clone()));
    let (status, worker_json) = worker
        .exchange(&payload, cancel, budget, 64 * 1024, |_| {})
        .ok()?;
    metrics["routingUsage"] = super::activity::summary(&worker_json["telemetry"])["usage"].clone();
    if let Some(since) = trace {
        metrics["routingTraceV5"] = super::activity::trace_summary(&worker_json, since);
    }
    receipt.set(Some(metrics));
    if !status.success()
        || worker_json["ok"] != true
        || started.elapsed() >= Duration::from_millis(TIER1_TIMEOUT_MS)
    {
        return None;
    }
    let text = worker_json.get("text").and_then(Value::as_str)?.trim();
    parse_tier1_decision(text, ctx, enabled, &id_to_idx)
}

fn parse_tier1_decision(
    raw_text: &str,
    ctx: &RouteContext<'_>,
    enabled: &[usize],
    id_to_idx: &BTreeMap<&str, usize>,
) -> Option<RoutePlan> {
    let parsed: Value = serde_json::from_str(raw_text).ok()?;
    match parsed.get("mode").and_then(Value::as_str)? {
        "social_rollcall" => {
            if !ctx.attachment_labels.is_empty()
                || ctx.scope_paths.is_some_and(|s| !s.is_empty())
                || has_strong_engineering_imperative(ctx.query)
            {
                return None;
            }
            Some(RoutePlan {
                mode: build_social_rollcall(enabled),
                tier: 1,
                legacy_rollback: false,
            })
        }
        "focused_task" => {
            let primary_id = parsed.get("primary").and_then(Value::as_str)?;
            let &primary = id_to_idx.get(primary_id)?;
            let mut reviewers = Vec::new();
            if let Some(arr) = parsed.get("reviewers") {
                for r in arr.as_array()? {
                    let &idx = id_to_idx.get(r.as_str()?)?;
                    if idx == primary
                        || reviewers.contains(&idx)
                        || reviewers.len() >= 2
                        || !matches!(
                            ctx.members.get(idx)?["permissionMode"].as_str(),
                            Some("chat" | "plan" | "ask")
                        )
                    {
                        return None;
                    }
                    reviewers.push(idx);
                }
            }
            Some(RoutePlan {
                mode: RouteMode::FocusedTask {
                    primary,
                    reviewers,
                    fallback_candidates: Vec::new(),
                },
                tier: 1,
                legacy_rollback: false,
            })
        }
        "staged_dag" => {
            let raw_stages = parsed.get("stages").and_then(Value::as_array)?;
            if raw_stages.is_empty() || raw_stages.len() > 4 {
                return None;
            }
            let mut seen = BTreeSet::new();
            let mut stages = Vec::new();
            for st in raw_stages {
                let arr = st.as_array()?;
                let mut stage_indices = Vec::new();
                for bid in arr {
                    let &idx = id_to_idx.get(bid.as_str()?)?;
                    if !seen.insert(idx) {
                        return None;
                    }
                    stage_indices.push(idx);
                }
                if stage_indices.is_empty() {
                    return None;
                }
                stages.push(stage_indices);
            }
            if stages.len() == 1 && stages[0].len() == 1 {
                return Some(RoutePlan {
                    mode: RouteMode::FocusedTask {
                        primary: stages[0][0],
                        reviewers: Vec::new(),
                        fallback_candidates: Vec::new(),
                    },
                    tier: 1,
                    legacy_rollback: false,
                });
            }
            Some(RoutePlan {
                mode: RouteMode::StagedDag {
                    stages,
                    self_triage: false,
                },
                tier: 1,
                legacy_rollback: false,
            })
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum DomainTag {
    ProductArch,
    Research,
    Backend,
    Frontend,
    UiDesign,
    Docs,
    DesktopOps,
    QaReview,
    General,
}

impl DomainTag {
    fn stage_rank(self) -> u8 {
        match self {
            DomainTag::ProductArch | DomainTag::Research => 0,
            DomainTag::Backend => 1,
            DomainTag::UiDesign | DomainTag::Frontend | DomainTag::Docs => 2,
            DomainTag::DesktopOps | DomainTag::QaReview => 3,
            DomainTag::General => 2,
        }
    }
}

struct DomainRule {
    tag: DomainTag,
    query_terms: &'static [&'static str],
    bot_terms: &'static [&'static str],
}

const DOMAIN_RULES: &[DomainRule] = &[
    DomainRule {
        tag: DomainTag::Backend,
        query_terms: &[
            "后端",
            "服务端",
            "接口",
            "存储",
            "数据库",
            "表结构",
            "路由",
            "沙箱",
            "并发",
            "死锁",
            "状态机",
            "构建",
            "守护进程",
            "rust",
            "sqlite",
            "sql",
            "uds",
            "daemon",
            "api",
            "cow",
            "apfs",
            "cargo",
            "ledger",
            "router",
            ".rs",
            ".toml",
            ".sql",
        ],
        bot_terms: &[
            "后端",
            "服务端",
            "接口实现",
            "数据一致性",
            "存储",
            "backend",
            "server",
            "rust",
        ],
    },
    DomainRule {
        tag: DomainTag::Frontend,
        query_terms: &[
            "前端",
            "页面",
            "组件",
            "样式",
            "按钮",
            "面板",
            "折叠",
            "分页",
            "交互",
            "渲染",
            "react",
            "tsx",
            "jsx",
            "css",
            "html",
            "tailwind",
            "electron",
            "renderer",
            "sessionpane",
            "bridge",
            ".tsx",
            ".ts",
            ".jsx",
            ".css",
        ],
        bot_terms: &[
            "前端", "web", "页面", "组件", "样式", "frontend", "react", "ui",
        ],
    },
    DomainRule {
        tag: DomainTag::UiDesign,
        query_terms: &[
            "视觉",
            "配色",
            "设计图",
            "设计稿",
            "原型",
            "mockup",
            "figma",
            "改版视觉",
        ],
        bot_terms: &[
            "ui 设计",
            "ui-designer",
            "视觉方向",
            "原型/设计图",
            "designer",
        ],
    },
    DomainRule {
        tag: DomainTag::ProductArch,
        query_terms: &[
            "架构",
            "技术方案",
            "数据模型",
            "模块边界",
            "迁移顺序",
            "需求梳理",
            "产品目标",
            "用户路径",
            "优先级",
            "prd",
        ],
        bot_terms: &[
            "架构师",
            "architect",
            "产品经理",
            "product-pm",
            "跨模块架构",
            "需求范围",
        ],
    },
    DomainRule {
        tag: DomainTag::Research,
        query_terms: &[
            "调研",
            "竞品",
            "官方文档",
            "事实核查",
            "外部资料",
            "research",
        ],
        bot_terms: &["调研", "researcher", "竞品对比", "事实核查"],
    },
    DomainRule {
        tag: DomainTag::DesktopOps,
        query_terms: &[
            "浏览器操作",
            "实机",
            "电脑操作",
            "桌面操作",
            "截图取证",
            "打开网页",
        ],
        bot_terms: &["电脑操作", "浏览器交互", "实机软件"],
    },
    DomainRule {
        tag: DomainTag::Docs,
        query_terms: &[
            "文档",
            "readme",
            "润色",
            "去ai味",
            "去 ai 味",
            "文案",
            "长文",
            "pr 说明",
            "changelog",
            ".md",
        ],
        bot_terms: &["文档", "写作", "tech-writer", "撰稿", "润色"],
    },
    DomainRule {
        tag: DomainTag::QaReview,
        query_terms: &[
            "测试",
            "用例",
            "验收",
            "回归",
            "契约测试",
            "破壁",
            "代码评审",
            "代码审查",
            "审查",
            "评审",
            "code review",
            "review",
            "qa",
            "test",
            "verifier",
        ],
        bot_terms: &[
            "测试", "用例", "评审", "审查", "验真", "qa", "reviewer", "verifier", "test",
        ],
    },
];

fn has_strong_engineering_imperative(query: &str) -> bool {
    let lower = query.to_lowercase();
    [
        "修改", "修复", "实现", "新增", "添加", "删除", "重构", "编写", ".rs", ".ts", ".tsx",
        ".py", ".js", "src/", "tests/", "desktop/",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

pub(super) fn ordered(q: &str) -> bool {
    let s = q.to_ascii_lowercase();
    (s.contains('先') && s.contains('再'))
        || [
            "然后",
            "接着",
            "随后",
            "完成后",
            "之后再",
            "再由",
            "再让",
            "先后",
            "依次",
            "最后",
            "按顺序",
            "再 @",
            "再@",
            "再请",
            " then ",
            " after ",
            "sequential",
        ]
        .iter()
        .any(|k| s.contains(k))
}

pub(super) fn review_requested(q: &str) -> bool {
    let s = q.to_ascii_lowercase().replace("宿主独立运行", "");
    [
        "审查",
        "评审",
        "复核",
        "审阅",
        "核对",
        "安全检查",
        "独立",
        "review",
        "audit",
        "independent",
        "对比",
        "比较",
        "验证",
        "验收",
    ]
    .iter()
    .any(|k| s.contains(k))
}

// A compatibility constraint qualifies an explicit edit. It cannot authorize one.
pub(super) fn explicit_edit(q: &str) -> bool {
    [
        "只修改",
        "仅修改",
        "请修改",
        "只改",
        "仅改",
        "请新增",
        "请增加",
        "请添加",
        "请修复",
        "请实现",
    ]
    .iter()
    .any(|verb| q.contains(verb))
        || q.split(['，', '。', '；', '、', '：', ',', ';', '\n'])
            .any(|clause| {
                let mut rest = clause.trim_start();
                while let Some(after_at) = rest.strip_prefix('@') {
                    let end = after_at
                        .find(char::is_whitespace)
                        .unwrap_or(after_at.len());
                    rest = after_at[end..].trim_start();
                }
                let rest = rest.strip_prefix('请').map_or(rest, str::trim_start);
                (["修改", "新增", "实现", "修复"].iter().any(|v| {
                    rest.starts_with(v)
                        && !(v == &"修改" && (rest.starts_with("修改的") || rest.starts_with("修改了")))
                })) || (rest.starts_with('在')
                    && [
                        " 新增",
                        " 增加",
                        " 添加",
                        " 修改",
                        " 实现",
                        " 修复",
                        "中新增",
                        "中增加",
                        "中添加",
                        "中修改",
                        "中实现",
                        "中修复",
                    ]
                    .iter()
                    .any(|k| rest.contains(k)))
            })
}

fn preserves_behavior(rest: &str) -> bool {
    let subject = rest
        .split(['，', '。', '；', ',', ';', '\n'])
        .next()
        .unwrap_or("")
        .trim();
    let subject = subject
        .strip_prefix('变')
        .or_else(|| subject.strip_prefix('动'))
        .unwrap_or(subject);
    let target = ["已有", "现有", "既有", "原有", "对外"]
        .iter()
        .find_map(|prefix| subject.strip_prefix(prefix))
        .unwrap_or(subject);
    matches!(target, "行为" | "功能" | "语义" | "接口行为" | "兼容性")
}

pub(super) fn excludes_non_target_files(rest: &str) -> bool {
    let subject = rest
        .split(['，', '。', '；', ',', ';', '\n'])
        .next()
        .unwrap_or("")
        .trim();
    // Do not strip '变' here so "不得改变 b.rs" remains a read-only veto.
    let subject = subject.strip_prefix('动').unwrap_or(subject).trim_start();
    if ["和", "及", "与", "并", "以及", "、"]
        .iter()
        .any(|c| subject.contains(c))
    {
        return false;
    }
    let lower = subject.to_ascii_lowercase();
    if let Some(tail) = ["现有测试", "已有测试", "既有测试", "单元测试", "测试", "单测"]
        .iter()
        .find_map(|p| subject.strip_prefix(p))
    {
        let tail = tail.trim_start();
        return tail.is_empty()
            || matches!(tail, "文件" | "代码" | "源码" | "用例" | "套件" | "目录" | "脚本");
    }
    if lower.starts_with("tests/") || lower.starts_with("test ") {
        return !lower.trim().contains(' ');
    }
    if let Some(tail) = ["其他", "其它", "其余", "无关", "别的", "未授权", "非授权"]
        .iter()
        .find_map(|p| subject.strip_prefix(p))
    {
        let tail = tail.trim_start();
        return tail.is_empty()
            || matches!(
                tail,
                "文件" | "代码" | "源码" | "模块" | "目录" | "部分" | "路径"
            );
    }
    subject.starts_with('除')
        || matches!(lower.as_str(), "package.swift" | "cargo.toml" | "package.json")
}

pub(super) fn qualifies_edit_scope(rest: &str) -> bool {
    preserves_behavior(rest) || excludes_non_target_files(rest)
}

fn has_global_no_write(lower: &str) -> bool {
    [
        "不要改",
        "不得改",
        "不得修改",
        "不要修改",
        "请勿修改",
        "禁止修改",
    ]
    .iter()
    .any(|word| {
        lower.match_indices(word).any(|(at, token)| {
            !explicit_edit(&lower[..at]) || !qualifies_edit_scope(&lower[at + token.len()..])
        })
    })
}

pub(super) fn read_only_request(q: &str) -> bool {
    let lower = q.to_ascii_lowercase();
    let (_, read) = detect_write_vs_readonly_intent(&lower);
    let write_then_check = lower.split_once("只读").is_some_and(|(before, _)| {
        ordered(&lower)
            && [
                "修改", "更新", "添加", "新增", "删除", "写入", "实现", "修复",
            ]
            .iter()
            .any(|s| before.contains(s))
    });
    read || (lower.contains("只读") && !write_then_check)
        || has_global_no_write(&lower)
        || ["不修改", "不改文件", "read-only", "do not modify"]
            .iter()
            .any(|s| lower.contains(s))
}

// Collect each assignment in message order. Domain names require a unique
// member and an action, so ordinary mentions of a topic do not fan out.
pub(super) fn assigned_members<'a>(
    q: &'a str,
    members: &[Value],
    direct: &[usize],
) -> Vec<(usize, &'a str)> {
    let mut starts = BTreeMap::new();
    for (i, bot) in members.iter().enumerate() {
        if bot["enabled"] != true {
            continue;
        }
        let id = bot["id"].as_str().unwrap_or("");
        let name = bot["name"].as_str().unwrap_or("");
        if direct.contains(&i) {
            for alias in [name, id].into_iter().filter(|s| !s.is_empty()) {
                for (pos, m) in q.match_indices(&format!("@{alias}")) {
                    if !q[..pos].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                        && !q[pos + m.len()..].starts_with(|c: char| {
                            c.is_ascii_alphanumeric() || matches!(c, '_' | '-')
                        })
                    {
                        starts.insert(pos, i);
                    }
                }
            }
        }
        for alias in [name, "后端", "前端", "测试", "文档", "架构", "安全"]
            .into_iter()
            .filter(|s| s.chars().count() >= 2)
        {
            if !name.contains(alias)
                || members
                    .iter()
                    .filter(|b| {
                        b["enabled"] == true
                            && b["name"].as_str().is_some_and(|n| n.contains(alias))
                    })
                    .count()
                    != 1
            {
                continue;
            }
            for (pos, _) in q.match_indices(alias) {
                let left = q[..pos].trim_end();
                if left.ends_with('@') {
                    continue;
                }
                let tail = q[pos + alias.len()..].trim_start();
                // A question about someone else's work is not a new assignment.
                if ["修改的", "修改了", "编写的", "实现的", "负责的", "添加的"]
                    .iter()
                    .any(|s| tail.starts_with(s))
                {
                    continue;
                }
                if !direct.is_empty() && !direct.contains(&i) {
                    let named_action = tail.starts_with("负责")
                        || ["然后", "接着", "再由", "交给", "请", "最后由"]
                            .iter()
                            .any(|s| left.ends_with(s));
                    if !named_action || read_only_request(left) && !ordered(q) {
                        continue;
                    }
                }
                if [
                    "负责",
                    "修改",
                    "仅修改",
                    "只改",
                    "实现",
                    "添加",
                    "补充",
                    "编写",
                    "检查",
                    "复核",
                    "审查",
                    "验证",
                    "处理",
                    "开发负责",
                    "：",
                    ":",
                ]
                .iter()
                .any(|x| tail.starts_with(x))
                    || ["先修改", "再更新", "先实现", "再修改", "然后修改", "再实现"]
                        .iter()
                        .any(|x| left.ends_with(x))
                {
                    starts.insert(pos, i);
                }
            }
        }
    }
    let mut selected = Vec::new();
    for (pos, i) in starts {
        if selected.last().is_some_and(|&(s, j)| {
            i == j && !q[s..pos].contains(['。', '，', ',', '；', ';', '\n', '再'])
        }) {
            continue;
        }
        selected.push((pos, i));
    }
    if direct.is_empty()
        && ordered(q)
        && review_requested(q)
        && !["自行", "自己", "仅由", "不要派", "无需其他"]
            .iter()
            .any(|k| q.contains(k))
    {
        if let Some((pos, _)) = q.rmatch_indices("最后").next() {
            if selected.last().is_some_and(|&(s, _)| s < pos) && review_requested(&q[pos..]) {
                let mut qa = members.iter().enumerate().filter(|(_, b)| {
                    b["enabled"] == true
                        && matches!(b["permissionMode"].as_str(), Some("plan" | "chat"))
                        && (b["id"] == "qa"
                            || b["name"]
                                .as_str()
                                .is_some_and(|n| n.contains("测试") || n.contains("审查")))
                });
                if let (Some((i, _)), None) = (qa.next(), qa.next()) {
                    selected.push((pos, i));
                }
            }
        }
    }
    selected
        .iter()
        .enumerate()
        .map(|(n, &(start, i))| {
            let end = selected.get(n + 1).map_or(q.len(), |s| s.0);
            (i, &q[start..end])
        })
        .collect()
}

fn detect_write_vs_readonly_intent(query_lower: &str) -> (bool, bool) {
    // A read-only verification step does not cancel an earlier explicit write.
    let main_task = query_lower
        .split_once("只读")
        .map_or(query_lower, |(task, _)| task);
    let explicit_no_write = [
        "先不改代码",
        "不改代码",
        "不要改代码",
        "仅分析",
        "只出方案",
        "仅审查",
        "只审查",
        "只评审",
    ]
    .iter()
    .any(|k| query_lower.contains(k))
        || has_global_no_write(query_lower);
    if explicit_no_write {
        return (false, true);
    }
    let wants_write = [
        "修改",
        "改一下",
        "修复",
        "实现",
        "新增",
        "新建",
        "添加",
        "删除",
        "重构",
        "编写代码",
        "落地",
        "合入",
        "开发",
        "适配",
        "升级",
        "write",
        "edit",
        "modify",
        "create",
        "implement",
        "refactor",
        "fix",
        "update",
    ]
    .iter()
    .any(|k| main_task.contains(k));
    let wants_readonly = !wants_write
        && [
            "只读",
            "审查",
            "评审",
            "调研",
            "梳理",
            "解释",
            "为什么",
            "分析",
            "review",
            "explain",
        ]
        .iter()
        .any(|k| query_lower.contains(k));
    (wants_write, wants_readonly)
}

fn has_multi_step_connector(query_lower: &str) -> bool {
    let connectors = [
        "然后",
        "接着",
        "最后",
        "完成后",
        "之后再",
        "顺便",
        "同时",
        "并且",
        "以及",
        "并让",
        "再让",
        " first ",
        " then ",
        " finally ",
        " after that ",
        " and also ",
    ];
    if connectors.iter().any(|c| query_lower.contains(c)) {
        return true;
    }
    (query_lower.contains("先") && query_lower.contains("再"))
        || (query_lower.contains("前端") && query_lower.contains("后端"))
}

fn is_sequential_handoff(query_lower: &str) -> bool {
    [
        "先",
        "然后",
        "接着",
        "最后",
        "完成后",
        "之后",
        "再",
        "then",
        "finally",
        "after",
    ]
    .iter()
    .any(|k| query_lower.contains(k))
}

fn extract_bot_lexical_tokens(text: &str) -> (Vec<String>, Vec<String>) {
    const ASCII_STOP: &[&str] = &[
        "bot", "duty", "the", "and", "for", "with", "from", "that", "this", "mode", "full", "plan",
        "chat", "agent", "ask", "auto", "mcp", "cli", "peer", "call",
    ];
    const CJK_STOP: &[&str] = &[
        "负责", "所有", "其他", "专家", "完成", "或者", "以及", "进行", "可以", "支持", "模式",
        "只读", "禁止", "严禁", "不得", "通过", "调用", "使用", "根据", "用户", "项目", "协作",
        "返回", "结果", "相关", "任务", "处理", "工作", "能够", "需要", "主动", "独立", "自己",
    ];

    let lower = text.to_lowercase();
    let mut ascii = BTreeSet::new();
    let mut cur_ascii = String::new();
    let mut cjk_run: Vec<char> = Vec::new();
    let mut bigrams = BTreeSet::new();

    let flush_cjk = |run: &mut Vec<char>, out: &mut BTreeSet<String>| {
        if run.len() >= 2 {
            for win in run.windows(2) {
                let bg: String = win.iter().collect();
                if !CJK_STOP.contains(&bg.as_str()) {
                    out.insert(bg);
                }
            }
        }
        run.clear();
    };

    for ch in lower.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            flush_cjk(&mut cjk_run, &mut bigrams);
            cur_ascii.push(ch);
        } else {
            if cur_ascii.len() >= 3 && !ASCII_STOP.contains(&cur_ascii.as_str()) {
                ascii.insert(std::mem::take(&mut cur_ascii));
            } else {
                cur_ascii.clear();
            }
            if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
                cjk_run.push(ch);
            } else {
                flush_cjk(&mut cjk_run, &mut bigrams);
            }
        }
    }
    if cur_ascii.len() >= 3 && !ASCII_STOP.contains(&cur_ascii.as_str()) {
        ascii.insert(cur_ascii);
    }
    flush_cjk(&mut cjk_run, &mut bigrams);
    (ascii.into_iter().collect(), bigrams.into_iter().collect())
}

fn contains_ascii_word(haystack: &str, needle: &str) -> bool {
    for (idx, _) in haystack.match_indices(needle) {
        let before_ok = haystack[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        let after_ok = haystack[idx + needle.len()..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

#[derive(Debug)]
struct ScoredMember {
    idx: usize,
    score: i32,
    light_v5: bool,
    domain: DomainTag,
    is_writable: bool,
    forbids_code_edit: bool,
}

/// Skip the optional paid tier-1 classifier when deterministic local rules already cover the request.
pub(crate) fn deterministic_v5_confident(ctx: &RouteContext<'_>) -> bool {
    let enabled: Vec<&Value> = ctx
        .members
        .iter()
        .filter(|b| b["enabled"] == true)
        .collect();
    if enabled.is_empty() {
        return false;
    }
    if !ctx.attachment_labels.is_empty() && read_only_request(ctx.query) {
        return true;
    }
    if review_requested(ctx.query)
        && enabled.iter().any(|b| {
            let ro = !matches!(b["permissionMode"].as_str(), Some("agent" | "full"));
            let duty = b["routingPrompt"].as_str().unwrap_or("").to_lowercase();
            ro && (duty.contains("审查") || duty.contains("评审") || duty.contains("qa") || duty.contains("review"))
        })
    {
        return true;
    }
    if ctx.scope_paths.is_some_and(|p| !p.is_empty()) {
        let writers = enabled
            .iter()
            .filter(|b| matches!(b["permissionMode"].as_str(), Some("agent" | "full")))
            .count();
        if writers == 1 {
            return true;
        }
    }
    false
}

fn tier2_score_route(ctx: &RouteContext<'_>, enabled: &[usize], single_owner: bool) -> RoutePlan {
    let mut signal = ctx.query.to_lowercase();
    for label in ctx.attachment_labels {
        signal.push(' ');
        signal.push_str(&label.to_lowercase());
    }
    if let Some(paths) = ctx.scope_paths {
        for p in paths {
            signal.push(' ');
            signal.push_str(&p.to_lowercase());
        }
    }

    let (wants_write, wants_readonly) = detect_write_vs_readonly_intent(&signal);
    let mut scored = Vec::with_capacity(enabled.len());

    for &idx in enabled {
        let b = &ctx.members[idx];
        let id = b["id"].as_str().unwrap_or("").to_lowercase();
        let name = b["name"].as_str().unwrap_or("").to_lowercase();
        let duty = b["routingPrompt"].as_str().unwrap_or("").to_lowercase();
        let is_writable = matches!(b["permissionMode"].as_str(), Some("agent" | "full"));
        let forbids_code_edit = !is_writable
            || ["只读", "禁止修改", "不改代码", "不改源码", "只读不改码"]
                .iter()
                .any(|k| duty.contains(k));

        let bot_corpus = format!("{id} {name} {duty}");
        let mut domain_score = 0i32;
        let mut best_domain = DomainTag::General;
        let mut best_domain_pts = 0i32;

        // 1. Un-`@` explicit name/id mention in prose (e.g. "让后端开发处理").
        if name.chars().count() >= 2 && signal.contains(&name) {
            domain_score += 14;
        } else if id.len() >= 3 && !id.starts_with("bot-") && contains_ascii_word(&signal, &id) {
            domain_score += 12;
        }

        // 2. Structured domain facet rules.
        for rule in DOMAIN_RULES {
            let q_hits = rule
                .query_terms
                .iter()
                .filter(|&&t| {
                    if t.is_ascii() && !t.starts_with('.') && !t.contains(' ') {
                        contains_ascii_word(&signal, t)
                    } else {
                        signal.contains(t)
                    }
                })
                .count() as i32;
            if q_hits == 0 {
                continue;
            }
            let b_hits = rule
                .bot_terms
                .iter()
                .filter(|&&t| bot_corpus.contains(t))
                .count() as i32;
            if b_hits > 0 {
                let pts = 7 + (q_hits.min(3) * 2) + b_hits.min(2);
                domain_score += pts;
                if pts > best_domain_pts {
                    best_domain_pts = pts;
                    best_domain = rule.tag;
                }
            }
        }
        if best_domain == DomainTag::General {
            for rule in DOMAIN_RULES {
                if rule.bot_terms.iter().any(|&t| bot_corpus.contains(t)) {
                    best_domain = rule.tag;
                    break;
                }
            }
        }

        // 3. Direct lexical / bigram overlap against `name` + `routingPrompt`.
        let (ascii_toks, cjk_bigrams) = extract_bot_lexical_tokens(&format!("{name} {duty}"));
        let mut lex_pts = 0i32;
        for tok in &ascii_toks {
            if contains_ascii_word(&signal, tok) {
                lex_pts += 3;
            }
        }
        for bg in &cjk_bigrams {
            if signal.contains(bg.as_str()) {
                lex_pts += 2;
            }
        }
        domain_score += lex_pts.min(14);

        // 4. Capability alignment adjustment (only differentiates when domain/lexical matched,
        //    or breaks ties when query explicitly asks to write files and only subset is writable).
        let mut total = domain_score;
        if domain_score > 0 {
            if wants_write {
                if is_writable && !forbids_code_edit {
                    total += 5;
                } else if forbids_code_edit {
                    total = (total - 4).max(1);
                }
            } else if wants_readonly && !is_writable {
                total += 3;
            }
        }

        scored.push(ScoredMember {
            idx,
            score: total,
            light_v5: b["lightweightV4"] == true,
            domain: best_domain,
            is_writable,
            forbids_code_edit,
        });
    }

    // If zero domain/lexical hits occurred across the entire roster, check if write-capability alone differentiates.
    scored.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.light_v5.cmp(&a.light_v5))
            .then_with(|| a.idx.cmp(&b.idx))
    });
    if single_owner {
        if let Some(owner) = scored
            .iter()
            .find(|s| s.is_writable && !s.forbids_code_edit)
        {
            let reviewers = scored
                .iter()
                .filter(|s| !s.is_writable && s.domain == DomainTag::QaReview && s.score > 0)
                .take(1)
                .map(|s| s.idx)
                .collect();
            return RoutePlan {
                mode: RouteMode::FocusedTask {
                    primary: owner.idx,
                    reviewers,
                    fallback_candidates: Vec::new(),
                },
                tier: 0,
                legacy_rollback: false,
            };
        }
    }
    let max_score = scored.first().map_or(0, |s| s.score);
    if max_score == 0 {
        if wants_write {
            let writers: Vec<usize> = scored
                .iter()
                .filter(|s| s.is_writable && !s.forbids_code_edit)
                .map(|s| s.idx)
                .collect();
            if writers.len() == 1 {
                return RoutePlan {
                    mode: RouteMode::FocusedTask {
                        primary: writers[0],
                        reviewers: Vec::new(),
                        fallback_candidates: Vec::new(),
                    },
                    tier: 2,
                    legacy_rollback: false,
                };
            }
        }
        // Undifferentiated roster (e.g. uniform generic duties with 0 lexical overlap):
        // parallel self-triage stage where members may reply or `[PASS]`.
        return RoutePlan {
            mode: RouteMode::StagedDag {
                stages: vec![enabled.to_vec()],
                self_triage: true,
            },
            tier: 2,
            legacy_rollback: false,
        };
    }

    let min_score = scored.last().map_or(0, |s| s.score);
    if max_score == min_score {
        return RoutePlan {
            mode: RouteMode::StagedDag {
                stages: vec![enabled.to_vec()],
                self_triage: true,
            },
            tier: 2,
            legacy_rollback: false,
        };
    }

    // Multi-domain / multi-stage check: strong matches across >=2 distinct domains + multi-step intent.
    let threshold = (max_score * 3 / 5).max(8);
    let mut by_domain: BTreeMap<DomainTag, &ScoredMember> = BTreeMap::new();
    for cand in scored.iter().filter(|s| s.score >= threshold) {
        by_domain.entry(cand.domain).or_insert(cand);
    }

    if by_domain.len() >= 2 && has_multi_step_connector(&signal) {
        let mut selected: Vec<&ScoredMember> = by_domain.into_values().collect();
        selected.sort_by_key(|s| (s.domain.stage_rank(), s.idx));
        let sequential = is_sequential_handoff(&signal);
        let mut stages: Vec<Vec<usize>> = Vec::new();
        if sequential {
            // Serialize writable stages (and place read-only verifiers after writers) for clean Turn-Overlay inheritance.
            let mut rank_groups: BTreeMap<u8, Vec<&ScoredMember>> = BTreeMap::new();
            for s in selected {
                rank_groups
                    .entry(s.domain.stage_rank())
                    .or_default()
                    .push(s);
            }
            for (_rank, group) in rank_groups {
                let writers_in_group: Vec<usize> = group
                    .iter()
                    .filter(|s| s.is_writable && !s.forbids_code_edit)
                    .map(|s| s.idx)
                    .collect();
                let readers_in_group: Vec<usize> = group
                    .iter()
                    .filter(|s| !(s.is_writable && !s.forbids_code_edit))
                    .map(|s| s.idx)
                    .collect();
                for w in writers_in_group {
                    stages.push(vec![w]);
                }
                if !readers_in_group.is_empty() {
                    stages.push(readers_in_group);
                }
            }
        } else {
            // Disjoint parallel domains within same stage rank; verifiers still follow writers.
            let writers: Vec<usize> = selected
                .iter()
                .filter(|s| {
                    s.is_writable && !s.forbids_code_edit && s.domain != DomainTag::QaReview
                })
                .map(|s| s.idx)
                .collect();
            let verifiers: Vec<usize> = selected
                .iter()
                .filter(|s| {
                    !(s.is_writable && !s.forbids_code_edit && s.domain != DomainTag::QaReview)
                })
                .map(|s| s.idx)
                .collect();
            if !writers.is_empty() {
                stages.push(writers);
            }
            if !verifiers.is_empty() {
                stages.push(verifiers);
            }
        }
        if stages.len() >= 2 || stages.first().is_some_and(|s| s.len() >= 2) {
            return RoutePlan {
                mode: RouteMode::StagedDag {
                    stages,
                    self_triage: false,
                },
                tier: 2,
                legacy_rollback: false,
            };
        }
    }

    // Single-Owner Fast Path (`FocusedTask`).
    let primary = scored[0].idx;
    let fallback_candidates: Vec<usize> = scored[1..]
        .iter()
        .filter(|s| s.score > 0)
        .take(2)
        .map(|s| s.idx)
        .collect();
    RoutePlan {
        mode: RouteMode::FocusedTask {
            primary,
            reviewers: Vec::new(),
            fallback_candidates,
        },
        tier: 2,
        legacy_rollback: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_file_edits_keep_behavior_constraints_and_respect_write_prohibitions() {
        for verb in ["修改", "只修改", "仅改", "仅修改", "只改"] {
            let request=format!("{verb} A.swift。不得改变已有行为。");
            assert!(explicit_edit(&request));
            assert!(!read_only_request(&request));
        }
        assert!(!read_only_request("只修改工具文件，新增公开方法。不得改变已有行为。"));
        assert!(!read_only_request("请实现兼容接口，不要改动原有语义。"));
        for q in ["不得改变已有行为", "只修改 a.rs，不得改变 b.rs", "只修改 a.rs，不得改代码",
            "只读分析，只修改哪些文件才不会影响行为", "不要修改源码", "不得修改文件"] {
            assert!(read_only_request(q),"{q}");
        }
    }

    #[test]
    fn exclusion_clauses_and_host_verify_phrasing_stay_scoped() {
        let tc3 = "@dev 请在 Sources/TodoNotchCore/DesktopNavigationRules.swift 新增 public static func codexThreadURL(threadID: String) -> URL?：仅接受去首尾空白后满足 8-4-4-4-12 十六进制格式的完整 UUID（输出统一小写 codex://threads/<lowercased-uuid>），其余空串、短串、非十六进制字符或路径注入一律返回 nil；不要改测试文件。";
        assert!(explicit_edit(tc3));
        assert!(!read_only_request(tc3));
        assert!(!read_only_request("@dev 请在 Sources/A.swift 新增 foo()。不要改测试文件。"));
        assert!(!read_only_request("只修改 Sources/A.swift，不要修改测试文件。"));
        assert!(!read_only_request("只修改 Sources/A.swift，不得修改其他文件。"));
        for ro in [
            "不要改测试文件",
            "只修改 a.rs，不得改变 b.rs",
            "只修改 a.rs，不得改代码",
            "只修改 A.swift，不要改测试文件和 b.rs。",
            "只修改 A.swift，不要改测试逻辑和源码。",
            "不要修改源码",
            "@qa 请独立只读审查 Sources/A.swift，不要修改文件。",
        ] {
            assert!(read_only_request(ro), "{ro}");
        }
        assert!(!review_requested("后端开发负责。只修改 A.swift。宿主独立运行测试，简短报告。"));
        assert!(review_requested("独立审查 A.swift"));
        assert!(review_requested("独立复核 A.swift"));
        assert!(review_requested("独立验证 A.swift"));
    }

    #[test]
    fn social_rollcall_detector_distinguishes_greetings_from_tasks() {
        assert!(detect_social_rollcall("大家好", false, false, false));
        assert!(detect_social_rollcall("大家好！", false, false, false));
        assert!(detect_social_rollcall(
            "大家自我介绍一下~",
            false,
            false,
            false
        ));
        assert!(detect_social_rollcall(
            "Hello everyone!",
            false,
            false,
            false
        ));
        assert!(detect_social_rollcall("hi team", false, false, false));

        // Must reject attachments, @mentions, paths, or task instructions.
        assert!(!detect_social_rollcall("大家好", true, false, false));
        assert!(!detect_social_rollcall("大家好", false, false, true));
        assert!(!detect_social_rollcall(
            "大家好，帮我修改 src/main.rs",
            false,
            false,
            false
        ));
        assert!(!detect_social_rollcall(
            "大家好，改一下前端按钮样式",
            false,
            false,
            false
        ));
        assert!(!detect_social_rollcall(
            "各位好，新增一个登录页面",
            false,
            false,
            false
        ));
        assert!(!detect_social_rollcall(
            "你们好，跑一下单测看看",
            false,
            false,
            false
        ));
        assert!(!detect_social_rollcall(
            "check @types/node please",
            false,
            false,
            false
        ));
        assert!(!detect_social_rollcall(
            "请检查模块状态",
            false,
            false,
            false
        ));
        assert!(detect_social_rollcall(
            "各位伙伴早上好！",
            false,
            false,
            false
        ));
    }

    #[test]
    fn social_rollcall_caps_over_five_members_with_standby() {
        let small = build_social_rollcall(&[0, 1, 2, 3, 4]);
        assert_eq!(
            small,
            RouteMode::SocialRollcall {
                speakers: vec![0, 1, 2, 3, 4],
                standby: vec![]
            }
        );
        let large = build_social_rollcall(&[0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(
            large,
            RouteMode::SocialRollcall {
                speakers: vec![0, 1, 2, 3],
                standby: vec![4, 5, 6]
            }
        );
    }

    #[test]
    fn tier1_rejects_partial_or_unknown_rosters() {
        let ctx = RouteContext {
            session_id: "s1",
            query: "先处理后端，再评审",
            members: &[
                json!({"id":"backend","permissionMode":"agent"}),
                json!({"id":"qa","permissionMode":"plan"}),
                json!({"id":"web","permissionMode":"full"}),
            ],
            direct_mentions: &[],
            comparison_bot_id: None,
            attachment_labels: &[],
            scope_paths: None,
            group_engine_v2: true,
            worker: None,
        };
        let roster = BTreeMap::from([("backend", 0), ("qa", 1), ("web", 2)]);
        assert!(parse_tier1_decision(
            r#"{"mode":"focused_task","primary":"backend","reviewers":["qa"]}"#,
            &ctx,
            &[0, 1, 2],
            &roster
        )
        .is_some());
        for decision in [
            r#"{"mode":"focused_task","primary":"backend","reviewers":["web"]}"#,
            r#"{"mode":"focused_task","primary":"unknown"}"#,
            r#"{"mode":"focused_task","primary":"backend","reviewers":["unknown"]}"#,
            r#"{"mode":"staged_dag","stages":[["backend"],[false]]}"#,
            r#"{"mode":"staged_dag","stages":[["backend"],["unknown"]]}"#,
        ] {
            assert!(
                parse_tier1_decision(decision, &ctx, &[0, 1, 2], &roster).is_none(),
                "{decision}"
            );
        }
    }

    #[test]
    fn tier2_routes_single_owner_staged_dag_and_undifferentiated_fallback() {
        let members = vec![
            json!({"id": "web", "name": "前端开发", "enabled": true, "permissionMode": "full", "routingPrompt": "负责 Web 前端页面、React 组件与样式开发"}),
            json!({"id": "backend", "name": "后端开发", "enabled": true, "permissionMode": "full", "routingPrompt": "负责 Rust 后端接口、SQLite 数据库存储与并发排障"}),
            json!({"id": "qa", "name": "测试专家", "enabled": true, "permissionMode": "plan", "routingPrompt": "负责编写测试用例与回归验收，只读不改源码"}),
        ];

        // 1. Single-domain backend task -> FocusedTask on `backend` (idx 1) only.
        let p1 = plan_group_route(&RouteContext {
            session_id: "s1",
            query: "帮我修复后端 SQLite 数据库存储死锁问题",
            members: &members,
            direct_mentions: &[],
            comparison_bot_id: None,
            attachment_labels: &[],
            scope_paths: None,
            group_engine_v2: true,
            worker: None,
        });
        assert_eq!(p1.tier, 2);
        assert!(
            matches!(p1.mode, RouteMode::FocusedTask { primary: 1, .. }),
            "{p1:?}"
        );

        // 2. Multi-domain sequential task -> StagedDag (Stage 1 backend -> Stage 2 web -> Stage 3 qa).
        let cross_domain = RouteContext {
            session_id: "s1",
            query: "先修改后端 SQLite 接口增加字段，再更新前端 React 页面组件渲染，最后编写测试用例验收",
            members: &members,
            direct_mentions: &[],
            comparison_bot_id: None,
            attachment_labels: &[],
            scope_paths: None,
            group_engine_v2: true,
            worker: None,
        };
        let p2 = plan_group_route(&cross_domain);
        assert_eq!(
            p2.mode,
            RouteMode::StagedDag {
                stages: vec![vec![1], vec![0], vec![2]],
                self_triage: false,
            }
        );
        let scoped = plan_group_route(&RouteContext {
            scope_paths: Some(&["src/api.rs", "src/ui.ts"]),
            ..cross_domain
        });
        assert!(
            matches!(
                scoped.mode,
                RouteMode::FocusedTask { primary: 0 | 1, ref reviewers, .. } if reviewers == &[2]
            ),
            "{scoped:?}"
        );

        let scoped_review = plan_group_route(&RouteContext {
            query: "先修改后端 SQLite 接口，再更新前端 React 组件，最后只读验收",
            scope_paths: Some(&["src/api.rs", "src/ui.ts"]),
            ..cross_domain
        });
        assert!(
            matches!(scoped_review.mode, RouteMode::FocusedTask {
            primary: 0 | 1, ref reviewers, ..
        } if reviewers == &[2]),
            "{scoped_review:?}"
        );
        assert_eq!(
            detect_write_vs_readonly_intent("只读分析，不要修改代码"),
            (false, true)
        );

        // 3. `groupEngineV2 = false` -> Legacy broadcast rollback.
        let p3 = plan_group_route(&RouteContext {
            session_id: "s1",
            query: "帮我修复后端 SQLite 数据库存储死锁问题",
            members: &members,
            direct_mentions: &[],
            comparison_bot_id: None,
            attachment_labels: &[],
            scope_paths: None,
            group_engine_v2: false,
            worker: None,
        });
        assert!(p3.legacy_rollback);
        assert_eq!(
            p3.mode,
            RouteMode::StagedDag {
                stages: vec![vec![0, 1, 2]],
                self_triage: true,
            }
        );
    }
}
