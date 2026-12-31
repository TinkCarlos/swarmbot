//! A CLI thread advances outside SQLite. Consume its checkpoint before launch,
//! and only republish it in the transaction settling the entire turn.
use super::*;

use std::collections::BTreeMap;

#[derive(Serialize, Deserialize)]
pub(super) struct Checkpoint {
    pub id: String,
    #[serde(default)]
    bot: String,
    pub sent_count: usize,
    #[serde(default)]
    turns: usize,
    #[serde(default)]
    first_input: u64,
    #[serde(default)]
    pub(super) last_input: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub acked_evidence: BTreeMap<String, String>,
    history: String,
    fingerprint: String,
    cumulative: Value,
}

struct Candidate {
    revision: i64,
    generation: Option<String>,
    sent_prefix: String,
    key: String,
    run: String,
    state: Checkpoint,
}

#[derive(Default, Clone)]
pub(in crate::workbench) struct Pending(Arc<Mutex<Vec<Candidate>>>);

pub(super) struct Checkout {
    revision: i64,
    generation: Option<String>,
    sent_prefix: String,
    key: String,
    fingerprint: String,
    pub prior: Option<Checkpoint>,
    pub rotated: bool,
    retired: Option<String>,
}

// File replacement (including account rotation) deliberately cold-starts.
// Never put credentials, their contents, or absolute auth paths in the ledger.
fn profile_stamp(agent: &str, cwd: &Path) -> Option<String> {
    let (var, default, credentials, config) = match agent {
        "codex" => ("CODEX_HOME", ".codex", "auth.json", "config.toml"),
        "pi" => (
            "PI_CODING_AGENT_DIR",
            ".pi/agent",
            "auth.json",
            "settings.json",
        ),
        "claude" => (
            "CLAUDE_CONFIG_DIR",
            ".claude",
            ".credentials.json",
            "settings.json",
        ),
        _ => return None,
    };
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let dir = std::env::var_os(var)
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(default));
    if !dir.is_absolute() || !dir.join(credentials).is_file() {
        return None;
    }
    // A project can be a subdirectory. Compare HEAD metadata only. Do not follow
    // gitdir indirections, launch Git, or read the contents of an ancestor repo.
    let mut stamps = Vec::new();
    for parent in cwd.ancestors() {
        let git = parent.join(".git");
        match fs::symlink_metadata(&git) {
            Ok(m) if m.is_dir() => {
                let path = git.join("HEAD");
                let head = fs::symlink_metadata(&path).ok()?;
                if !head.is_file() {
                    return None;
                }
                stamps.push((
                    path,
                    head.dev(),
                    head.ino(),
                    head.ctime(),
                    head.ctime_nsec(),
                    head.len(),
                ));
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            _ => return None,
        }
    }
    for path in [
        dir.join(credentials),
        dir.join(config),
        dir.join("models.json"),
        cwd.join(default).join(config),
        cwd.join(".mcp.json"),
        cwd.join("AGENTS.md"),
    ] {
        match fs::symlink_metadata(&path) {
            Ok(m) if m.is_file() => {
                stamps.push((path, m.dev(), m.ino(), m.ctime(), m.ctime_nsec(), m.len()))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            _ => return None,
        }
    }
    Some(sha256_hex(&serde_json::to_vec(&(home, dir, stamps)).ok()?))
}

fn history_hash(messages: &[Value]) -> String {
    let mut hash = blake3::Hasher::new();
    for msg in messages {
        let mut m = msg.clone();
        if let Some(map) = m.as_object_mut() {
            map.remove("activity");
            map.remove("routingTraceV5");
        }
        hash.update(&serde_json::to_vec(&m).expect("JSON message"));
        hash.update(b"\n");
    }
    hash.finalize().to_hex().to_string()
}

fn valid_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|v| !v.is_nil() && v.to_string() == id)
}

// Same decimal units as parseContextTokenInt in the Codex adapter.
fn window_tokens(raw: &str) -> Option<u64> {
    let raw = raw.trim().to_ascii_lowercase();
    let (digits, scale) = match raw.as_bytes().last()? {
        b'k' => (&raw[..raw.len() - 1], 1_000.0),
        b'm' => (&raw[..raw.len() - 1], 1_000_000.0),
        _ => (raw.as_str(), 1.0),
    };
    let decimal = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !(decimal(digits)
        || (scale > 1.0
            && digits
                .split_once('.')
                .is_some_and(|(a, b)| decimal(a) && decimal(b))))
    {
        return None;
    }
    let n = (digits.parse::<f64>().ok()? * scale).round();
    (n > 0.0 && n <= 9_007_199_254_740_991.0).then_some(n as u64)
}

