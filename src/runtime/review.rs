use super::*;
use crate::workspace::{git_read, review};
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct BindingInput {
    group_id: String,
    binding_epoch: Option<String>,
    directory_identity: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all_fields = "camelCase")]
enum FileOp {
    ListFiles {
        group_id: String,
        binding: Option<BindingInput>,
        #[serde(default)]
        parent: String,
        name: Option<String>,
        cursor: Option<String>,
        limit: Option<usize>,
    },
    ReadFile {
        group_id: Option<String>,
        binding: Option<BindingInput>,
        path: String,
        version: Option<String>,
        offset: Option<usize>,
    },
    PrepareAttachment {
        group_id: Option<String>,
        binding: Option<BindingInput>,
        path: Option<String>,
        paths: Option<Vec<String>>,
        #[serde(default)]
        retained_asset_ids: Vec<String>,
    },
    PrepareWorkspaceScope {
        group_id: Option<String>,
        binding: Option<BindingInput>,
        paths: Vec<String>,
    },
    GitChanges {
        group_id: String,
        binding: Option<BindingInput>,
        cursor: Option<String>,
        limit: Option<usize>,
    },
    GitSides {
        group_id: Option<String>,
        binding: Option<BindingInput>,
        snapshot: String,
        section: git_read::Section,
        entry_id: String,
        offset: Option<usize>,
    },
}

fn invalid() -> ApiError {
    ApiError::new("INVALID_REQUEST", "审阅请求字段不符")
}

fn binding(
    data: &Path,
    group: Option<&str>,
    expected: Option<BindingInput>,
) -> ApiResult<review::Binding> {
    match (group, expected) {
        (group, Some(b)) if group.is_none_or(|g| g == b.group_id) => {
            let current = review::current_view_binding(data, &b.group_id)?;
            if b.binding_epoch.is_some_and(|e| e != current.binding_epoch)
                || b.directory_identity
                    .is_some_and(|i| i != current.directory_identity)
            {
                return Err(ApiError::new("STALE", "工作区绑定已变化"));
            }
            Ok(current)
        }
        (Some(g), None) => review::current_view_binding(data, g),
        _ => Err(invalid()),
    }
}

