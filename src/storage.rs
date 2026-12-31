use crate::os_proc::{self, ProcIdentity};
use crate::protocol::{
    BotEntry, BotStoreFile, BotSummaryView, CreateGroupReq, CreateGroupResp, DispatchView,
    DrainReceipt, GroupView, ListGroupsResp, MessageView, ProcessIdentityRecord, ReadSnapshotReq,
    ReadSnapshotResp, RunReceipt, RunView, SelectedTurnView, StopTurnResp, SubmitTurnReq,
    SubmitTurnResp, TurnSummaryView,
};
use crate::runtime::offline::{self, Plan, Work};
use crate::{
    new_uuid, now_ms, sha256_hex, utf16_len, DEFAULT_SNAPSHOT_LIMIT, MAX_ACTIVE_GROUPS,
    MAX_GROUP_MEMBERS, MAX_GROUP_NAME_UTF16, MAX_RECENT_TURNS, MAX_SNAPSHOT_LIMIT, MAX_TEXT_UTF16,
    MAX_WATCH_SEQS, OFFLINE_STUB_AGENT, PROTECTED_PLUGIN_REL_PATHS, PROTOCOL_VERSION,
    SCHEMA_VERSION,
};
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::env;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

pub(crate) mod artifacts;
mod comparison;
mod cow;
pub mod delivery;
pub mod groups;
pub mod history;
pub mod history_search;
pub(crate) mod live;
pub mod recovery;
pub mod settings;
const MAX_SNAPSHOT_SUMMARY_UTF16: usize = 1024;
const MAX_GROUP_ACTIVE_TURNS: i64 = 16;
const MAX_QUEUED_DISPATCHES: i64 = 50;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FrozenBots {
    coordinator_bot_id: String,
    #[serde(default)]
    team: Option<live::Team>,
    #[serde(default)]
    member_bots: Vec<BotEntry>,
    #[serde(default)]
    target_bots: Vec<BotEntry>,
}

// Group edits change future turns. Disabling a bot is a separate, live denial.
fn peer_list(dir: &Path, coordinator: &str) -> ApiResult<Vec<String>> {
    Ok(crate::admin::load_details(dir)?
        .remove(coordinator)
        .unwrap_or_default()
        .allowed_peer_ids)
}

fn frozen_role(
    dir: &Path,
    conn: &Connection,
    turn: &str,
    phase: &str,
    bot: &str,
) -> ApiResult<bool> {
    let raw: String = conn.query_row(
        "SELECT config_snapshot_json FROM swarm_group_turns WHERE id=?1",
        [turn],
        |row| row.get(0),
    )?;
    let config: FrozenBots = snapshot_json(&raw)?;
    if let Some(team) = &config.team {
        if team.current(dir, bot).is_err() {
            return Ok(false);
        }
    } else if !load_bots(dir)
        .is_ok_and(|b| b.get(bot).is_some_and(|e| e.agent == OFFLINE_STUB_AGENT))
    {
        return Ok(false);
    }
    if phase == "member"
        && config
            .target_bots
            .iter()
            .any(|b| b.id == config.coordinator_bot_id)
    {
        let Ok(allowed) = peer_list(dir, &config.coordinator_bot_id) else {
            return Ok(false);
        };
        if !allowed.is_empty() && !allowed.iter().any(|id| id == bot) {
            return Ok(false);
        }
    }
    Ok(match phase {
        "member" => config
            .member_bots
            .iter()
            .chain(&config.target_bots)
            .any(|entry| entry.id == bot && entry.id != config.coordinator_bot_id),
        "planner" | "summary" => config.coordinator_bot_id == bot,
        _ => false,
    })
}

fn snapshot_json<T: serde::de::DeserializeOwned>(value: &str) -> ApiResult<T> {
    serde_json::from_str(value)
        .map_err(|_| ApiError::new("STORAGE_UNAVAILABLE", "轮次快照无法读取。"))
}

#[derive(Debug, Clone)]
pub struct ApiError {
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ApiError {}

impl From<rusqlite::Error> for ApiError {
    fn from(err: rusqlite::Error) -> Self {
        match err {
            rusqlite::Error::SqliteFailure(e, _)
                if e.code == rusqlite::ErrorCode::DatabaseBusy
                    || e.code == rusqlite::ErrorCode::DatabaseLocked =>
            {
                ApiError::new("STORAGE_BUSY", "本地存储繁忙，请按原请求键查询或稍后重试。")
            }
            other => ApiError::new("STORAGE_UNAVAILABLE", format!("本地存储操作失败：{other}")),
        }
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

#[derive(Clone, Copy)]
pub(crate) enum MutationSource<'a> {
    Workspace(uuid::Uuid, &'a artifacts::Scope),
    Desktop,
    DesktopFiles(uuid::Uuid),
    WebUi,
}

impl MutationSource<'_> {
    fn as_str(self) -> &'static str {
        match self {
            Self::Desktop | Self::DesktopFiles(_) | Self::Workspace(..) => "desktop",
            Self::WebUi => "webui",
        }
    }
}

pub struct AuditEntry<'a> {
    pub actor_source: &'a str,
    pub actor_user: &'a str,
    pub request_id: &'a str,
    pub action: &'a str,
    pub target_type: &'a str,
    pub target_id: Option<&'a str>,
    pub outcome: &'a str,
    pub error_code: Option<&'a str>,
    pub summary: Value,
}

struct ExistingTurnRow {
    id: String,
    request_sha256: String,
    status: String,
    trigger_mode: String,
    user_message_seq: i64,
    revision: i64,
}

#[derive(Clone)]
struct ReconcileRunRow {
    run_id: String,
    dispatch_id: String,
    admitted_epoch: i64,
    process_identity_json: Option<String>,
    drain_receipt_json: Option<String>,
}

struct ActiveTurnRow {
    id: String,
    group_id: String,
    execution_id: String,
    status: String,
    cancel_epoch: i64,
    stop_id: Option<String>,
    error_code: Option<String>,
}

struct DispatchReconcileUpdate {
    dispatch_id: String,
    new_state: &'static str,
    drain: Option<(String, DrainReceipt)>,
}

pub const SCHEMA_V1_SQL: &str = r#"
CREATE TABLE schema_migrations (
  version       INTEGER PRIMARY KEY CHECK (version > 0),
  name          TEXT NOT NULL,
  applied_at_ms INTEGER NOT NULL
) WITHOUT ROWID;

CREATE TABLE swarm_groups (
  id                          TEXT NOT NULL PRIMARY KEY,
  name                        TEXT NOT NULL,
  workspace_dir               TEXT,
  workspace_identity          TEXT,
  coordinator_bot_id          TEXT NOT NULL,
  default_multi_model_enabled INTEGER NOT NULL DEFAULT 0 CHECK (default_multi_model_enabled IN (0,1)),
  im_bound_channel            TEXT,
  status                      TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active','deleted')),
  revision                    INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
  last_read_seq               INTEGER NOT NULL DEFAULT 0 CHECK (last_read_seq >= 0),
  created_at_ms               INTEGER NOT NULL,
  updated_at_ms               INTEGER NOT NULL,
  deleted_at_ms               INTEGER,
  CHECK ((workspace_dir IS NULL) = (workspace_identity IS NULL)),
  CHECK ((status='active' AND deleted_at_ms IS NULL)
      OR (status='deleted' AND deleted_at_ms IS NOT NULL AND im_bound_channel IS NULL))
);
CREATE INDEX idx_groups_status_updated ON swarm_groups(status, updated_at_ms DESC, id DESC);
CREATE INDEX idx_groups_active_coordinator ON swarm_groups(coordinator_bot_id) WHERE status='active';
CREATE UNIQUE INDEX idx_groups_active_channel ON swarm_groups(im_bound_channel)
  WHERE status='active' AND im_bound_channel IS NOT NULL;

CREATE TABLE swarm_group_members (
  group_id      TEXT NOT NULL,
  bot_id        TEXT NOT NULL,
  display_order INTEGER NOT NULL CHECK (display_order >= 0),
  added_at_ms   INTEGER NOT NULL,
  PRIMARY KEY (group_id, bot_id),
  UNIQUE (group_id, display_order)
) WITHOUT ROWID;
CREATE INDEX idx_group_members_bot ON swarm_group_members(bot_id, group_id);

CREATE TABLE swarm_group_turns (
  id                   TEXT NOT NULL PRIMARY KEY,
  group_id             TEXT NOT NULL,
  execution_id         TEXT NOT NULL UNIQUE,
  actor_id             TEXT NOT NULL,
  client_message_id    TEXT NOT NULL,
  request_sha256       TEXT NOT NULL CHECK (length(request_sha256)=64),
  source               TEXT NOT NULL CHECK (source IN ('desktop','webui','im')),
  trigger_mode         TEXT NOT NULL CHECK (trigger_mode IN ('coordinator','mention')),
  input_snapshot_json  TEXT NOT NULL,
  config_snapshot_json TEXT NOT NULL,
  user_message_seq     INTEGER NOT NULL,
  status               TEXT NOT NULL CHECK (status IN (
                         'pending','planning','running','verifying','recovering','waiting_user',
                         'stopping','stopped','completed','partial','failed'
                       )),
  cancel_epoch         INTEGER NOT NULL DEFAULT 0 CHECK (cancel_epoch >= 0),
  stop_id              TEXT,
  plan_json            TEXT,
  plan_message_seq     INTEGER,
  summary_text         TEXT,
  error_code           TEXT,
  error_message        TEXT,
  started_at_ms        INTEGER NOT NULL,
  finished_at_ms       INTEGER,
  updated_at_ms        INTEGER NOT NULL,
  CHECK ((plan_json IS NULL) = (plan_message_seq IS NULL))
);
CREATE UNIQUE INDEX idx_turns_idempotency ON swarm_group_turns(group_id, actor_id, client_message_id);
CREATE INDEX idx_turns_group_started ON swarm_group_turns(group_id, started_at_ms DESC, id DESC);
CREATE INDEX idx_turns_active_status ON swarm_group_turns(status, group_id, id)
  WHERE status IN ('pending','planning','running','verifying','recovering','waiting_user','stopping');
CREATE UNIQUE INDEX idx_turns_stop_id ON swarm_group_turns(stop_id) WHERE stop_id IS NOT NULL;

CREATE TABLE swarm_turn_dispatches (
  id                 TEXT NOT NULL PRIMARY KEY,
  turn_id            TEXT NOT NULL,
  plan_order         INTEGER NOT NULL CHECK (plan_order >= 0),
  phase              TEXT NOT NULL DEFAULT 'member' CHECK (phase IN ('planner','member','summary')),
  plan_item_id       TEXT CHECK (plan_item_id IS NULL OR phase='member'),
  root_bot_id        TEXT NOT NULL,
  model_key          TEXT,
  dispatch_state     TEXT NOT NULL CHECK (dispatch_state IN (
                       'queued','starting','accepted','settled','cancelled','unknown'
                     )),
  observed_epoch     INTEGER NOT NULL CHECK (observed_epoch >= 0),
  receipt_id         TEXT,
  updated_at_ms      INTEGER NOT NULL,
  UNIQUE (turn_id, plan_order)
);
CREATE INDEX idx_dispatches_reconcile ON swarm_turn_dispatches(dispatch_state, turn_id, id);
CREATE UNIQUE INDEX idx_dispatches_single_lead_phase ON swarm_turn_dispatches(turn_id, phase)
  WHERE phase IN ('planner','summary');
CREATE UNIQUE INDEX idx_dispatches_plan_item ON swarm_turn_dispatches(turn_id, plan_item_id)
  WHERE plan_item_id IS NOT NULL;

CREATE TABLE swarm_turn_runs (
  run_id                TEXT NOT NULL PRIMARY KEY,
  turn_id               TEXT NOT NULL,
  dispatch_id           TEXT NOT NULL,
  root_run_id           TEXT NOT NULL,
  parent_run_id         TEXT,
  slot_id               TEXT,
  slot_epoch            INTEGER CHECK (slot_epoch IS NULL OR slot_epoch >= 1),
  bot_id                TEXT NOT NULL,
  admitted_epoch        INTEGER NOT NULL DEFAULT 0 CHECK (admitted_epoch >= 0),
  process_identity_json TEXT,
  through_source_seq    INTEGER NOT NULL DEFAULT 0 CHECK (through_source_seq >= 0),
  terminal_receipt_json TEXT,
  drain_receipt_json    TEXT,
  created_at_ms         INTEGER NOT NULL
);
CREATE INDEX idx_turn_runs_turn_root ON swarm_turn_runs(turn_id, root_run_id, run_id);

CREATE TABLE swarm_group_messages (
  seq                 INTEGER PRIMARY KEY AUTOINCREMENT,
  id                  TEXT NOT NULL UNIQUE,
  group_id            TEXT NOT NULL,
  turn_id             TEXT NOT NULL,
  sender_type         TEXT NOT NULL CHECK (sender_type IN ('user','coordinator','member','system')),
  sender_bot_id       TEXT,
  sender_name         TEXT NOT NULL,
  sender_agent        TEXT,
  sender_model        TEXT,
  msg_kind            TEXT NOT NULL CHECK (msg_kind IN ('chat','plan','progress','handoff','summary','error','system')),
  content_md          TEXT NOT NULL DEFAULT '',
  mentions_json       TEXT NOT NULL DEFAULT '[]',
  attachments_json    TEXT NOT NULL DEFAULT '[]',
  run_id              TEXT,
  root_run_id         TEXT,
  slot_id             TEXT,
  slot_epoch          INTEGER,
  merge_status        TEXT CHECK (merge_status IS NULL OR merge_status IN ('merged','conflict','gate_failed','skipped')),
  patch_ref           TEXT,
  telemetry_json      TEXT,
  failure_report_json TEXT,
  created_at_ms       INTEGER NOT NULL
);
CREATE INDEX idx_messages_group_seq ON swarm_group_messages(group_id, seq DESC);
CREATE INDEX idx_messages_turn_seq ON swarm_group_messages(turn_id, seq ASC);
CREATE INDEX idx_messages_run ON swarm_group_messages(group_id, run_id, seq DESC) WHERE run_id IS NOT NULL;
CREATE UNIQUE INDEX idx_progress_per_run ON swarm_group_messages(group_id, run_id)
  WHERE run_id IS NOT NULL AND msg_kind='progress';

CREATE TABLE swarm_patch_applies (
  id                TEXT NOT NULL PRIMARY KEY,
  turn_id           TEXT NOT NULL,
  patch_ref         TEXT NOT NULL,
  actor_id          TEXT NOT NULL,
  client_apply_id   TEXT NOT NULL,
  expected_sha256   TEXT NOT NULL CHECK (length(expected_sha256)=64),
  status            TEXT NOT NULL CHECK (status IN ('queued','starting','applied','rejected','unknown')),
  captured_epoch    INTEGER NOT NULL CHECK (captured_epoch >= 0),
  error_code        TEXT,
  updated_at_ms     INTEGER NOT NULL,
  UNIQUE (turn_id, actor_id, client_apply_id)
);
CREATE UNIQUE INDEX idx_patch_live_or_applied ON swarm_patch_applies(turn_id, patch_ref)
  WHERE status IN ('queued','starting','applied','unknown');

