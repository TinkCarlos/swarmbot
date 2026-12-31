//! Cross-group read-only history search, exact hit validation, and chunked body reads (DB-05, API-22).
use super::*;
use memchr::memmem::Finder;
use rusqlite::{params, params_from_iter, types::ValueRef, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
};
use std::time::{Duration, Instant};

const MAX_SEARCH_HANDLES: usize = 16;
const ACTIVE_GROUP_VISIBILITY_SQL: &str = "g.status='active'
  AND NOT (
      EXISTS (
          SELECT 1 FROM swarm_host_sessions hs
          WHERE hs.owner='workbench'
            AND hs.roster_sha IS NOT NULL
            AND json_extract(hs.roster_sha,'$.kind')='group'
            AND json_extract(hs.roster_sha,'$.targetId')=g.id
            AND COALESCE(json_extract(hs.roster_sha,'$.hidden'),0)=0
      )
      AND NOT EXISTS (
          SELECT 1 FROM swarm_host_sessions hs2
          WHERE hs2.owner='workbench'
            AND hs2.roster_sha IS NOT NULL
            AND json_extract(hs2.roster_sha,'$.kind')='group'
            AND json_extract(hs2.roster_sha,'$.targetId')=g.id
            AND COALESCE(json_extract(hs2.roster_sha,'$.hidden'),0)=0
            AND COALESCE(json_extract(hs2.roster_sha,'$.archived'),0)=0
      )
  )";
