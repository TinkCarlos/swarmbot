//! Private, same-owner daemon operations. The caller serializes writes with the daemon's storage lock.

use crate::protocol::{BotEntry, BotStoreFile};
use crate::storage::{self, ApiError, ApiResult};
use crate::{new_uuid, os_proc, sha256_hex, utf16_len, MAX_RESPONSE_BYTES, OFFLINE_STUB_AGENT};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::CString;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const AGENTS: [&str; 8] = [
    OFFLINE_STUB_AGENT,
    "pi",
    "codex",
    "cursor",
    "opencode",
    "antigravity",
    "claude",
    "acp",
];
pub const PERMISSIONS: [&str; 5] = ["chat", "plan", "ask", "agent", "full"];
pub const SEATBELT_PROFILES: [&str; 3] = ["off", "read_only", "workspace_write"];
const BOT_FILE: &str = "bots.json";
const DETAILS_FILE: &str = "bot-details.json";
const WRITE_EPOCHS_FILE: &str = "bot-write-epochs.json";
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_BOTS: usize = 500;
const DEFAULT_IMPORT: &str = ".gemini/antigravity/plugin_data/zerogrok/bots.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotBasics {
    pub id: String,
    pub name: String,
    pub agent: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BotOverview {
    pub basics: BotBasics,
    pub has_blocked_command: bool,
    pub permission_mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelProfile {
    pub agent: String,
    pub model: Option<String>,
    pub context_window: Option<String>,
    pub reasoning_effort: Option<String>,
    pub speed_mode: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct BotDetails {
    pub permission_mode: String,
    pub routing_prompt: String,
    pub model: Option<String>,
    pub context_window: Option<String>,
    pub reasoning_effort: Option<String>,
    pub speed_mode: Option<String>,
    pub extra_models: Vec<ModelProfile>,
    pub fallback_bot_ids: Vec<String>,
    pub allowed_peer_ids: Vec<String>,
    pub max_total_tokens: Option<u64>,
    pub seatbelt_profile: Option<String>,
}

impl Default for BotDetails {
    fn default() -> Self {
        Self {
            permission_mode: "chat".into(),
            routing_prompt: String::new(),
            model: None,
            context_window: None,
            reasoning_effort: None,
            speed_mode: None,
            extra_models: Vec::new(),
            fallback_bot_ids: Vec::new(),
            allowed_peer_ids: Vec::new(),
            max_total_tokens: None,
            seatbelt_profile: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(
    tag = "action",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Request {
    List,
    Details {
        id: String,
    },
    SaveBot {
        create: bool,
        bot: BotBasics,
    },
    SaveDetails {
        id: String,
        details: BotDetails,
    },
    Health {
        ids: Vec<String>,
        #[serde(default)]
        search_dirs: Vec<PathBuf>,
    },
    PreviewImport {
        source: Option<PathBuf>,
    },
    ApplyImport {
        preview_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    pub id: String,
    pub name: String,
    pub agent: String,
    pub path: Option<PathBuf>,
    pub path_status: String,
    pub login_status: String,
    pub capability: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ImportStatus {
    Ready,
    Imported,
    SkippedExisting,
    SkippedDuplicate,
    Invalid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportRow {
    pub number: usize,
    pub id: Option<String>,
    pub name: Option<String>,
    pub agent: Option<String>,
    pub permission_mode: Option<String>,
    pub status: ImportStatus,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub found: bool,
    pub preview_id: Option<String>,
    pub rows: Vec<ImportRow>,
}

type Details = BTreeMap<String, BotDetails>;

pub(crate) fn load_details(dir: &Path) -> ApiResult<Details> {
    let dir = Directory::open(&storage::validate_data_dir(dir)?)
        .map_err(|err| file_error("打开独立数据目录", err))?;
    Ok(dir.read_json(DETAILS_FILE)?.unwrap_or_default())
}

// Freeze and compare this epoch under the same storage lock used by Admin writes.
pub(crate) fn write_epoch(dir: &Path, id: &str) -> ApiResult<u64> {
    let dir = Directory::open(&storage::validate_data_dir(dir)?)
        .map_err(|err| file_error("打开独立数据目录", err))?;
    Ok(read_write_epochs(&dir)?.get(id).copied().unwrap_or(0))
}

fn read_write_epochs(dir: &Directory) -> ApiResult<BTreeMap<String, u64>> {
    Ok(dir.read_json(WRITE_EPOCHS_FILE)?.unwrap_or_default())
}

fn bump_write_epoch(dir: &Directory, id: &str) -> ApiResult<()> {
    let mut epochs = read_write_epochs(dir)?;
    let epoch = epochs.entry(id.into()).or_default();
    *epoch = epoch
        .checked_add(1)
        .ok_or_else(|| ApiError::new("ADMIN_STORAGE_UNAVAILABLE", "Bot 写授权代次已达到上限。"))?;
    // Make the invalidation durable before the policy changes; never roll it back on a later failure.
    dir.write_json(WRITE_EPOCHS_FILE, &epochs)
}

pub fn handle(dir: &Path, body: Value) -> ApiResult<Value> {
    let request: Request = serde_json::from_value(body).map_err(|_| {
        ApiError::new(
            "INVALID_REQUEST",
            "Bot 管理请求包含未知字段、操作或错误的字段类型。",
        )
    })?;
    let path = storage::validate_data_dir(dir)?;
    let dir = Directory::open(&path).map_err(|err| file_error("打开独立数据目录", err))?;
    let mut bots: BotStoreFile = dir
        .read_json(BOT_FILE)?
        .unwrap_or(BotStoreFile { bots: vec![] });
    let mut ids = BTreeSet::new();
    if bots
        .bots
        .iter()
        .any(|b| b.id.is_empty() || b.id.trim() != b.id || !ids.insert(&b.id))
    {
        return Err(ApiError::new(
            "BOTS_CONFIG_INVALID",
            "本地 bots.json 含空 ID 或重复 ID。",
        ));
    }
    let mut details: Details = dir.read_json(DETAILS_FILE)?.unwrap_or_default();
    let response = match request {
        Request::List => {
            let mut items = bots
                .bots
                .iter()
                .map(|b| BotOverview {
                    basics: BotBasics {
                        id: b.id.clone(),
                        name: b.name.clone(),
                        agent: b.agent.clone(),
                        enabled: b.enabled,
                    },
                    has_blocked_command: b.custom_command.is_some(),
                    permission_mode: details
                        .get(&b.id)
                        .map_or("chat", |d| d.permission_mode.as_str())
                        .into(),
                })
                .collect::<Vec<_>>();
            items.sort_by(|a, b| a.basics.id.cmp(&b.basics.id));
            json!({ "ok": true, "items": items })
        }
        Request::Details { id } => {
            find_bot(&bots, &id)?;
            json!({ "ok": true, "details": details.remove(&id).unwrap_or_default() })
        }
        Request::SaveBot { create, mut bot } => {
            let index = bots.bots.iter().position(|b| b.id == bot.id);
            if create && index.is_some() {
                return Err(invalid("id", "此 Bot ID 已存在，请使用新 ID。"));
            }
            if !create && index.is_none() {
                return Err(missing_bot());
            }
            let old = index.map(|i| &bots.bots[i]);
            validate_basic(&mut bot, old)?;
            if old.is_some_and(|old| old.agent != bot.agent) {
                if let Some(config) = details.get(&bot.id) {
                    validate_details(&bot.id, &bot.agent, &mut config.clone())?;
                }
            }
            let has_blocked_command = old.is_some_and(|b| b.custom_command.is_some());
            let entry = BotEntry {
                id: bot.id.clone(),
                name: bot.name.clone(),
                agent: bot.agent.clone(),
                enabled: bot.enabled,
                custom_command: old.and_then(|b| b.custom_command.clone()),
            };
            if old.is_some_and(|old| {
                (old.enabled && !entry.enabled)
                    || (matches!(old.agent.as_str(), OFFLINE_STUB_AGENT | "codex")
                        && old.agent != entry.agent
                        && old.custom_command.is_none())
            }) {
                bump_write_epoch(&dir, &bot.id)?;
            }
            if let Some(i) = index {
                bots.bots[i] = entry;
            } else {
                // A failed import can leave non-visible metadata. Never attach it to a later manual creation.
                if details.remove(&bot.id).is_some() {
                    dir.write_json(DETAILS_FILE, &details)?;
                }
                bots.bots.push(entry);
            }
            save_bots(&dir, &bots)?;
            json!({ "ok": true, "item": BotOverview {
                permission_mode: details.get(&bot.id).map_or("chat", |d| d.permission_mode.as_str()).into(),
                basics: bot,
                has_blocked_command,
            } })
        }
        Request::SaveDetails {
            id,
            details: mut config,
        } => {
            let bot = find_bot(&bots, &id)?;
            validate_details(&id, &bot.agent, &mut config)?;
            if details.get(&id).is_some_and(|old| {
                tightens_write_policy(old, &config) || (bot.agent == "codex" && old != &config)
            }) {
                bump_write_epoch(&dir, &id)?;
            }
            details.insert(id, config.clone());
            dir.write_json(DETAILS_FILE, &details)?;
            json!({ "ok": true, "details": config })
        }
        Request::Health { ids, search_dirs } => {
            if ids.is_empty() || ids.len() > MAX_BOTS || search_dirs.len() > 64 {
                return Err(ApiError::new(
                    "INVALID_REQUEST",
                    "健康检查需要 1–500 个 Bot 与至多 64 项路径。",
                ));
            }
            let mut paths = HashMap::new();
            let health = ids
                .iter()
                .map(|id| {
                    let bot = find_bot(&bots, id)?;
                    Ok(check_health(bot, details.get(id), &search_dirs, &mut paths))
                })
                .collect::<ApiResult<Vec<_>>>()?;
            json!({ "ok": true, "health": health })
        }
        Request::PreviewImport { source } => {
            let source = source.map_or_else(default_import, Ok)?;
            let Some(input) = read_import(&path, &source)? else {
                return Ok(
                    json!({ "ok": true, "report": ImportReport { found: false, preview_id: None, rows: vec![] } }),
                );
            };
            let (rows, candidates) = import_rows(&input.bytes, &bots)?;
            let preview_id = if candidates.is_empty() {
                None
            } else {
                let approved = candidates.into_iter().map(|(bot, _)| bot.id).collect();
                Some(register_preview(path, source, &input, approved))
            };
            json!({ "ok": true, "report": ImportReport { found: true, preview_id, rows } })
        }
        Request::ApplyImport { preview_id } => {
            let p = take_preview(&path, &preview_id)?;
            let input = read_import(&path, &p.source)?.ok_or_else(source_changed)?;
            if input.identity != p.identity || sha256_hex(&input.bytes) != p.hash {
                return Err(source_changed());
            }
            let (mut rows, candidates) = import_rows(&input.bytes, &bots)?;
            if candidates
                .iter()
                .any(|(bot, _)| !p.approved.contains(&bot.id))
            {
                return Err(ApiError::new(
                    "IMPORT_TARGET_CHANGED",
                    "本地冲突已变化；为避免导入未获确认的 Bot，请重新预览。",
                ));
            }
            if !candidates.is_empty() {
                // Metadata is invisible until the roster commits. Existing IDs are never touched.
                for (bot, config) in candidates {
                    details.insert(bot.id.clone(), config);
                    bots.bots.push(bot);
                }
                check_bot_capacity(&bots)?;
                dir.write_json(DETAILS_FILE, &details)?;
                save_bots(&dir, &bots)?;
                for row in &mut rows {
                    if row.status == ImportStatus::Ready {
                        row.status = ImportStatus::Imported;
                    }
                }
            }
            json!({ "ok": true, "report": ImportReport { found: true, preview_id: None, rows } })
        }
    };
    if response.to_string().len() > MAX_RESPONSE_BYTES {
        return Err(ApiError::new(
            "ADMIN_RESPONSE_LIMIT",
            "Bot 管理响应过大，无法显示。",
        ));
    }
    Ok(response)
}

fn missing_bot() -> ApiError {
    ApiError::new("BOT_NOT_FOUND", "找不到指定 Bot；请刷新列表。")
}

fn find_bot<'a>(bots: &'a BotStoreFile, id: &str) -> ApiResult<&'a BotEntry> {
    bots.bots
        .iter()
        .find(|b| b.id == id)
        .ok_or_else(missing_bot)
}

fn check_bot_capacity(bots: &BotStoreFile) -> ApiResult<()> {
    if bots.bots.len() > MAX_BOTS {
        return Err(ApiError::new("BOT_LIMIT", "本地最多保存 500 个 Bot。"));
    }
    Ok(())
}

fn save_bots(dir: &Directory, bots: &BotStoreFile) -> ApiResult<()> {
    check_bot_capacity(bots)?;
    dir.write_json(BOT_FILE, bots)
}

fn invalid(field: &'static str, message: &str) -> ApiError {
    ApiError::new("INVALID_BOT_FIELD", format!("{field}：{message}"))
}

fn valid_id(id: &str) -> bool {
    id.len() <= 64
        && id.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

fn validate_basic(bot: &mut BotBasics, previous: Option<&BotEntry>) -> ApiResult<()> {
    if !valid_id(&bot.id) && !previous.is_some_and(|b| b.id == bot.id) {
        return Err(invalid(
            "id",
            "用 1–64 个小写英文字母、数字或单连字符，不得以连字符开头或结尾。",
        ));
    }
    bot.name = bot.name.trim().to_owned();
    if bot.name.is_empty() || utf16_len(&bot.name) > 100 || bot.name.chars().any(char::is_control) {
        return Err(invalid("name", "名称须为 1–100 个字符，不含控制字符。"));
    }
    if !AGENTS.contains(&bot.agent.as_str()) && !previous.is_some_and(|b| b.agent == bot.agent) {
        return Err(invalid("agent", "请选择支持的引擎。"));
    }
    Ok(())
}

fn normalize_model(profile: &mut ModelProfile) -> ApiResult<()> {
    if let Some(model) = &mut profile.model {
        *model = model.trim().to_owned();
        if model.is_empty()
            || utf16_len(model) > 128
            || model.starts_with('-')
            || !model
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_./:-+#@".contains(&c))
        {
            return Err(invalid(
                "model",
                "模型须为 1–128 个字符的标识符，不能是命令或参数。",
            ));
        }
    }
    for option in [
        &mut profile.context_window,
        &mut profile.reasoning_effort,
        &mut profile.speed_mode,
    ]
    .into_iter()
    .flatten()
    {
        *option = option.trim().to_owned();
        if option.len() > 32
            || !option
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            || !option
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
        {
            return Err(invalid(
                "model",
                "模型选项仅允许 1–32 位字母、数字、点、下划线或连字符。",
            ));
        }
    }
    Ok(())
}

fn tightens_write_policy(old: &BotDetails, new: &BotDetails) -> bool {
    let can_write = |d: &BotDetails| {
        matches!(d.permission_mode.as_str(), "agent" | "full")
            && d.seatbelt_profile.as_deref() == Some("workspace_write")
    };
    let permission_rank = |d: &BotDetails| PERMISSIONS.iter().position(|p| *p == d.permission_mode);
    (can_write(old) && !can_write(new))
        || permission_rank(new) < permission_rank(old)
        || new.max_total_tokens.unwrap_or(u64::MAX) < old.max_total_tokens.unwrap_or(u64::MAX)
}

fn validate_details(id: &str, agent: &str, detail: &mut BotDetails) -> ApiResult<()> {
    if !PERMISSIONS.contains(&detail.permission_mode.as_str()) {
        return Err(invalid(
            "permissionMode",
            "请选择 chat、plan、ask、agent 或 full。",
        ));
    }
    detail.routing_prompt = detail.routing_prompt.trim().to_owned();
    if utf16_len(&detail.routing_prompt) > 10_000 || detail.routing_prompt.contains('\0') {
        return Err(invalid(
            "routingPrompt",
            "职责最多 10,000 个字符，不能含 NUL。",
        ));
    }
    if detail.extra_models.len() > 4 {
        return Err(invalid("extraModels", "附加模型最多四项。"));
    }
    let mut main = ModelProfile {
        agent: agent.into(),
        model: detail.model.take(),
        context_window: detail.context_window.take(),
        reasoning_effort: detail.reasoning_effort.take(),
        speed_mode: detail.speed_mode.take(),
    };
    normalize_model(&mut main)?;
    let mut seen = BTreeSet::from([main.clone()]);
    for profile in &mut detail.extra_models {
        if !AGENTS[1..].contains(&profile.agent.as_str()) {
            return Err(invalid("extraModels", "附加模型须使用七类 CLI 引擎之一。"));
        }
        normalize_model(profile)?;
        if !seen.insert(profile.clone()) {
            return Err(invalid("extraModels", "主模型与附加模型配置不能重复。"));
        }
    }
    detail.model = main.model;
    detail.context_window = main.context_window;
    detail.reasoning_effort = main.reasoning_effort;
    detail.speed_mode = main.speed_mode;
    for (field, refs) in [
        ("fallbackBotIds", &detail.fallback_bot_ids),
        ("allowedPeerIds", &detail.allowed_peer_ids),
    ] {
        let mut seen = BTreeSet::new();
        if refs.len() > 64
            || refs
                .iter()
                .any(|other| !valid_id(other) || other == id || !seen.insert(other))
        {
            return Err(invalid(
                field,
                "最多 64 个合法 Bot ID，不得重复或引用自身。",
            ));
        }
    }
    if detail
        .max_total_tokens
        .is_some_and(|n| !(1..=1_000_000_000).contains(&n))
    {
        return Err(invalid(
            "maxTotalTokens",
            "单次 Token 上限须在 1–1,000,000,000 之间。",
        ));
    }
    if detail
        .seatbelt_profile
        .as_deref()
        .is_some_and(|p| !SEATBELT_PROFILES.contains(&p))
    {
        return Err(invalid(
            "seatbeltProfile",
            "请选择有效的 macOS Seatbelt 档位。",
        ));
    }
    Ok(())
}

fn check_health(
    bot: &BotEntry,
    details: Option<&BotDetails>,
    dirs: &[PathBuf],
    paths: &mut HashMap<String, Option<PathBuf>>,
) -> Health {
    let (binary, adapter) = match bot.agent.as_str() {
        "pi" => (Some("pi"), "工具许可映射未验证"),
        "codex" => (Some("codex"), "只读 / 工作区沙箱与审批映射未验证"),
        "cursor" => (Some("cursor-agent"), "沙箱与 ask / plan 映射未验证"),
        "opencode" => (Some("opencode"), "计划与工具许可映射未验证"),
        "antigravity" => (Some("agy"), "沙箱与权限参数未验证"),
        "claude" => (Some("claude"), "权限模式与工具许可映射未验证"),
        "acp" => (Some("agy"), "仅检查 ACP 默认宿主；协议握手与能力未验证"),
        OFFLINE_STUB_AGENT => (None, "受控离线替身不使用模型或 CLI，需守护进程允许离线替身"),
        _ => (None, "未知引擎，不可执行"),
    };
    if bot.agent == "codex" && bot.custom_command.is_none() && bot.enabled {
        if let Some(path) = crate::agent::binary() {
            return Health {
                id: bot.id.clone(),
                name: bot.name.clone(),
                agent: bot.agent.clone(),
                path: Some(path.to_owned()),
                path_status: "启动时签名已核验，执行前复核".into(),
                login_status: if crate::agent::login_present() {
                    "已配置 ChatGPT 登录；有效性和订阅余量在每次调用前在线核实"
                } else {
                    "未检测到可用 ChatGPT 登录"
                }
                .into(),
                capability: "隔离执行 · 仅显式授权路径可经宿主写回；不执行自定义命令".into(),
            };
        }
    }
    let path = if bot.custom_command.is_none() {
        binary.and_then(|name| {
            paths
                .entry(name.into())
                .or_insert_with(|| cli_path(name, dirs))
                .clone()
        })
    } else {
        None
    };
    let path_status = match (bot.custom_command.is_some(), &path, binary) {
        (true, _, _) => "存在旧自定义命令，已阻止检查与执行".into(),
        (_, Some(_), _) => "找到可执行文件；未启动验证".into(),
        (_, _, Some(name)) => format!("在桌面 PATH 与常用安装位置未找到可执行的 {name}"),
        (_, _, None) if bot.agent == OFFLINE_STUB_AGENT => "内置离线替身，无外部路径".into(),
        _ => "未知引擎，无可检查路径".into(),
    };
    let permission = details.map_or("chat", |d| d.permission_mode.as_str());
    let mut capability = format!("{permission} · {adapter}");
    if binary.is_some() {
        capability.push_str("；真实 CLI / 付费模型不可运行");
    }
    if !bot.enabled {
        capability.push_str("；Bot 已停用");
    }
    Health {
        id: bot.id.clone(),
        name: bot.name.clone(),
        agent: bot.agent.clone(),
        path,
        path_status,
        login_status: if bot.agent == OFFLINE_STUB_AGENT {
            "不适用"
        } else {
            "未知（未查）"
        }
        .into(),
        capability,
    }
}

pub fn cli_path(binary: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let env_path: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|raw| {
            std::env::split_paths(&raw)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(binary))
                .collect()
        })
        .unwrap_or_default();
    let system = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"]
        .into_iter()
        .map(|p| Path::new(p).join(binary));
    let home = std::env::home_dir().into_iter().flat_map(|p| {
        [
            ".opencode/bin",
            ".local/bin",
            ".local/share/fnm/aliases/default/bin",
            ".volta/bin",
            ".npm-global/bin",
            ".bun/bin",
            ".cargo/bin",
        ]
        .into_iter()
        .filter(move |dir| *dir != ".opencode/bin" || binary == "opencode")
        .map(move |dir| p.join(dir).join(binary))
    });
    let app = (binary == "opencode")
        .then(|| PathBuf::from("/Applications/OpenCode.app/Contents/Resources/opencode-cli"));
    dirs.iter()
        .filter(|p| p.is_absolute())
        .map(|p| p.join(binary))
        .chain(home)
        .chain(env_path)
        .chain(system)
        .chain(app)
        .find_map(|path| {
            let real = fs::canonicalize(&path).ok()?;
            let meta = fs::metadata(&real).ok()?;
            let c_path = CString::new(real.as_os_str().as_bytes()).ok()?;
            // PathBuf has no JSON representation for non-UTF-8 bytes.
            let label = if real.to_str().is_some() { real } else { path };
            label.to_str()?;
            // SAFETY: c_path is a live NUL-terminated byte string; access only checks mode/ACL.
            (meta.is_file()
                && meta.mode() & 0o111 != 0
                && unsafe { libc::access(c_path.as_ptr(), libc::X_OK) } == 0)
                .then_some(label)
        })
}

struct Source {
    bytes: Vec<u8>,
    identity: (u64, u64),
}

struct Preview {
    target: PathBuf,
    id: String,
    source: PathBuf,
    identity: (u64, u64),
    hash: String,
    approved: BTreeSet<String>,
    time: Instant,
}

static PREVIEWS: Mutex<Vec<Preview>> = Mutex::new(Vec::new());
const PREVIEW_LIFETIME: Duration = Duration::from_secs(600);

fn register_preview(
    target: PathBuf,
    source: PathBuf,
    input: &Source,
    approved: BTreeSet<String>,
) -> String {
    let mut previews = PREVIEWS.lock().expect("import preview mutex poisoned");
    previews.retain(|p| p.time.elapsed() < PREVIEW_LIFETIME);
    if previews.iter().filter(|p| p.target == target).count() >= 2 {
        if let Some(i) = previews.iter().position(|p| p.target == target) {
            previews.remove(i);
        }
    }
    if previews.len() >= 16 {
        previews.remove(0);
    }
    let id = new_uuid();
    previews.push(Preview {
        target,
        id: id.clone(),
        source,
        identity: input.identity,
        hash: sha256_hex(&input.bytes),
        approved,
        time: Instant::now(),
    });
    id
}

fn take_preview(target: &Path, id: &str) -> ApiResult<Preview> {
    let mut previews = PREVIEWS.lock().expect("import preview mutex poisoned");
    previews.retain(|p| p.time.elapsed() < PREVIEW_LIFETIME);
    let index = previews
        .iter()
        .position(|p| p.target == target && p.id == id)
        .ok_or_else(|| {
            ApiError::new(
                "IMPORT_PREVIEW_REQUIRED",
                "导入预览无效或已失效，请重新预览后确认。",
            )
        })?;
    Ok(previews.remove(index))
}

fn default_import() -> ApiResult<PathBuf> {
    os_proc::real_passwd_home_dir()
        .map(|home| home.join(DEFAULT_IMPORT))
        .ok_or_else(|| {
            ApiError::new(
                "IMPORT_SOURCE_UNAVAILABLE",
                "无法定位本机用户主目录，可手动输入导出文件路径。",
            )
        })
}

fn source_changed() -> ApiError {
    ApiError::new(
        "IMPORT_SOURCE_CHANGED",
        "源文件已变化，请重新预览；未导入。",
    )
}

fn read_import(target: &Path, source: &Path) -> ApiResult<Option<Source>> {
    // Allow only the system /tmp, /var and /etc aliases that independent storage also accepts on macOS.
    let mut source = source.to_path_buf();
    if cfg!(target_os = "macos")
        && ["/tmp", "/var", "/etc"]
            .iter()
            .any(|p| source.starts_with(p))
    {
        source =
            Path::new("/private").join(source.strip_prefix("/").expect("absolute macOS alias"));
    }
    let name = source
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if !source.is_absolute()
        || source.starts_with(target)
        || source.components().any(|c| c == Component::ParentDir)
        || !name.to_ascii_lowercase().ends_with(".json")
        || name.eq_ignore_ascii_case("settings.json")
    {
        return Err(ApiError::new(
            "IMPORT_SOURCE_INVALID",
            "请选择独立数据目录之外的 Bot JSON 导出文件；不能使用 settings.json。",
        ));
    }
    let parent = source
        .parent()
        .ok_or_else(|| ApiError::new("IMPORT_SOURCE_INVALID", "源路径缺少父目录。"))?;
    let dir = match Directory::open(parent) {
        Ok(dir) => dir,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(file_error("读取导入源目录（不接受符号链接）", err)),
    };
    dir.read(name)
        .map_err(|e| file_error("只读打开 Bot 导出文件（不接受符号链接）", e))
}

type ImportRows = (Vec<ImportRow>, Vec<(BotEntry, BotDetails)>);
fn import_rows(bytes: &[u8], local: &BotStoreFile) -> ApiResult<ImportRows> {
    let document: Value = serde_json::from_slice(bytes)
        .map_err(|_| ApiError::new("IMPORT_SOURCE_INVALID", "源文件不是完整合法的 JSON。"))?;
    if document
        .get("version")
        .is_some_and(|v| v.as_u64() != Some(1))
    {
        return Err(ApiError::new(
            "IMPORT_SOURCE_INVALID",
            "当前只支持版本 1 的 Bot 导出。",
        ));
    }
    let raw_bots = document
        .get("bots")
        .and_then(Value::as_array)
        .filter(|v| v.len() <= MAX_BOTS)
        .ok_or_else(|| {
            ApiError::new(
                "IMPORT_SOURCE_INVALID",
                "源文件必须有 bots 数组（最多 500 条）。",
            )
        })?;
    let local_ids: BTreeSet<_> = local.bots.iter().map(|b| b.id.as_str()).collect();
    let mut seen = BTreeSet::new();
    let mut rows = Vec::with_capacity(raw_bots.len());
    let mut candidates = Vec::new();
    for (index, value) in raw_bots.iter().enumerate() {
        let mut row = ImportRow {
            number: index + 1,
            id: value
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| valid_id(id))
                .map(str::to_owned),
            name: None,
            agent: None,
            permission_mode: None,
            status: ImportStatus::Invalid,
            reason: None,
        };
        match parse_import_item(value) {
            Err(err) => row.reason = Some(err.message),
            Ok((bot, details)) => {
                row.name = Some(bot.name.clone());
                row.agent = Some(bot.agent.clone());
                row.permission_mode = Some(details.permission_mode.clone());
                if !seen.insert(bot.id.clone()) {
                    row.status = ImportStatus::SkippedDuplicate;
                    row.reason = Some("源文件重复 ID，只考虑第一个合法项。".into());
                } else if local_ids.contains(bot.id.as_str()) {
                    row.status = ImportStatus::SkippedExisting;
                    row.reason = Some("本地已存在，保留本地配置。".into());
                } else {
                    row.status = ImportStatus::Ready;
                    candidates.push((bot, details));
                }
            }
        }
        rows.push(row);
    }
    Ok((rows, candidates))
}

fn select_fields(src: &Map<String, Value>, keys: &[&str]) -> Map<String, Value> {
    keys.iter()
        .filter_map(|&k| src.get(k).map(|v| (k.to_owned(), v.clone())))
        .collect()
}

fn parse_import_item(value: &Value) -> ApiResult<(BotEntry, BotDetails)> {
    let obj = value
        .as_object()
        .ok_or_else(|| invalid("Bot", "记录必须是 JSON 对象。"))?;
    let mut basic: BotBasics = serde_json::from_value(Value::Object(select_fields(
        obj,
        &["id", "name", "agent", "enabled"],
    )))
    .map_err(|_| {
        invalid(
            "id / name / agent / enabled",
            "缺少基础字段或字段类型错误。",
        )
    })?;
    validate_basic(&mut basic, None)?;
    // Project at both nesting levels; stored command, args, env, key and other unapproved fields never pass through.
    let model_fields = ["model", "contextWindow", "reasoningEffort", "speedMode"];
    let mut safe = select_fields(obj, &model_fields);
    safe.extend(select_fields(
        obj,
        &[
            "permissionMode",
            "routingPrompt",
            "fallbackBotIds",
            "allowedPeerIds",
            "maxTotalTokens",
            "seatbeltProfile",
        ],
    ));
    if let Some(raw) = obj.get("extraModels") {
        let profiles = raw
            .as_array()
            .filter(|v| v.len() <= 4)
            .ok_or_else(|| invalid("extraModels", "附加模型须为数组，最多四项。"))?;
        let mut extras = Vec::new();
        for profile in profiles {
            let profile = profile
                .as_object()
                .ok_or_else(|| invalid("extraModels", "附加模型项须为 JSON 对象。"))?;
            let mut extra = select_fields(profile, &model_fields);
            extra.extend(select_fields(profile, &["agent"]));
            extras.push(Value::Object(extra));
        }
        safe.insert("extraModels".into(), Value::Array(extras));
    }
    let mut detail: BotDetails = serde_json::from_value(Value::Object(safe)).map_err(|_| {
        invalid(
            "Bot 配置",
            "权限、职责、模型、Bot 引用、Token 或 Seatbelt 字段类型不正确。",
        )
    })?;
    validate_details(&basic.id, &basic.agent, &mut detail)?;
    Ok((
        BotEntry {
            id: basic.id,
            name: basic.name,
            agent: basic.agent,
            enabled: basic.enabled,
            custom_command: None,
        },
        detail,
    ))
}

fn file_error(operation: &str, err: io::Error) -> ApiError {
    let code = match err.raw_os_error() {
        Some(libc::ELOOP) => "FORBIDDEN_SYMLINK",
        _ => "ADMIN_STORAGE_UNAVAILABLE",
    };
    ApiError::new(code, format!("{operation}失败：{err}"))
}

// Pin each directory during traversal so neither source reads nor target renames follow a switched symlink.
struct Directory(File);
impl Directory {
    fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "要求绝对路径"));
        }
        let mut dir = Self(
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY)
                .open("/")?,
        );
        for component in path.components() {
            match component {
                Component::RootDir | Component::CurDir => {}
                Component::Normal(name) => {
                    dir = Self(dir.open_at(
                        &CString::new(name.as_bytes())?,
                        libc::O_RDONLY | libc::O_DIRECTORY,
                        0,
                    )?)
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "不允许上级目录跳转",
                    ))
                }
            }
        }
        Ok(dir)
    }

    fn open_at(&self, name: &CString, flags: i32, mode: libc::mode_t) -> io::Result<File> {
        // SAFETY: the directory FD and C string are live; a successful return transfers ownership of a new FD.
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                mode as libc::c_int,
            )
        };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { File::from_raw_fd(fd) })
        }
    }

    fn read(&self, name: &str) -> io::Result<Option<Source>> {
        let name = CString::new(name)?;
        let file = match self.open_at(&name, libc::O_RDONLY | libc::O_NONBLOCK, 0) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        let pre = file.metadata()?;
        if !pre.is_file() || pre.nlink() != 1 || pre.len() > MAX_FILE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "要求不超过 2 MiB 且没有硬链接的普通文件",
            ));
        }
        let mut bytes = Vec::new();
        (&file).take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
        let post = file.metadata()?;
        let fingerprint = |m: &fs::Metadata| {
            (
                m.dev(),
                m.ino(),
                m.len(),
                m.mtime(),
                m.mtime_nsec(),
                m.ctime(),
                m.ctime_nsec(),
            )
        };
        let observed = self
            .open_at(&name, libc::O_RDONLY | libc::O_NONBLOCK, 0)?
            .metadata()?;
        if bytes.len() as u64 > MAX_FILE_BYTES
            || fingerprint(&pre) != fingerprint(&post)
            || fingerprint(&post) != fingerprint(&observed)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "文件在读取期间变化，请重新读取",
            ));
        }
        Ok(Some(Source {
            bytes,
            identity: (post.dev(), post.ino()),
        }))
    }

    fn read_json<T: DeserializeOwned>(&self, name: &str) -> ApiResult<Option<T>> {
        self.read(name)
            .map_err(|e| file_error(&format!("读取本地 {name}"), e))?
            .map(|file| {
                serde_json::from_slice(&file.bytes).map_err(|_| {
                    ApiError::new(
                        "BOTS_CONFIG_INVALID",
                        format!("本地 {name} 格式无效，未改动现有文件。"),
                    )
                })
            })
            .transpose()
    }

    fn write_json(&self, name: &str, data: &impl Serialize) -> ApiResult<()> {
        let mut bytes = serde_json::to_vec(data)
            .map_err(|_| ApiError::new("INTERNAL_ERROR", "编码 Bot 配置失败。"))?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(ApiError::new(
                "BOT_LIMIT",
                "独立 Bot 配置文件不得超过 2 MiB。",
            ));
        }
        let write = (|| -> io::Result<()> {
            let name = CString::new(name)?;
            let tmp = CString::new(format!(".bot-admin-{}.tmp", new_uuid()))?;
            let mut file =
                self.open_at(&tmp, libc::O_CREAT | libc::O_EXCL | libc::O_WRONLY, 0o600)?;
            let result = (|| {
                file.set_permissions(Permissions::from_mode(0o600))?;
                file.write_all(&bytes)?;
                file.sync_all()?;
                // SAFETY: both names are valid relative to the pinned directory FD; renameat does not follow the destination.
                if unsafe {
                    libc::renameat(
                        self.0.as_raw_fd(),
                        tmp.as_ptr(),
                        self.0.as_raw_fd(),
                        name.as_ptr(),
                    )
                } != 0
                {
                    return Err(io::Error::last_os_error());
                }
                // Persist the rename itself; a failure here leaves no temp file, so the cleanup below is a harmless ENOENT.
                self.0.sync_all()
            })();
            if result.is_err() {
                // SAFETY: the temp path is owned by this invocation and relative to the same pinned directory.
                unsafe { libc::unlinkat(self.0.as_raw_fd(), tmp.as_ptr(), 0) };
            }
            result
        })();
        write.map_err(|e| file_error(&format!("原子保存本地 {name}"), e))
    }
}