CREATE TABLE swarm_audit_logs (
  id           TEXT NOT NULL PRIMARY KEY,
  at_ms        INTEGER NOT NULL,
  actor_source TEXT NOT NULL CHECK (actor_source IN ('desktop','webui','im','system','unknown')),
  actor_user   TEXT NOT NULL,
  request_id   TEXT NOT NULL,
  action       TEXT NOT NULL,
  target_type  TEXT NOT NULL,
  target_id    TEXT,
  outcome      TEXT NOT NULL CHECK (outcome IN ('accepted','ok','failed','denied','unknown')),
  error_code   TEXT,
  summary_json TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX idx_audit_at ON swarm_audit_logs(at_ms DESC, id DESC);
CREATE INDEX idx_audit_target ON swarm_audit_logs(target_type, target_id, at_ms DESC, id DESC);

CREATE TABLE swarm_import_logs (
  id                     TEXT NOT NULL PRIMARY KEY,
  actor_id               TEXT NOT NULL,
  client_import_id       TEXT NOT NULL,
  request_sha256         TEXT NOT NULL CHECK (length(request_sha256)=64),
  source_kind            TEXT NOT NULL CHECK (source_kind IN ('antigravity','selected_export')),
  source_sha256          TEXT NOT NULL CHECK (length(source_sha256)=64),
  before_sha256          TEXT,
  after_sha256           TEXT NOT NULL,
  status                 TEXT NOT NULL CHECK (status IN ('prepared','applied','not_applied','unknown')),
  imported_count         INTEGER NOT NULL CHECK (imported_count >= 0),
  skipped_conflict_count INTEGER NOT NULL CHECK (skipped_conflict_count >= 0),
  skipped_invalid_count  INTEGER NOT NULL CHECK (skipped_invalid_count >= 0),
  detail_json            TEXT NOT NULL,
  created_at_ms          INTEGER NOT NULL,
  finished_at_ms         INTEGER,
  UNIQUE (actor_id, client_import_id)
);
CREATE INDEX idx_import_status ON swarm_import_logs(status, created_at_ms DESC);
"#;

const SCHEMA_V4_SQL: &str = r#"
ALTER TABLE swarm_patch_applies ADD COLUMN apply_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE swarm_patch_applies ADD COLUMN review_digest TEXT;
ALTER TABLE swarm_patch_applies ADD COLUMN publish_granted INTEGER NOT NULL DEFAULT 0;
"#;

const SCHEMA_V5_SQL: &str = r#"
CREATE TABLE swarm_bots(
 id TEXT PRIMARY KEY NOT NULL, revision INTEGER NOT NULL CHECK(revision>0),
 grant_epoch INTEGER NOT NULL CHECK(grant_epoch>=0),
 config_json TEXT NOT NULL, restrictions_json TEXT NOT NULL,
 retired_ms INTEGER, changed_ms INTEGER NOT NULL
);
CREATE TABLE swarm_settings(
 id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL CHECK(revision>0),
 prefs_json TEXT NOT NULL, active_build TEXT NOT NULL, updated_ms INTEGER NOT NULL
);
CREATE TABLE swarm_ops(
 id TEXT PRIMARY KEY NOT NULL, actor TEXT NOT NULL, scope TEXT NOT NULL,
 op TEXT NOT NULL, intent TEXT NOT NULL, digest TEXT NOT NULL CHECK(length(digest)=64),
 state TEXT NOT NULL CHECK(state IN ('accepted','running','done','denied','failed','unknown')),
 target_id TEXT, result_json TEXT, updated_ms INTEGER NOT NULL,
 UNIQUE(actor,scope,op,intent)
);
CREATE INDEX idx_ops_unsettled ON swarm_ops(state,updated_ms,id)
 WHERE state IN ('accepted','running','unknown');
CREATE TABLE swarm_host_sessions(
 id TEXT PRIMARY KEY NOT NULL, owner TEXT NOT NULL, host_ref TEXT NOT NULL,
 title TEXT, project_id TEXT, seq INTEGER NOT NULL CHECK(seq>=0),
 roster_sha TEXT, context_epoch INTEGER NOT NULL, UNIQUE(owner,host_ref)
);
CREATE TABLE swarm_direct_turns(
 id TEXT PRIMARY KEY NOT NULL, actor_id TEXT NOT NULL, operation_id TEXT NOT NULL UNIQUE,
 session_id TEXT, kind TEXT NOT NULL CHECK(kind IN ('direct','delegate','test','retry')),
 project_id TEXT NOT NULL, input_json TEXT NOT NULL, config_json TEXT NOT NULL,
 status TEXT NOT NULL CHECK(status IN ('pending','planning','running','verifying','recovering',
 'waiting_user','stopping','stopped','completed','partial','failed')),
 cancel_epoch INTEGER NOT NULL DEFAULT 0, stop_id TEXT UNIQUE, revision INTEGER NOT NULL,
 started_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL, finished_ms INTEGER
);
CREATE INDEX idx_direct_session ON swarm_direct_turns(session_id,started_ms DESC,id DESC);
CREATE INDEX idx_direct_active ON swarm_direct_turns(status,id) WHERE finished_ms IS NULL;
CREATE INDEX idx_direct_actor ON swarm_direct_turns(actor_id,started_ms DESC,id DESC);
CREATE INDEX idx_direct_owner_session ON swarm_direct_turns(actor_id,session_id,started_ms DESC,id DESC);

CREATE TABLE swarm_slots(
 id TEXT PRIMARY KEY NOT NULL, turn_id TEXT NOT NULL, dispatch_id TEXT NOT NULL,
 branch_key TEXT NOT NULL, root_run_id TEXT NOT NULL, parent_slot_id TEXT,
 epoch INTEGER NOT NULL CHECK(epoch>=1), current_run_id TEXT UNIQUE,
 cancel_epoch INTEGER NOT NULL DEFAULT 0, phase TEXT NOT NULL CHECK(phase IN ('waiting','active','replacing','closing','closed')),
 policy_json TEXT NOT NULL, recovery_json TEXT NOT NULL, updated_ms INTEGER NOT NULL,
 UNIQUE(dispatch_id), UNIQUE(turn_id,branch_key)
);
CREATE INDEX idx_slots_turn ON swarm_slots(turn_id,root_run_id,id);
CREATE INDEX idx_slots_parent ON swarm_slots(parent_slot_id,id);
CREATE INDEX idx_slots_root ON swarm_slots(root_run_id,phase,id);
CREATE TABLE swarm_relations(
 src TEXT NOT NULL, kind TEXT NOT NULL, dst TEXT NOT NULL, epoch INTEGER NOT NULL,
 payload_json TEXT NOT NULL, PRIMARY KEY(src,kind,dst,epoch)
) WITHOUT ROWID;
CREATE INDEX idx_rel_target ON swarm_relations(dst,kind,src);
CREATE TABLE swarm_leases(
 run_id TEXT PRIMARY KEY NOT NULL, slot_id TEXT NOT NULL, epoch INTEGER NOT NULL,
 engine TEXT NOT NULL, bot_id TEXT NOT NULL, model_key TEXT NOT NULL,
 task_key TEXT NOT NULL, root_identity TEXT, tokens_reserved INTEGER,
 phase TEXT NOT NULL CHECK(phase IN ('reserved','released','draining','unknown')),
 UNIQUE(slot_id,epoch)
);
CREATE INDEX idx_leases_bot ON swarm_leases(bot_id,task_key,model_key);
CREATE INDEX idx_leases_engine ON swarm_leases(engine);
CREATE INDEX idx_leases_root ON swarm_leases(root_identity);
ALTER TABLE swarm_turn_runs ADD COLUMN fusion_v5 INTEGER NOT NULL DEFAULT 0 CHECK(fusion_v5 IN (0,1));
CREATE TRIGGER require_fusion_v5 BEFORE INSERT ON swarm_turn_runs
WHEN NEW.fusion_v5!=1 OR NEW.slot_id IS NULL OR NEW.slot_epoch IS NULL
BEGIN
 SELECT RAISE(ABORT,'missing fusion attempt');
END;
CREATE UNIQUE INDEX idx_fusion_slot_epoch ON swarm_turn_runs(slot_id,slot_epoch)
 WHERE slot_id IS NOT NULL AND slot_epoch IS NOT NULL AND fusion_v5=1;
CREATE INDEX idx_fusion_run_parent ON swarm_turn_runs(parent_run_id,run_id);
CREATE INDEX idx_fusion_run_root ON swarm_turn_runs(root_run_id,run_id);
CREATE INDEX idx_fusion_run_dispatch ON swarm_turn_runs(dispatch_id,slot_epoch DESC);
ALTER TABLE swarm_turn_runs ADD COLUMN handoff_revision INTEGER NOT NULL DEFAULT 0 CHECK(handoff_revision>=0);
ALTER TABLE swarm_turn_runs ADD COLUMN latest_handoff_json TEXT;
ALTER TABLE swarm_turn_runs ADD COLUMN last_activity_ms INTEGER;

CREATE TABLE swarm_trees(
 root_run_id TEXT PRIMARY KEY NOT NULL, turn_id TEXT NOT NULL, session_id TEXT,
 project_id TEXT NOT NULL, started_ms INTEGER NOT NULL, finished_ms INTEGER,
 run_count INTEGER NOT NULL CHECK(run_count>=0), gc_state TEXT NOT NULL,
 cancel_epoch INTEGER NOT NULL DEFAULT 0 CHECK(cancel_epoch>=0), stop_op_id TEXT
);
CREATE INDEX idx_trees_project ON swarm_trees(project_id,started_ms DESC,root_run_id DESC);
CREATE INDEX idx_trees_time ON swarm_trees(started_ms DESC,root_run_id DESC);
CREATE INDEX idx_trees_session ON swarm_trees(session_id,started_ms DESC,root_run_id DESC);
CREATE INDEX idx_trees_gc ON swarm_trees(gc_state,finished_ms,root_run_id);
CREATE INDEX idx_trees_turn ON swarm_trees(turn_id,root_run_id);
CREATE TABLE swarm_events(
 id INTEGER PRIMARY KEY AUTOINCREMENT, root_run_id TEXT NOT NULL, run_id TEXT NOT NULL,
 run_seq INTEGER NOT NULL CHECK(run_seq>0), kind TEXT NOT NULL, at_ms INTEGER NOT NULL,
 payload_json TEXT NOT NULL, UNIQUE(run_id,run_seq)
);
CREATE INDEX idx_events_root ON swarm_events(root_run_id,id);
CREATE TABLE swarm_assets(
 id TEXT PRIMARY KEY NOT NULL, run_id TEXT, turn_id TEXT NOT NULL, kind TEXT NOT NULL,
 relative_key TEXT NOT NULL UNIQUE, seal_sha TEXT NOT NULL, state TEXT NOT NULL,
 proof_json TEXT NOT NULL, updated_ms INTEGER NOT NULL
);
CREATE INDEX idx_assets_owner ON swarm_assets(turn_id,run_id,kind);
CREATE INDEX idx_assets_gc ON swarm_assets(state,updated_ms,id);
CREATE INDEX idx_patch_by_ref ON swarm_patch_applies(patch_ref,turn_id);
"#;

fn is_macos_system_alias(prefix: &Path) -> bool {
    matches!(prefix.to_str(), Some("/tmp" | "/var" | "/etc"))
}

fn resolve_via_existing_ancestor(path: &Path, reject_user_symlinks: bool) -> ApiResult<PathBuf> {
    if !path.is_absolute() {
        return Err(ApiError::new(
            "INVALID_DATA_DIR",
            "数据根目录必须是绝对路径。",
        ));
    }
    let mut prefix = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::ParentDir => {
                return Err(ApiError::new(
                    "INVALID_DATA_DIR",
                    "数据根目录不得包含上级目录跳转（..）。",
                ));
            }
            Component::CurDir => continue,
            Component::RootDir => prefix.push(comp.as_os_str()),
            Component::Normal(seg) => {
                prefix.push(seg);
                if reject_user_symlinks {
                    if let Ok(meta) = fs::symlink_metadata(&prefix) {
                        if meta.file_type().is_symlink() && !is_macos_system_alias(&prefix) {
                            return Err(ApiError::new(
                                "FORBIDDEN_SYMLINK",
                                "拒绝经由符号链接（含中间路径或悬空链接）访问数据根目录。",
                            ));
                        }
                    }
                }
            }
            Component::Prefix(_) => {}
        }
    }

    let mut suffix = Vec::new();
    let mut cursor = path;
    while !cursor.exists() {
        let Some(name) = cursor.file_name() else {
            return Err(ApiError::new(
                "INVALID_DATA_DIR",
                "无法解析数据根目录祖先路径。",
            ));
        };
        suffix.push(name.to_os_string());
        let Some(parent) = cursor.parent() else {
            return Err(ApiError::new(
                "INVALID_DATA_DIR",
                "无法解析数据根目录祖先路径。",
            ));
        };
        cursor = parent;
    }
    let mut resolved = fs::canonicalize(cursor)
        .map_err(|e| ApiError::new("INVALID_DATA_DIR", format!("无法规范化数据根目录：{e}")))?;
    for name in suffix.into_iter().rev() {
        resolved.push(name);
    }
    Ok(resolved)
}

pub fn reject_if_symlink(path: &Path) -> ApiResult<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(ApiError::new(
            "FORBIDDEN_SYMLINK",
            format!(
                "拒绝通过符号链接访问敏感路径：{}",
                path.file_name().and_then(|s| s.to_str()).unwrap_or("path")
            ),
        )),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(ApiError::new(
            "STORAGE_UNAVAILABLE",
            format!("检查路径失败：{err}"),
        )),
    }
}

pub(crate) fn read_nofollow_text(path: &Path, max_bytes: u64) -> Option<String> {
    reject_if_symlink(path).ok()?;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let mut buf = String::new();
    file.read_to_string(&mut buf).ok()?;
    Some(buf)
}

fn protected_plugin_dirs() -> Vec<PathBuf> {
    let mut homes = BTreeSet::new();
    if let Some(h) = env::var_os("HOME") {
        let p = PathBuf::from(h);
        if p.is_absolute() {
            homes.insert(p);
        }
    }
    if let Some(h) = os_proc::real_passwd_home_dir() {
        if h.is_absolute() {
            homes.insert(h);
        }
    }
    let mut dirs = Vec::new();
    for home in homes {
        for rel in PROTECTED_PLUGIN_REL_PATHS {
            let candidate = home.join(rel);
            if let Ok(resolved) = resolve_via_existing_ancestor(&candidate, false) {
                dirs.push(resolved);
            } else {
                dirs.push(candidate);
            }
        }
    }
    dirs
}

fn existing_root(p: &Path) -> ApiResult<&Path> {
    for dir in p.ancestors() {
        if dir
            .try_exists()
            .map_err(|_| ApiError::new("INVALID_DATA_DIR", "无法核实目录边界。"))?
        {
            return Ok(dir);
        }
    }
    Err(ApiError::new("INVALID_DATA_DIR", "没有可验证的目录祖先。"))
}

fn roots_overlap(a: &Path, b: &Path) -> ApiResult<bool> {
    checked_overlap((a, existing_root(a)?), (b, existing_root(b)?))
}