const HANDLE_TTL: Duration = Duration::from_secs(300);
const SLICE_ROW_LIMIT: usize = 256;
const SLICE_BYTES_BUDGET: usize = 1024 * 1024;
const SLICE_TIME_BUDGET: Duration = Duration::from_millis(20);
const MAX_NEEDLE_BYTES: usize = 512;
const SNIPPET_CONTEXT_SCALARS: usize = 48;
const SNIPPET_MATCH_SCALARS: usize = 96;
const DEFAULT_HIT_CHUNK: usize = 32 * 1024;
const MAX_HIT_CHUNK: usize = 64 * 1024;
const CONTEXT_LIMIT: i64 = 12;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchReq {
    pub needle: String,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HitKey {
    pub group_id: String,
    pub turn_id: String,
    pub message_id: String,
    pub seq: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocateReq {
    pub key: HitKey,
    pub needle: String,
    pub body_sha: String,
    pub hit_range: [usize; 2],
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadBlockReq {
    pub key: HitKey,
    pub body_sha: String,
    pub offset: usize,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SearchHit {
    key: HitKey,
    group_name: String,
    sender_name: String,
    created_at_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    run_id: Option<String>,
    snippet: String,
    hit_range: [usize; 2],
    body_sha: String,
}

#[derive(Clone)]
struct SearchCursor {
    instance: PathBuf,
    needle: String,
    upper_seq: i64,
    cancelled: Arc<AtomicBool>,
}

struct SearchHandles {
    ring: Mutex<VecDeque<(String, Instant, SearchCursor)>>,
}

impl Default for SearchHandles {
    fn default() -> Self {
        Self {
            ring: Mutex::new(VecDeque::new()),
        }
    }
}

impl SearchHandles {
    fn put(&self, value: SearchCursor) -> String {
        let mut items = self.ring.lock().expect("history search handles lock");
        items.retain(|(_, at, _)| at.elapsed() < HANDLE_TTL);
        if items.len() >= MAX_SEARCH_HANDLES {
            if let Some((_, _, evicted)) = items.pop_front() {
                evicted.cancelled.store(true, Ordering::SeqCst);
            }
        }
        let id = new_uuid();
        items.push_back((id.clone(), Instant::now(), value));
        id
    }

    fn get(&self, id: &str) -> ApiResult<SearchCursor> {
        let mut items = self.ring.lock().expect("history search handles lock");
        items.retain(|(_, at, _)| at.elapsed() < HANDLE_TTL);
        items
            .iter()
            .find(|(key, _, _)| key == id)
            .map(|(_, _, v)| v.clone())
            .ok_or_else(stale_cursor)
    }

    fn cancel_other_needles(&self, instance: &Path, needle: &str) {
        let mut items = self.ring.lock().expect("history search handles lock");
        items.retain(|(_, at, cur)| {
            if at.elapsed() >= HANDLE_TTL {
                cur.cancelled.store(true, Ordering::SeqCst);
                return false;
            }
            if cur.instance == instance && cur.needle != needle {
                cur.cancelled.store(true, Ordering::SeqCst);
                return false;
            }
            true
        });
    }
}

static SEARCH_HANDLES: OnceLock<SearchHandles> = OnceLock::new();

fn stale_cursor() -> ApiError {
    ApiError::new("STALE", "搜索游标已失效或已切换关键词，请重新搜索。")
}

fn hit_gone() -> ApiError {
    ApiError::new("HIT_GONE", "原命中消息已不可用、已变更或所在群组已归档。")
}

fn invalid_req(msg: impl Into<String>) -> ApiError {
    ApiError::new("INVALID_REQUEST", msg)
}

fn normalize_needle(raw: &str) -> ApiResult<&str> {
    let trimmed = raw.trim();
    if raw.len() > MAX_NEEDLE_BYTES * 2 || trimmed.len() > MAX_NEEDLE_BYTES {
        return Err(invalid_req("搜索关键词长度超出限制。"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(invalid_req("搜索关键词不得包含控制字符。"));
    }
    Ok(trimmed)
}

fn validate_id(s: &str, label: &str) -> ApiResult<()> {
    if s.trim().is_empty() || s.len() > 160 || s.chars().any(char::is_control) {
        return Err(invalid_req(format!("{label} 无效。")));
    }
    Ok(())
}

fn positive_seq(s: &str) -> ApiResult<i64> {
    s.parse::<i64>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == s)
        .ok_or_else(|| invalid_req("消息序号应为正十进制整数。"))
}

fn validate_sha256_hex(s: &str) -> ApiResult<()> {
    if s.len() != 64 || !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(invalid_req("bodySha 必须是 64 位小写十六进制摘要。"));
    }
    Ok(())
}

fn validate_hit_key(key: &HitKey) -> ApiResult<i64> {
    validate_id(&key.group_id, "groupId")?;
    validate_id(&key.turn_id, "turnId")?;
    validate_id(&key.message_id, "messageId")?;
    positive_seq(&key.seq)
}

fn make_snippet(body: &str, start: usize, end: usize) -> String {
    let before_str = &body[..start];
    let matched_str = &body[start..end];
    let after_str = &body[end..];

    let before_count = before_str.chars().count();
    let prefix = if before_count > SNIPPET_CONTEXT_SCALARS {
        let keep = SNIPPET_CONTEXT_SCALARS - 1;
        let idx = before_str
            .char_indices()
            .rev()
            .nth(keep - 1)
            .map(|(i, _)| i)
            .unwrap_or(0);
        format!("…{}", &before_str[idx..])
    } else {
        before_str.to_owned()
    };

    let matched_count = matched_str.chars().count();
    let match_display = if matched_count > SNIPPET_MATCH_SCALARS {
        let keep = SNIPPET_MATCH_SCALARS - 1;
        let cut = matched_str
            .char_indices()
            .nth(keep)
            .map(|(i, _)| i)
            .unwrap_or(matched_str.len());
        format!("{}…", &matched_str[..cut])
    } else {
        matched_str.to_owned()
    };

    let after_count = after_str.chars().count();
    let suffix = if after_count > SNIPPET_CONTEXT_SCALARS {
        let keep = SNIPPET_CONTEXT_SCALARS - 1;
        let cut = after_str
            .char_indices()
            .nth(keep)
            .map(|(i, _)| i)
            .unwrap_or(after_str.len());
        format!("{}…", &after_str[..cut])
    } else {
        after_str.to_owned()
    };

    format!("{prefix}{match_display}{suffix}")
}

fn chunk_utf8(s: &str, offset: usize, limit: Option<usize>) -> ApiResult<(&str, Option<usize>)> {
    let limit = limit.unwrap_or(DEFAULT_HIT_CHUNK);
    if !(1..=MAX_HIT_CHUNK).contains(&limit) || !s.is_char_boundary(offset) {
        return Err(ApiError::new("INVALID_RANGE", "分块偏移或大小无效。"));
    }
    let mut end = offset.saturating_add(limit).min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    if end == offset && offset < s.len() {
        return Err(ApiError::new("INVALID_RANGE", "分块不足一个字符。"));
    }
    Ok((&s[offset..end], (end < s.len()).then_some(end)))
}

struct VerifiedRow {
    id: String,
    group_id: String,
    turn_id: String,
    run_id: Option<String>,
    group_name: String,
    sender_name: String,
    created_at_ms: i64,
    content_md: String,
}

fn reverify_hits(
    conn: &mut Connection,
    needle: &str,
    candidates: Vec<SearchHit>,
) -> ApiResult<Vec<SearchHit>> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let tx = conn.transaction()?;
    let placeholders = (0..candidates.len())
        .map(|i| format!("?{}", i + 1))
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT m.seq,m.id,m.group_id,m.turn_id,m.run_id,g.name,m.sender_name,m.created_at_ms,m.content_md
         FROM swarm_group_messages m
         CROSS JOIN swarm_groups g
         CROSS JOIN swarm_group_turns t
         WHERE m.seq IN ({placeholders})
           AND g.id=m.group_id AND {ACTIVE_GROUP_VISIBILITY_SQL}
           AND t.id=m.turn_id AND t.group_id=g.id"
    );
    let seq_params: Vec<rusqlite::types::Value> = candidates
        .iter()
        .filter_map(|h| h.key.seq.parse::<i64>().ok())
        .map(rusqlite::types::Value::Integer)
        .collect();
    let mut by_seq: HashMap<i64, VerifiedRow> = HashMap::with_capacity(seq_params.len());
    {
        let mut stmt = tx.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(seq_params))?;
        while let Some(r) = rows.next()? {
            let seq: i64 = r.get(0)?;
            by_seq.insert(
                seq,
                VerifiedRow {
                    id: r.get(1)?,
                    group_id: r.get(2)?,
                    turn_id: r.get(3)?,
                    run_id: r.get(4)?,
                    group_name: r.get(5)?,
                    sender_name: r.get(6)?,
                    created_at_ms: r.get(7)?,
                    content_md: r.get(8)?,
                },
            );
        }
    }
    tx.commit()?;

    let mut verified = Vec::with_capacity(candidates.len());
    for mut hit in candidates {
        let Ok(seq) = hit.key.seq.parse::<i64>() else {
            continue;
        };
        let Some(row) = by_seq.remove(&seq) else {
            continue;
        };
        if row.id != hit.key.message_id
            || row.group_id != hit.key.group_id
            || row.turn_id != hit.key.turn_id
        {
            continue;
        }
        let [start, end] = hit.hit_range;
        if end > row.content_md.len()
            || !row.content_md.is_char_boundary(start)
            || !row.content_md.is_char_boundary(end)
            || &row.content_md[start..end] != needle
            || sha256_hex(row.content_md.as_bytes()) != hit.body_sha
        {
            continue;
        }
        hit.group_name = row.group_name;
        hit.sender_name = row.sender_name;
        hit.created_at_ms = row.created_at_ms;
        hit.run_id = row.run_id;
        verified.push(hit);
    }
    Ok(verified)
}

pub fn search(data: &Path, req: &SearchReq) -> ApiResult<Value> {
    let limit = req.limit.unwrap_or(DEFAULT_SNAPSHOT_LIMIT);
    if !(1..=MAX_SNAPSHOT_LIMIT).contains(&limit) {
        return Err(ApiError::new("INVALID_LIMIT", "每页可读 1 到 100 条。"));
    }
    let needle = normalize_needle(&req.needle)?;
    if needle.is_empty() {
        return Ok(json!({
            "items": [],
            "next": Value::Null,
            "complete": true
        }));
    }

    let instance = validate_data_dir(data)?;
    let handles = SEARCH_HANDLES.get_or_init(SearchHandles::default);
    let (upper_seq, cancelled) = if let Some(cursor_id) = req.cursor.as_deref() {
        validate_id(cursor_id, "cursor")?;
        let state = handles.get(cursor_id)?;
        if state.instance != instance
            || state.needle != needle
            || state.cancelled.load(Ordering::Relaxed)
        {
            return Err(stale_cursor());
        }
        (state.upper_seq, state.cancelled)
    } else {
        handles.cancel_other_needles(&instance, needle);
        (i64::MAX, Arc::new(AtomicBool::new(false)))
    };

    if upper_seq <= 0 {
        return Ok(json!({
            "items": [],
            "next": Value::Null,
            "complete": true
        }));
    }

    let mut conn = readonly_connection(data)?;
    let hook_flag = Arc::clone(&cancelled);
    conn.progress_handler(256, Some(move || hook_flag.load(Ordering::Relaxed)));

    let scan_res = (|| -> ApiResult<(Vec<SearchHit>, Option<String>, bool)> {
        let finder = Finder::new(needle.as_bytes());
        let mut hits = Vec::new();
        let mut fetched_rows = 0usize;
        let mut next_upper = upper_seq;
        let mut body_bytes_seen = 0usize;
        let mut stopped_early = false;
        let started = Instant::now();

        {
            let tx = conn.transaction()?;
            {
                let sql = format!(
                    "SELECT m.seq,
                            CASE WHEN t.id IS NOT NULL THEN m.id END,
                            CASE WHEN t.id IS NOT NULL THEN g.id END,
                            CASE WHEN t.id IS NOT NULL THEN t.id END,
                            CASE WHEN t.id IS NOT NULL THEN g.name END,
                            CASE WHEN t.id IS NOT NULL THEN m.sender_name END,
                            CASE WHEN t.id IS NOT NULL THEN m.created_at_ms END,
                            CASE WHEN t.id IS NOT NULL THEN m.run_id END,
                            CASE WHEN t.id IS NOT NULL THEN m.content_md END
                     FROM swarm_group_messages m
                     LEFT JOIN swarm_groups g ON g.id=m.group_id AND {ACTIVE_GROUP_VISIBILITY_SQL}
                     LEFT JOIN swarm_group_turns t ON t.id=m.turn_id AND t.group_id=g.id
                     WHERE m.seq<=?1
                     ORDER BY m.seq DESC LIMIT 256"
                );
                let mut stmt = tx.prepare(&sql)?;
                let mut rows = stmt.query([upper_seq])?;
                while let Some(row) = rows.next()? {
                    if cancelled.load(Ordering::Relaxed) {
                        return Err(ApiError::new("CANCELLED", "搜索已取消。"));
                    }
                    fetched_rows += 1;
                    let seq: i64 = row.get(0)?;
                    let visible = !matches!(row.get_ref(1)?, ValueRef::Null);
                    if visible {
                        let body_bytes = match row.get_ref(8)? {
                            ValueRef::Text(b) | ValueRef::Blob(b) => b,
                            ValueRef::Null => {
                                next_upper = seq.saturating_sub(1).max(0);
                                continue;
                            }
                            _ => return Err(ApiError::new("READ_FAILED", "消息正文类型无效。")),
                        };
                        let body = std::str::from_utf8(body_bytes).map_err(|_| {
                            ApiError::new("READ_FAILED", "消息正文 UTF-8 解码失败。")
                        })?;
                        body_bytes_seen += body.len();
                        if let Some(start) = finder.find(body.as_bytes()) {
                            let end = start + needle.len();
                            let message_id: String = row.get(1)?;
                            let group_id: String = row.get(2)?;
                            let turn_id: String = row.get(3)?;
                            let group_name: String = row.get(4)?;
                            let sender_name: String = row.get(5)?;
                            let created_at_ms: i64 = row.get(6)?;
                            let run_id: Option<String> = row.get(7)?;
                            hits.push(SearchHit {
                                key: HitKey {
                                    group_id,
                                    turn_id,
                                    message_id,
                                    seq: seq.to_string(),
                                },
                                group_name,
                                sender_name,
                                created_at_ms,
                                run_id,
                                snippet: make_snippet(body, start, end),
                                hit_range: [start, end],
                                body_sha: sha256_hex(body.as_bytes()),
                            });
                        }
                    }
                    next_upper = seq.saturating_sub(1).max(0);
                    if hits.len() >= limit
                        || next_upper == 0
                        || body_bytes_seen >= SLICE_BYTES_BUDGET
                        || started.elapsed() >= SLICE_TIME_BUDGET
                    {
                        if hits.len() >= limit
                            || body_bytes_seen >= SLICE_BYTES_BUDGET
                            || started.elapsed() >= SLICE_TIME_BUDGET
                        {
                            stopped_early = true;
                        }
                        break;
                    }
                }
            }
            tx.commit()?;
        }

        if cancelled.load(Ordering::Relaxed) {
            return Err(ApiError::new("CANCELLED", "搜索已取消。"));
        }

        let natural_eof = !stopped_early;
        let complete = (natural_eof && fetched_rows < SLICE_ROW_LIMIT) || next_upper == 0;
        let verified = reverify_hits(&mut conn, needle, hits)?;
        let next = if complete {
            None
        } else {
            Some(handles.put(SearchCursor {
                instance,
                needle: needle.to_owned(),
                upper_seq: next_upper,
                cancelled: Arc::clone(&cancelled),
            }))
        };
        Ok((verified, next, complete))
    })();

    conn.progress_handler(0, None::<fn() -> bool>);

    let (items, next, complete) = scan_res.map_err(|err| {
        if cancelled.load(Ordering::Relaxed) {
            ApiError::new("CANCELLED", "搜索已取消。")
        } else {
            err
        }
    })?;

    Ok(json!({
        "items": items,
        "next": next,
        "complete": complete
    }))
}

pub fn locate(data: &Path, req: &LocateReq) -> ApiResult<Value> {
    let seq = validate_hit_key(&req.key)?;
    let needle = normalize_needle(&req.needle)?;
    if needle.is_empty() {
        return Err(invalid_req("搜索关键词不能为空。"));
    }
    validate_sha256_hex(&req.body_sha)?;
    let [start, end] = req.hit_range;
    if start >= end {
        return Err(invalid_req("hitRange 必须满足 start < end。"));
    }

    let mut conn = readonly_connection(data)?;
    let tx = conn.transaction()?;

    let check_sql = format!(
        "SELECT m.content_md
         FROM swarm_group_messages m
         JOIN swarm_groups g ON g.id=m.group_id
         JOIN swarm_group_turns t ON t.id=m.turn_id AND t.group_id=g.id
         WHERE m.seq=?1 AND m.id=?2 AND m.group_id=?3 AND m.turn_id=?4 AND {ACTIVE_GROUP_VISIBILITY_SQL}"
    );
    let content_md: String = tx
        .query_row(
            &check_sql,
            params![seq, req.key.message_id, req.key.group_id, req.key.turn_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(hit_gone)?;

    if sha256_hex(content_md.as_bytes()) != req.body_sha {
        return Err(hit_gone());
    }
    if end > content_md.len()
        || !content_md.is_char_boundary(start)
        || !content_md.is_char_boundary(end)
        || &content_md[start..end] != needle
    {
        return Err(hit_gone());
    }

    let group = load_active_group(&tx, &req.key.group_id)?.ok_or_else(hit_gone)?;
    let turn = query_turns(
        &tx,
        "SELECT id,group_id,execution_id,status,trigger_mode,cancel_epoch,stop_id,error_code,error_message,summary_text,user_message_seq
         FROM swarm_group_turns
         WHERE id=?1 AND group_id=?2",
        params![req.key.turn_id, req.key.group_id],
    )?
    .into_iter()
    .next()
    .ok_or_else(hit_gone)?;

    let dispatches = load_dispatches_for_turn(&tx, &req.key.turn_id)?;
    let runs = load_runs_for_turn(&tx, &req.key.group_id, &req.key.turn_id)?;
    let workspace_turn: bool = tx.query_row(
        "SELECT COALESCE(json_extract(config_snapshot_json,'$.mode') IN (?2,?3) AND json_type(config_snapshot_json,'$.artifacts.scope')='object',0)
         FROM swarm_group_turns WHERE id=?1",
        params![req.key.turn_id, crate::agent::MODE, crate::workbench::ledger::MODE],
        |r| r.get(0),
    )?;
    let selected_turn = SelectedTurnView {
        workspace_turn,
        turn,
        dispatches,
        runs,
    };

    let anchor = query_messages(
        &tx,
        &format!("{} AND seq=?2", history::FIELDS),
        params![req.key.group_id, seq],
    )?
    .into_iter()
    .next()
    .ok_or_else(hit_gone)?;

    let mut before_context = query_messages(
        &tx,
        &format!("{} AND seq<?2 ORDER BY seq DESC LIMIT ?3", history::FIELDS),
        params![req.key.group_id, seq, CONTEXT_LIMIT],
    )?;
    before_context.reverse();

    let after_context = query_messages(
        &tx,
        &format!("{} AND seq>?2 ORDER BY seq ASC LIMIT ?3", history::FIELDS),
        params![req.key.group_id, seq, CONTEXT_LIMIT],
    )?;

    tx.commit()?;

    let (block_offset, block_limit) = if start < DEFAULT_HIT_CHUNK {
        let limit = if end > DEFAULT_HIT_CHUNK {
            Some(end.min(MAX_HIT_CHUNK))
        } else {
            None
        };
        (0, limit)
    } else {
        let mut off = start.saturating_sub(4096);
        while !content_md.is_char_boundary(off) {
            off -= 1;
        }
        (off, None)
    };
    let (block_text, next) = chunk_utf8(&content_md, block_offset, block_limit)?;

    Ok(json!({
        "group": group,
        "selectedTurn": selected_turn,
        "anchor": anchor,
        "beforeContext": before_context,
        "afterContext": after_context,
        "hitBlock": {
            "offset": block_offset,
            "text": block_text,
            "next": next,
            "length": content_md.len(),
            "bodySha": req.body_sha
        }
    }))
}

pub fn read_block(data: &Path, req: &ReadBlockReq) -> ApiResult<Value> {
    let seq = validate_hit_key(&req.key)?;
    validate_sha256_hex(&req.body_sha)?;

    let mut conn = readonly_connection(data)?;
    let tx = conn.transaction()?;
    let check_sql = format!(
        "SELECT m.content_md
         FROM swarm_group_messages m
         JOIN swarm_groups g ON g.id=m.group_id
         JOIN swarm_group_turns t ON t.id=m.turn_id AND t.group_id=g.id
         WHERE m.seq=?1 AND m.id=?2 AND m.group_id=?3 AND m.turn_id=?4 AND {ACTIVE_GROUP_VISIBILITY_SQL}"
    );
    let content_md: String = tx
        .query_row(
            &check_sql,
            params![seq, req.key.message_id, req.key.group_id, req.key.turn_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(hit_gone)?;
    tx.commit()?;

    if sha256_hex(content_md.as_bytes()) != req.body_sha {
        return Err(hit_gone());
    }

    let (text, next) = chunk_utf8(&content_md, req.offset, req.limit)?;
    Ok(json!({
        "text": text,
        "next": next,
        "offset": req.offset,
        "length": content_md.len(),
        "bodySha": req.body_sha
    }))
}