impl Checkout {
    pub fn take(
        turn: &Turn,
        storage: &Mutex<Storage>,
        bot: &Value,
        bridge: Option<&Value>,
    ) -> Result<Option<Self>> {
        // A CLI may retain its original cwd. Never resume a transient CoW/overlay view.
        if bot["sessionPersistence"] != true
            || bot["useAcp"] == true
            || !matches!(bot["permissionMode"].as_str(), Some("chat" | "plan"))
            || bot.get("cliCommand").is_some()
            || bot
                .get("extraArgs")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
        {
            return Ok(None);
        }
        let Some(stamp) = profile_stamp(field(bot, "agent")?, &turn.cwd) else {
            return Ok(None);
        };
        let id = field(bot, "id")?;
        let key = sha256_hex(&serde_json::to_vec(&(&turn.id, id))?);
        let dir = turn.directory.metadata()?;
        let (version, binding, generation, previous) = ledger_write(storage, |tx| {
            let version: (i64, i64) = tx.query_row(
                "SELECT revision,grant_epoch FROM swarm_bots WHERE id=?1 AND retired_ms IS NULL",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let binding = turn
                .group
                .as_ref()
                .map(|g| crate::storage::artifacts::binding_epoch(tx, &g.group))
                .transpose()?;
            let generation: Option<String> = tx.query_row(
                "SELECT json_extract(prefs_json,'$.nativeSessionGeneration') FROM swarm_settings WHERE id=1",
                [], |row| row.get(0),
            )?;
            let previous: Option<String> = tx.query_row(
                "DELETE FROM swarm_host_sessions WHERE owner='native-v4' AND host_ref=?1 RETURNING roster_sha",
                [&key], |row| row.get(0),
            ).optional()?;
            Ok((version, binding, generation, previous))
        })?;
        let fingerprint = sha256_hex(&serde_json::to_vec(&(
            &key,
            &turn.scope_key,
            &turn.project_id,
            (&turn.cwd, dir.dev(), dir.ino()),
            version,
            binding,
            &generation,
            bot,
            stamp,
            &turn.policy,
            turn.workspace_paths(),
            turn.publish_mode == PublishMode::Auto,
            (
                turn.group_engine_v2,
                turn.context_v4,
                turn.dispatch_v4,
                turn.execution_v4,
            ),
            bridge.map(|v| &v["allowedToolNames"]),
            &turn.members,
        ))?);
        let prior = previous
            .map(|s| serde_json::from_str::<Checkpoint>(&s))
            .transpose()?
            .filter(|p| {
                p.bot == id
                    && valid_id(&p.id)
                    && p.fingerprint == fingerprint
                    && p.sent_count > 0
                    && p.sent_count < turn.all_messages.len()
                    && p.history == history_hash(&turn.all_messages[..p.sent_count])
            });
        // Cost-aware resume check (v5): rotate expensive old threads when cold-starting is cheaper.
        let is_followup = [
            "继续",
            "上轮",
            "上一条",
            "接着",
            "刚才",
            "follow up",
            "continue",
        ]
        .iter()
        .any(|w| turn.raw_user_query.to_ascii_lowercase().contains(w));
        let cost_rotate = turn.execution_v5
            && turn.context_v4
            && !is_followup
            && prior.as_ref().is_some_and(|p| {
                should_rotate_for_cost(p.last_input, turn.raw_user_query.len() as u64, 2)
            });
        // Retire only between turns. No extra model call and no reuse of the old counters.
        let rotated = turn.context_v4
            && (cost_rotate
                || prior.as_ref().is_some_and(|p| {
                    p.turns >= EPOCH_TURNS
                        || p.last_input.saturating_sub(p.first_input)
                            >= context::TARGET_TOKENS as u64
                        || bot["contextWindow"]
                            .as_str()
                            .and_then(window_tokens)
                            .is_some_and(|n| n > 0 && p.last_input >= n.saturating_mul(3) / 4)
                }));
        let (prior, retired) = if rotated {
            (None, prior.map(|p| p.id))
        } else {
            (prior, None)
        };
        Ok(Some(Self {
            rotated,
            retired,
            revision: version.0,
            generation,
            sent_prefix: history_hash(&turn.all_messages[..turn.all_messages.len() - 1]),
            key,
            fingerprint,
            prior,
        }))
    }

    pub fn observe(
        self,
        result: &mut Value,
        bot: &Value,
        attempt: &ledger::Attempt,
        pending: &Pending,
        sent_count: usize,
        acked_evidence: BTreeMap<String, String>,
    ) {
        let id = result["nativeSession"]["id"]
            .as_str()
            .filter(|s| valid_id(s))
            .map(str::to_owned);
        let resumed = result["nativeSession"]["resumed"] == true;
        let same = self
            .prior
            .as_ref()
            .is_some_and(|p| Some(&p.id) == id.as_ref());
        let cumulative = result["telemetry"]["usage"].clone();
        let codex = bot["agent"] == "codex";
        if self.retired.is_some() && (id.is_none() || id == self.retired || resumed) {
            if codex {
                result["telemetry"]["usage"] = Value::Null;
            }
            result["ok"] = json!(false);
            result["error"] = json!("NATIVE_SESSION_UNCERTAIN: 原生线程换新未确认，禁止自动重派");
            return;
        }
        if let Some(prior) = &self.prior {
            if codex {
                result["telemetry"]["usage"] = if same {
                    usage_delta(&cumulative, &prior.cumulative).unwrap_or(Value::Null)
                } else {
                    Value::Null
                };
            }
            if !same || !resumed || (codex && result["telemetry"]["usage"].is_null()) {
                result["ok"] = json!(false);
                result["error"] =
                    json!("NATIVE_SESSION_UNCERTAIN: 原生线程或用量未确认，已作废恢复记录");
                return;
            }
        }
        let Some(id) = id else { return };
        result["telemetry"]["resumed"] = json!(resumed);
        result["telemetry"]["nativeThreadHash"] = json!(sha256_hex(id.as_bytes()));
        if result["ok"] != true
            || cumulative["partial"] == true
            || (codex
                && usage_delta(
                    &cumulative,
                    &json!({"totalTokens":0,"inputTokens":0,"outputTokens":0}),
                )
                .is_none())
        {
            return;
        }
        let last_input = result["telemetry"]["usage"]["inputTokens"]
            .as_u64()
            .unwrap_or_default();
        let mut merged_acked = self
            .prior
            .as_ref()
            .map(|p| p.acked_evidence.clone())
            .unwrap_or_default();
        merged_acked.extend(acked_evidence);
        let state = Checkpoint {
            turns: self.prior.as_ref().map_or(1, |p| p.turns.saturating_add(1)),
            first_input: self.prior.as_ref().map_or(last_input, |p| p.first_input),
            last_input,
            acked_evidence: merged_acked,
            id,
            bot: field(bot, "id").expect("validated bot").to_owned(),
            sent_count,
            history: String::new(),
            fingerprint: self.fingerprint,
            cumulative,
        };
        pending
            .0
            .lock()
            .expect("native pending poisoned")
            .push(Candidate {
                revision: self.revision,
                generation: self.generation,
                sent_prefix: self.sent_prefix,
                key: self.key,
                run: attempt.id.clone(),
                state,
            });
    }
}

pub(super) fn should_rotate_for_cost(last_input: u64, query_bytes: u64, est_tools: u64) -> bool {
    super::budget::estimate_native_vs_resume_cost(query_bytes, est_tools, Some(last_input), None).2
}

fn usage_delta(current: &Value, prior: &Value) -> Option<Value> {
    let mut out = json!({});
    for k in [
        "totalTokens",
        "inputTokens",
        "outputTokens",
        "cacheReadTokens",
        "cacheWriteTokens",
        "thinkingTokens",
    ] {
        if let (Some(a), Some(b)) = (current[k].as_u64(), prior[k].as_u64()) {
            out[k] = json!(a.checked_sub(b)?);
        }
    }
    if current["partial"] == true || prior["partial"] == true {
        out["partial"] = json!(true);
    }
    let total = out["totalTokens"].as_u64()?;
    let input = out["inputTokens"].as_u64()?;
    let output = out["outputTokens"].as_u64()?;
    if input.checked_add(output)? != total
        || out["cacheReadTokens"]
            .as_u64()
            .unwrap_or(0)
            .checked_add(out["cacheWriteTokens"].as_u64().unwrap_or(0))?
            > input
        || out["thinkingTokens"].as_u64().unwrap_or(0) > output
    {
        return None;
    }
    Some(out)
}

impl Pending {
    pub(in crate::workbench) fn commit(
        &self,
        tx: &Transaction<'_>,
        session: &Session,
        turn_id: &str,
    ) -> Result<()> {
        let mut list = self.0.lock().expect("native pending poisoned");
        if list.is_empty() {
            return Ok(());
        }
        let generation: Option<String> = tx.query_row(
            "SELECT json_extract(prefs_json,'$.nativeSessionGeneration') FROM swarm_settings WHERE id=1
             AND json_extract(prefs_json,'$.nativeSessionV4') IS 1
             AND NOT EXISTS(SELECT 1 FROM swarm_slots WHERE turn_id=?1 AND (epoch<>1 OR cancel_epoch<>0))
             AND NOT EXISTS(SELECT 1 FROM swarm_group_messages WHERE turn_id=?1
                 AND merge_status IN ('conflict','gate_failed','skipped'))",
            [turn_id], |r| r.get(0),
        ).optional()?.flatten();
        let Some(generation) = generation else {
            return Ok(());
        };
        for mut item in list.drain(..) {
            let count = item.state.sent_count;
            if item.generation.as_ref() != Some(&generation)
                || !session
                    .messages
                    .get(count - 1)
                    .is_some_and(|m| m["role"] == "user" && m["turnId"] == turn_id)
                || item.sent_prefix != history_hash(&session.messages[..count - 1])
            {
                continue;
            }
            // Only acknowledge the contiguous part of this worker's own reply.
            // Other members' results must still be sent in the next delta.
            let own = session.messages[count..]
                .iter()
                .take_while(|m| {
                    m["runId"] == item.run && m["turnId"] == turn_id && m["status"] == "completed"
                })
                .count();
            item.state.sent_count += own;
            item.state.history = history_hash(&session.messages[..item.state.sent_count]);
            tx.execute(
                "INSERT INTO swarm_host_sessions(id,owner,host_ref,title,seq,roster_sha,context_epoch)
                 SELECT ?1,'native-v4',?2,?3,?4,?5,1 FROM swarm_turn_runs r
                 JOIN swarm_slots s ON s.current_run_id=r.run_id
                 JOIN swarm_bots b ON b.id=r.bot_id AND b.revision=?8 AND b.retired_ms IS NULL
                 WHERE r.run_id=?6 AND r.turn_id=?7 AND s.phase='closed'
                 AND json_extract(r.terminal_receipt_json,'$.status')='completed'
                 AND json_extract(r.drain_receipt_json,'$.verdict')='tree_exited'",
                params![format!("native-v4:{}",item.key),item.key,session.id,now_ms(),
                    serde_json::to_string(&item.state)?,item.run,turn_id,item.revision],
            )?;
        }
        Ok(())
    }
}

pub(in crate::workbench) fn invalidate_bot(tx: &Transaction<'_>, id: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM swarm_host_sessions WHERE owner='native-v4' AND json_extract(roster_sha,'$.bot')=?1",
        [id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_accepts_the_adapter_decimal_units() {
        assert_eq!(window_tokens("128K"), Some(128000));
        assert_eq!(window_tokens(" 1.5M "), Some(1500000));
        assert_eq!(window_tokens("8192"), Some(8192));
        for bad in ["-1", "1e6", "1024.0", "0", "1..2M"] {
            assert_eq!(window_tokens(bad), None);
        }
    }

    #[test]
    fn cumulative_codex_events_are_charged_once() {
        // Codex 0.180.0, two real answers to the public semver ISC license questions.
        let first = json!({"inputTokens":13915,"outputTokens":6,"cacheReadTokens":11264,"totalTokens":13921});
        let second = json!({"inputTokens":27852,"outputTokens":12,"cacheReadTokens":25176,"totalTokens":27864});
        let delta = usage_delta(&second, &first).unwrap();
        assert_eq!(
            delta,
            json!({"inputTokens":13937,"outputTokens":6,"cacheReadTokens":13912,"totalTokens":13943})
        );
        let mut partial = second.clone();
        partial["partial"] = json!(true);
        let incomplete = usage_delta(&partial, &first).unwrap();
        assert_eq!(incomplete["partial"], true);
        assert_eq!(incomplete["totalTokens"],13943);
        assert!(usage_delta(&first, &second).is_none());
        assert!(usage_delta(&second, &Value::Null).is_none());
        assert!(!is_recoverable_error("NATIVE_SESSION_UNCERTAIN"));
        assert!(!is_recoverable_error("WORKSPACE_UNKNOWN"));
        assert!(!is_recoverable_error("BUDGET_EXCEEDED"));
    }

    #[test]
    fn history_version_covers_edits_but_ignores_display_counters() {
        let mut message = json!({"seq":1,"role":"assistant","text":"ISC"});
        let before = history_hash(std::slice::from_ref(&message));
        message["activity"] = json!({"usage":{"totalTokens":14494}});
        assert_eq!(before, history_hash(std::slice::from_ref(&message)));
        message["routingTraceV5"] = json!({"granularity":"unavailable","partial":true});
        assert_eq!(before, history_hash(std::slice::from_ref(&message)));
        message["text"] = json!("ISC License");
        assert_ne!(before, history_hash(&[message]));
    }

    #[test]
    fn phase4_checkpoint_compat_and_cost_aware_rotation() {
        // Legacy checkpoints without ackedEvidence deserialize cleanly with empty map.
        let legacy: Checkpoint = serde_json::from_value(json!({
            "id": "11111111-1111-4111-8111-111111111111",
            "bot": "qa",
            "sent_count": 2,
            "history": "abc",
            "fingerprint": "fp",
            "cumulative": {}
        }))
        .unwrap();
        assert!(legacy.acked_evidence.is_empty());
        // Low-cost prior stays warm; high-cost prior rotates to cold projection.
        assert!(!should_rotate_for_cost(1_200, 120, 2));
        assert!(should_rotate_for_cost(9_500, 120, 2));
    }
}
