//! Keyset pagination is scoped to a group, never to gaps in the global sequence.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Default, Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Page {
    pub group_id: String,
    pub before_seq: Option<String>,
    pub after_seq: Option<String>,
    pub seq: Option<String>,
    pub run_id: Option<String>,
    pub limit: Option<usize>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct History {
    pub ok: bool,
    pub items: Vec<MessageView>,
    pub next_cursor: Option<String>,
    pub truncated: bool,
    pub revision: String,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadMarker {
    pub group_id: String,
    pub through_seq: String,
}

fn positive(s: &str) -> ApiResult<i64> {
    s.parse::<i64>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == s)
        .ok_or_else(|| ApiError::new("INVALID_REQUEST", "消息序号应为正十进制整数。"))
}
pub(super) const FIELDS:&str="SELECT seq,id,turn_id,sender_type,sender_bot_id,sender_name,msg_kind,content_md,run_id,attachments_json,sender_model FROM swarm_group_messages WHERE group_id=?1";
pub fn read(dir: &Path, q: &Page) -> ApiResult<History> {
    let limit = q.limit.unwrap_or(DEFAULT_SNAPSHOT_LIMIT);
    if !(1..=MAX_SNAPSHOT_LIMIT).contains(&limit) {
        return Err(ApiError::new("INVALID_LIMIT", "每页可读 1 到 100 条。"));
    }
    let conn = readonly_connection(dir)?;
    let tx = conn.unchecked_transaction()?;
    let group = load_active_group(&tx, &q.group_id)?
        .ok_or_else(|| ApiError::new("NOT_FOUND", "群组不存在。"))?;
    let mut items = match (&q.before_seq, &q.after_seq, &q.seq, &q.run_id) {
        (None, None, None, None) => query_messages(
            &tx,
            &format!("{FIELDS} ORDER BY seq DESC LIMIT ?2"),
            params![q.group_id, limit + 1],
        )?,
        (Some(before), None, None, None) => query_messages(
            &tx,
            &format!("{FIELDS} AND seq<?2 ORDER BY seq DESC LIMIT ?3"),
            params![q.group_id, positive(before)?, limit + 1],
        )?,
        (None, Some(after), None, None) => query_messages(
            &tx,
            &format!("{FIELDS} AND seq>?2 ORDER BY seq ASC LIMIT ?3"),
            params![q.group_id, positive(after)?, limit + 1],
        )?,
        (None, None, Some(seq), None) => query_messages_with_body(
            &tx,
            &format!("{FIELDS} AND seq=?2"),
            params![q.group_id, positive(seq)?],
            true,
        )?,
        (None, None, None, Some(run)) if !run.is_empty() => query_messages_with_body(
            &tx,
            &format!("{FIELDS} AND run_id=?2 ORDER BY seq DESC LIMIT 1"),
            params![q.group_id, run],
            true,
        )?,
        _ => {
            return Err(ApiError::new(
                "INVALID_REQUEST",
                "仅可指定一个分页或定位条件。",
            ))
        }
    };
    if items.is_empty() && (q.seq.is_some() || q.run_id.is_some()) {
        return Err(ApiError::new("NOT_FOUND", "未找到该群内的消息。"));
    }
    let truncated = items.len() > limit;
    items.truncate(limit);
    let next_cursor = items.last().filter(|_| truncated).map(|m| m.seq.clone());
    if q.after_seq.is_none() {
        items.reverse()
    }
    tx.commit()?;
    Ok(History {
        ok: true,
        items,
        next_cursor,
        truncated,
        revision: group.revision,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Watch {
    pub group_id: String,
    pub revision: String,
}

pub(crate) type Changes = std::sync::Arc<(std::sync::Mutex<u64>, std::sync::Condvar)>;

impl Storage {
    pub(crate) fn changes(&self) -> Changes {
        let changes = Changes::default();
        let wake = changes.clone();
        self.conn.commit_hook(Some(move || {
            // Notification is only a hint; the waiter takes the writer lock *after* commit.
            if let Ok(mut serial) = wake.0.lock() {
                *serial = serial.wrapping_add(1);
                wake.1.notify_all();
            }
            false
        }));
        changes
    }

    pub(crate) fn group_revision(&self, group: &str) -> ApiResult<String> {
        self.conn
            .query_row(
                "SELECT revision FROM swarm_groups WHERE id=?1 AND status='active'",
                [group],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .map(|n| n.to_string())
            .ok_or_else(|| ApiError::new("NOT_FOUND", "群组已移除。"))
    }

    pub fn mark_read(&mut self, q: &ReadMarker) -> ApiResult<Value> {
        let seq = positive(&q.through_seq)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM swarm_group_messages WHERE group_id=?1 AND seq=?2)",
            params![q.group_id, seq],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(ApiError::new("NOT_FOUND", "此消息不属于当前群组。"));
        }
        tx.execute("UPDATE swarm_groups SET last_read_seq=?2,revision=revision+1 WHERE id=?1 AND status='active' AND last_read_seq<?2",params![q.group_id,seq])?;
        let group = load_active_group(&tx, &q.group_id)?
            .ok_or_else(|| ApiError::new("NOT_FOUND", "群组不存在。"))?;
        tx.commit()?;
        Ok(json!({"ok":true,"lastReadSeq":group.last_read_seq,"revision":group.revision}))
    }

    pub fn install_offline_team(&self) -> ApiResult<Value> {
        use std::io::Write;
        let dest = self.data_dir.join("bots.json");
        if parse_bot_entries(&dest)?.is_some() {
            return Err(ApiError::new(
                "STATE_CONFLICT",
                "已有助手配置，请在助手管理中编辑。",
            ));
        }
        let bots = [("lead", "群主"), ("notes", "记录员"), ("review", "复核员")]
            .into_iter()
            .map(|(id, name)| BotEntry {
                id: id.into(),
                name: name.into(),
                agent: OFFLINE_STUB_AGENT.into(),
                enabled: true,
                custom_command: None,
            })
            .collect();
        let bytes = serde_json::to_vec(&BotStoreFile { bots })
            .map_err(|e| ApiError::new("INVALID_CONFIG", e.to_string()))?;
        let tmp = self.data_dir.join(format!(".{}.bots", new_uuid()));
        let failure = |e: std::io::Error| {
            ApiError::new("STORAGE_UNAVAILABLE", format!("初始化助手配置失败：{e}"))
        };
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(failure)?;
        let result = file
            .write_all(&bytes)
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::hard_link(&tmp, &dest));
        fs::remove_file(tmp).map_err(failure)?;
        result.map_err(failure)?;
        Ok(json!({"ok":true}))
    }
}