fn checked_overlap((a, left): (&Path, &Path), (b, right): (&Path, &Path)) -> ApiResult<bool> {
    use std::os::unix::fs::MetadataExt;
    let identity = |p: &Path| {
        fs::metadata(p)
            .map(|m| (m.dev(), m.ino()))
            .map_err(|_| ApiError::new("INVALID_DATA_DIR", "无法核实目录身份。"))
    };
    // A concurrently created alias can change the nearest ancestor between lookups.
    if existing_root(a)? != left || existing_root(b)? != right {
        return Ok(true);
    }
    if identity(left)? == identity(right)? {
        // A missing APFS name may be Unicode-equivalent. Only a proven mismatch is safe.
        let suffix_a = a.iter().skip(left.iter().count());
        let suffix_b = b.iter().skip(right.iter().count());
        return Ok(!suffix_a
            .zip(suffix_b)
            .any(|(x, y)| x.is_ascii() && y.is_ascii() && !x.eq_ignore_ascii_case(y)));
    }
    for (root, ancestor, other) in [(a, left, right), (b, right, left)] {
        if root == ancestor {
            let id = identity(root)?;
            for parent in other.ancestors().skip(1) {
                if identity(parent)? == id {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
#[test]
fn isolated_root_rejects_apfs_aliases_before_and_after_creation() {
    let dir = env::temp_dir().canonicalize().unwrap().join(new_uuid());
    fs::create_dir(&dir).unwrap();
    let name = dir.join("SwarmBot");
    let alias = dir.join("ſwarmBot");
    assert!(roots_overlap(&alias.join("db"), &name).unwrap());
    assert!(!roots_overlap(&dir.join("sandbox"), &name).unwrap());
    let target = alias.join("db");
    let prior = existing_root(&target).unwrap();
    fs::create_dir(&name).unwrap();
    if alias.exists() {
        assert!(checked_overlap((&target, prior), (&name, existing_root(&name).unwrap())).unwrap());
        assert!(roots_overlap(&target, &name).unwrap());
    }
    assert!(checked_overlap((&name, &dir), (&name, existing_root(&name).unwrap())).unwrap());
    assert!(roots_overlap(&dir, &alias).unwrap());
    fs::remove_dir_all(dir).unwrap();
}

pub fn require_isolated_root(path: &Path) -> ApiResult<()> {
    let real = os_proc::real_passwd_home_dir()
        .ok_or_else(|| ApiError::new("INVALID_DATA_DIR", "无法核实默认产品目录。"))?;
    let path = resolve_via_existing_ancestor(path, true)?;
    for home in std::iter::once(real).chain(env::home_dir()) {
        let default = resolve_via_existing_ancestor(
            &home.join("Library/Application Support/SwarmBot"),
            false,
        )?;
        if roots_overlap(&path, &default)? {
            return Err(ApiError::new(
                "PROTECTED_PATH_FORBIDDEN",
                "真实模式必须使用独立目录，不能与默认 SwarmBot 产品目录重叠。",
            ));
        }
    }
    Ok(())
}

pub fn validate_data_dir(data_dir: &Path) -> ApiResult<PathBuf> {
    // Check canonical target against protected plugin dirs first so even symlinks pointing into protected dirs report clear boundary refusal, then reject user symlinks.
    if crate::agent::binary().is_some() {
        require_isolated_root(data_dir)?;
    }
    let canonical_for_policy = resolve_via_existing_ancestor(data_dir, false)?;
    for protected in protected_plugin_dirs() {
        if canonical_for_policy == protected
            || canonical_for_policy.starts_with(&protected)
            || protected.starts_with(&canonical_for_policy)
        {
            return Err(ApiError::new(
                "PROTECTED_PATH_FORBIDDEN",
                "数据根目录不得指向、落入或包住原 Antigravity/ZeroGrok 插件保护目录。",
            ));
        }
    }
    resolve_via_existing_ancestor(data_dir, true)
}

fn parse_bot_entries(path: &Path) -> ApiResult<Option<Vec<BotEntry>>> {
    reject_if_symlink(path)?;
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
            return Err(ApiError::new(
                "FORBIDDEN_SYMLINK",
                "拒绝通过符号链接访问 bots.json。",
            ))
        }
        Err(err) => {
            return Err(ApiError::new(
                "BOTS_CONFIG_INVALID",
                format!("读取 bots.json 失败：{err}"),
            ))
        }
    };
    let meta = file.metadata().map_err(|e| {
        ApiError::new(
            "STORAGE_UNAVAILABLE",
            format!("读取 bots.json 元数据失败：{e}"),
        )
    })?;
    if !meta.is_file() || meta.len() > 2 * 1024 * 1024 {
        return Err(ApiError::new(
            "BOTS_CONFIG_INVALID",
            "bots.json 必须是小于 2 MiB 的普通文件。",
        ));
    }
    let mut buf = String::new();
    file.read_to_string(&mut buf)
        .map_err(|e| ApiError::new("BOTS_CONFIG_INVALID", format!("读取 bots.json 失败：{e}")))?;
    let parsed: BotStoreFile = serde_json::from_str(&buf)
        .map_err(|e| ApiError::new("BOTS_CONFIG_INVALID", format!("bots.json 格式无效：{e}")))?;
    let mut seen = BTreeSet::new();
    for bot in &parsed.bots {
        let id = bot.id.trim();
        if id.is_empty() || id != bot.id || !seen.insert(id.to_owned()) {
            return Err(ApiError::new(
                "BOTS_CONFIG_INVALID",
                "bots.json 含空 ID 或重复 Bot ID。",
            ));
        }
    }
    Ok(Some(parsed.bots))
}

pub fn load_bots(data_dir: &Path) -> ApiResult<HashMap<String, BotEntry>> {
    let Some(entries) = parse_bot_entries(&data_dir.join("bots.json"))? else {
        return Err(ApiError::new(
            "BOTS_CONFIG_MISSING",
            "独立数据目录下缺少 bots.json 配置。",
        ));
    };
    Ok(entries.into_iter().map(|b| (b.id.clone(), b)).collect())
}

pub fn load_bot_summaries(data_dir: &Path) -> ApiResult<Vec<BotSummaryView>> {
    let Some(entries) = parse_bot_entries(&data_dir.join("bots.json"))? else {
        return Ok(Vec::new());
    };
    Ok(entries
        .into_iter()
        .map(|bot| BotSummaryView {
            executable_offline_stub: bot.enabled
                && bot.agent == OFFLINE_STUB_AGENT
                && bot.custom_command.is_none(),
            id: bot.id,
            name: bot.name,
            agent: bot.agent,
            enabled: bot.enabled,
        })
        .collect())
}

pub fn check_live_bot_execution_policy(
    bots: &HashMap<String, BotEntry>,
    bot_id: &str,
    allow_offline_stub: bool,
) -> Result<(), (&'static str, String)> {
    let Some(bot) = bots.get(bot_id) else {
        return Err(("POLICY_REVOKED", format!("目标 Bot 已不存在：{bot_id}")));
    };
    if !bot.enabled {
        return Err(("POLICY_REVOKED", format!("目标 Bot 已停用：{bot_id}")));
    }
    let enabled = match bot.agent.as_str() {
        OFFLINE_STUB_AGENT => allow_offline_stub,
        "codex" => crate::agent::binary().is_some(),
        _ => false,
    };
    if !enabled || bot.custom_command.is_some() {
        return Err((
            "EXECUTION_GUARD_UNAVAILABLE",
            "该引擎尚未获准隔离执行，或使用了禁用的自定义命令。".into(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ClaimedRun {
    pub group_id: String,
    pub turn_id: String,
    pub execution_id: String,
    pub dispatch_id: String,
    pub run_id: String,
    pub bot_id: String,
    pub admitted_epoch: i64,
}

#[derive(Debug, Clone)]
pub struct SubmitOutcome {
    pub response: SubmitTurnResp,
    pub queued_dispatch_ids: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct StopOutcome {
    pub response: StopTurnResp,
    pub first_stop: bool,
    pub execution_id: String,
    pub active_dispatch_ids: Vec<String>,
}

pub struct Storage {
    pub data_dir: PathBuf,
    _lock_file: File,
    pub(crate) conn: Connection,
    review_tickets: delivery::ReviewTickets,
}

impl Storage {
    pub fn open(raw_data_dir: &Path) -> ApiResult<Self> {
        let data_dir = validate_data_dir(raw_data_dir)?;
        fs::create_dir_all(&data_dir).map_err(|e| {
            ApiError::new("STORAGE_UNAVAILABLE", format!("创建数据根目录失败：{e}"))
        })?;
        reject_if_symlink(&data_dir)?;
        os_proc::set_mode(&data_dir, 0o700).map_err(|e| {
            ApiError::new(
                "STORAGE_UNAVAILABLE",
                format!("设置数据根目录权限失败：{e}"),
            )
        })?;

        let runs_dir = data_dir.join("runs");
        reject_if_symlink(&runs_dir)?;
        fs::create_dir_all(&runs_dir).map_err(|e| {
            ApiError::new("STORAGE_UNAVAILABLE", format!("创建 runs 目录失败：{e}"))
        })?;
        os_proc::set_mode(&runs_dir, 0o700).map_err(|e| {
            ApiError::new(
                "STORAGE_UNAVAILABLE",
                format!("设置 runs 目录权限失败：{e}"),
            )
        })?;

        let lock_path = data_dir.join("writer.lock");
        reject_if_symlink(&lock_path)?;
        let lock_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&lock_path)
            .map_err(|e| ApiError::new("STORAGE_UNAVAILABLE", format!("打开单写入锁失败：{e}")))?;
        os_proc::set_cloexec(lock_file.as_raw_fd()).map_err(|e| {
            ApiError::new(
                "STORAGE_UNAVAILABLE",
                format!("设置锁 FD_CLOEXEC 失败：{e}"),
            )
        })?;
        let rc = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            return Err(ApiError::new(
                "WRITER_LOCK_HELD",
                "同一独立数据根已有另一 SwarmBot 执行写入进程运行。",
            ));
        }
        os_proc::set_mode(&lock_path, 0o600).map_err(|e| {
            ApiError::new("STORAGE_UNAVAILABLE", format!("设置锁文件权限失败：{e}"))
        })?;

        let db_path = data_dir.join("swarm.db");
        for p in [
            db_path.clone(),
            data_dir.join("swarm.db-wal"),
            data_dir.join("swarm.db-shm"),
        ] {
            reject_if_symlink(&p)?;
        }
        let conn = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )?;
        os_proc::set_mode(&db_path, 0o600).map_err(|e| {
            ApiError::new(
                "STORAGE_UNAVAILABLE",
                format!("设置数据库文件权限失败：{e}"),
            )
        })?;

        let journal: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        if !journal.eq_ignore_ascii_case("wal") {
            return Err(ApiError::new(
                "STORAGE_UNAVAILABLE",
                "SQLite 未成功启用 WAL 模式。",
            ));
        }
        conn.pragma_update(None, "synchronous", "FULL")?;
        let sync_mode: i64 = conn.query_row("PRAGMA synchronous", [], |r| r.get(0))?;
        if sync_mode != 2 {
            return Err(ApiError::new(
                "STORAGE_UNAVAILABLE",
                "SQLite 未成功启用 synchronous=FULL。",
            ));
        }
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.pragma_update(None, "foreign_keys", "OFF")?;
        let fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
        if fk != 0 {
            return Err(ApiError::new(
                "STORAGE_UNAVAILABLE",
                "SQLite foreign_keys 必须为 OFF。",
            ));
        }
        conn.busy_timeout(Duration::from_millis(100))?;

        let mut storage = Self {
            data_dir,
            _lock_file: lock_file,
            conn,
            review_tickets: delivery::ReviewTickets::default(),
        };
        storage.migrate()?;
        for sidecar in ["swarm.db-wal", "swarm.db-shm"] {
            let p = storage.data_dir.join(sidecar);
            if p.exists() {
                let _ = os_proc::set_mode(&p, 0o600);
            }
        }
        Ok(storage)
    }

    fn migrate(&mut self) -> ApiResult<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let has_migrations: i64 = tx.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='schema_migrations'",
            [],
            |r| r.get(0),
        )?;
        if has_migrations == 0 {
            let stray_tables: i64 = tx.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name LIKE 'swarm_%'",
                [],
                |r| r.get(0),
            )?;
            if stray_tables > 0 {
                return Err(ApiError::new(
                    "SCHEMA_MISMATCH",
                    "检测到缺少 schema_migrations 的异常业务表结构，拒绝继续写入。",
                ));
            }
            tx.execute_batch(SCHEMA_V1_SQL)?;
            tx.execute(
                "INSERT INTO schema_migrations(version, name, applied_at_ms) VALUES (?1, ?2, ?3)",
                params![1, "v1_iced_exec_chain", now_ms()],
            )?;
        }

        let mut current: Option<i64> =
            tx.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                r.get(0)
            })?;
        let bad_upgrade =
            |e: rusqlite::Error| ApiError::new("SCHEMA_MISMATCH", format!("数据库迁移失败：{e}"));
        if current == Some(1) {
            tx.execute_batch(
                "CREATE TABLE swarm_artifact_intents(
                    binding TEXT PRIMARY KEY NOT NULL, run_id TEXT UNIQUE NOT NULL, intent_json TEXT NOT NULL
                )",
            )
            .map_err(bad_upgrade)?;
            tx.execute(
                "INSERT INTO schema_migrations(version, name, applied_at_ms) VALUES (2, 'v2_artifact_intents', ?1)",
                [now_ms()],
            )?;
            current = Some(2);
        }
        if current == Some(2) {
            tx.execute_batch(
                "CREATE TABLE swarm_export_previews(
                    patch_id TEXT PRIMARY KEY NOT NULL, turn_id TEXT NOT NULL, anchor INTEGER NOT NULL,
                    root TEXT NOT NULL, identity TEXT NOT NULL, binding TEXT NOT NULL, target TEXT NOT NULL,
                    sha256 TEXT NOT NULL CHECK(length(sha256)=64), generated INTEGER NOT NULL CHECK(generated IN (0,1))
                );
                CREATE INDEX idx_export_turn ON swarm_export_previews(turn_id);
                CREATE INDEX idx_export_identity ON swarm_export_previews(identity);",
            )
            .map_err(bad_upgrade)?;
            tx.execute(
                "INSERT INTO schema_migrations(version,name,applied_at_ms) VALUES (3,'v3_export_receipts',?1)",
                [now_ms()],
            )?;
            current = Some(3);
        }
        if current == Some(3) {
            tx.execute_batch(SCHEMA_V4_SQL).map_err(bad_upgrade)?;
            tx.execute(
                "INSERT INTO schema_migrations(version,name,applied_at_ms) VALUES (4,'v4_patch_review',?1)",
                [now_ms()],
            )?;
            current = Some(4);
        }
        if current == Some(4) {
            tx.execute_batch(SCHEMA_V5_SQL).map_err(bad_upgrade)?;
            tx.execute(
                "INSERT INTO schema_migrations(version,name,applied_at_ms) VALUES (5,'v5_fusion',?1)",
                [now_ms()],
            )?;
            current = Some(5);
        }
        match current {
            Some(SCHEMA_VERSION) => {
                let table_names: Vec<String> = {
                    let mut stmt = tx.prepare(
                        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                    )?;
                    let rows = stmt
                        .query_map([], |r| r.get::<_, String>(0))?
                        .collect::<Result<Vec<_>, _>>()?;
                    rows
                };
                if table_names.len() != 23 {
                    return Err(ApiError::new(
                        "SCHEMA_MISMATCH",
                        format!("期望 23 张业务及迁移表，实际为 {} 张。", table_names.len()),
                    ));
                }
                for table in &table_names {
                    let escaped = table.replace('"', "\"\"");
                    let mut fk_stmt =
                        tx.prepare(&format!("PRAGMA foreign_key_list(\"{escaped}\")"))?;
                    if fk_stmt.query([])?.next()?.is_some() {
                        return Err(ApiError::new(
                            "SCHEMA_MISMATCH",
                            format!("检测到未授权外键约束：{table}"),
                        ));
                    }
                }
                let integrity: String = tx.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
                if !integrity.eq_ignore_ascii_case("ok") {
                    return Err(ApiError::new(
                        "SCHEMA_MISMATCH",
                        format!("SQLite 完整性校验失败：{integrity}"),
                    ));
                }
                tx.execute_batch("CREATE INDEX IF NOT EXISTS idx_messages_group_time_seq
                    ON swarm_group_messages(group_id,created_at_ms DESC,seq DESC)")?;
                tx.prepare("SELECT patch_id,turn_id,anchor,root,identity,binding,target,sha256,generated FROM swarm_export_previews LIMIT 0")?;
                tx.prepare(
                    "SELECT binding,run_id,intent_json FROM swarm_artifact_intents LIMIT 0",
                )?;
                tx.prepare(
                    "SELECT id,apply_seq,review_digest,publish_granted FROM swarm_patch_applies LIMIT 0",
                )?;
                tx.prepare(
                    "SELECT id,revision,grant_epoch,config_json,restrictions_json,retired_ms,changed_ms FROM swarm_bots LIMIT 0",
                )?;
                tx.prepare(
                    "SELECT id,revision,prefs_json,active_build,updated_ms FROM swarm_settings LIMIT 0",
                )?;
                tx.prepare(
                    "SELECT id,actor,scope,op,intent,digest,state,target_id,result_json,updated_ms FROM swarm_ops LIMIT 0",
                )?;
                tx.prepare(
                    "SELECT id,owner,host_ref,title,project_id,seq,roster_sha,context_epoch FROM swarm_host_sessions LIMIT 0",
                )?;
                tx.prepare(
                    "SELECT id,actor_id,operation_id,session_id,kind,project_id,input_json,config_json,status,cancel_epoch,stop_id,revision,started_ms,updated_ms,finished_ms FROM swarm_direct_turns LIMIT 0",
                )?;
                tx.prepare(
                    "SELECT id,turn_id,dispatch_id,branch_key,root_run_id,parent_slot_id,epoch,current_run_id,cancel_epoch,phase,policy_json,recovery_json,updated_ms FROM swarm_slots LIMIT 0",
                )?;
                tx.prepare("SELECT src,kind,dst,epoch,payload_json FROM swarm_relations LIMIT 0")?;
                tx.prepare(
                    "SELECT run_id,slot_id,epoch,engine,bot_id,model_key,task_key,root_identity,tokens_reserved,phase FROM swarm_leases LIMIT 0",
                )?;
                tx.prepare(
                    "SELECT run_id,fusion_v5,handoff_revision,latest_handoff_json,last_activity_ms FROM swarm_turn_runs LIMIT 0",
                )?;
                tx.prepare(
                    "SELECT root_run_id,turn_id,session_id,project_id,started_ms,finished_ms,run_count,gc_state,cancel_epoch,stop_op_id FROM swarm_trees LIMIT 0",
                )?;
                tx.prepare(
                    "SELECT id,root_run_id,run_id,run_seq,kind,at_ms,payload_json FROM swarm_events LIMIT 0",
                )?;
                tx.prepare(
                    "SELECT id,run_id,turn_id,kind,relative_key,seal_sha,state,proof_json,updated_ms FROM swarm_assets LIMIT 0",
                )?;
                tx.commit()?;
                Ok(())
            }
            Some(v) if v > SCHEMA_VERSION => Err(ApiError::new(
                "SCHEMA_VERSION_UNSUPPORTED",
                format!("数据库版本 {v} 高于当前支持版本 {SCHEMA_VERSION}，拒绝写入。"),
            )),
            other => Err(ApiError::new(
                "SCHEMA_MISMATCH",
                format!("数据库迁移状态异常：{other:?}。"),
            )),
        }
    }

    pub fn sqlite_diagnostics(&self) -> ApiResult<(String, String, i64, i64)> {
        let version: String = self
            .conn
            .query_row("SELECT sqlite_version()", [], |r| r.get(0))?;
        let journal: String = self
            .conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
        let sync: i64 = self
            .conn
            .query_row("PRAGMA synchronous", [], |r| r.get(0))?;
        let fk: i64 = self
            .conn
            .query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
        Ok((version, journal, sync, fk))
    }

    pub fn record_audit(&mut self, entry: AuditEntry<'_>) -> ApiResult<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        insert_audit_tx(&tx, &entry)?;
        tx.commit()?;
        Ok(())
    }

    pub fn create_group(
        &mut self,
        request_id: &str,
        actor_id: &str,
        req: &CreateGroupReq,
        bots: &HashMap<String, BotEntry>,
    ) -> ApiResult<CreateGroupResp> {
        if req.workspace_ref.is_some() {
            let _ = self.record_audit(AuditEntry {
                actor_source: "desktop",
                actor_user: actor_id,
                request_id,
                action: "group.create",
                target_type: "group",
                target_id: None,
                outcome: "denied",
                error_code: Some("CAPABILITY_NOT_ENABLED"),
                summary: json!({"reason":"workspaceRef disabled in readonly slice"}),
            });
            return Err(ApiError::new(
                "CAPABILITY_NOT_ENABLED",
                "当前只读切片暂未开放工作区绑定。",
            ));
        }
        let name = req.name.trim();
        let name_len = utf16_len(name);
        if name_len == 0 || name_len > MAX_GROUP_NAME_UTF16 {
            return Err(ApiError::new(
                "INVALID_GROUP_NAME",
                "群名称去首尾空白后须为 1..80 UTF-16 单元。",
            ));
        }
        let Some(coord) = bots.get(&req.coordinator_bot_id) else {
            return Err(ApiError::new("INVALID_BOT", "群主 Bot 不存在。"));
        };
        if !coord.enabled {
            return Err(ApiError::new("INVALID_BOT", "群主 Bot 未启用。"));
        }
        if req.member_bot_ids.is_empty() || req.member_bot_ids.len() > MAX_GROUP_MEMBERS {
            return Err(ApiError::new("INVALID_MEMBERS", "专职成员数量须为 1..20。"));
        }
        let mut seen = BTreeSet::new();
        for member_id in &req.member_bot_ids {
            if member_id == &req.coordinator_bot_id {
                return Err(ApiError::new(
                    "INVALID_MEMBERS",
                    "群主不能同时列入专职成员。",
                ));
            }
            if !seen.insert(member_id.as_str()) {
                return Err(ApiError::new(
                    "INVALID_MEMBERS",
                    "专职成员存在重复 Bot ID。",
                ));
            }
            let Some(bot) = bots.get(member_id) else {
                return Err(ApiError::new(
                    "INVALID_BOT",
                    format!("成员 Bot 不存在：{member_id}"),
                ));
            };
            if !bot.enabled {
                return Err(ApiError::new(
                    "INVALID_BOT",
                    format!("成员 Bot 未启用：{member_id}"),
                ));
            }
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let active_count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM swarm_groups WHERE status='active'",
            [],
            |r| r.get(0),
        )?;
        if active_count >= MAX_ACTIVE_GROUPS {
            return Err(ApiError::new("GROUP_LIMIT", "活跃群数量已达上限 200。"));
        }
        let group_id = new_uuid();
        let now = now_ms();
        let default_mm = i64::from(req.default_multi_model_enabled.unwrap_or(false));
        tx.execute(
            "INSERT INTO swarm_groups(id,name,coordinator_bot_id,default_multi_model_enabled,status,revision,last_read_seq,created_at_ms,updated_at_ms)
             VALUES (?1,?2,?3,?4,'active',1,0,?5,?5)",
            params![group_id, name, req.coordinator_bot_id, default_mm, now],
        )?;
        for (idx, bot_id) in req.member_bot_ids.iter().enumerate() {
            tx.execute(
                "INSERT INTO swarm_group_members(group_id,bot_id,display_order,added_at_ms) VALUES (?1,?2,?3,?4)",
                params![group_id, bot_id, idx as i64, now],
            )?;
        }
        insert_audit_tx(
            &tx,
            &AuditEntry {
                actor_source: "desktop",
                actor_user: actor_id,
                request_id,
                action: "group.create",
                target_type: "group",
                target_id: Some(&group_id),
                outcome: "ok",
                error_code: None,
                summary: json!({"memberCount": req.member_bot_ids.len()}),
            },
        )?;
        tx.commit()?;

        Ok(CreateGroupResp {
            ok: true,
            group: GroupView {
                id: group_id,
                name: name.to_owned(),
                coordinator_bot_id: req.coordinator_bot_id.clone(),
                member_bot_ids: req.member_bot_ids.clone(),
                default_multi_model_enabled: default_mm == 1,
                status: "active".into(),
                last_read_seq: "0".into(),
                revision: "1".into(),
            },
        })
    }

    pub fn submit_turn(
        &mut self,
        request_id: &str,
        actor_id: &str,
        req: &SubmitTurnReq,
        bots: &HashMap<String, BotEntry>,
        allow_offline_stub: bool,
    ) -> ApiResult<SubmitOutcome> {
        self.submit_turn_impl(request_id, actor_id, req, bots, allow_offline_stub, None)
    }

    pub(crate) fn submit_turn_from(
        &mut self,
        request_id: &str,
        actor_id: &str,
        req: &SubmitTurnReq,
        bots: &HashMap<String, BotEntry>,
        allow_offline_stub: bool,
        source: MutationSource,
    ) -> ApiResult<SubmitOutcome> {
        self.submit_turn_impl(
            request_id,
            actor_id,
            req,
            bots,
            allow_offline_stub,
            Some(source),
        )
    }
    fn submit_turn_impl(
        &mut self,
        request_id: &str,
        actor_id: &str,
        req: &SubmitTurnReq,
        bots: &HashMap<String, BotEntry>,
        allow_offline_stub: bool,
        runtime_source: Option<MutationSource>,
    ) -> ApiResult<SubmitOutcome> {
        let source = runtime_source.unwrap_or(MutationSource::Desktop);
        let requested_comparison = req.comparison.as_ref().filter(|value| !value.is_null());
        let attachments = crate::attachments::parse(req.attachments.as_ref())?;
        if (!attachments.is_empty() && matches!(source, MutationSource::WebUi))
            || requested_comparison.is_some_and(|value| match value["mode"].as_str() {
                Some("offline") => !allow_offline_stub,
                Some("codex") => {
                    crate::agent::binary().is_none() || matches!(source, MutationSource::WebUi)
                }
                _ => true,
            })
        {
            let _ = self.record_audit(AuditEntry {
                actor_source: source.as_str(),
                actor_user: actor_id,
                request_id,
                action: "turn.submit",
                target_type: "group",
                target_id: Some(&req.group_id),
                outcome: "denied",
                error_code: Some("CAPABILITY_NOT_ENABLED"),
                summary: json!({"reason":"非桌面附件、真实模型对比或未启用的离线对比"}),
            });
            return Err(ApiError::new(
                "CAPABILITY_NOT_ENABLED",
                "附件与对比仅支持本机；须显式启用对应执行引擎。",
            ));
        }
        let comparison = requested_comparison
            .map(comparison::Comparison::parse)
            .transpose()?;
        let client_msg_id = req.client_message_id.trim();
        if client_msg_id.is_empty()
            || client_msg_id.len() > 128
            || client_msg_id != req.client_message_id
        {
            return Err(ApiError::new(
                "INVALID_CLIENT_MESSAGE_ID",
                "clientMessageId 须为 1..128 个有效字符且不含首尾空白。",
            ));
        }
        if utf16_len(&req.text) > MAX_TEXT_UTF16 {
            return Err(ApiError::new(
                "MESSAGE_TOO_LONG",
                "消息正文超过 32768 UTF-16 单元上限。",
            ));
        }
        if req.text.trim().is_empty() && attachments.is_empty() {
            return Err(ApiError::new(
                "EMPTY_MESSAGE",
                "消息正文和附件至少需要一项。",
            ));
        }

        let explicit_mentions = req.mentions.clone().unwrap_or_default();
        if explicit_mentions.len() > MAX_GROUP_MEMBERS {
            return Err(ApiError::new(
                "INVALID_MENTION",
                "点名成员数量超过上限 20。",
            ));
        }
        let mut norm_mentions = explicit_mentions.clone();
        norm_mentions.sort();
        norm_mentions.dedup();
        let mut canonical_input = json!({
            "groupId": req.group_id,
            "text": req.text,
            "mentions": norm_mentions,
        });
        if let Some(comparison) = &comparison {
            canonical_input["comparison"] = json!(comparison);
        }
        if let MutationSource::DesktopFiles(revision) = source {
            canonical_input["artifactRevision"] = json!(revision.to_string());
        }
        if let MutationSource::Workspace(revision, scope) = source {
            canonical_input["workspaceApproval"] = json!([revision.to_string(), scope]);
        }
        if !attachments.is_empty() {
            canonical_input["attachments"] = json!(&attachments);
        }
        let request_sha = sha256_hex(canonical_input.to_string().as_bytes());

        // Check idempotency BEFORE mutable group/bot config checks per API §3.1.
        if let Some(existing) = self.find_existing_turn(&req.group_id, actor_id, client_msg_id)? {
            if existing.request_sha256 == request_sha {
                return Ok(SubmitOutcome {
                    response: SubmitTurnResp {
                        ok: true,
                        accepted: true,
                        deduplicated: true,
                        turn_id: existing.id,
                        status: existing.status,
                        trigger_mode: existing.trigger_mode,
                        user_message_seq: existing.user_message_seq.to_string(),
                        revision: existing.revision.to_string(),
                    },
                    queued_dispatch_ids: Vec::new(),
                });
            }
            let _ = self.record_audit(AuditEntry {
                actor_source: source.as_str(),
                actor_user: actor_id,
                request_id,
                action: "turn.submit",
                target_type: "turn",
                target_id: Some(&existing.id),
                outcome: "denied",
                error_code: Some("IDEMPOTENCY_CONFLICT"),
                summary: json!({"groupId": req.group_id}),
            });
            return Err(ApiError::new(
                "IDEMPOTENCY_CONFLICT",
                "该请求编号已用于不同的消息。",
            ));
        }

        let group = match load_active_group(&self.conn, &req.group_id)? {
            Some(g) => g,
            None => {
                let _ = self.record_audit(AuditEntry {
                    actor_source: source.as_str(),
                    actor_user: actor_id,
                    request_id,
                    action: "turn.submit",
                    target_type: "group",
                    target_id: Some(&req.group_id),
                    outcome: "denied",
                    error_code: Some("NOT_FOUND"),
                    summary: json!({}),
                });
                return Err(ApiError::new("NOT_FOUND", "群组不存在或已删除。"));
            }
        };

        let member_set: BTreeSet<&str> = group.member_bot_ids.iter().map(String::as_str).collect();
        let mut ordered_mentions: Vec<String> = Vec::new();
        let mut seen_mentions: BTreeSet<String> = BTreeSet::new();

        for m in &explicit_mentions {
            if m == &group.coordinator_bot_id {
                continue;
            }
            if !member_set.contains(m.as_str()) {
                return Err(ApiError::new(
                    "INVALID_MENTION",
                    format!("点名目标不是本群专职成员：{m}"),
                ));
            }
            let Some(bot) = bots.get(m) else {
                return Err(ApiError::new(
                    "INVALID_MENTION",
                    format!("点名 Bot 不存在：{m}"),
                ));
            };
            if !bot.enabled {
                return Err(ApiError::new(
                    "INVALID_MENTION",
                    format!("点名 Bot 已停用：{m}"),
                ));
            }
            if seen_mentions.insert(m.clone()) {
                ordered_mentions.push(m.clone());
            }
        }

        for token in parse_free_text_mentions(&req.text) {
            if member_set.contains(token.as_str()) {
                if let Some(bot) = bots.get(&token) {
                    if bot.enabled && seen_mentions.insert(bot.id.clone()) {
                        ordered_mentions.push(bot.id.clone());
                    }
                }
                continue;
            }
            let matched: Vec<&BotEntry> = group
                .member_bot_ids
                .iter()
                .filter_map(|id| bots.get(id))
                .filter(|b| b.enabled && b.name == token)
                .collect();
            if matched.len() > 1 {
                return Err(ApiError::new(
                    "AMBIGUOUS_MENTION",
                    format!("群内存在同名成员 @{token}，请显式指定成员 ID。"),
                ));
            }
            if let Some(bot) = matched.first() {
                if seen_mentions.insert(bot.id.clone()) {
                    ordered_mentions.push(bot.id.clone());
                }
            }
        }

        let (trigger_mode, phase, target_bots) = if !ordered_mentions.is_empty() {
            ("mention", "member", ordered_mentions.clone())
        } else {
            let Some(coord) = bots.get(&group.coordinator_bot_id) else {
                return Err(ApiError::new("POLICY_REVOKED", "群主 Bot 配置缺失。"));
            };
            if !coord.enabled {
                return Err(ApiError::new("POLICY_REVOKED", "群主 Bot 已停用。"));
            }
            (
                "coordinator",
                "planner",
                vec![group.coordinator_bot_id.clone()],
            )
        };

        if let Some(comparison) = &comparison {
            let target = comparison.bot_id();
            if !member_set.contains(target)
                || (phase == "member" && !ordered_mentions.iter().any(|id| id == target))
                || check_live_bot_execution_policy(bots, target, allow_offline_stub).is_err()
            {
                return Err(comparison::invalid(
                    "对比目标必须是本轮点名或群主可派工的可用专职 Bot。",
                ));
            }
        }
        let dispatches: Vec<_> = target_bots
            .iter()
            .flat_map(|bot| {
                comparison::task(bot, None, comparison.as_ref().filter(|_| phase == "member"))
            })
            .collect();
        let capacity_targets: Vec<_> = dispatches
            .iter()
            .map(|dispatch| dispatch.bot_id.to_owned())
            .collect();

        for bot_id in &target_bots {
            if let Err((code, msg)) =
                check_live_bot_execution_policy(bots, bot_id, allow_offline_stub)
            {
                let agent = bots
                    .get(bot_id)
                    .map(|b| b.agent.as_str())
                    .unwrap_or("missing");
                let _ = self.record_audit(AuditEntry {
                    actor_source: source.as_str(),
                    actor_user: actor_id,
                    request_id,
                    action: "turn.submit",
                    target_type: "group",
                    target_id: Some(&req.group_id),
                    outcome: "denied",
                    error_code: Some(code),
                    summary: json!({"botId": bot_id, "agent": agent}),
                });
                return Err(ApiError::new(code, msg));
            }
        }

        let frozen_bots: Vec<&BotEntry> =
            target_bots.iter().filter_map(|id| bots.get(id)).collect();
        let real = frozen_bots.iter().any(|b| b.agent == "codex");
        if (real
            && matches!(
                source,
                MutationSource::WebUi | MutationSource::DesktopFiles(_)
            ))
            || (!real
                && (matches!(source, MutationSource::Workspace(..))
                    || matches!(comparison, Some(comparison::Comparison::Codex { .. }))))
        {
            return Err(ApiError::new(
                "EXECUTION_GUARD_UNAVAILABLE",
                "该入口与引擎不匹配。真实工作区修改须单独确认。",
            ));
        }
        let peers = if phase == "planner" {
            peer_list(&self.data_dir, &group.coordinator_bot_id)?
        } else {
            Vec::new()
        };
        let member_bots: Vec<_> = group
            .member_bot_ids
            .iter()
            .filter(|id| peers.is_empty() || peers.contains(id))
            .filter(|id| check_live_bot_execution_policy(bots, id, allow_offline_stub).is_ok())
            .filter_map(|id| bots.get(id))
            .filter(|b| (b.agent == "codex") == real)
            .collect();
        let team = if real {
            Some(live::freeze(
                &self.data_dir,
                frozen_bots.iter().chain(&member_bots).copied(),
                comparison.as_ref(),
            )?)
        } else {
            None
        };
        let grant = if let MutationSource::DesktopFiles(revision)
        | MutationSource::Workspace(revision, _) = source
        {
            let writers: Vec<_> = member_bots
                .iter()
                .filter(|b| phase == "planner" || target_bots.contains(&b.id))
                .map(|b| b.id.clone())
                .collect();
            let mut grant = artifacts::authorize(
                &self.conn,
                &self.data_dir,
                &req.group_id,
                revision.to_string(),
                writers,
            )?;
            if let MutationSource::Workspace(_, scope) = source {
                grant.set_scope(scope)?
            }
            Some(grant)
        } else {
            None
        };
        let config_snapshot = json!({
            "artifacts":grant,
            "v": 1,
            "mode": if real {crate::agent::MODE}else{"readonly_offline_stub"},
            "team":team,
            "coordinatorBotId": group.coordinator_bot_id,
            "targetBots": frozen_bots,
            "memberBots": member_bots,
            "recoveryPolicy": recovery::freeze_policy(&self.data_dir, &member_bots)?,
        });
        let input_snapshot = json!({
            "v": 1,
            "text": req.text,
            "mentions": ordered_mentions,
            "comparison": comparison,
            "attachments": &attachments,
        });

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let dup: Option<(String, String, String, String, i64)> = tx
            .query_row(
                "SELECT id, request_sha256, status, trigger_mode, user_message_seq
                 FROM swarm_group_turns WHERE group_id=?1 AND actor_id=?2 AND client_message_id=?3",
                params![req.group_id, actor_id, client_msg_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        if let Some((existing_id, existing_sha, status, existing_mode, user_seq)) = dup {
            let revision: i64 = tx.query_row(
                "SELECT revision FROM swarm_groups WHERE id=?1",
                [&req.group_id],
                |r| r.get(0),
            )?;
            tx.commit()?;
            if existing_sha == request_sha {
                return Ok(SubmitOutcome {
                    response: SubmitTurnResp {
                        ok: true,
                        accepted: true,
                        deduplicated: true,
                        turn_id: existing_id,
                        status,
                        trigger_mode: existing_mode,
                        user_message_seq: user_seq.to_string(),
                        revision: revision.to_string(),
                    },
                    queued_dispatch_ids: Vec::new(),
                });
            }
            return Err(ApiError::new(
                "IDEMPOTENCY_CONFLICT",
                "该请求编号已用于不同的消息。",
            ));
        }

        for item in &attachments {
            if let crate::attachments::Attachment::WorkspacePath {
                workspace_revision: Some(revision),
                ..
            } = item
            {
                groups::validate_attachment_scope(&tx, &req.group_id, revision)?;
            }
        }
        let conflict_targets = if phase == "member" {
            target_bots.clone()
        } else {
            comparison
                .iter()
                .map(|comparison| comparison.bot_id().to_owned())
                .collect()
        };
        comparison::check_conflicts(&tx, None, &conflict_targets, comparison.as_ref())?;
        if runtime_source.is_some()
            || self
                .data_dir
                .join("settings.json")
                .try_exists()
                .unwrap_or(true)
            || comparison.is_some()
        {
            if let Err(err) = settings::check_submit(&self.data_dir)
                .and_then(|_| settings::check_capacity(&tx, &self.data_dir, &capacity_targets))
            {
                insert_audit_tx(
                    &tx,
                    &AuditEntry {
                        actor_source: source.as_str(),
                        actor_user: actor_id,
                        request_id,
                        action: "turn.submit",
                        target_type: "group",
                        target_id: Some(&req.group_id),
                        outcome: "denied",
                        error_code: Some(err.code),
                        summary: json!({}),
                    },
                )?;
                tx.commit()?;
                return Err(err);
            }
            let active: i64 = tx.query_row(
                "SELECT COUNT(*) FROM swarm_group_turns WHERE group_id=?1 AND status IN
                ('pending','planning','running','verifying','recovering','waiting_user','stopping')",
                [&req.group_id], |r| r.get(0),
            )?;
            if active >= MAX_GROUP_ACTIVE_TURNS || !has_queue_capacity(&tx, dispatches.len())? {
                insert_audit_tx(
                    &tx,
                    &AuditEntry {
                        actor_source: source.as_str(),
                        actor_user: actor_id,
                        request_id,
                        action: "turn.submit",
                        target_type: "group",
                        target_id: Some(&req.group_id),
                        outcome: "denied",
                        error_code: Some("BUSY"),
                        summary: json!({}),
                    },
                )?;
                tx.commit()?;
                return Err(ApiError::new(
                    "BUSY",
                    "未收口轮次或待派发任务已达上限，请稍后重试。",
                ));
            }
        }

        let now = now_ms();
        let turn_id = new_uuid();
        crate::attachments::bind_turn_attachments(&tx, &turn_id, Some(&req.group_id), &attachments)?;
        let execution_id = new_uuid();
        let user_msg_id = new_uuid();
        tx.execute(
            "INSERT INTO swarm_group_messages(id,group_id,turn_id,sender_type,sender_name,msg_kind,content_md,mentions_json,attachments_json,created_at_ms)
             VALUES (?1,?2,?3,'user','所有者','chat',?4,?5,?6,?7)",
            params![
                user_msg_id,
                req.group_id,
                turn_id,
                req.text,
                json!(ordered_mentions).to_string(),
                json!(attachments).to_string(),
                now
            ],
        )?;
        let user_seq = tx.last_insert_rowid();

        tx.execute(
            "INSERT INTO swarm_group_turns(id,group_id,execution_id,actor_id,client_message_id,request_sha256,source,trigger_mode,input_snapshot_json,config_snapshot_json,user_message_seq,status,cancel_epoch,started_at_ms,updated_at_ms)
             VALUES (?1,?2,?3,?4,?5,?6,?12,?7,?8,?9,?10,'pending',0,?11,?11)",
            params![
                turn_id,
                req.group_id,
                execution_id,
                actor_id,
                client_msg_id,
                request_sha,
                trigger_mode,
                input_snapshot.to_string(),
                config_snapshot.to_string(),
                user_seq,
                now,
                source.as_str()
            ],
        )?;

        let mut dispatch_ids = Vec::with_capacity(dispatches.len());
        for (order, dispatch) in dispatches.iter().enumerate() {
            let dispatch_id = new_uuid();
            tx.execute(
                "INSERT INTO swarm_turn_dispatches(id,turn_id,plan_order,phase,root_bot_id,model_key,dispatch_state,observed_epoch,updated_at_ms)
                 VALUES (?1,?2,?3,?4,?5,?6,'queued',0,?7)",
                params![dispatch_id, turn_id, order, phase, dispatch.bot_id, dispatch.model_key, now],
            )?;
            dispatch_ids.push(dispatch_id);
        }

        let revision = bump_group_revision_tx(&tx, &req.group_id, now)?;
        insert_audit_tx(
            &tx,
            &AuditEntry {
                actor_source: source.as_str(),
                actor_user: actor_id,
                request_id,
                action: "turn.submit",
                target_type: "turn",
                target_id: Some(&turn_id),
                outcome: "accepted",
                error_code: None,
                summary: json!({"groupId": req.group_id, "triggerMode": trigger_mode, "dispatchCount": dispatch_ids.len()}),
            },
        )?;
        tx.commit()?;

        Ok(SubmitOutcome {
            response: SubmitTurnResp {
                ok: true,
                accepted: true,
                deduplicated: false,
                turn_id,
                status: "pending".into(),
                trigger_mode: trigger_mode.into(),
                user_message_seq: user_seq.to_string(),
                revision: revision.to_string(),
            },
            queued_dispatch_ids: dispatch_ids,
        })
    }

    fn find_existing_turn(
        &self,
        group_id: &str,
        actor_id: &str,
        client_message_id: &str,
    ) -> ApiResult<Option<ExistingTurnRow>> {
        self.conn
            .query_row(
                "SELECT t.id, t.request_sha256, t.status, t.trigger_mode, t.user_message_seq, g.revision
                 FROM swarm_group_turns t
                 JOIN swarm_groups g ON g.id = t.group_id
                 WHERE t.group_id=?1 AND t.actor_id=?2 AND t.client_message_id=?3",
                params![group_id, actor_id, client_message_id],
                |r| {
                    Ok(ExistingTurnRow {
                        id: r.get(0)?,
                        request_sha256: r.get(1)?,
                        status: r.get(2)?,
                        trigger_mode: r.get(3)?,
                        user_message_seq: r.get(4)?,
                        revision: r.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(ApiError::from)
    }

    pub fn claim_dispatch(&mut self, dispatch_id: &str) -> ApiResult<Option<ClaimedRun>> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = now_ms();
        let parent = recovery::queued_parent(&tx, dispatch_id)?;
        if parent.as_ref().is_some_and(|p| {
            p.receipt.reason_code == crate::agent::RETRY
                && p.receipt
                    .finished_at_ms
                    .saturating_add(recovery::BACKOFF_MS)
                    > now
        }) {
            return Ok(None);
        }
        let changed = tx.execute(
            "UPDATE swarm_turn_dispatches
             SET dispatch_state='starting', updated_at_ms=?2
             WHERE id=?1
               AND dispatch_state='queued'
               AND (receipt_id=?3 OR (receipt_id IS NULL AND NOT EXISTS (
                 SELECT 1 FROM swarm_turn_runs r
                 WHERE r.turn_id = swarm_turn_dispatches.turn_id
                   AND r.dispatch_id = swarm_turn_dispatches.id
               )))
               AND EXISTS (
                 SELECT 1 FROM swarm_group_turns t
                 JOIN swarm_groups g ON g.id = t.group_id
                 WHERE t.id = swarm_turn_dispatches.turn_id
                   AND g.status = 'active'
                   AND t.cancel_epoch = swarm_turn_dispatches.observed_epoch
                   AND t.stop_id IS NULL
                   AND t.status IN ('pending','planning','running')
               )",
            params![dispatch_id, now, parent.as_ref().map(|r| &r.run_id)],
        )?;
        if changed == 0 {
            tx.commit()?;
            return Ok(None);
        }
        let (group_id, turn_id, execution_id, bot_id, admitted_epoch, phase, plan_item_id): (
            String,
            String,
            String,
            String,
            i64,
            String,
            Option<String>,
        ) = tx.query_row(
            "SELECT t.group_id, d.turn_id, t.execution_id, d.root_bot_id, d.observed_epoch, d.phase, d.plan_item_id
             FROM swarm_turn_dispatches d
             JOIN swarm_group_turns t ON t.id = d.turn_id
             WHERE d.id=?1",
            [dispatch_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )?;
        let run_id = new_uuid();
        let root_run_id = parent
            .as_ref()
            .map_or_else(|| run_id.clone(), |r| r.root_run_id.clone());
        let slot_epoch = parent.as_ref().map_or(1, |r| r.slot_epoch + 1);
        let branch_key = match phase.as_str() {
            "planner" => "lead:planner".to_owned(),
            "summary" => "lead:summary".to_owned(),
            _ => match plan_item_id {
                Some(ref item) if !item.is_empty() => format!("m:{item}"),
                _ => format!("m:{dispatch_id}"),
            },
        };
        tx.execute(
            "INSERT INTO swarm_trees(root_run_id,turn_id,session_id,project_id,started_ms,finished_ms,run_count,gc_state,cancel_epoch)
             VALUES (?1,?2,NULL,'__unattributed__',?3,NULL,0,'active',?4)
             ON CONFLICT(root_run_id) DO NOTHING",
            params![root_run_id, turn_id, now, admitted_epoch],
        )?;
        tx.execute(
            "UPDATE swarm_trees SET run_count = run_count + 1 WHERE root_run_id = ?1",
            [&root_run_id],
        )?;
        tx.execute(
            "INSERT INTO swarm_slots(id,turn_id,dispatch_id,branch_key,root_run_id,parent_slot_id,epoch,current_run_id,cancel_epoch,phase,policy_json,recovery_json,updated_ms)
             VALUES (?1,?2,?1,?3,?4,NULL,?5,?6,?7,'active','{}','{\"maxEpochs\":4}',?8)
             ON CONFLICT(id) DO UPDATE SET
               epoch=excluded.epoch,
               current_run_id=excluded.current_run_id,
               phase='active',
               updated_ms=excluded.updated_ms",
            params![
                dispatch_id,
                turn_id,
                branch_key,
                root_run_id,
                slot_epoch,
                run_id,
                admitted_epoch,
                now
            ],
        )?;
        tx.execute(
            "INSERT INTO swarm_turn_runs(run_id,turn_id,dispatch_id,root_run_id,parent_run_id,slot_id,slot_epoch,bot_id,admitted_epoch,through_source_seq,fusion_v5,handoff_revision,last_activity_ms,created_at_ms)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,0,1,0,?10,?10)",
            params![
                run_id,
                turn_id,
                dispatch_id,
                root_run_id,
                parent.as_ref().map(|r| &r.run_id),
                dispatch_id,
                slot_epoch,
                bot_id,
                admitted_epoch,
                now
            ],
        )?;
        tx.commit()?;
        Ok(Some(ClaimedRun {
            group_id,
            turn_id,
            execution_id,
            dispatch_id: dispatch_id.to_owned(),
            run_id,
            bot_id,
            admitted_epoch,
        }))
    }

    pub(crate) fn offline_work(&self, claimed: &ClaimedRun, allow_stub: bool) -> ApiResult<Work> {
        type WorkRow = (
            String,
            usize,
            Option<String>,
            Option<String>,
            String,
            String,
            Option<String>,
            String,
        );
        let (phase, order, item_id, key, raw_input, raw_config, published_plan, original_bot): WorkRow = self.conn.query_row(
            "SELECT d.phase, d.plan_order, d.plan_item_id, d.model_key, t.input_snapshot_json,
                    t.config_snapshot_json, t.plan_json, root.bot_id
             FROM swarm_turn_dispatches d JOIN swarm_group_turns t ON t.id=d.turn_id
             JOIN swarm_turn_runs run ON run.dispatch_id=d.id AND run.turn_id=t.id
             JOIN swarm_turn_runs root ON root.run_id=run.root_run_id AND root.dispatch_id=d.id AND root.turn_id=t.id
             WHERE d.id=?1 AND d.turn_id=?2 AND run.run_id=?3 AND run.bot_id=?4",
            params![claimed.dispatch_id, claimed.turn_id,claimed.run_id,claimed.bot_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?,r.get(7)?)),
        )?;
        if phase == "summary" {
            return Ok(Work::Summary {
                outcomes: member_outcomes(&self.conn, &claimed.turn_id)?,
            });
        }
        let input: Value = snapshot_json(&raw_input)?;
        let comparison = comparison::frozen(&input)?;
        if comparison.is_some() && !allow_stub {
            return Err(ApiError::new("CAPABILITY_NOT_ENABLED", "离线对比未启用。"));
        }
        let text = input["text"]
            .as_str()
            .ok_or_else(|| ApiError::new("STORAGE_UNAVAILABLE", "缺少已受理正文。"))?
            .to_owned();
        let attachments = crate::attachments::parse(input.get("attachments"))?;
        if phase == "planner" {
            let config: FrozenBots = snapshot_json(&raw_config)?;
            let live_bots = load_bots(&self.data_dir)?;
            let member_ids = config
                .member_bots
                .into_iter()
                .filter(|bot| {
                    check_live_bot_execution_policy(&live_bots, &bot.id, allow_stub).is_ok()
                })
                .map(|bot| bot.id)
                .collect();
            return Ok(Work::Planner {
                text,
                member_ids,
                comparison_bot_id: comparison.map(|c| c.bot_id().to_owned()),
                attachment_text: crate::attachments::task_text("", &attachments),
            });
        }
        // A replacement inherits the original slot's task, never its own comparison strategy.
        if key.is_some() && original_bot != claimed.bot_id {
            return Err(comparison::invalid("对比分支不可替换成员。"));
        }
        let strategy = comparison::strategy(comparison.as_ref(), &original_bot, key.as_deref())?;
        let order = if let Some(item_id) = item_id {
            let binding_error =
                || ApiError::new("PLAN_INVALID", "该成员运行未绑定本轮公开计划中的授权任务。");
            let Some(Plan::Assign {
                items,
                comparison_plan_item_id,
                ..
            }) = published_plan.as_deref().and_then(Plan::parse)
            else {
                return Err(binding_error());
            };
            if !comparison::plan_binds(
                comparison.as_ref(),
                comparison_plan_item_id.as_deref(),
                &items,
            ) {
                return Err(binding_error());
            }
            let original_id = match &key {
                Some(key) => item_id
                    .strip_suffix(&format!(":{key}"))
                    .ok_or_else(binding_error)?,
                None => &item_id,
            };
            let (index, item) = items
                .iter()
                .enumerate()
                .find(|(_, item)| item.item_id == original_id)
                .ok_or_else(binding_error)?;
            if !offline::matches_task(index, strategy.is_some(), &item.task)
                || (strategy.is_some() && comparison_plan_item_id.as_deref() != Some(original_id))
            {
                return Err(binding_error());
            }
            let config: FrozenBots = snapshot_json(&raw_config)?;
            comparison::authorize_peer(
                true,
                item.bot_id == original_bot
                    && config.member_bots.iter().any(|bot| bot.id == item.bot_id),
                0,
                item,
            )?;
            index
        } else if comparison.is_some() {
            if published_plan.is_some() {
                return Err(comparison::invalid("公开计划中的对比派发缺少计划项。"));
            }
            input["mentions"]
                .as_array()
                .and_then(|mentions| mentions.iter().position(|id| id == &original_bot))
                .ok_or_else(|| comparison::invalid("对比分支未绑定冻结点名任务。"))?
        } else {
            order
        };
        Ok(Work::Member {
            text: crate::attachments::task_text(&text, &attachments),
            order,
            strategy,
        })
    }

    pub fn register_supervisor(
        &mut self,
        claimed: &ClaimedRun,
        record: &ProcessIdentityRecord,
    ) -> ApiResult<()> {
        let json = serde_json::to_string(record).map_err(|e| {
            ApiError::new("STORAGE_UNAVAILABLE", format!("序列化监管身份失败：{e}"))
        })?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE swarm_turn_runs
             SET process_identity_json=?2
             WHERE run_id=?1
               AND process_identity_json IS NULL
               AND terminal_receipt_json IS NULL
               AND EXISTS (
                 SELECT 1 FROM swarm_turn_dispatches d
                 WHERE d.id = swarm_turn_runs.dispatch_id AND d.dispatch_state='starting'
               )",
            params![claimed.run_id, json],
        )?;
        if changed != 1 {
            return Err(ApiError::new("STATE_CONFLICT", "无法登记监管进程身份。"));
        }
        tx.commit()?;
        Ok(())
    }

    pub fn check_permit_fence(
        &self,
        claimed: &ClaimedRun,
        expected_guard: &ProcIdentity,
        expected_boot_id: &str,
        allow_offline_stub: bool,
    ) -> ApiResult<bool> {
        let Ok(bots) = load_bots(&self.data_dir) else {
            return Ok(false);
        };
        if check_live_bot_execution_policy(&bots, &claimed.bot_id, allow_offline_stub).is_err() {
            return Ok(false);
        }
        let row: Option<(String, Option<String>, String)> = self
            .conn
            .query_row(
                "SELECT d.dispatch_state, r.process_identity_json, d.phase
                 FROM swarm_turn_runs r
                 JOIN swarm_turn_dispatches d ON d.id = r.dispatch_id
                 JOIN swarm_group_turns t ON t.id = r.turn_id
                 JOIN swarm_groups g ON g.id = t.group_id
                 WHERE r.run_id=?1
                   AND g.status='active'
                   AND d.root_bot_id=r.bot_id
                   AND r.admitted_epoch=?2
                   AND t.cancel_epoch=?2
                   AND t.stop_id IS NULL
                   AND t.status IN ('pending','planning','running')
                   AND r.terminal_receipt_json IS NULL",
                params![claimed.run_id, claimed.admitted_epoch],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((state, Some(ident_json), phase)) = row else {
            return Ok(false);
        };
        if state != "starting"
            || (phase == "member"
                && self.is_live(claimed)?
                && !live::member_permitted(
                    &self.conn,
                    &self.data_dir,
                    &claimed.dispatch_id,
                    &claimed.bot_id,
                )?)
            || !frozen_role(
                &self.data_dir,
                &self.conn,
                &claimed.turn_id,
                &phase,
                &claimed.bot_id,
            )?
        {
            return Ok(false);
        }
        let Ok(parsed) = serde_json::from_str::<ProcessIdentityRecord>(&ident_json) else {
            return Ok(false);
        };
        Ok(parsed.stage == "registered"
            && parsed.owner_boot_id == expected_boot_id
            && &parsed.guard == expected_guard
            && recovery::replacement_permitted(
                &self.conn,
                &self.data_dir,
                claimed,
                &bots,
                allow_offline_stub
            )?)
    }

    pub fn commit_start_accepted(
        &mut self,
        claimed: &ClaimedRun,
        accepted_record: &ProcessIdentityRecord,
    ) -> ApiResult<bool> {
        let json = serde_json::to_string(accepted_record).map_err(|e| {
            ApiError::new("STORAGE_UNAVAILABLE", format!("序列化启动身份失败：{e}"))
        })?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = now_ms();
        let changed = tx.execute(
            "UPDATE swarm_turn_dispatches
             SET dispatch_state='accepted', receipt_id=?2, updated_at_ms=?3
             WHERE id=?1
               AND dispatch_state='starting'
               AND EXISTS (SELECT 1 FROM swarm_turn_runs r WHERE r.run_id=?2
                   AND r.turn_id=swarm_turn_dispatches.turn_id AND r.dispatch_id=?1
                   AND r.admitted_epoch=?4 AND r.bot_id=swarm_turn_dispatches.root_bot_id
                   AND r.terminal_receipt_json IS NULL)
               AND EXISTS (
                 SELECT 1 FROM swarm_group_turns t
                 WHERE t.id = swarm_turn_dispatches.turn_id
                   AND t.cancel_epoch=?4
                   AND t.stop_id IS NULL
                   AND t.status IN ('pending','planning','running')
               )",
            params![
                claimed.dispatch_id,
                claimed.run_id,
                now,
                claimed.admitted_epoch
            ],
        )?;
        if changed != 1 {
            tx.commit()?;
            return Ok(false);
        }
        tx.execute(
            "UPDATE swarm_turn_runs SET process_identity_json=?2 WHERE run_id=?1",
            params![claimed.run_id, json],
        )?;
        tx.execute(
            "UPDATE swarm_group_turns
             SET status=CASE WHEN (SELECT phase FROM swarm_turn_dispatches WHERE id=?3)='planner'
                             THEN 'planning' ELSE 'running' END, updated_at_ms=?2
             WHERE id=?1 AND status='pending'",
            params![claimed.turn_id, now, claimed.dispatch_id],
        )?;
        upsert_progress_message_tx(
            &tx,
            &claimed.group_id,
            &claimed.turn_id,
            &claimed.run_id,
            &claimed.bot_id,
            "已获启动许可，正在执行。",
            now,
        )?;
        bump_group_revision_tx(&tx, &claimed.group_id, now)?;
        tx.commit()?;
        Ok(true)
    }

    pub fn commit_run_completed(
        &mut self,
        claimed: &ClaimedRun,
        receipt: &RunReceipt,
        drain: &DrainReceipt,
    ) -> ApiResult<bool> {
        self.commit_dispatch_result(claimed, receipt, drain, receipt.summary.as_deref(), false)
            .map(|result| result.is_some())
    }

    pub(crate) fn commit_dispatch_result(
        &mut self,
        claimed: &ClaimedRun,
        receipt: &RunReceipt,
        drain: &DrainReceipt,
        output: Option<&str>,
        allow_offline_stub: bool,
    ) -> ApiResult<Option<Vec<String>>> {
        let drain_json = serde_json::to_string(drain).map_err(|e| {
            ApiError::new("STORAGE_UNAVAILABLE", format!("序列化出清回执失败：{e}"))
        })?;
        if receipt.v != PROTOCOL_VERSION
            || drain.v != PROTOCOL_VERSION
            || receipt.run_id != claimed.run_id
            || drain.run_id != claimed.run_id
            || receipt.execution_id != claimed.execution_id
            || drain.execution_id != claimed.execution_id
            || receipt.dispatch_id != claimed.dispatch_id
            || receipt.attempt_epoch != claimed.admitted_epoch
            || drain.attempt_epoch != claimed.admitted_epoch
            || drain.stop_id.is_some()
            || !matches!(receipt.status.as_str(), "completed" | "failed")
            || drain.verdict != "tree_exited"
        {
            return Err(ApiError::new("STATE_CONFLICT", "运行与出清回执不匹配。"));
        }
        let live_bots = if allow_offline_stub || crate::agent::binary().is_some() {
            load_bots(&self.data_dir).ok()
        } else {
            None
        };
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = now_ms();
        if recovery::retryable(&receipt.reason_code) {
            recovery::verify_receipt(
                &tx,
                &self.data_dir,
                claimed,
                receipt,
                drain,
                allow_offline_stub,
            )?;
        }
        let changed = tx.execute(
            "UPDATE swarm_turn_dispatches
             SET dispatch_state='settled', updated_at_ms=?2
             WHERE id=?1 AND turn_id=?5 AND receipt_id=?4 AND observed_epoch=?3
               AND dispatch_state='accepted'
               AND EXISTS (
                 SELECT 1 FROM swarm_group_turns t
                 WHERE t.id=swarm_turn_dispatches.turn_id AND t.execution_id=?6
                   AND t.cancel_epoch=?3
                   AND t.stop_id IS NULL
                   AND t.status IN ('pending','planning','running')
               )",
            params![
                claimed.dispatch_id,
                now,
                claimed.admitted_epoch,
                claimed.run_id,
                claimed.turn_id,
                claimed.execution_id
            ],
        )?;
        if changed != 1 {
            return Ok(None);
        }
        artifacts::finish_evidence(&tx, claimed, receipt)?;
        tx.execute(
            "DELETE FROM swarm_artifact_intents WHERE run_id=?1",
            params![claimed.run_id],
        )?;
        let receipt_json = serde_json::to_string(receipt).map_err(|e| {
            ApiError::new("STORAGE_UNAVAILABLE", format!("序列化终态回执失败：{e}"))
        })?;
        let updated = tx.execute(
            "UPDATE swarm_turn_runs
             SET terminal_receipt_json=?2, drain_receipt_json=?3, through_source_seq=through_source_seq+1
             WHERE run_id=?1 AND terminal_receipt_json IS NULL",
            params![claimed.run_id, receipt_json, drain_json],
        )?;
        if updated != 1 {
            return Err(ApiError::new(
                "STATE_CONFLICT",
                "运行回执已写入或无法关联。",
            ));
        }
        let (phase, trigger_mode): (String, String) = tx.query_row(
            "SELECT d.phase, t.trigger_mode FROM swarm_turn_dispatches d
             JOIN swarm_group_turns t ON t.id=d.turn_id WHERE d.id=?1",
            [&claimed.dispatch_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let real:bool=tx.query_row("SELECT COALESCE(json_extract(config_snapshot_json,'$.mode')=?2,0) FROM swarm_group_turns WHERE id=?1",params![claimed.turn_id,crate::agent::MODE],|r|r.get(0))?;
        let succeeded = receipt.status == "completed";
        let card = match (phase.as_str(), succeeded) {
            (_, false) => receipt.summary.as_deref().unwrap_or("任务已失败。"),
            ("planner", true) if real => "群主规划已返回。",
            ("summary", true) if real => "群主汇总已返回。",
            ("planner", true) => "群主离线规划已收口（未调用模型）。",
            ("summary", true) => "群主离线汇总已收口（未调用模型）。",
            _ => receipt.summary.as_deref().unwrap_or("任务已完成。"),
        };
        upsert_progress_message_tx(
            &tx,
            &claimed.group_id,
            &claimed.turn_id,
            &claimed.run_id,
            &claimed.bot_id,
            card,
            now,
        )?;

        if phase == "member" && !succeeded {
            recovery::persist_report(&tx, claimed)?;
        }
        let continuation = if real && phase == "member" && succeeded {
            live::advance(
                &tx,
                &self.data_dir,
                claimed,
                receipt,
                now,
                output
                    .map(snapshot_json)
                    .transpose()?
                    .unwrap_or_else(|| json!({})),
            )?
        } else {
            None
        };
        let queued = match phase.as_str() {
            "member" if continuation.is_some() => continuation.unwrap_or_default(),
            "planner" if succeeded => finish_plan(
                &self.data_dir,
                &tx,
                claimed,
                output,
                live_bots.as_ref(),
                now,
            )?,
            "planner" => {
                let raw_input: String = tx.query_row(
                    "SELECT input_snapshot_json FROM swarm_group_turns WHERE id=?1",
                    [&claimed.turn_id],
                    |r| r.get(0),
                )?;
                if comparison::frozen(&snapshot_json(&raw_input)?)?.is_some() {
                    close_turn(
                        &tx,
                        claimed,
                        "waiting_user",
                        None,
                        Some((
                            "COMPARISON_PLAN_MISSING",
                            "群主未发布合法对比计划，未派发任何成员。",
                        )),
                        now,
                    )?;
                } else {
                    close_turn(
                        &tx,
                        claimed,
                        "failed",
                        None,
                        Some(("PLANNER_FAILED", card)),
                        now,
                    )?;
                }
                Vec::new()
            }
            "summary" if succeeded && output.is_some() => {
                let outcomes = member_outcomes(&tx, &claimed.turn_id)?;
                let status = if outcomes.iter().all(|(_, ok, _)| *ok) {
                    "completed"
                } else {
                    "partial"
                };
                let content = output.unwrap_or_default();
                insert_coordinator_message(&tx, claimed, "summary", content, &[], now)?;
                close_turn(
                    &tx,
                    claimed,
                    status,
                    Some("查看群流中的协作汇总。"),
                    None,
                    now,
                )?;
                Vec::new()
            }
            "summary" => {
                close_turn(
                    &tx,
                    claimed,
                    "waiting_user",
                    None,
                    Some(("SUMMARY_FAILED", "汇总失败，成员成果已保留。")),
                    now,
                )?;
                Vec::new()
            }
            _ => finish_members(
                &self.data_dir,
                &tx,
                claimed,
                &trigger_mode,
                live_bots.as_ref(),
                allow_offline_stub,
                now,
            )?,
        };
        bump_group_revision_tx(&tx, &claimed.group_id, now)?;
        tx.commit()?;
        Ok(Some(queued))
    }

    pub fn request_stop_turn(
        &mut self,
        request_id: &str,
        actor_id: &str,
        group_id: &str,
        turn_id: &str,
    ) -> ApiResult<StopOutcome> {
        self.request_stop_turn_from(
            request_id,
            actor_id,
            group_id,
            turn_id,
            MutationSource::Desktop,
        )
    }

    pub(crate) fn request_stop_turn_from(
        &mut self,
        request_id: &str,
        actor_id: &str,
        group_id: &str,
        turn_id: &str,
        source: MutationSource,
    ) -> ApiResult<StopOutcome> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row: Option<(String, String, i64, Option<String>, i64)> = tx
            .query_row(
                "SELECT t.execution_id, t.status, t.cancel_epoch, t.stop_id, g.revision
                 FROM swarm_group_turns t
                 JOIN swarm_groups g ON g.id = t.group_id
                 WHERE t.id=?1 AND t.group_id=?2 AND g.status='active'",
                params![turn_id, group_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((execution_id, status, cancel_epoch, existing_stop_id, revision)) = row else {
            insert_audit_tx(
                &tx,
                &AuditEntry {
                    actor_source: source.as_str(),
                    actor_user: actor_id,
                    request_id,
                    action: "turn.stop",
                    target_type: "turn",
                    target_id: Some(turn_id),
                    outcome: "denied",
                    error_code: Some("NOT_FOUND"),
                    summary: json!({"groupId": group_id}),
                },
            )?;
            tx.commit()?;
            return Err(ApiError::new(
                "NOT_FOUND",
                "目标轮次不存在或不属于当前群组。",
            ));
        };

        if matches!(status.as_str(), "completed" | "partial" | "failed") {
            tx.commit()?;
            return Ok(StopOutcome {
                response: StopTurnResp {
                    ok: true,
                    turn_id: turn_id.to_owned(),
                    status,
                    stop_id: None,
                    cancel_epoch,
                    revision: revision.to_string(),
                },
                first_stop: false,
                execution_id,
                active_dispatch_ids: Vec::new(),
            });
        }
        if status == "stopped" || existing_stop_id.is_some() {
            let active_dispatch_ids = query_active_dispatches_tx(&tx, turn_id)?;
            tx.commit()?;
            return Ok(StopOutcome {
                response: StopTurnResp {
                    ok: true,
                    turn_id: turn_id.to_owned(),
                    status,
                    stop_id: existing_stop_id,
                    cancel_epoch,
                    revision: revision.to_string(),
                },
                first_stop: false,
                execution_id,
                active_dispatch_ids,
            });
        }

        let now = now_ms();
        let stop_id = new_uuid();
        let new_epoch = cancel_epoch + 1;
        tx.execute(
            "UPDATE swarm_group_turns
             SET status='stopping', stop_id=?2, cancel_epoch=?3, updated_at_ms=?4
             WHERE id=?1 AND stop_id IS NULL",
            params![turn_id, stop_id, new_epoch, now],
        )?;
        tx.execute(
            "UPDATE swarm_turn_dispatches
             SET dispatch_state='cancelled', updated_at_ms=?2
             WHERE turn_id=?1
               AND dispatch_state='queued'
               AND NOT EXISTS (
                 SELECT 1 FROM swarm_turn_runs r
                 WHERE r.turn_id = swarm_turn_dispatches.turn_id
                   AND r.dispatch_id = swarm_turn_dispatches.id
                   AND (r.terminal_receipt_json IS NULL OR r.drain_receipt_json IS NULL)
               )",
            params![turn_id, now],
        )?;

        let active_dispatch_ids = query_active_dispatches_tx(&tx, turn_id)?;
        let pending_or_unproved: i64 = tx.query_row(
            "SELECT COUNT(*) FROM swarm_turn_dispatches d
             LEFT JOIN swarm_turn_runs r ON r.turn_id = d.turn_id AND r.dispatch_id = d.id
             WHERE d.turn_id=?1
               AND (d.dispatch_state NOT IN ('cancelled','settled')
                    OR (r.run_id IS NOT NULL AND r.drain_receipt_json IS NULL))",
            [turn_id],
            |r| r.get(0),
        )?;
        let final_status = if pending_or_unproved == 0 {
            tx.execute(
                "UPDATE swarm_group_turns SET status='stopped', error_code=NULL, error_message=NULL,
                 finished_at_ms=?2, updated_at_ms=?2 WHERE id=?1",
                params![turn_id, now],
            )?;
            insert_audit_tx(
                &tx,
                &AuditEntry {
                    actor_source: "system",
                    actor_user: "runtime",
                    request_id,
                    action: "turn.stopped",
                    target_type: "turn",
                    target_id: Some(turn_id),
                    outcome: "ok",
                    error_code: None,
                    summary: json!({"groupId": group_id, "stopId": stop_id, "immediate": true}),
                },
            )?;
            "stopped"
        } else {
            "stopping"
        };
        let new_rev = bump_group_revision_tx(&tx, group_id, now)?;
        insert_audit_tx(
            &tx,
            &AuditEntry {
                actor_source: source.as_str(),
                actor_user: actor_id,
                request_id,
                action: "turn.stop",
                target_type: "turn",
                target_id: Some(turn_id),
                outcome: "accepted",
                error_code: None,
                summary: json!({"groupId": group_id, "stopId": stop_id, "cancelEpoch": new_epoch, "activeDispatches": active_dispatch_ids.len()}),
            },
        )?;
        tx.commit()?;

        Ok(StopOutcome {
            response: StopTurnResp {
                ok: true,
                turn_id: turn_id.to_owned(),
                status: final_status.into(),
                stop_id: Some(stop_id),
                cancel_epoch: new_epoch,
                revision: new_rev.to_string(),
            },
            first_stop: true,
            execution_id,
            active_dispatch_ids,
        })
    }

    pub fn current_turn_stop_id(&self, turn_id: &str) -> ApiResult<Option<String>> {
        self.conn
            .query_row(
                "SELECT stop_id FROM swarm_group_turns WHERE id=?1",
                [turn_id],
                |r| r.get(0),
            )
            .optional()
            .map(|opt| opt.flatten())
            .map_err(ApiError::from)
    }

    pub fn commit_run_cancelled_with_drain(
        &mut self,
        claimed: &ClaimedRun,
        stop_id: &str,
        drain: &DrainReceipt,
    ) -> ApiResult<bool> {
        self.commit_cancel_result(claimed, stop_id, drain, None)
    }

    pub(crate) fn commit_cancel_result(
        &mut self,
        claimed: &ClaimedRun,
        stop_id: &str,
        drain: &DrainReceipt,
        publication: Option<&RunReceipt>,
    ) -> ApiResult<bool> {
        let now = now_ms();
        if drain.v != PROTOCOL_VERSION
            || drain.run_id != claimed.run_id
            || drain.execution_id != claimed.execution_id
            || drain.attempt_epoch != claimed.admitted_epoch
        {
            return Err(ApiError::new(
                "STATE_CONFLICT",
                "取消出清回执与当前运行不匹配。",
            ));
        }
        let published = publication.filter(|r| r.output_ref.as_deref() == Some(&claimed.run_id));
        if published.is_some_and(|r| {
            r.v != PROTOCOL_VERSION
                || r.execution_id != claimed.execution_id
                || r.run_id != claimed.run_id
                || r.dispatch_id != claimed.dispatch_id
                || r.attempt_epoch != claimed.admitted_epoch
                || drain.verdict != "tree_exited"
        }) {
            return Err(ApiError::new(
                "STATE_CONFLICT",
                "发布回执与当前运行不匹配。",
            ));
        }
        let summary = published.and_then(|r| r.summary.as_deref()).map_or_else(
            || "已手动停止。".to_owned(),
            |s| format!("已手动停止。\n{s}"),
        );
        let cancel_receipt = RunReceipt {
            v: PROTOCOL_VERSION,
            execution_id: claimed.execution_id.clone(),
            dispatch_id: claimed.dispatch_id.clone(),
            run_id: claimed.run_id.clone(),
            attempt_epoch: claimed.admitted_epoch,
            status: "cancelled".into(),
            reason_code: "MANUAL_STOP".into(),
            exit_code: None,
            finished_at_ms: now,
            summary: Some(summary.clone()),
            output_ref: published.and_then(|r| r.output_ref.clone()),
        };
        let receipt_json = serde_json::to_string(&cancel_receipt).map_err(|e| {
            ApiError::new("STORAGE_UNAVAILABLE", format!("序列化取消回执失败：{e}"))
        })?;
        let drain_json = serde_json::to_string(drain).map_err(|e| {
            ApiError::new("STORAGE_UNAVAILABLE", format!("序列化出清回执失败：{e}"))
        })?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current_stop: Option<String> = tx
            .query_row(
                "SELECT stop_id FROM swarm_group_turns WHERE id=?1 AND execution_id=?2 AND group_id=?3 AND status='stopping'",
                params![claimed.turn_id,claimed.execution_id,claimed.group_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if current_stop.as_deref() != Some(stop_id) || drain.stop_id.as_deref() != Some(stop_id) {
            tx.commit()?;
            return Ok(false);
        }

        // Never let a late callback overwrite any terminal generation in this slot.
        let changed = tx.execute(
            "UPDATE swarm_turn_runs SET terminal_receipt_json=?2, drain_receipt_json=?3
             WHERE run_id=?1 AND turn_id=?4 AND dispatch_id=?5 AND terminal_receipt_json IS NULL",
            params![
                claimed.run_id,
                receipt_json,
                drain_json,
                claimed.turn_id,
                claimed.dispatch_id
            ],
        )?;
        if changed != 1 {
            return Ok(false);
        }
        // Only a recovered publication for this exact slot may settle an unknown dispatch.
        let settled = tx.execute(
            "UPDATE swarm_turn_dispatches
             SET dispatch_state='cancelled', updated_at_ms=?2
             WHERE id=?1 AND turn_id=?3 AND observed_epoch=?4
             AND (dispatch_state IN ('queued','starting','accepted')
               OR (dispatch_state='unknown' AND receipt_id=?6
                   AND EXISTS(SELECT 1 FROM swarm_artifact_intents WHERE run_id=?6
                              AND (?5 OR json_extract(intent_json,'$.staging')=1))))",
            params![
                claimed.dispatch_id,
                now,
                claimed.turn_id,
                claimed.admitted_epoch,
                published.is_some(),
                claimed.run_id
            ],
        )?;
        if settled != 1 {
            return Ok(false);
        }
        tx.execute(
            "UPDATE swarm_group_messages SET content_md=?3
             WHERE group_id=?1 AND run_id=?2 AND msg_kind='progress'",
            params![claimed.group_id, claimed.run_id, summary],
        )?;
        if let Some(receipt) = published {
            artifacts::finish_evidence(&tx, claimed, receipt)?;
        }
        tx.execute(
            "DELETE FROM swarm_artifact_intents WHERE run_id=?1",
            [&claimed.run_id],
        )?;

        let unproved: i64 = tx.query_row(
            "SELECT COUNT(*) FROM swarm_turn_dispatches d
             LEFT JOIN swarm_turn_runs r ON r.turn_id = d.turn_id AND r.dispatch_id = d.id
             WHERE d.turn_id=?1
               AND (d.dispatch_state NOT IN ('cancelled','settled')
                    OR (r.run_id IS NOT NULL AND r.drain_receipt_json IS NULL))",
            [&claimed.turn_id],
            |r| r.get(0),
        )?;
        let mut finalized = false;
        if unproved == 0 {
            let changed = tx.execute(
                "UPDATE swarm_group_turns
                 SET status='stopped', error_code=NULL, error_message=NULL, finished_at_ms=?2, updated_at_ms=?2
                 WHERE id=?1 AND status='stopping' AND stop_id=?3",
                params![claimed.turn_id, now, stop_id],
            )?;
            if changed == 1 {
                finalized = true;
                insert_audit_tx(
                    &tx,
                    &AuditEntry {
                        actor_source: "system",
                        actor_user: "runtime",
                        request_id: &new_uuid(),
                        action: "turn.stopped",
                        target_type: "turn",
                        target_id: Some(&claimed.turn_id),
                        outcome: "ok",
                        error_code: None,
                        summary: json!({"groupId": claimed.group_id, "stopId": stop_id}),
                    },
                )?;
            }
        }
        bump_group_revision_tx(&tx, &claimed.group_id, now)?;
        tx.commit()?;
        Ok(finalized)
    }

    pub fn mark_stop_outcome_unknown(
        &mut self,
        group_id: &str,
        turn_id: &str,
        dispatch_id: &str,
        detail: &str,
    ) -> ApiResult<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = now_ms();
        tx.execute(
            "UPDATE swarm_turn_dispatches
             SET dispatch_state='unknown', updated_at_ms=?2
             WHERE id=?1 AND dispatch_state IN ('starting','accepted')",
            params![dispatch_id, now],
        )?;
        let turn_status: Option<String> = tx
            .query_row(
                "SELECT status FROM swarm_group_turns WHERE id=?1",
                [turn_id],
                |r| r.get(0),
            )
            .optional()?;
        let action = match turn_status.as_deref() {
            Some("stopping") => {
                tx.execute(
                    "UPDATE swarm_group_turns
                     SET error_code='OUTCOME_UNKNOWN', error_message='停止结果待核实：无法证实目标进程归属或已全部退出。', updated_at_ms=?2
                     WHERE id=?1 AND status='stopping'",
                    params![turn_id, now],
                )?;
                "turn.stop_drain"
            }
            Some("pending" | "planning" | "running" | "verifying" | "recovering") => {
                let in_flight: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM swarm_turn_dispatches
                     WHERE turn_id=?1 AND dispatch_state IN ('queued','starting','accepted')",
                    [turn_id],
                    |r| r.get(0),
                )?;
                if in_flight == 0 {
                    tx.execute(
                        "UPDATE swarm_group_turns
                         SET status='waiting_user', error_code='OUTCOME_UNKNOWN',
                             error_message='执行或权限校验异常中断，结果待核实，不自动重派。',
                             updated_at_ms=?2
                         WHERE id=?1 AND status IN ('pending','planning','running','verifying','recovering')",
                        params![turn_id, now],
                    )?;
                }
                "turn.outcome_unknown"
            }
            _ => "turn.stop_drain",
        };
        insert_audit_tx(
            &tx,
            &AuditEntry {
                actor_source: "system",
                actor_user: "runtime",
                request_id: &new_uuid(),
                action,
                target_type: "turn",
                target_id: Some(turn_id),
                outcome: "unknown",
                error_code: Some("OUTCOME_UNKNOWN"),
                summary: json!({"dispatchId": dispatch_id, "detail": detail}),
            },
        )?;
        bump_group_revision_tx(&tx, group_id, now)?;
        tx.commit()?;
        Ok(())
    }

    /// Reconciles persisted state before accepting new work after restart.
    /// Returns ONLY dispatch IDs proven never to have crossed the start gate and still allowed by live policy.
    pub fn reconcile_on_startup(&mut self, allow_offline_stub: bool) -> ApiResult<Vec<String>> {
        delivery::reconcile(self)?;
        self.reconcile_artifacts(allow_offline_stub)?;
        let current_boot = os_proc::boot_id().map_err(|e| {
            ApiError::new("OS_IDENTITY_ERROR", format!("读取系统 boot ID 失败：{e}"))
        })?;
        let live_bots = load_bots(&self.data_dir).ok();

        // Include 'waiting_user' in IN (...) so SQLite matches the partial index idx_turns_active_status, then exclude it.
        let active_turns: Vec<ActiveTurnRow> = {
            let mut stmt = self.conn.prepare(
                "SELECT id, group_id, execution_id, status, cancel_epoch, stop_id, error_code
                 FROM swarm_group_turns
                 WHERE status IN ('pending','planning','running','verifying','recovering','waiting_user','stopping')
                   AND status != 'waiting_user'
                   AND json_extract(config_snapshot_json,'$.mode') IS NOT ?1
                 ORDER BY started_at_ms ASC, id ASC",
            )?;
            let rows = stmt
                .query_map([crate::workbench::ledger::MODE], |r| {
                    Ok(ActiveTurnRow {
                        id: r.get(0)?,
                        group_id: r.get(1)?,
                        execution_id: r.get(2)?,
                        status: r.get(3)?,
                        cancel_epoch: r.get(4)?,
                        stop_id: r.get(5)?,
                        error_code: r.get(6)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };

        let mut auto_first_launch = Vec::new();
        for active in active_turns {
            let ActiveTurnRow {
                id: turn_id,
                group_id,
                execution_id,
                status: turn_status,
                cancel_epoch,
                stop_id,
                error_code: existing_err,
            } = active;
            let group = load_active_group(&self.conn, &group_id)?;
            let dispatches = {
                let mut stmt = self.conn.prepare(
                    "SELECT id, dispatch_state, observed_epoch, root_bot_id, phase
                     FROM swarm_turn_dispatches
                     WHERE turn_id=?1
                     ORDER BY plan_order ASC",
                )?;
                let rows = stmt
                    .query_map([&turn_id], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                rows
            };

            // Batch-load all runs for this turn via idx_turn_runs_turn_root (zero N+1).
            let mut runs_by_dispatch: HashMap<String, Vec<ReconcileRunRow>> = HashMap::new();
            {
                let mut stmt = self.conn.prepare(
                    "SELECT run_id, dispatch_id, admitted_epoch, process_identity_json, drain_receipt_json
                     FROM swarm_turn_runs
                     WHERE turn_id=?1
                     ORDER BY COALESCE(slot_epoch, 1) DESC, created_at_ms DESC, run_id DESC",
                )?;
                let rows = stmt
                    .query_map([&turn_id], |r| {
                        Ok(ReconcileRunRow {
                            run_id: r.get(0)?,
                            dispatch_id: r.get(1)?,
                            admitted_epoch: r.get(2)?,
                            process_identity_json: r.get(3)?,
                            drain_receipt_json: r.get(4)?,
                        })
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                for row in rows {
                    runs_by_dispatch
                        .entry(row.dispatch_id.clone())
                        .or_default()
                        .push(row);
                }
            }

            // Evaluate all dispatches read-only first, then commit the entire turn atomically in ONE transaction.
            let mut dispatch_updates: Vec<DispatchReconcileUpdate> = Vec::new();
            let mut turn_error_code: Option<&'static str> = None;
            let mut any_unknown = false;
            let mut any_policy_revoked: Option<&'static str> = None;
            let mut eligible_queued: Vec<String> = Vec::new();
            let is_stopping_turn = turn_status == "stopping" || stop_id.is_some();

            for (dispatch_id, state, observed_epoch, bot_id, phase) in dispatches {
                let run_rows = runs_by_dispatch
                    .get(&dispatch_id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);

                if state == "queued" {
                    if !run_rows.is_empty()
                        && recovery::queued_parent(&self.conn, &dispatch_id)?.is_none()
                    {
                        dispatch_updates.push(DispatchReconcileUpdate {
                            dispatch_id,
                            new_state: "unknown",
                            drain: None,
                        });
                        any_unknown = true;
                        turn_error_code = Some("OUTCOME_UNKNOWN");
                    } else if is_stopping_turn || observed_epoch != cancel_epoch {
                        dispatch_updates.push(DispatchReconcileUpdate {
                            dispatch_id,
                            new_state: "cancelled",
                            drain: None,
                        });
                    } else if group.is_none()
                        || !frozen_role(&self.data_dir, &self.conn, &turn_id, &phase, &bot_id)?
                    {
                        dispatch_updates.push(DispatchReconcileUpdate {
                            dispatch_id,
                            new_state: "cancelled",
                            drain: None,
                        });
                        any_policy_revoked = Some("POLICY_REVOKED");
                    } else {
                        let policy_res = match live_bots.as_ref() {
                            Some(bots) => {
                                check_live_bot_execution_policy(bots, &bot_id, allow_offline_stub)
                            }
                            None => Err(("POLICY_REVOKED", "bots.json 不可读".into())),
                        };
                        match policy_res {
                            Ok(()) => eligible_queued.push(dispatch_id),
                            Err((code, _)) => {
                                dispatch_updates.push(DispatchReconcileUpdate {
                                    dispatch_id,
                                    new_state: "cancelled",
                                    drain: None,
                                });
                                any_policy_revoked = Some(code);
                            }
                        }
                    }
                    continue;
                }

                if state == "unknown" {
                    // Converge previously marked unknown dispatch if turn had not yet transitioned.
                    if !is_stopping_turn || existing_err.as_deref() != Some("OUTCOME_UNKNOWN") {
                        any_unknown = true;
                        turn_error_code = Some("OUTCOME_UNKNOWN");
                    }
                    continue;
                }

                if state == "starting" || state == "accepted" {
                    let Some(run_row) = run_rows.first() else {
                        dispatch_updates.push(DispatchReconcileUpdate {
                            dispatch_id,
                            new_state: "unknown",
                            drain: None,
                        });
                        any_unknown = true;
                        turn_error_code = Some("OUTCOME_UNKNOWN");
                        continue;
                    };

                    let verified_verdict = match run_row.process_identity_json.as_deref() {
                        Some(raw) => validate_cleanup_witness(
                            &self.data_dir,
                            &run_row.run_id,
                            raw,
                            &current_boot,
                        ),
                        None => None,
                    };

                    let drain_update = if run_row.drain_receipt_json.is_some() {
                        None
                    } else {
                        verified_verdict.as_deref().map(|verdict| {
                            (
                                run_row.run_id.clone(),
                                DrainReceipt {
                                    v: PROTOCOL_VERSION,
                                    execution_id: execution_id.clone(),
                                    run_id: run_row.run_id.clone(),
                                    attempt_epoch: run_row.admitted_epoch,
                                    stop_id: None,
                                    verdict: verdict.to_owned(),
                                    observed_at_ms: now_ms(),
                                    owner_boot_id: current_boot.clone(),
                                },
                            )
                        })
                    };

                    let code = if !is_stopping_turn
                        && state == "starting"
                        && verified_verdict.as_deref() == Some("never_started")
                    {
                        "INTERRUPTED_BEFORE_PERMIT"
                    } else {
                        "OUTCOME_UNKNOWN"
                    };

                    dispatch_updates.push(DispatchReconcileUpdate {
                        dispatch_id,
                        new_state: "unknown",
                        drain: drain_update,
                    });
                    any_unknown = true;
                    if turn_error_code != Some("OUTCOME_UNKNOWN") {
                        turn_error_code = Some(code);
                    }
                }
            }

            // Do not auto-launch sibling queued dispatches if the same turn already has an unknown/revoked failure.
            if !any_unknown && any_policy_revoked.is_none() {
                auto_first_launch.extend(eligible_queued);
            } else {
                dispatch_updates.extend(eligible_queued.into_iter().map(|dispatch_id| {
                    DispatchReconcileUpdate {
                        dispatch_id,
                        new_state: "cancelled",
                        drain: None,
                    }
                }));
            }

            if !dispatch_updates.is_empty() || any_unknown || any_policy_revoked.is_some() {
                let tx = self
                    .conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)?;
                let now = now_ms();
                for upd in dispatch_updates {
                    tx.execute(
                        "UPDATE swarm_turn_dispatches SET dispatch_state=?2, updated_at_ms=?3 WHERE id=?1",
                        params![upd.dispatch_id, upd.new_state, now],
                    )?;
                    if let Some((rid, dr)) = upd.drain {
                        let drain_json = serde_json::to_string(&dr).map_err(|e| {
                            ApiError::new("STORAGE_UNAVAILABLE", format!("序列化对账出清失败：{e}"))
                        })?;
                        tx.execute(
                            "UPDATE swarm_turn_runs SET drain_receipt_json=COALESCE(drain_receipt_json, ?2) WHERE run_id=?1",
                            params![rid, drain_json],
                        )?;
                    }
                }

                if any_unknown {
                    if is_stopping_turn {
                        let msg =
                            "停止结果待核实：中断前未能确认全树出清，不自动重派或标为已停止。";
                        tx.execute(
                            "UPDATE swarm_group_turns
                             SET status='stopping', error_code='OUTCOME_UNKNOWN', error_message=?2, updated_at_ms=?3
                             WHERE id=?1",
                            params![turn_id, msg, now],
                        )?;
                        insert_audit_tx(
                            &tx,
                            &AuditEntry {
                                actor_source: "system",
                                actor_user: "reconciler",
                                request_id: &new_uuid(),
                                action: "turn.reconcile",
                                target_type: "turn",
                                target_id: Some(&turn_id),
                                outcome: "unknown",
                                error_code: Some("OUTCOME_UNKNOWN"),
                                summary: json!({"groupId": group_id, "stopping": true}),
                            },
                        )?;
                    } else {
                        let code = turn_error_code.unwrap_or("OUTCOME_UNKNOWN");
                        let msg = if code == "INTERRUPTED_BEFORE_PERMIT" {
                            "启动许可发放前中断，已证实未启动子任务，不自动重派。"
                        } else {
                            "执行或回执状态待核实，不自动重派，不将清理证明视作业务成功。"
                        };
                        tx.execute(
                            "UPDATE swarm_group_turns
                             SET status='waiting_user', error_code=?2, error_message=?3, updated_at_ms=?4
                             WHERE id=?1 AND status IN ('pending','planning','running','verifying','recovering')",
                            params![turn_id, code, msg, now],
                        )?;
                        insert_audit_tx(
                            &tx,
                            &AuditEntry {
                                actor_source: "system",
                                actor_user: "reconciler",
                                request_id: &new_uuid(),
                                action: "turn.reconcile",
                                target_type: "turn",
                                target_id: Some(&turn_id),
                                outcome: "unknown",
                                error_code: Some(code),
                                summary: json!({"groupId": group_id}),
                            },
                        )?;
                    }
                } else if let Some(policy_code) = any_policy_revoked {
                    let msg = "重启复核发现目标 Bot 权限已撤销或执行策略不允许，已阻断未启动派发。";
                    tx.execute(
                        "UPDATE swarm_group_turns
                         SET status='waiting_user', error_code=?2, error_message=?3, updated_at_ms=?4
                         WHERE id=?1 AND status IN ('pending','planning','running')",
                        params![turn_id, policy_code, msg, now],
                    )?;
                    insert_audit_tx(
                        &tx,
                        &AuditEntry {
                            actor_source: "system",
                            actor_user: "reconciler",
                            request_id: &new_uuid(),
                            action: "turn.reconcile",
                            target_type: "turn",
                            target_id: Some(&turn_id),
                            outcome: "denied",
                            error_code: Some(policy_code),
                            summary: json!({"groupId": group_id}),
                        },
                    )?;
                }

                bump_group_revision_tx(&tx, &group_id, now)?;
                tx.commit()?;
            }
        }

        Ok(auto_first_launch)
    }

    pub fn read_snapshot(&self, req: &ReadSnapshotReq) -> ApiResult<ReadSnapshotResp> {
        read_snapshot_on_conn(&self.conn, req)
    }

    pub fn explain_query_plans(&self) -> ApiResult<BTreeMap<String, Vec<String>>> {
        let queries = [
            (
                "Q1a",
                "EXPLAIN QUERY PLAN SELECT seq, id, turn_id, sender_type, msg_kind, content_md FROM swarm_group_messages WHERE group_id = 'g1' ORDER BY seq DESC LIMIT 50",
            ),
            (
                "Q1b",
                "EXPLAIN QUERY PLAN SELECT seq, id, turn_id, sender_type, msg_kind, content_md FROM swarm_group_messages WHERE group_id = 'g1' AND seq < 100 ORDER BY seq DESC LIMIT 50",
            ),
            (
                "Q1c",
                "EXPLAIN QUERY PLAN SELECT seq, id, turn_id, sender_type, msg_kind, content_md FROM swarm_group_messages WHERE group_id = 'g1' AND seq > 10 ORDER BY seq ASC LIMIT 50",
            ),
            (
                "Q2",
                "EXPLAIN QUERY PLAN SELECT id, status, user_message_seq, request_sha256 FROM swarm_group_turns WHERE group_id = 'g1' AND actor_id = 'owner' AND client_message_id = 'm1'",
            ),
            (
                "Q3",
                "EXPLAIN QUERY PLAN SELECT id, execution_id, status, cancel_epoch FROM swarm_group_turns WHERE status IN ('pending','planning','running','verifying','recovering','waiting_user','stopping')",
            ),
            (
                "Q4a",
                "EXPLAIN QUERY PLAN SELECT id, at_ms, action, outcome FROM swarm_audit_logs ORDER BY at_ms DESC, id DESC LIMIT 50",
            ),
            (
                "Q4b",
                "EXPLAIN QUERY PLAN SELECT id, at_ms, action, outcome FROM swarm_audit_logs WHERE (at_ms, id) < (1000, 'a') ORDER BY at_ms DESC, id DESC LIMIT 50",
            ),
            (
                "Q5",
                "EXPLAIN QUERY PLAN SELECT run_id, dispatch_id, root_run_id, slot_id, slot_epoch FROM swarm_turn_runs WHERE run_id = 'r1' AND turn_id = 't1'",
            ),
        ];
        let mut out = BTreeMap::new();
        for (label, sql) in queries {
            let mut stmt = self.conn.prepare(sql)?;
            let lines = stmt
                .query_map([], |r| r.get::<_, String>(3))?
                .collect::<Result<Vec<_>, _>>()?;
            out.insert(label.to_owned(), lines);
        }
        Ok(out)
    }
}

pub const LIST_GROUPS_SQL: &str =
    "SELECT id,name,coordinator_bot_id,default_multi_model_enabled,status,last_read_seq,revision
 FROM swarm_groups
 WHERE status='active'
 ORDER BY updated_at_ms DESC, id DESC
 LIMIT ?1";

pub fn list_group_members_sql(group_count: usize) -> String {
    let placeholders = (0..group_count)
        .map(|idx| format!("?{}", idx + 1))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "SELECT group_id, bot_id, display_order
         FROM swarm_group_members
         WHERE group_id IN ({placeholders})"
    )
}

pub fn open_readonly_group_list(data_dir: &Path) -> ApiResult<ListGroupsResp> {
    let resolved = validate_data_dir(data_dir)?;
    let db_path = resolved.join("swarm.db");
    for p in [
        db_path.clone(),
        resolved.join("swarm.db-wal"),
        resolved.join("swarm.db-shm"),
    ] {
        reject_if_symlink(&p)?;
    }
    let bots = load_bot_summaries(&resolved)?;
    match fs::symlink_metadata(&db_path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ListGroupsResp {
                ok: true,
                items: Vec::new(),
                bots,
            });
        }
        Err(err) => {
            return Err(ApiError::new(
                "STORAGE_UNAVAILABLE",
                format!("检查数据库路径失败：{err}"),
            ));
        }
        Ok(_) => {}
    }

    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(200))?;
    conn.pragma_update(None, "query_only", "ON")?;
    conn.execute_batch("BEGIN DEFERRED")?;
    let res = (|| -> ApiResult<ListGroupsResp> {
        let mut stmt = conn.prepare(LIST_GROUPS_SQL)?;
        let mut items = stmt
            .query_map([MAX_ACTIVE_GROUPS], |r| {
                let default_mm: i64 = r.get(3)?;
                let last_read_seq: i64 = r.get(5)?;
                let revision: i64 = r.get(6)?;
                Ok(GroupView {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    coordinator_bot_id: r.get(2)?,
                    member_bot_ids: Vec::new(),
                    default_multi_model_enabled: default_mm == 1,
                    status: r.get(4)?,
                    last_read_seq: last_read_seq.to_string(),
                    revision: revision.to_string(),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        if !items.is_empty() {
            let sql = list_group_members_sql(items.len());
            let mut mstmt = conn.prepare(&sql)?;
            let params_iter = items
                .iter()
                .map(|g| rusqlite::types::Value::Text(g.id.clone()));
            let mut by_group: HashMap<String, Vec<(i64, String)>> = HashMap::new();
            let rows = mstmt.query_map(rusqlite::params_from_iter(params_iter), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?;
            for row in rows {
                let (gid, bot_id, order) = row?;
                by_group.entry(gid).or_default().push((order, bot_id));
            }
            for item in &mut items {
                if let Some(mut members) = by_group.remove(&item.id) {
                    members.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                    item.member_bot_ids = members.into_iter().map(|(_, id)| id).collect();
                }
            }
        }

        Ok(ListGroupsResp {
            ok: true,
            items,
            bots,
        })
    })();
    let _ = conn.execute_batch("COMMIT");
    res
}

pub fn open_readonly_snapshot(
    data_dir: &Path,
    req: &ReadSnapshotReq,
) -> ApiResult<ReadSnapshotResp> {
    read_snapshot_on_conn(&readonly_connection(data_dir)?, req)
}

// A worker is allowed to create its provider home only under a daemon-registered supervisor.
pub(crate) fn verify_agent_parent(dir: &Path) -> ApiResult<()> {
    let denied = || ApiError::new("POLICY_REVOKED", "缺少有效的受监运行许可。");
    let id = dir
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(denied)?;
    let data = dir.parent().and_then(Path::parent).ok_or_else(denied)?;
    if uuid::Uuid::parse_str(id).is_err()
        || data.join("runs").join(id) != dir
        || validate_data_dir(&dir.join("provider"))? != dir.join("provider")
        || std::env::current_dir().map_err(|_| denied())? != dir
    {
        return Err(denied());
    }
    let me = os_proc::own_identity().map_err(|_| denied())?;
    // HOME is inside this run; validate the exact files instead of rejecting its ancestor.
    validate_data_dir(&data.join("swarm.db"))?;
    let raw: String = open_readonly(data)?.query_row(
        "SELECT r.process_identity_json FROM swarm_turn_runs r JOIN swarm_turn_dispatches d
          ON d.id=r.dispatch_id AND d.turn_id=r.turn_id JOIN swarm_group_turns t ON t.id=d.turn_id
          WHERE r.run_id=?1 AND d.dispatch_state='starting' AND r.terminal_receipt_json IS NULL
          AND json_extract(t.config_snapshot_json,'$.mode')=?2",
        params![id, crate::agent::MODE],
        |r| r.get(0),
    )?;
    let record: ProcessIdentityRecord = snapshot_json(&raw)?;
    if record.stage != "registered"
        || record.guard.pid != me.ppid
        || me.pgid != me.pid
        || os_proc::identity(me.ppid).as_ref() != Some(&record.guard)
        || os_proc::boot_id().ok().as_ref() != Some(&record.owner_boot_id)
    {
        return Err(denied());
    }
    Ok(())
}

pub(crate) fn readonly_connection(data_dir: &Path) -> ApiResult<Connection> {
    open_readonly(&validate_data_dir(data_dir)?)
}
fn open_readonly(resolved: &Path) -> ApiResult<Connection> {
    let db_path = resolved.join("swarm.db");
    for p in [
        db_path.clone(),
        resolved.join("swarm.db-wal"),
        resolved.join("swarm.db-shm"),
    ] {
        reject_if_symlink(&p)?;
    }
    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(200))?;
    conn.pragma_update(None, "query_only", "ON")?;
    Ok(conn)
}

fn read_snapshot_on_conn(conn: &Connection, req: &ReadSnapshotReq) -> ApiResult<ReadSnapshotResp> {
    let limit = req.limit.unwrap_or(DEFAULT_SNAPSHOT_LIMIT);
    if limit == 0 || limit > MAX_SNAPSHOT_LIMIT {
        return Err(ApiError::new(
            "INVALID_LIMIT",
            "limit 须在 1..=100 范围内。",
        ));
    }
    let watch_seqs: Vec<i64> = match &req.watch_seqs {
        Some(list) => {
            if list.len() > MAX_WATCH_SEQS {
                return Err(ApiError::new(
                    "INVALID_WATCH_SEQS",
                    "watchSeqs 最多 100 项。",
                ));
            }
            let mut seen = BTreeSet::new();
            let mut parsed = Vec::with_capacity(list.len());
            for s in list {
                let v: i64 = s.parse().map_err(|_| {
                    ApiError::new("INVALID_WATCH_SEQS", "watchSeqs 必须为十进制整数字符串。")
                })?;
                if v <= 0 {
                    return Err(ApiError::new(
                        "INVALID_WATCH_SEQS",
                        "watchSeqs 须为正整数。",
                    ));
                }
                if seen.insert(v) {
                    parsed.push(v);
                }
            }
            parsed
        }
        None => Vec::new(),
    };

    conn.execute_batch("BEGIN DEFERRED")?;
    let res = (|| -> ApiResult<ReadSnapshotResp> {
        let Some(group) = load_active_group(conn, &req.group_id)? else {
            return Err(ApiError::new("NOT_FOUND", "群组不存在或已删除。"));
        };
        let latest_seq: i64 = conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM swarm_group_messages WHERE group_id=?1",
            [&req.group_id],
            |r| r.get(0),
        )?;

        let active_turns = query_active_turns_sorted(conn, &req.group_id)?;
        let recent_turns = query_turns(
            conn,
            "SELECT id,group_id,execution_id,status,trigger_mode,cancel_epoch,stop_id,error_code,error_message,summary_text,user_message_seq
             FROM swarm_group_turns
             WHERE group_id=?1
             ORDER BY started_at_ms DESC, id DESC
             LIMIT ?2",
            params![req.group_id, MAX_RECENT_TURNS as i64],
        )?;

        let selected_turn = match &req.turn_id {
            Some(tid) => {
                let turn_opt = query_turns(
                    conn,
                    "SELECT id,group_id,execution_id,status,trigger_mode,cancel_epoch,stop_id,error_code,error_message,summary_text,user_message_seq
                     FROM swarm_group_turns
                     WHERE id=?1 AND group_id=?2",
                    params![tid, req.group_id],
                )?
                .into_iter()
                .next();
                let Some(turn) = turn_opt else {
                    return Err(ApiError::new("NOT_FOUND", "轮次不存在或不属于当前群组。"));
                };
                let dispatches = load_dispatches_for_turn(conn, tid)?;
                let runs = load_runs_for_turn(conn, &req.group_id, tid)?;
                let workspace_turn=conn.query_row(
                    "SELECT COALESCE(json_extract(config_snapshot_json,'$.mode') IN (?2,?3) AND json_type(config_snapshot_json,'$.artifacts.scope')='object',0) FROM swarm_group_turns WHERE id=?1",
                    params![tid,crate::agent::MODE,crate::workbench::ledger::MODE],|row|row.get(0))?;
                Some(SelectedTurnView {
                    workspace_turn,
                    turn,
                    dispatches,
                    runs,
                })
            }
            None => None,
        };

        let mut recent_messages = query_messages(
            conn,
            &format!("{} ORDER BY seq DESC LIMIT ?2", history::FIELDS),
            params![req.group_id, limit as i64],
        )?;
        recent_messages.reverse();

        // Batch-load watched_messages in a single IN query (zero N+1).
        let watched_messages = if watch_seqs.is_empty() {
            Vec::new()
        } else {
            let placeholders = (0..watch_seqs.len())
                .map(|idx| format!("?{}", idx + 2))
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "{} AND seq IN ({placeholders}) ORDER BY seq ASC",
                history::FIELDS
            );
            let mut dyn_params: Vec<rusqlite::types::Value> =
                Vec::with_capacity(1 + watch_seqs.len());
            dyn_params.push(rusqlite::types::Value::Text(req.group_id.clone()));
            for s in watch_seqs {
                dyn_params.push(rusqlite::types::Value::Integer(s));
            }
            query_messages(conn, &sql, rusqlite::params_from_iter(dyn_params))?
        };

        Ok(ReadSnapshotResp {
            ok: true,
            revision: group.revision.clone(),
            last_read_seq: group.last_read_seq.clone(),
            latest_seq: latest_seq.to_string(),
            group,
            active_turns,
            recent_turns,
            selected_turn,
            recent_messages,
            watched_messages,
        })
    })();
    let _ = conn.execute_batch("COMMIT");
    res
}

pub fn validate_cleanup_witness(
    data_dir: &Path,
    run_id: &str,
    process_identity_json: &str,
    current_boot: &str,
) -> Option<String> {
    let parsed: ProcessIdentityRecord = serde_json::from_str(process_identity_json).ok()?;
    if parsed.owner_boot_id != current_boot {
        return None;
    }
    let runs_dir = data_dir.join("runs");
    reject_if_symlink(&runs_dir).ok()?;
    let run_dir = runs_dir.join(run_id);
    reject_if_symlink(&run_dir).ok()?;
    let witness_path = run_dir.join("cleanup-witness");
    let content = read_nofollow_text(&witness_path, 4096)?;
    let fields: Vec<_> = content.split_whitespace().collect();
    if fields.len() != 5 {
        return None;
    }
    let w_pid: i32 = fields[2].parse().ok()?;
    if w_pid != parsed.guard.pid
        || fields[3] != parsed.guard.stamp
        || fields[4] != parsed.owner_boot_id
    {
        return None;
    }
    if !os_proc::gone(parsed.guard.pid) {
        return None;
    }
    match fields[0] {
        "never_started" => {
            if fs::symlink_metadata(run_dir.join("job.id")).is_ok()
                || fs::symlink_metadata(run_dir.join("leaf.id")).is_ok()
            {
                return None;
            }
            Some("never_started".to_owned())
        }
        "tree_exited" => {
            let job_raw = read_nofollow_text(&run_dir.join("job.id"), 512)?;
            let leaf_raw = read_nofollow_text(&run_dir.join("leaf.id"), 512)?;
            let job = ProcIdentity::decode(&job_raw).ok()?;
            let leaf = ProcIdentity::decode(&leaf_raw).ok()?;
            if job.ppid != parsed.guard.pid
                || leaf.ppid != job.pid
                || job.pgid != job.pid
                || leaf.pgid != job.pgid
            {
                return None;
            }
            if let Some(ref recorded_job) = parsed.job {
                if recorded_job != &job {
                    return None;
                }
            }
            if let Some(ref recorded_leaf) = parsed.leaf {
                if recorded_leaf != &leaf {
                    return None;
                }
            }
            os_proc::confirm_gone(&job, &leaf).ok()?;
            Some("tree_exited".to_owned())
        }
        _ => None,
    }
}

fn load_active_group(conn: &Connection, group_id: &str) -> ApiResult<Option<GroupView>> {
    let row: Option<(String, String, String, i64, String, i64, i64)> = conn
        .query_row(
            "SELECT id,name,coordinator_bot_id,default_multi_model_enabled,status,last_read_seq,revision
             FROM swarm_groups WHERE id=?1 AND status='active'",
            [group_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()?;
    let Some((id, name, coordinator_bot_id, default_mm, status, last_read_seq, revision)) = row
    else {
        return Ok(None);
    };
    let mut stmt = conn.prepare(
        "SELECT bot_id FROM swarm_group_members WHERE group_id=?1 ORDER BY display_order ASC",
    )?;
    let members = stmt
        .query_map([group_id], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(GroupView {
        id,
        name,
        coordinator_bot_id,
        member_bot_ids: members,
        default_multi_model_enabled: default_mm == 1,
        status,
        last_read_seq: last_read_seq.to_string(),
        revision: revision.to_string(),
    }))
}

fn row_to_turn_summary(r: &rusqlite::Row<'_>) -> rusqlite::Result<TurnSummaryView> {
    let user_seq: i64 = r.get(10)?;
    Ok(TurnSummaryView {
        id: r.get(0)?,
        group_id: r.get(1)?,
        execution_id: r.get(2)?,
        status: r.get(3)?,
        trigger_mode: r.get(4)?,
        cancel_epoch: r.get(5)?,
        stop_id: r.get(6)?,
        error_code: r.get(7)?,
        error_message: r.get(8)?,
        summary_text: r.get(9)?,
        user_message_seq: user_seq.to_string(),
    })
}

fn query_active_turns_sorted(conn: &Connection, group_id: &str) -> ApiResult<Vec<TurnSummaryView>> {
    // Query matches partial index idx_turns_active_status(status, group_id, id), then sorts in memory.
    let mut stmt = conn.prepare(
        "SELECT id,group_id,execution_id,status,trigger_mode,cancel_epoch,stop_id,error_code,error_message,summary_text,user_message_seq,started_at_ms
         FROM swarm_group_turns
         WHERE status IN ('pending','planning','running','verifying','recovering','waiting_user','stopping')
           AND group_id=?1",
    )?;
    let mut rows = stmt
        .query_map([group_id], |r| {
            let started_at_ms: i64 = r.get(11)?;
            Ok((started_at_ms, row_to_turn_summary(r)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.id.cmp(&a.1.id)));
    Ok(rows.into_iter().map(|(_, t)| t).collect())
}

fn query_turns<P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    params: P,
) -> ApiResult<Vec<TurnSummaryView>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(params, row_to_turn_summary)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn load_dispatches_for_turn(conn: &Connection, turn_id: &str) -> ApiResult<Vec<DispatchView>> {
    let mut stmt = conn.prepare(
        "SELECT id,turn_id,plan_order,phase,plan_item_id,root_bot_id,dispatch_state,observed_epoch,model_key
         FROM swarm_turn_dispatches
         WHERE turn_id=?1
         ORDER BY plan_order ASC",
    )?;
    let rows = stmt
        .query_map([turn_id], |r| {
            Ok(DispatchView {
                id: r.get(0)?,
                turn_id: r.get(1)?,
                plan_order: r.get(2)?,
                phase: r.get(3)?,
                plan_item_id: r.get(4)?,
                root_bot_id: r.get(5)?,
                dispatch_state: r.get(6)?,
                observed_epoch: r.get(7)?,
                model_key: r.get(8)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn recorded_model(model: Option<String>) -> Option<String> {
    model.filter(|value| !value.trim().is_empty())
}

#[cfg(test)]
#[test]
fn missing_and_blank_models_have_no_label() {
    for value in [None, Some(""), Some(" \t\n　")] {
        assert_eq!(recorded_model(value.map(str::to_owned)), None);
    }
}

fn load_runs_for_turn(conn: &Connection, group_id: &str, turn_id: &str) -> ApiResult<Vec<RunView>> {
    let mut stmt = conn.prepare(
        "SELECT r.run_id,r.turn_id,r.dispatch_id,r.root_run_id,r.bot_id,r.admitted_epoch,r.through_source_seq,
                r.process_identity_json,r.terminal_receipt_json,r.drain_receipt_json,r.slot_epoch,m.sender_model
         FROM swarm_turn_runs r
         LEFT JOIN swarm_group_messages m ON m.group_id=?2 AND m.turn_id=r.turn_id
              AND m.run_id=r.run_id AND m.msg_kind='progress'
         WHERE r.turn_id=?1
         ORDER BY r.created_at_ms ASC, r.run_id ASC",
    )?;
    let rows = stmt
        .query_map(params![turn_id, group_id], |r| {
            let ident_raw: Option<String> = r.get(7)?;
            let term_raw: Option<String> = r.get(8)?;
            let drain_raw: Option<String> = r.get(9)?;
            let process_stage = ident_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<ProcessIdentityRecord>(s).ok())
                .map(|p| p.stage);
            let terminal_receipt = term_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<RunReceipt>(s).ok());
            let drain_receipt = drain_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<DrainReceipt>(s).ok());
            Ok(RunView {
                run_id: r.get(0)?,
                sender_model: recorded_model(r.get(11)?),
                turn_id: r.get(1)?,
                dispatch_id: r.get(2)?,
                root_run_id: r.get(3)?,
                bot_id: r.get(4)?,
                admitted_epoch: r.get(5)?,
                through_source_seq: r.get(6)?,
                slot_epoch: r.get(10)?,
                process_stage,
                terminal_receipt,
                drain_receipt,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn summarize_content_md(content: &str) -> String {
    if utf16_len(content) <= MAX_SNAPSHOT_SUMMARY_UTF16 {
        return content.to_owned();
    }
    let mut units = 0usize;
    let mut end_byte = 0usize;
    for (idx, ch) in content.char_indices() {
        let next = units + ch.len_utf16();
        if next > MAX_SNAPSHOT_SUMMARY_UTF16 {
            break;
        }
        units = next;
        end_byte = idx + ch.len_utf8();
    }
    format!("{}…[truncated]", &content[..end_byte])
}

fn query_messages<P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    params: P,
) -> ApiResult<Vec<MessageView>> {
    query_messages_with_body(conn, sql, params, false)
}

fn query_messages_with_body<P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    params: P,
    full: bool,
) -> ApiResult<Vec<MessageView>> {
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query(params)?;
    let mut messages = Vec::new();
    while let Some(r) = rows.next()? {
        let seq: i64 = r.get(0)?;
        let raw_md: String = r.get(7)?;
        let raw_attachments: String = r.get(9)?;
        let value: Value = snapshot_json(&raw_attachments)?;
        let attachments = crate::attachments::parse(Some(&value))?
            .into_iter()
            .map(|item| item.for_read(full))
            .collect();
        messages.push(MessageView {
            seq: seq.to_string(),
            id: r.get(1)?,
            turn_id: r.get(2)?,
            sender_type: r.get(3)?,
            sender_bot_id: r.get(4)?,
            sender_name: r.get(5)?,
            sender_model: recorded_model(r.get(10)?),
            msg_kind: r.get(6)?,
            content_md: if full {
                raw_md
            } else {
                summarize_content_md(&raw_md)
            },
            run_id: r.get(8)?,
            attachments,
        });
    }
    Ok(messages)
}

fn query_active_dispatches_tx(
    tx: &rusqlite::Transaction<'_>,
    turn_id: &str,
) -> ApiResult<Vec<String>> {
    let mut stmt = tx.prepare(
        "SELECT id FROM swarm_turn_dispatches
         WHERE turn_id=?1 AND dispatch_state IN ('starting','accepted')
         ORDER BY plan_order ASC",
    )?;
    let rows = stmt
        .query_map([turn_id], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn bump_group_revision_tx(
    tx: &rusqlite::Transaction<'_>,
    group_id: &str,
    now: i64,
) -> ApiResult<i64> {
    tx.execute(
        "UPDATE swarm_groups SET revision = revision + 1, updated_at_ms = ?2 WHERE id = ?1",
        params![group_id, now],
    )?;
    let rev: i64 = tx.query_row(
        "SELECT revision FROM swarm_groups WHERE id = ?1",
        [group_id],
        |r| r.get(0),
    )?;
    Ok(rev)
}

fn upsert_progress_message_tx(
    tx: &rusqlite::Transaction<'_>,
    group_id: &str,
    turn_id: &str,
    run_id: &str,
    bot_id: &str,
    content_md: &str,
    now: i64,
) -> ApiResult<()> {
    let updated = tx.execute(
        "UPDATE swarm_group_messages
         SET content_md=CASE WHEN slot_epoch>1 THEN 'ep.'||slot_epoch||' · '||?3 ELSE ?3 END
         WHERE group_id=?1 AND run_id=?2 AND msg_kind='progress'",
        params![group_id, run_id, content_md],
    )?;
    if updated == 0 {
        tx.execute(
            "INSERT INTO swarm_group_messages(id,group_id,turn_id,sender_type,sender_bot_id,sender_name,msg_kind,content_md,run_id,root_run_id,created_at_ms,slot_id,slot_epoch)
             SELECT ?1,?2,?3,'member',?4,?4,'progress',
                    CASE WHEN slot_epoch>1 THEN 'ep.'||slot_epoch||' · '||?5 ELSE ?5 END,
                    run_id,root_run_id,?7,slot_id,slot_epoch
             FROM swarm_turn_runs WHERE run_id=?6",
            params![new_uuid(), group_id, turn_id, bot_id, content_md, run_id, now],
        )?;
    }
    Ok(())
}

fn has_queue_capacity(tx: &Transaction<'_>, requested: usize) -> ApiResult<bool> {
    let queued: i64 = tx.query_row(
        "SELECT COUNT(*) FROM swarm_turn_dispatches WHERE dispatch_state='queued'",
        [],
        |r| r.get(0),
    )?;
    Ok(queued + requested as i64 <= MAX_QUEUED_DISPATCHES)
}

fn close_turn(
    tx: &Transaction<'_>,
    claimed: &ClaimedRun,
    status: &str,
    summary: Option<&str>,
    error: Option<(&'static str, &str)>,
    now: i64,
) -> ApiResult<()> {
    let (error_code, error_message) = error.unzip();
    tx.execute(
        "UPDATE swarm_group_turns SET status=?2, summary_text=?3, error_code=?4, error_message=?5,
         updated_at_ms=?6, finished_at_ms=CASE WHEN ?2='waiting_user' THEN NULL ELSE ?6 END
         WHERE id=?1",
        params![
            claimed.turn_id,
            status,
            summary,
            error_code,
            error_message,
            now
        ],
    )?;
    insert_audit_tx(
        tx,
        &AuditEntry {
            actor_source: "system",
            actor_user: "runtime",
            request_id: &new_uuid(),
            action: if status == "completed" {
                "turn.complete"
            } else if error_code == Some("OUTCOME_UNKNOWN") {
                "turn.unknown"
            } else {
                "turn.settle"
            },
            target_type: "turn",
            target_id: Some(&claimed.turn_id),
            outcome: match status {
                "completed" | "partial" => "ok",
                "waiting_user" if error_code == Some("OUTCOME_UNKNOWN") => "unknown",
                _ => "failed",
            },
            error_code,
            summary: json!({"groupId": claimed.group_id, "runId": claimed.run_id, "status": status}),
        },
    )
}

fn insert_coordinator_message(
    tx: &Transaction<'_>,
    claimed: &ClaimedRun,
    kind: &str,
    content: &str,
    mentions: &[&str],
    now: i64,
) -> ApiResult<i64> {
    let real:bool=tx.query_row("SELECT json_extract(config_snapshot_json,'$.team') IS NOT NULL FROM swarm_group_turns WHERE id=?1",[&claimed.turn_id],|r|r.get(0))?;
    tx.execute(
        "INSERT INTO swarm_group_messages(id,group_id,turn_id,sender_type,sender_bot_id,sender_name,sender_agent,msg_kind,content_md,mentions_json,run_id,root_run_id,created_at_ms)
         VALUES (?1,?2,?3,'coordinator',?4,'群主',?5,?6,?7,?8,?9,?9,?10)",
        params![new_uuid(), claimed.group_id, claimed.turn_id, claimed.bot_id, if real {"codex"}else{OFFLINE_STUB_AGENT}, kind, content, json!(mentions).to_string(), claimed.run_id, now],
    )?;
    Ok(tx.last_insert_rowid())
}

fn finish_plan(
    dir: &Path,
    tx: &Transaction<'_>,
    claimed: &ClaimedRun,
    output: Option<&str>,
    live_bots: Option<&HashMap<String, BotEntry>>,
    now: i64,
) -> ApiResult<Vec<String>> {
    let fail_plan = |code, message| {
        close_turn(
            tx,
            claimed,
            "waiting_user",
            None,
            Some((code, message)),
            now,
        )?;
        Ok(Vec::new())
    };
    let (installed, raw_input, raw_config): (bool, String, String) = tx.query_row(
        "SELECT plan_json IS NOT NULL, input_snapshot_json, config_snapshot_json
         FROM swarm_group_turns WHERE id=?1",
        [&claimed.turn_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let comparison = comparison::frozen(&snapshot_json(&raw_input)?)?;
    let missing_comparison = || {
        fail_plan(
            "COMPARISON_PLAN_MISSING",
            "群主未发布指定 Bot 的唯一离线对比任务，未派发任何成员。",
        )
    };
    let Some((raw, plan)) = output.and_then(|raw| Some((raw, Plan::parse(raw)?))) else {
        return if comparison.is_some() {
            missing_comparison()
        } else {
            fail_plan(
                "PLAN_INVALID",
                "没有可用的合规离线计划；若无可用成员，可明确选择 /直答。未派发成员。",
            )
        };
    };
    if installed {
        return Err(ApiError::new("STATE_CONFLICT", "本轮已发布计划。"));
    }
    let config: FrozenBots = snapshot_json(&raw_config)?;
    let group = load_active_group(tx, &claimed.group_id)?;
    let authorized_planner = config.coordinator_bot_id == claimed.bot_id
        && group.is_some()
        && live_bots.is_some_and(|bots| {
            check_live_bot_execution_policy(bots, &claimed.bot_id, true).is_ok()
        });
    let (items, comparison_plan_item_id) = match plan {
        Plan::Assign {
            items,
            comparison_plan_item_id,
            ..
        } => (items, comparison_plan_item_id),
        Plan::DirectAnswer { text, .. } => {
            if comparison.is_some() {
                return missing_comparison();
            }
            if !authorized_planner {
                return fail_plan("POLICY_REVOKED", "群主执行权限已撤销。");
            }
            insert_coordinator_message(tx, claimed, "chat", &text, &[], now)?;
            close_turn(tx, claimed, "completed", Some(&text), None, now)?;
            return Ok(Vec::new());
        }
    };
    if !comparison::plan_binds(
        comparison.as_ref(),
        comparison_plan_item_id.as_deref(),
        &items,
    ) {
        return missing_comparison();
    }
    let peers = match peer_list(dir, &claimed.bot_id) {
        Ok(list) => list,
        Err(_) => return fail_plan("POLICY_REVOKED", "无法确认群主协作权限，未派工。"),
    };
    let eligible = |id: &str| {
        group.is_some()
            && (peers.is_empty() || peers.iter().any(|peer| peer == id))
            && live_bots.is_some_and(|bots| check_live_bot_execution_policy(bots, id, true).is_ok())
    };
    let mut public = String::from(if config.team.is_some() {
        "协作计划："
    } else {
        "离线协作计划（未调用模型）："
    });
    let mut mentions = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let Some(bot) = config.member_bots.iter().find(|b| {
            b.id == item.bot_id
                && eligible(&b.id)
                && config
                    .team
                    .as_ref()
                    .is_none_or(|team| team.current(dir, &b.id).is_ok())
        }) else {
            return fail_plan(
                "PLAN_INVALID",
                "计划包含未获准或已撤权成员，未派发任何成员。",
            );
        };
        if let Err(err) = comparison::authorize_peer(authorized_planner, true, 0, item) {
            return fail_plan(err.code, &err.message);
        }
        let is_comparison_task = comparison_plan_item_id.as_deref() == Some(&item.item_id);
        if config.team.is_none() && !offline::matches_task(index, is_comparison_task, &item.task) {
            return fail_plan("PLAN_INVALID", "计划包含未支持的离线任务，未派发任何成员。");
        }
        if !mentions.contains(&bot.id.as_str()) {
            mentions.push(bot.id.as_str());
        }
        let name = if bot.name.trim().is_empty() {
            &bot.id
        } else {
            &bot.name
        };
        let name = offline::excerpt(&name.replace(char::is_control, " "), 12);
        public.push_str(&format!(
            "\n- @{name}：{}",
            offline::excerpt(&item.summary, if config.team.is_some() { 120 } else { 10 })
        ));
        if is_comparison_task {
            public.push_str(if config.team.is_some() {
                "（本项并行对比所选模型）"
            } else {
                "（本项比较离线方案，不是模型）"
            });
        }
    }
    let dispatches: Vec<_> = items
        .iter()
        .flat_map(|item| comparison::task(&item.bot_id, Some(&item.item_id), comparison.as_ref()))
        .collect();
    let targets: Vec<_> = dispatches
        .iter()
        .map(|dispatch| dispatch.bot_id.to_owned())
        .collect();
    if let Err(err) =
        comparison::check_conflicts(tx, Some(&claimed.turn_id), &targets, comparison.as_ref())
            .and_then(|_| settings::check_submit(dir))
            .and_then(|_| settings::check_capacity(tx, dir, &targets))
    {
        return fail_plan(err.code, &err.message);
    }
    if !has_queue_capacity(tx, dispatches.len())? {
        return fail_plan(
            "BUSY",
            "待派发任务达到上限，未派发任何成员，可稍后重新发送。",
        );
    }
    let seq = insert_coordinator_message(tx, claimed, "plan", &public, &mentions, now)?;
    tx.execute(
        "UPDATE swarm_group_turns SET plan_json=?2, plan_message_seq=?3, status='running', updated_at_ms=?4 WHERE id=?1",
        params![claimed.turn_id, raw, seq, now],
    )?;
    let mut queued = Vec::with_capacity(dispatches.len());
    for (index, dispatch) in dispatches.iter().enumerate() {
        let id = new_uuid();
        tx.execute(
            "INSERT INTO swarm_turn_dispatches(id,turn_id,plan_order,phase,plan_item_id,root_bot_id,model_key,dispatch_state,observed_epoch,updated_at_ms)
             VALUES (?1,?2,?3,'member',?4,?5,?6,'queued',?7,?8)",
            params![id, claimed.turn_id, index + 1, dispatch.item_id, dispatch.bot_id, dispatch.model_key, claimed.admitted_epoch, now],
        )?;
        queued.push(id);
    }
    insert_audit_tx(
        tx,
        &AuditEntry {
            actor_source: "system",
            actor_user: "runtime",
            request_id: &new_uuid(),
            action: "turn.publish_plan",
            target_type: "turn",
            target_id: Some(&claimed.turn_id),
            outcome: "ok",
            error_code: None,
            summary: json!({"planMessageSeq": seq, "dispatchCount": queued.len()}),
        },
    )?;
    Ok(queued)
}

fn member_outcomes(conn: &Connection, turn_id: &str) -> ApiResult<Vec<(String, bool, String)>> {
    let mut stmt = conn.prepare(
        "SELECT d.root_bot_id, r.terminal_receipt_json FROM swarm_turn_dispatches d
         JOIN swarm_turn_runs r ON r.turn_id=d.turn_id AND r.dispatch_id=d.id AND r.run_id=d.receipt_id
         WHERE d.turn_id=?1 AND d.phase='member' AND d.dispatch_state='settled'
           AND r.drain_receipt_json IS NOT NULL ORDER BY d.plan_order",
    )?;
    let rows = stmt.query_map([turn_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    rows.map(|row| {
        let (bot, raw) = row?;
        let receipt: RunReceipt = snapshot_json(&raw)?;
        Ok((
            bot,
            receipt.status == "completed",
            receipt
                .summary
                .unwrap_or_else(|| "没有可用结果。".to_owned()),
        ))
    })
    .collect()
}

fn finish_members(
    dir: &Path,
    tx: &Transaction<'_>,
    claimed: &ClaimedRun,
    trigger_mode: &str,
    live_bots: Option<&HashMap<String, BotEntry>>,
    allow_stub: bool,
    now: i64,
) -> ApiResult<Vec<String>> {
    let (in_flight, unknown): (i64, i64) = tx.query_row(
        "SELECT COALESCE(SUM(dispatch_state IN ('queued','starting','accepted')),0),
                COALESCE(SUM(dispatch_state NOT IN ('queued','starting','accepted','settled')),0)
         FROM swarm_turn_dispatches WHERE turn_id=?1",
        [&claimed.turn_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if in_flight > 0 {
        return Ok(Vec::new());
    }
    if tx.query_row(
        "SELECT error_code IS 'PEER_DENIED' FROM swarm_group_turns WHERE id=?1",
        [&claimed.turn_id],
        |r| r.get::<_, bool>(0),
    )? {
        close_turn(
            tx,
            claimed,
            "waiting_user",
            None,
            Some(("PEER_DENIED", "未派发：协作授权或容量不足。")),
            now,
        )?;
        return Ok(Vec::new());
    }
    if unknown > 0 {
        close_turn(
            tx,
            claimed,
            "waiting_user",
            None,
            Some((
                "OUTCOME_UNKNOWN",
                "部分派发结果待核实，已保留已完成成果，不自动重派。",
            )),
            now,
        )?;
        return Ok(Vec::new());
    }
    if let Some(queued) = recovery::advance(dir, tx, claimed, live_bots, allow_stub, now)? {
        return Ok(queued);
    }
    let outcomes = member_outcomes(tx, &claimed.turn_id)?;
    let count: usize = tx.query_row(
        "SELECT COUNT(*) FROM swarm_turn_dispatches WHERE turn_id=?1 AND phase='member'",
        [&claimed.turn_id],
        |r| r.get(0),
    )?;
    if outcomes.len() != count {
        close_turn(
            tx,
            claimed,
            "waiting_user",
            None,
            Some(("OUTCOME_UNKNOWN", "成员回执或出清证据缺失，不能汇总。")),
            now,
        )?;
        return Ok(Vec::new());
    }
    let succeeded = outcomes.iter().filter(|(_, ok, _)| *ok).count();
    if succeeded == 0 {
        close_turn(
            tx,
            claimed,
            "failed",
            None,
            Some(("MEMBERS_FAILED", "成员执行失败，没有可用结果。")),
            now,
        )?;
    } else if trigger_mode == "mention" {
        let result = if let [(_, _, one)] = outcomes.as_slice() {
            one.clone()
        } else {
            format!(
                "点名任务：{succeeded}/{} 项完成，结果见成员卡片。",
                outcomes.len()
            )
        };
        let status = if succeeded == outcomes.len() {
            "completed"
        } else {
            "partial"
        };
        close_turn(tx, claimed, status, Some(&result), None, now)?;
    } else {
        let raw_config: String = tx.query_row(
            "SELECT config_snapshot_json FROM swarm_group_turns WHERE id=?1",
            [&claimed.turn_id],
            |r| r.get(0),
        )?;
        let config: FrozenBots = snapshot_json(&raw_config)?;
        let coord = &config.coordinator_bot_id;
        let group = load_active_group(tx, &claimed.group_id)?;
        if group.is_none()
            || live_bots
                .is_none_or(|bots| check_live_bot_execution_policy(bots, coord, true).is_err())
        {
            close_turn(
                tx,
                claimed,
                "waiting_user",
                None,
                Some(("POLICY_REVOKED", "群主汇总权限已撤销，成员成果已保留。")),
                now,
            )?;
        } else if let Err(err) = settings::check_capacity(tx, dir, std::slice::from_ref(coord)) {
            close_turn(
                tx,
                claimed,
                "waiting_user",
                None,
                Some((err.code, &err.message)),
                now,
            )?;
        } else if !has_queue_capacity(tx, 1)? {
            close_turn(
                tx,
                claimed,
                "waiting_user",
                None,
                Some(("BUSY", "汇总未排入队列，成员成果已保留。")),
                now,
            )?;
        } else {
            let id = new_uuid();
            tx.execute(
                "INSERT INTO swarm_turn_dispatches(id,turn_id,plan_order,phase,root_bot_id,dispatch_state,observed_epoch,updated_at_ms)
                 VALUES (?1,?2,?3,'summary',?4,'queued',?5,?6)",
                params![id, claimed.turn_id, count + 1, coord, claimed.admitted_epoch, now],
            )?;
            return Ok(vec![id]);
        }
    }
    Ok(Vec::new())
}

fn insert_audit_tx(tx: &rusqlite::Transaction<'_>, entry: &AuditEntry<'_>) -> ApiResult<()> {
    let serialized = entry.summary.to_string();
    let summary_str = if serialized.len() <= 4096 {
        serialized
    } else {
        "{\"truncated\":true}".to_owned()
    };
    tx.execute(
        "INSERT INTO swarm_audit_logs(id,at_ms,actor_source,actor_user,request_id,action,target_type,target_id,outcome,error_code,summary_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        params![
            new_uuid(),
            now_ms(),
            entry.actor_source,
            entry.actor_user,
            entry.request_id,
            entry.action,
            entry.target_type,
            entry.target_id,
            entry.outcome,
            entry.error_code,
            summary_str
        ],
    )?;
    Ok(())
}

fn parse_free_text_mentions(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '@' {
            let prev_blocks = i > 0
                && (chars[i - 1].is_ascii_alphanumeric()
                    || matches!(chars[i - 1], '.' | '_' | '-' | '/'));
            if !prev_blocks && i + 1 < chars.len() {
                let start = i + 1;
                let mut end = start;
                while end < chars.len()
                    && (chars[end].is_alphanumeric() || matches!(chars[end], '_' | '-'))
                {
                    end += 1;
                }
                let followed_by_scoped_or_domain = end < chars.len()
                    && (chars[end] == '/'
                        || (chars[end] == '.'
                            && end + 1 < chars.len()
                            && chars[end + 1].is_ascii_alphanumeric()));
                if end > start && !followed_by_scoped_or_domain {
                    out.push(chars[start..end].iter().collect());
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}
