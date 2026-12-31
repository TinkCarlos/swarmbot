//! Desktop-only group settings, over the existing same-UID socket. A workspace is metadata, never an execution grant.
use super::{
    insert_audit_tx, load_bot_summaries, load_bots, ApiError, ApiResult, AuditEntry, Storage,
};
use crate::{
    now_ms, sha256_hex, utf16_len, MAX_ACTIVE_GROUPS, MAX_GROUP_MEMBERS, MAX_GROUP_NAME_UTF16,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupForm {
    pub name: String,
    pub coordinator_bot_id: String,
    pub member_bot_ids: Vec<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub workspace_dir: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupDetails {
    pub id: String,
    pub status: String,
    pub config_revision: String,
    pub workspace_label: Option<String>,
    pub form: GroupForm,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ArchivedGroup {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Request {
    Bots,
    Get {
        group_id: String,
    },
    ListArchived {
        after: Option<String>,
    },
    Create {
        create_id: String,
        form: GroupForm,
    },
    Update {
        group_id: String,
        expected_config_revision: String,
        form: GroupForm,
    },
    Archive {
        group_id: String,
        expected_config_revision: String,
    },
    Restore {
        group_id: String,
        expected_config_revision: String,
        form: Option<GroupForm>,
    },
    Delete {
        group_id: String,
        expected_config_revision: String,
        confirm: bool,
    },
}

pub fn handle(st: &mut Storage, actor: &str, request_id: &str, body: Value) -> ApiResult<Value> {
    let request = serde_json::from_value(body)
        .map_err(|e| ApiError::new("INVALID_REQUEST", format!("群设置请求格式无效：{e}")))?;
    let data_dir = st.data_dir.clone();
    match request {
        Request::Bots => Ok(json!({"ok": true, "bots": load_bot_summaries(&data_dir)?})),
        Request::Get { group_id } => {
            Ok(json!({"ok": true, "group": get(&st.conn, &group_id)?.details}))
        }
        Request::ListArchived { after } => list_archived(&st.conn, after.as_deref()),
        Request::Create { create_id, form } => {
            if !matches!(uuid::Uuid::parse_str(&create_id), Ok(id) if !id.is_nil() && id.to_string() == create_id)
            {
                return Err(ApiError::new(
                    "INVALID_REQUEST",
                    "新建群组的 createId 须是规范 UUID。",
                ));
            }
            let hash = sha256_hex(json!(form).to_string().as_bytes());
            if let Some(reply) = previous_create(&st.conn, actor, &create_id, &hash)? {
                return Ok(reply);
            }
            let workspace = validate_form(&data_dir, &form)?;
            let tx = st
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            if let Some(reply) = previous_create(&tx, actor, &create_id, &hash)? {
                return Ok(reply);
            }
            check_active_capacity(&tx)?;
            let now = now_ms();
            tx.execute(
                "INSERT INTO swarm_groups(id,name,workspace_dir,workspace_identity,coordinator_bot_id,revision,created_at_ms,updated_at_ms)
                 VALUES (?1,?2,?3,?4,?5,1,?6,?6)",
                params![create_id, form.name.trim(), workspace.as_ref().map(|w| &w.path), workspace.as_ref().map(|w| &w.identity), form.coordinator_bot_id, now],
            )?;
            replace_members(&tx, &create_id, &form.member_bot_ids, now)?;
            audit(
                &tx,
                actor,
                request_id,
                &create_id,
                "group.create",
                json!({"memberCount": form.member_bot_ids.len(), "createHash": hash}),
            )?;
            finish(tx, &create_id)
        }
        Request::Update {
            group_id,
            expected_config_revision,
            form,
        } => {
            let tx = st
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            let current = checked_group(&tx, &group_id, &expected_config_revision)?;
            if current.details.status != "active" {
                return Err(ApiError::new(
                    "GROUP_ARCHIVED",
                    "请先恢复归档群，再编辑群组。",
                ));
            }
            let workspace = validate_form(&data_dir, &form)?;
            check_binding(&current, &form, workspace.as_ref())?;
            let now = now_ms();
            tx.execute(
                "UPDATE swarm_groups SET name=?2,workspace_dir=?3,workspace_identity=?4,coordinator_bot_id=?5,revision=revision+1,updated_at_ms=?6 WHERE id=?1",
                params![group_id, form.name.trim(), workspace.as_ref().map(|w| &w.path), workspace.as_ref().map(|w| &w.identity), form.coordinator_bot_id, now],
            )?;
            if current.details.form.member_bot_ids != form.member_bot_ids {
                replace_members(&tx, &group_id, &form.member_bot_ids, now)?;
            }
            audit(
                &tx,
                actor,
                request_id,
                &group_id,
                "group.update",
                json!({"memberCount": form.member_bot_ids.len(),"directoryChanged":current.details.form.workspace_dir.as_ref()!=workspace.as_ref().map(|w|&w.path)}),
            )?;
            finish(tx, &group_id)
        }
        Request::Archive {
            group_id,
            expected_config_revision,
        } => transition(
            st,
            actor,
            request_id,
            &group_id,
            &expected_config_revision,
            Lifecycle::Archive,
        ),
        Request::Restore {
            group_id,
            expected_config_revision,
            form,
        } => transition(
            st,
            actor,
            request_id,
            &group_id,
            &expected_config_revision,
            Lifecycle::Restore(form),
        ),
        Request::Delete {
            group_id,
            expected_config_revision,
            confirm,
        } => {
            if !confirm {
                return Err(ApiError::new(
                    "GROUP_DELETE_CONFIRMATION_REQUIRED",
                    "删除群组需要二次确认。",
                ));
            }
            transition(
                st,
                actor,
                request_id,
                &group_id,
                &expected_config_revision,
                Lifecycle::Delete,
            )
        }
    }
}

struct StoredGroup {
    details: GroupDetails,
    workspace_identity: Option<String>,
}

fn check_binding(
    group: &StoredGroup,
    requested: &GroupForm,
    workspace: Option<&Workspace>,
) -> ApiResult<()> {
    let stored = &group.details.form.workspace_dir;
    let unchanged =
        requested.workspace_dir == *stored || workspace.map(|w| &w.path) == stored.as_ref();
    if unchanged
        && (workspace.map(|w| &w.path) != stored.as_ref()
            || workspace.map(|w| &w.identity) != group.workspace_identity.as_ref())
    {
        return Err(ApiError::new(
            "INVALID_WORKSPACE",
            "原工作区目录已被替换，请先清空目录保存，再重新绑定。",
        ));
    }
    Ok(())
}

pub(super) fn bound_directory(conn: &Connection, id: &str, revision: &str) -> ApiResult<String> {
    let current = get(conn, id)?;
    if current.details.config_revision != revision || current.details.status != "active" {
        return Err(ApiError::new(
            "STATE_CONFLICT",
            "群配置已变，请重新确认交付目录。",
        ));
    }
    let workspace = workspace_metadata(current.details.form.workspace_dir.as_deref())?;
    check_binding(&current, &current.details.form, workspace.as_ref())?;
    workspace
        .map(|w| w.path)
        .ok_or_else(|| ApiError::new("NO_WORKSPACE", "请先在群管理中绑定交付目录。"))
}

fn get(conn: &Connection, id: &str) -> ApiResult<StoredGroup> {
    // Use the last settings mutation, not the running chat's projection revision, for compare-and-swap.
    let mut group = conn.query_row(
        "SELECT g.name,g.coordinator_bot_id,g.workspace_dir,g.workspace_identity,g.status,
                a.id,a.action
         FROM swarm_groups g LEFT JOIN swarm_audit_logs a ON a.rowid = (
            SELECT rowid FROM swarm_audit_logs WHERE target_type='group' AND target_id=g.id AND outcome='ok'
              AND action IN ('group.create','group.update','group.archive','group.restore','group.delete')
            ORDER BY rowid DESC LIMIT 1
         ) WHERE g.id=?1",
        [id],
        |r| {
            let status: String = r.get(4)?;
            let action: Option<String> = r.get(6)?;
            let visible_status = match (status.as_str(), action.as_deref()) {
                ("active", _) => "active",
                ("deleted", Some("group.archive")) => "archived",
                _ => "deleted",
            };
            let workspace_dir: Option<String> = r.get(2)?;
            let workspace_label = workspace_dir.as_deref().map(|path| {
                Path::new(path).file_name().and_then(|v| v.to_str()).unwrap_or(path).to_owned()
            });
            Ok(StoredGroup {
                workspace_identity: r.get(3)?,
                details: GroupDetails {
                    id: id.into(),
                    status: visible_status.into(),
                    config_revision: r.get::<_, Option<String>>(5)?.unwrap_or_else(|| "legacy".into()),
                    workspace_label,
                    form: GroupForm { name: r.get(0)?, coordinator_bot_id: r.get(1)?, workspace_dir, member_bot_ids: Vec::new() },
                },
            })
        },
    ).optional()?.filter(|g| g.details.status != "deleted")
        .ok_or_else(|| ApiError::new("NOT_FOUND", "群组不存在或已删除。"))?;
    let mut stmt = conn.prepare(
        "SELECT bot_id FROM swarm_group_members WHERE group_id=?1 ORDER BY display_order",
    )?;
    group.details.form.member_bot_ids = stmt
        .query_map([id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(group)
}

pub(crate) fn read_for_attachment(dir: &Path, id: &str) -> ApiResult<GroupDetails> {
    Ok(get(&super::readonly_connection(dir)?, id)?.details)
}

pub(super) fn validate_attachment_scope(
    conn: &Connection,
    id: &str,
    revision: &str,
) -> ApiResult<()> {
    if bound_directory(conn, id, revision).is_err() {
        return Err(ApiError::new(
            "INVALID_ATTACHMENT",
            "群绑定工作区已变更或不可用；请重新选择附件。",
        ));
    }
    Ok(())
}

fn checked_group(tx: &Transaction<'_>, id: &str, expected: &str) -> ApiResult<StoredGroup> {
    let group = get(tx, id)?;
    if expected != group.details.config_revision {
        return Err(ApiError::new(
            "GROUP_CONFIG_CONFLICT",
            "群设置已被其他操作修改，当前输入未覆盖已保存内容。请重新读取后再编辑。",
        ));
    }
    Ok(group)
}

fn list_archived(conn: &Connection, after: Option<&str>) -> ApiResult<Value> {
    const PAGE_SIZE: usize = 50;
    let mut stmt = conn.prepare(
        "SELECT g.id,g.name FROM swarm_groups g WHERE g.status='deleted' AND g.id>?1
         AND 'group.archive'=(SELECT action FROM swarm_audit_logs WHERE target_type='group' AND target_id=g.id
           AND outcome='ok' AND action IN ('group.archive','group.restore','group.delete') ORDER BY rowid DESC LIMIT 1)
         ORDER BY g.id LIMIT ?2",
    )?;
    let mut items: Vec<ArchivedGroup> = stmt
        .query_map(params![after.unwrap_or(""), PAGE_SIZE + 1], |r| {
            Ok(ArchivedGroup {
                id: r.get(0)?,
                name: r.get(1)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    let next = if items.len() > PAGE_SIZE {
        items.pop();
        items.last().map(|item| item.id.clone())
    } else {
        None
    };
    Ok(json!({"ok": true, "items": items, "next": next}))
}

fn previous_create(
    conn: &Connection,
    actor: &str,
    id: &str,
    hash: &str,
) -> ApiResult<Option<Value>> {
    let existing: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_groups WHERE id=?1)",
        [id],
        |r| r.get(0),
    )?;
    if !existing {
        return Ok(None);
    }
    let same: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM swarm_audit_logs WHERE target_type='group' AND target_id=?1
          AND actor_user=?2 AND action='group.create' AND outcome='ok' AND json_extract(summary_json,'$.createHash')=?3)",
        params![id, actor, hash], |r| r.get(0),
    )?;
    if !same {
        return Err(ApiError::new(
            "IDEMPOTENCY_CONFLICT",
            "此新建请求编号已用于不同输入；请先核对现有群组，再重新新建。",
        ));
    }
    let group = get(conn, id)?.details;
    if group.status != "active" {
        return Err(ApiError::new(
            "GROUP_ARCHIVED",
            "此请求已创建群组，但群组随后被归档；请在归档列表核对。",
        ));
    }
    Ok(Some(json!({"ok": true, "group": group})))
}

fn finish(tx: Transaction<'_>, id: &str) -> ApiResult<Value> {
    let group = get(&tx, id)?.details;
    tx.commit()?;
    Ok(json!({"ok": true, "group": group}))
}

struct Workspace {
    path: String,
    identity: String,
}

fn workspace_metadata(value: Option<&str>) -> ApiResult<Option<Workspace>> {
    let Some(value) = value else { return Ok(None) };
    let path = Path::new(value);
    if !path.is_absolute() {
        return Err(ApiError::new(
            "INVALID_WORKSPACE",
            "工作区须填写存在且可读的本机绝对目录，或留空。",
        ));
    }
    let invalid = |e| {
        ApiError::new(
            "INVALID_WORKSPACE",
            format!("工作区无法作为可读目录绑定：{e}"),
        )
    };
    let canonical = fs::canonicalize(path).map_err(invalid)?;
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(&canonical)
        .map_err(invalid)?;
    let stat = dir.metadata().map_err(invalid)?;
    let path = canonical.into_os_string().into_string().map_err(|_| {
        ApiError::new(
            "INVALID_WORKSPACE",
            "归一后的工作区目录不是有效 UTF-8 路径。",
        )
    })?;
    Ok(Some(Workspace {
        path,
        identity: format!("dev-ino:v1:{}:{}", stat.dev(), stat.ino()),
    }))
}

fn validate_form(data_dir: &Path, form: &GroupForm) -> ApiResult<Option<Workspace>> {
    let name_len = utf16_len(form.name.trim());
    if !(1..=MAX_GROUP_NAME_UTF16).contains(&name_len) {
        return Err(ApiError::new(
            "INVALID_GROUP_NAME",
            "群名称去首尾空白后须为 1～80 个 UTF-16 单元。",
        ));
    }
    if form.coordinator_bot_id.is_empty() {
        return Err(ApiError::new(
            "INVALID_COORDINATOR",
            "请选择一个已启用的群主 Bot。",
        ));
    }
    if !(1..=MAX_GROUP_MEMBERS).contains(&form.member_bot_ids.len()) {
        return Err(ApiError::new(
            "INVALID_MEMBERS",
            "请选择 1～20 个专职成员。",
        ));
    }
    let bots = load_bots(data_dir)?;
    let valid_bot = |id: &str| {
        id.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        }) && bots.get(id).is_some_and(|bot| bot.enabled)
    };
    if !valid_bot(&form.coordinator_bot_id) {
        return Err(ApiError::new(
            "INVALID_COORDINATOR",
            "群主 Bot 不存在、未启用或 ID 不合法。",
        ));
    }
    let mut seen = BTreeSet::new();
    for member in &form.member_bot_ids {
        if *member == form.coordinator_bot_id {
            return Err(ApiError::new(
                "INVALID_MEMBERS",
                "群主不能同时担任本群专职成员。",
            ));
        }
        if !seen.insert(member) {
            return Err(ApiError::new(
                "INVALID_MEMBERS",
                "同一专职成员不能重复添加。",
            ));
        }
        if !valid_bot(member) {
            return Err(ApiError::new(
                "INVALID_MEMBERS",
                format!("成员 Bot 不存在、未启用或 ID 不合法：{member}"),
            ));
        }
    }
    workspace_metadata(form.workspace_dir.as_deref())
}

fn check_active_capacity(tx: &Transaction<'_>) -> ApiResult<()> {
    let count: i64 = tx.query_row(
        "SELECT COUNT(*) FROM swarm_groups WHERE status='active'",
        [],
        |r| r.get(0),
    )?;
    if count >= MAX_ACTIVE_GROUPS {
        return Err(ApiError::new(
            "GROUP_LIMIT",
            "活跃群组已达上限 200，请先归档一组。",
        ));
    }
    Ok(())
}

fn replace_members(tx: &Transaction<'_>, id: &str, members: &[String], now: i64) -> ApiResult<()> {
    tx.execute("DELETE FROM swarm_group_members WHERE group_id=?1", [id])?;
    let mut stmt = tx.prepare("INSERT INTO swarm_group_members(group_id,bot_id,display_order,added_at_ms) VALUES (?1,?2,?3,?4)")?;
    for (order, member) in members.iter().enumerate() {
        stmt.execute(params![id, member, order as i64, now])?;
    }
    Ok(())
}

fn audit(
    tx: &Transaction<'_>,
    actor: &str,
    request_id: &str,
    id: &str,
    action: &str,
    summary: Value,
) -> ApiResult<()> {
    insert_audit_tx(
        tx,
        &AuditEntry {
            actor_source: "desktop",
            actor_user: actor,
            request_id,
            action,
            target_type: "group",
            target_id: Some(id),
            outcome: "ok",
            error_code: None,
            summary,
        },
    )
}

enum Lifecycle {
    Archive,
    Restore(Option<GroupForm>),
    Delete,
}

fn transition(
    st: &mut Storage,
    actor: &str,
    request_id: &str,
    id: &str,
    expected: &str,
    action: Lifecycle,
) -> ApiResult<Value> {
    let data_dir = st.data_dir.clone();
    let tx = st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let group = checked_group(&tx, id, expected)?;
    match (&action, group.details.status.as_str()) {
        (Lifecycle::Archive, "active")
        | (Lifecycle::Restore(_), "archived")
        | (Lifecycle::Delete, _) => {}
        _ => {
            return Err(ApiError::new(
                "INVALID_GROUP_STATE",
                "群组状态已变，请重新读取后操作。",
            ))
        }
    }
    let now = now_ms();
    let audit_action = match action {
        Lifecycle::Restore(ref proposed) => {
            check_active_capacity(&tx)?;
            let form = proposed.as_ref().unwrap_or(&group.details.form);
            let workspace = validate_form(&data_dir, form)?;
            check_binding(&group, form, workspace.as_ref())?;
            tx.execute(
                "UPDATE swarm_groups SET status='active',deleted_at_ms=NULL,revision=revision+1,updated_at_ms=?2,
                 name=?3,coordinator_bot_id=?4,workspace_dir=?5,workspace_identity=?6 WHERE id=?1",
                params![id, now, form.name.trim(), form.coordinator_bot_id, workspace.as_ref().map(|w| &w.path), workspace.as_ref().map(|w| &w.identity)],
            )?;
            if group.details.form.member_bot_ids != form.member_bot_ids {
                replace_members(&tx, id, &form.member_bot_ids, now)?;
            }
            "group.restore"
        }
        Lifecycle::Archive | Lifecycle::Delete => {
            let open: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM swarm_group_turns t WHERE t.group_id=?1 AND (
                  t.status IN ('pending','planning','running','verifying','recovering','waiting_user','stopping')
                  OR t.error_code='OUTCOME_UNKNOWN'
                  OR EXISTS (SELECT 1 FROM swarm_patch_applies p WHERE p.turn_id=t.id AND p.status IN ('queued','starting','unknown'))))",
                [id], |r| r.get(0),
            )?;
            if open {
                return Err(ApiError::new(
                    "GROUP_HAS_OPEN_TURNS",
                    "群组还有在途或待核实的轮次，请先停止或处理后再操作。",
                ));
            }
            let deleting = matches!(action, Lifecycle::Delete);
            tx.execute(
                "UPDATE swarm_groups SET status='deleted',deleted_at_ms=?2,im_bound_channel=NULL,revision=revision+1,updated_at_ms=?2,
                 workspace_dir=CASE WHEN ?3 THEN NULL ELSE workspace_dir END,
                 workspace_identity=CASE WHEN ?3 THEN NULL ELSE workspace_identity END WHERE id=?1",
                params![id, now, deleting],
            )?;
            if deleting {
                "group.delete"
            } else {
                "group.archive"
            }
        }
    };
    audit(&tx, actor, request_id, id, audit_action, json!({}))?;
    if matches!(action, Lifecycle::Delete) {
        tx.commit()?;
        return Ok(json!({"ok": true, "groupId": id}));
    }
    finish(tx, id)
}