pub(super) fn dispatch(state: &DaemonState, op: &str, body: &Value) -> Option<ApiResult<Value>> {
    let data = &state.data_dir;
    Some(match op {
        "ListFiles"
        | "ReadFile"
        | "PrepareAttachment"
        | "PrepareWorkspaceScope"
        | "GitChanges"
        | "GitSides" => parse_body::<FileOp>(json!({op:body})).and_then(|q| match q {
            FileOp::ListFiles {
                group_id,
                binding: b,
                parent,
                name,
                cursor,
                limit,
            } => review::list_files(
                data,
                &group_id,
                b.map(|b| binding(data, Some(&group_id), Some(b)))
                    .transpose()?
                    .as_ref(),
                &parent,
                name.as_deref(),
                cursor.as_deref(),
                limit,
            ),
            FileOp::ReadFile {
                group_id,
                binding: b,
                path,
                version,
                offset,
            } => review::read_file(
                data,
                &binding(data, group_id.as_deref(), b)?,
                &path,
                version.as_deref(),
                offset,
                None,
            ),
            FileOp::PrepareAttachment {
                group_id,
                binding: b,
                path,
                paths,
                retained_asset_ids,
            } => {
                let single = path.is_some();
                let paths = match (path, paths) {
                    (Some(p), None) => vec![p],
                    (None, Some(p)) => p,
                    _ => return Err(invalid()),
                };
                let b = binding(data, group_id.as_deref(), b)?;
                let attachments = review::prepare_draft_attachment(data, &b, &paths, &retained_asset_ids)?;
                let mut result = json!({"binding": b, "attachments": attachments});
                if single {
                    result["attachment"] = result["attachments"][0].clone();
                }
                Ok(result)
            }
            FileOp::PrepareWorkspaceScope {
                group_id,
                binding: b,
                paths,
            } => {
                let b = binding(data, group_id.as_deref(), b)?;
                let files = review::prepare_workspace_scope(data, &b, &paths)?;
                let bytes = files
                    .iter()
                    .filter_map(|(_, b)| b.as_ref())
                    .map(Vec::len)
                    .sum::<usize>();
                Ok(json!({"binding":b,"paths":paths,"totalBytes":bytes}))
            }
            FileOp::GitChanges {
                group_id,
                binding: b,
                cursor,
                limit,
            } => git_read::git_changes(
                data,
                &group_id,
                b.map(|b| binding(data, Some(&group_id), Some(b)))
                    .transpose()?
                    .as_ref(),
                cursor.as_deref(),
                limit,
            ),
            FileOp::GitSides {
                group_id,
                binding: b,
                snapshot,
                section,
                entry_id,
                offset,
            } => git_read::git_sides(
                data,
                &binding(data, group_id.as_deref(), b)?,
                &snapshot,
                section,
                &entry_id,
                offset,
            ),
        }),
        "Changes" => parse_body::<review::ChangesRequest>(body.clone())
            .and_then(|q| review::changes(data, &state.actor_id, q)),
        "ReadChange" => parse_body::<review::ReadChangeRequest>(body.clone())
            .and_then(|q| review::read_change_request(data, &state.actor_id, q)),
        "SearchHistory" => parse_body::<crate::storage::history_search::SearchReq>(body.clone())
            .and_then(|q| crate::storage::history_search::search(data, &q)),
        "LocateHit" => parse_body::<crate::storage::history_search::LocateReq>(body.clone())
            .and_then(|q| crate::storage::history_search::locate(data, &q)),
        "ReadHitBlock" => parse_body::<crate::storage::history_search::ReadBlockReq>(body.clone())
            .and_then(|q| crate::storage::history_search::read_block(data, &q)),
        "RunEvents" => parse_body(body.clone()).and_then(|q| run_events(data, q)),
        "ReadDiagnostics" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Diagnostics {
                limit: Option<usize>,
            }
            parse_body::<Diagnostics>(body.clone()).and_then(|q| {
                let limit = q.limit.unwrap_or(128);
                if !(1..=128).contains(&limit) {
                    return Err(invalid());
                }
                let mut records = review::read_diagnostics();
                records.drain(..records.len().saturating_sub(limit));
                Ok(json!({"records": records}))
            })
        }
        _ => return None,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Events {
    root_run_id: String,
    group_id: Option<String>,
    turn_id: Option<String>,
    run_id: Option<String>,
    #[serde(default)]
    after_seq_by_run: BTreeMap<String, i64>,
    limit: Option<usize>,
}

fn run_events(data: &Path, q: Events) -> ApiResult<Value> {
    let limit = q.limit.unwrap_or(120);
    let valid =
        |s: &str| !s.trim().is_empty() && s.len() <= 160 && !s.chars().any(char::is_control);
    if !(1..=300).contains(&limit)
        || !valid(&q.root_run_id)
        || [&q.group_id, &q.turn_id, &q.run_id]
            .into_iter()
            .flatten()
            .any(|s| !valid(s))
        || q.after_seq_by_run.len() > 256
        || q.after_seq_by_run
            .iter()
            .any(|(k, v)| !valid(k) || !(0..=9_007_199_254_740_991).contains(v))
    {
        return Err(invalid());
    }
    let mut conn = storage::readonly_connection(data)?;
    let tx = conn.transaction()?;
    let (group, turn): (String, String) = tx.query_row(
        "SELECT g.id,t.id FROM swarm_trees b JOIN swarm_group_turns t ON t.id=b.turn_id
         JOIN swarm_groups g ON g.id=t.group_id AND g.status='active'
         JOIN swarm_turn_runs r ON r.run_id=b.root_run_id AND r.root_run_id=b.root_run_id AND r.turn_id=t.id
         WHERE b.root_run_id=?1 AND (?2 IS NULL OR g.id=?2) AND (?3 IS NULL OR t.id=?3)",
        params![q.root_run_id, q.group_id, q.turn_id], |r| Ok((r.get(0)?, r.get(1)?)),
    ).optional()?.ok_or_else(review::unavailable)?;
    let mut stmt = tx.prepare("SELECT r.run_id,r.parent_run_id,r.slot_id,r.slot_epoch,r.bot_id,
        COALESCE(json_extract(r.terminal_receipt_json,'$.status'),CASE WHEN d.receipt_id=r.run_id THEN d.dispatch_state ELSE 'unknown' END),
        m.telemetry_json,s.current_run_id=r.run_id
        FROM swarm_turn_runs r JOIN swarm_turn_dispatches d ON d.id=r.dispatch_id AND d.turn_id=r.turn_id
        LEFT JOIN swarm_slots s ON s.id=r.slot_id AND s.turn_id=r.turn_id AND s.root_run_id=r.root_run_id
        LEFT JOIN swarm_group_messages m ON m.group_id=?3 AND m.turn_id=r.turn_id AND m.run_id=r.run_id AND m.msg_kind='progress'
        WHERE r.root_run_id=?1 AND r.turn_id=?2 AND (?4 IS NULL OR r.run_id=?4) ORDER BY r.created_at_ms,r.run_id LIMIT 257")?;
    let nodes = stmt
        .query_map(params![q.root_run_id, turn, group, q.run_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<bool>>(7)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if nodes.is_empty() {
        return Err(review::unavailable());
    }
    if nodes.len() > 256 {
        return Err(ApiError::new("TOO_LARGE", "请按运行查询拓扑节点"));
    }
    let mut streams = Vec::new();
    let mut views = Vec::new();
    let mut budget = 256 * 1024;
    let mut page = tx.prepare(
        "SELECT run_seq,kind,at_ms,payload_json FROM swarm_events
        WHERE root_run_id=?1 AND run_id=?2 AND run_seq>?3 ORDER BY run_seq LIMIT ?4",
    )?;
    for (id, parent, slot, epoch, bot, status, telemetry, current) in nodes {
        let telemetry = telemetry
            .as_deref()
            .map(serde_json::from_str::<Value>)
            .transpose()
            .map_err(|_| ApiError::new("READ_FAILED", "拓扑遥测不可读"))?;
        views.push(
            json!({"runId":id,"parentRunId":parent,"slotId":slot,"slotEpoch":epoch,
            "botId":bot,"status":status,"current":current,"telemetry":telemetry}),
        );
        let earliest: Option<i64> = tx.query_row(
            "SELECT min(run_seq) FROM swarm_events WHERE root_run_id=?1 AND run_id=?2",
            params![q.root_run_id, id],
            |r| r.get(0),
        )?;
        let mut next = q.after_seq_by_run.get(&id).copied().unwrap_or_default();
        let mut rows = page.query(params![q.root_run_id, id, next, limit + 1])?;
        let mut events = Vec::new();
        let mut more = false;
        while let Some(row) = rows.next()? {
            let payload: String = row.get(3)?;
            let cost = payload.len() + 256;
            if cost > budget || events.len() == limit {
                if cost > 256 * 1024 {
                    return Err(ApiError::new("TOO_LARGE", "单条运行事件超出读回预算"));
                }
                more = true;
                break;
            }
            let value: Value = serde_json::from_str(&payload)
                .map_err(|_| ApiError::new("READ_FAILED", "运行事件不可读"))?;
            next = row.get(0)?;
            budget -= cost;
            events.push(json!({"seq":next,"kind":row.get::<_, String>(1)?,"atMs":row.get::<_, i64>(2)?,"payload":value}));
        }
        streams.push(json!({"runId":id,"events":events,"nextSeq":next,"earliestSeq":earliest,"hasMore":more}));
    }
    Ok(
        json!({"rootRunId":q.root_run_id,"groupId":group,"turnId":turn,"nodes":views,"streams":streams}),
    )
}
