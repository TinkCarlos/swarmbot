//! Run-scoped local Peer & Handoff MCP/HTTP bridge (API-29).
use super::*;
use crate::new_uuid;
use crate::storage::Storage;
use crate::workspace::WorkspacePolicy;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

pub(crate) const MAX_HANDOFF_RESPONSE_BYTES: usize = 8192;
pub(crate) const DEFAULT_PEER_DEPTH: usize = 3;
pub(crate) const MAX_PEER_DEPTH: usize = 5;
pub(crate) const MAX_GROUP_CONTEXT_CALLS: usize = 6;
pub(crate) const MAX_GROUP_CONTEXT_BYTES: usize = 32 * 1024;

#[derive(Default)]
pub(crate) struct GroupContextBudget {
    pub calls: usize,
    pub bytes: usize,
}

struct RegisteredBridge {
    ctx: Arc<BridgeContext>,
    allowed_tools: HashSet<String>,
    closed: Arc<AtomicBool>,
    context_budget: Mutex<GroupContextBudget>,
}

struct DaemonBridge {
    addr: std::net::SocketAddr,
    routes: Mutex<HashMap<String, Arc<RegisteredBridge>>>,
}

impl DaemonBridge {
    fn global() -> Result<Arc<Self>> {
        static INSTANCE: OnceLock<Mutex<Option<Arc<DaemonBridge>>>> = OnceLock::new();
        let slot = INSTANCE.get_or_init(|| Mutex::new(None));
        let mut guard = slot.lock().expect("daemon bridge init poisoned");
        if let Some(existing) = guard.as_ref() {
            return Ok(Arc::clone(existing));
        }
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let bridge = Arc::new(Self {
            addr,
            routes: Mutex::new(HashMap::new()),
        });
        let accept_bridge = Arc::clone(&bridge);
        thread::Builder::new()
            .name("swarm-daemon-mcp-bridge".into())
            .spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    let b = Arc::clone(&accept_bridge);
                    thread::spawn(move || {
                        handle_http(&mut stream, &b);
                    });
                }
            })?;
        *guard = Some(Arc::clone(&bridge));
        Ok(bridge)
    }

    fn lookup(&self, presented_token: Option<&str>, auth_conflict: bool) -> Option<Arc<RegisteredBridge>> {
        if auth_conflict {
            return None;
        }
        let tok = presented_token?;
        let presented_hash = sha256_hex(tok.as_bytes());
        let routes = self.routes.lock().expect("daemon bridge routes poisoned");
        let mut matched = None;
        for (stored_hash, entry) in routes.iter() {
            let eq = stored_hash.len() == presented_hash.len()
                && bool::from(stored_hash.as_bytes().ct_eq(presented_hash.as_bytes()));
            if eq && !entry.closed.load(Ordering::SeqCst) {
                matched = Some(Arc::clone(entry));
            }
        }
        matched
    }
}

#[derive(Clone)]
pub(crate) struct BridgeContext {
    pub storage: Arc<Mutex<Storage>>,
    pub paths: Arc<Paths>,
    pub data_dir: PathBuf,
    pub cwd: PathBuf,
    pub workspace_identity: Option<String>,
    pub turn_id: String,
    pub group_id: Option<String>,
    pub root_run_id: String,
    pub caller_run_id: String,
    pub caller_slot_id: String,
    pub caller_epoch: i64,
    pub caller_bot: Value,
    pub depth: usize,
    pub max_depth: usize,
    pub chain: Vec<String>,
    pub cancel: Arc<AtomicBool>,
    /// Set when the bridge guard drops, so in-flight tool threads stop polling; start_bridge overwrites it.
    pub closed: Arc<AtomicBool>,
    pub fence: crate::workspace::RootFence,
    pub grant_op_id: Option<String>,
    pub grant_epoch: Option<String>,
    pub scope_val: Option<Value>,
    pub direct_runs: Option<Arc<super::direct::DirectRegistry>>,
    pub turn_staging: Option<Arc<crate::workspace::cow_sandbox::TurnStagingOverlay>>,
    pub turn_publish_mode: crate::workspace::PublishMode,
    pub execution_v5: bool,
}

pub(crate) struct BridgeGuard {
    spec: Value,
    closed: Arc<AtomicBool>,
    token_hash: String,
    daemon: Arc<DaemonBridge>,
}

impl BridgeGuard {
    pub(crate) fn spec(&self) -> &Value {
        &self.spec
    }
}

impl Drop for BridgeGuard {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        self.daemon
            .routes
            .lock()
            .expect("daemon bridge routes poisoned")
            .remove(&self.token_hash);
    }
}

pub(crate) fn bridge_timeout_sec(timeout_ms: u64) -> u64 {
    if timeout_ms == 0 {
        3600
    } else {
        timeout_ms.div_ceil(1000).saturating_add(30).clamp(60, 3600)
    }
}

pub(crate) fn adapter_mounts_mcp_bridge(bot: &Value) -> bool {
    let mode = bot["permissionMode"].as_str().unwrap_or("chat");
    if mode == "chat" || matches!(bot["agent"].as_str(), Some("dsh" | "direct")) {
        return false;
    }
    if bot["useAcp"] == true || bot["agent"].as_str() == Some("acp") {
        return matches!(mode, "plan" | "ask" | "agent" | "full");
    }
    match bot["agent"].as_str() {
        Some("codex" | "claude" | "pi" | "opencode") => {
            matches!(mode, "plan" | "ask" | "agent" | "full")
        }
        Some("cursor") => matches!(mode, "agent" | "full"),
        _ => false,
    }
}

pub(crate) fn allowed_tools_for_context(bot: &Value, has_group: bool) -> Vec<&'static str> {
    let mode = bot["permissionMode"].as_str().unwrap_or("chat");
    if mode == "chat" || matches!(bot["agent"].as_str(), Some("dsh" | "direct")) {
        return Vec::new();
    }
    let explicit_empty = bot
        .get("allowedPeerIds")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty);
    let mut tools = if explicit_empty
        || (matches!(mode, "plan" | "ask") && bot.get("allowedPeerIds").and_then(Value::as_array).is_none())
    {
        vec!["submit_handoff", "peer_list", "peer_wait", "peer_read"]
    } else {
        vec![
            "submit_handoff",
            "peer_list",
            "peer_call",
            "peer_batch",
            "peer_dispatch",
            "peer_wait",
            "peer_read",
            "peer_hot_swap",
        ]
    };
    if has_group {
        tools.extend([
            "group_context_search",
            "group_context_read",
            "group_attachment_read",
        ]);
    }
    tools
}

pub(crate) fn start_bridge(mut ctx: BridgeContext) -> Result<BridgeGuard> {
    let tools = allowed_tools_for_context(&ctx.caller_bot, ctx.group_id.is_some());
    if tools.is_empty() {
        return Err("chat 模式不启动工具桥".into());
    }
    let daemon = DaemonBridge::global()?;
    let token = format!("{}{}", new_uuid().replace('-', ""), new_uuid().replace('-', ""));
    let token_hash = sha256_hex(token.as_bytes());
    let timeout_sec = bridge_timeout_sec(ctx.caller_bot["timeoutMs"].as_u64().unwrap_or(0));
    let spec = json!({
        "serverName": "zerogrok",
        "url": format!("http://127.0.0.1:{}/mcp", daemon.addr.port()),
        "tokenEnvVar": "ZEROGROK_BRIDGE_TOKEN",
        "token": token,
        "allowedToolNames": tools,
        "timeoutSec": timeout_sec,
    });
    let closed = Arc::new(AtomicBool::new(false));
    ctx.closed = Arc::clone(&closed);
    let allowed_tools: HashSet<String> = tools.iter().map(|s| (*s).to_owned()).collect();
    let entry = Arc::new(RegisteredBridge {
        ctx: Arc::new(ctx),
        allowed_tools,
        closed: Arc::clone(&closed),
        context_budget: Mutex::new(GroupContextBudget::default()),
    });
    daemon
        .routes
        .lock()
        .expect("daemon bridge routes poisoned")
        .insert(token_hash.clone(), entry);
    Ok(BridgeGuard {
        spec,
        closed,
        token_hash,
        daemon,
    })
}

fn handle_http(stream: &mut TcpStream, daemon: &DaemonBridge) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        match stream.read(&mut tmp) {
            Ok(0) => return,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if buf.len() > 256 * 1024 {
                    write_http(stream, 413, &json!({"ok":false,"code":"TOO_LARGE"}));
                    return;
                }
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            }
            Err(_) => return,
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]);
    let http_method = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().next())
        .unwrap_or("")
        .to_owned();
    let mut content_len: Option<usize> = None;
    let mut invalid_content_len = false;
    let mut has_transfer_encoding = false;
    let mut presented_token: Option<String> = None;
    let mut auth_conflict = false;
    for line in head.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let v = v.trim();
            if kl == "content-length" {
                if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
                    match v.parse::<usize>() {
                        Ok(n) if content_len.is_none_or(|prev| prev == n) => content_len = Some(n),
                        _ => invalid_content_len = true,
                    }
                } else {
                    invalid_content_len = true;
                }
            } else if kl == "transfer-encoding" {
                has_transfer_encoding = true;
            } else if kl == "authorization" {
                if let Some(tok) = v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")) {
                    let tok = tok.trim();
                    if presented_token.as_deref().is_some_and(|prev| prev != tok) {
                        auth_conflict = true;
                    } else {
                        presented_token = Some(tok.to_owned());
                    }
                }
            } else if kl == "x-zerogrok-token" {
                if presented_token.as_deref().is_some_and(|prev| prev != v) {
                    auth_conflict = true;
                } else {
                    presented_token = Some(v.to_owned());
                }
            }
        }
    }
    let Some(route) = daemon.lookup(presented_token.as_deref(), auth_conflict) else {
        write_http(stream, 401, &json!({"ok":false,"code":"DENIED","error":"无效的桥接令牌"}));
        return;
    };
    let ctx = &route.ctx;
    let allowed_tools = &route.allowed_tools;
    let context_budget = &route.context_budget;
    if !http_method.eq_ignore_ascii_case("POST") {
        let _ = stream.write_all(
            b"HTTP/1.1 405 Method Not Allowed\r\nAllow: POST\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let _ = stream.flush();
        return;
    }
    if has_transfer_encoding {
        write_http(stream, 501, &json!({"ok":false,"code":"NOT_IMPLEMENTED","error":"不支持 Transfer-Encoding，请提供 Content-Length"}));
        return;
    }
    if invalid_content_len {
        write_http(stream, 400, &json!({"ok":false,"code":"INVALID_REQUEST","error":"Content-Length 无效"}));
        return;
    }
    let content_len = content_len.unwrap_or(0);
    if content_len > 256 * 1024 {
        write_http(stream, 413, &json!({"ok":false,"code":"TOO_LARGE"}));
        return;
    }
    while buf.len() < header_end + content_len {
        match stream.read(&mut tmp) {
            Ok(0) => {
                write_http(stream, 400, &json!({"ok":false,"code":"INVALID_REQUEST","error":"请求体长度不足"}));
                return;
            }
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(_) => return,
        }
    }
    let body = &buf[header_end..header_end + content_len];
    let req: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => {
            write_http(stream, 400, &json!({"ok":false,"code":"INVALID_REQUEST","error":"JSON 无效"}));
            return;
        }
    };
    if req.get("jsonrpc").and_then(Value::as_str) == Some("2.0") {
        let raw_id = req.get("id");
        if let Some(id_val) = raw_id {
            if !(id_val.is_string() || id_val.is_i64() || id_val.is_u64()) {
                write_http(
                    stream,
                    200,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": { "code": -32600, "message": "Invalid Request: id must be string or integer" }
                    }),
                );
                return;
            }
        }
        let Some(method) = req.get("method").and_then(Value::as_str) else {
            write_http(
                stream,
                200,
                &json!({
                    "jsonrpc": "2.0",
                    "id": raw_id.cloned().unwrap_or(Value::Null),
                    "error": { "code": -32600, "message": "Invalid Request: method must be a string" }
                }),
            );
            return;
        };
        let Some(id) = raw_id.cloned() else {
            let _ = stream.write_all(
                b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            let _ = stream.flush();
            return;
        };
        let resp = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "zerogrok", "version": "5.0.0" }
                }
            }),
            "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
            "tools/list" => {
                const TOOL_ORDER: &[&str] = &[
                    "submit_handoff",
                    "peer_list",
                    "peer_call",
                    "peer_batch",
                    "peer_dispatch",
                    "peer_wait",
                    "peer_read",
                    "peer_hot_swap",
                    "group_context_search",
                    "group_context_read",
                    "group_attachment_read",
                ];
                let list: Vec<Value> = TOOL_ORDER
                    .iter()
                    .filter(|name| allowed_tools.contains(**name))
                    .map(|name| mcp_tool_definition(name))
                    .collect();
                json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": list } })
            }
            "tools/call" => {
                let name = req.pointer("/params/name").and_then(Value::as_str).unwrap_or("");
                let args = req
                    .pointer("/params/arguments")
                    .filter(|v| !v.is_null())
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                // Do not reuse JSON-RPC id as cross-connection idempotency key; callers pass arguments.idempotencyKey when needed.
                match dispatch_tool(ctx, allowed_tools, context_budget, name, args, None) {
                    Ok(data) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": data.to_string() }],
                            "structuredContent": data,
                            "isError": false
                        }
                    }),
                    Err((code, msg)) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": msg }],
                            "structuredContent": { "code": code, "error": msg },
                            "isError": true
                        }
                    }),
                }
            }
            _ => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Method not found" } }),
        };
        write_http(stream, 200, &resp);
        return;
    }

    let tool = req.get("tool").and_then(Value::as_str).unwrap_or("");
    let args = req
        .get("arguments")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let req_key = req.get("requestId").and_then(Value::as_str).map(str::to_owned);
    match dispatch_tool(ctx, allowed_tools, context_budget, tool, args, req_key.as_deref()) {
        Ok(data) => write_http(stream, 200, &json!({ "ok": true, "data": data })),
        Err((code, msg)) => write_http(stream, 200, &json!({ "ok": false, "code": code, "error": msg })),
    }
}

fn mcp_tool_definition(name: &str) -> Value {
    // Match upstream ZeroGrok: mark bridge tools readOnlyHint=true so read-only CLI sandboxes do not prompt locally; server enforces auth & scope.
    let annotations = json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "openWorldHint": false,
    });
    let peer_invoke_props = json!({
        "botId": { "type": "string" },
        "task": { "type": "string" },
        "cwd": { "type": "string" },
        "context": { "type": "string" },
        "fromRunIds": { "type": "array", "items": { "type": "string" } },
        "timeoutMs": { "type": "integer" },
        "idleTimeoutMs": { "type": "integer" },
        "idempotencyKey": { "type": "string" },
        "multiModel": { "type": "boolean" },
        "models": { "type": "array", "items": {} },
    });
    match name {
        "submit_handoff" => json!({
            "name": name,
            "description": "Submit final structured handoff (summary <= 6144 UTF-8 bytes, no raw logs).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": ["done", "partial", "blocked", "failed"] },
                    "summary": { "type": "string" },
                    "artifacts": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": { "type": "string" },
                                "kind": { "type": "string", "enum": ["file", "screenshot", "report", "diff", "other"] },
                                "note": { "type": "string" },
                            },
                            "required": ["path", "kind"],
                        }
                    },
                    "evidence": { "type": "array", "items": { "type": "string" } },
                    "openIssues": { "type": "array", "items": { "type": "string" } },
                    "unblock": { "type": "string" },
                    "idempotencyKey": { "type": "string" },
                },
                "required": ["status", "summary"],
            },
            "annotations": annotations,
        }),
        "peer_list" => json!({
            "name": name,
            "description": "List permitted peer bots.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": annotations,
        }),
        "peer_call" => json!({
            "name": name,
            "description": "Synchronously delegate to a permitted peer bot and return its handoff.",
            "inputSchema": {
                "type": "object",
                "properties": peer_invoke_props,
                "required": ["botId", "task"],
            },
            "annotations": annotations,
        }),
        "peer_batch" => json!({
            "name": name,
            "description": "Run 1..5 peer calls concurrently.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "calls": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": peer_invoke_props,
                            "required": ["botId", "task"],
                        }
                    },
                    "concurrency": { "type": "integer" },
                },
                "required": ["calls"],
            },
            "annotations": annotations,
        }),
        "peer_dispatch" => json!({
            "name": name,
            "description": "Async dispatch to a permitted peer bot; collect via peer_wait before submit_handoff done.",
            "inputSchema": {
                "type": "object",
                "properties": peer_invoke_props,
                "required": ["botId", "task"],
            },
            "annotations": annotations,
        }),
        "peer_wait" => json!({
            "name": name,
            "description": "Wait for peer_dispatch runs until mode ('all'|'any') settles or waitMs elapses.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "runIds": { "type": "array", "items": { "type": "string" } },
                    "mode": { "type": "string", "enum": ["all", "any"] },
                    "waitMs": { "type": "integer" },
                },
            },
            "annotations": annotations,
        }),
        "peer_read" => json!({
            "name": name,
            "description": "Read an output slice for a run in the current call tree.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "runId": { "type": "string" },
                    "offset": { "type": "integer" },
                    "limit": { "type": "integer" },
                },
                "required": ["runId"],
            },
            "annotations": annotations,
        }),
        "peer_hot_swap" => json!({
            "name": name,
            "description": "Retry/replace a failed direct child slot (epoch+1).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "runId": { "type": "string" },
                    "slotId": { "type": "string" },
                    "expectedEpoch": { "type": "integer" },
                    "expectedRunId": { "type": "string" },
                    "newBotId": { "type": "string" },
                    "revisedTask": { "type": "string" },
                    "progressSummary": { "type": "string" },
                    "inheritPriorSandbox": { "type": "boolean" },
                    "reason": { "type": "string" },
                    "waitMs": { "type": "integer" },
                },
            },
            "annotations": annotations,
        }),
        "group_context_search" => json!({
            "name": name,
            "description": "Search full group chat message history and attachment chunks in the active group (read-only, bounded 6 calls / 32 KiB per run).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "afterSeq": { "type": "integer" },
                    "beforeSeq": { "type": "integer" },
                    "limit": { "type": "integer" },
                },
                "required": ["query"],
            },
            "annotations": annotations,
        }),
        "group_context_read" => json!({
            "name": name,
            "description": "Read full group chat messages by seq range or turnId in the active group (read-only, bounded 6 calls / 32 KiB per run).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "seq": { "type": "integer" },
                    "afterSeq": { "type": "integer" },
                    "beforeSeq": { "type": "integer" },
                    "turnId": { "type": "string" },
                    "limit": { "type": "integer" },
                    "maxBytes": { "type": "integer" },
                },
            },
            "annotations": annotations,
        }),
        "group_attachment_read" => json!({
            "name": name,
            "description": "Read a chunk or slice of a group attachment (att:<sha256>) owned by the active group (read-only, bounded 6 calls / 32 KiB per run).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "assetId": { "type": "string" },
                    "chunkIndex": { "type": "integer" },
                    "offset": { "type": "integer" },
                    "limit": { "type": "integer" },
                    "query": { "type": "string" },
                },
                "required": ["assetId"],
            },
            "annotations": annotations,
        }),
        _ => json!({
            "name": name,
            "description": name,
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": annotations,
        }),
    }
}

fn write_http(stream: &mut TcpStream, status: u16, body: &Value) {
    let bytes = body.to_string().into_bytes();
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        501 => "Not Implemented",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&bytes);
    let _ = stream.flush();
    if status >= 400 {
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
        let mut drain = [0u8; 4096];
        for _ in 0..4 {
            match stream.read(&mut drain) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    }
}

pub(crate) type ToolResult<T> = std::result::Result<T, (&'static str, String)>;

fn err(code: &'static str, msg: impl Into<String>) -> (&'static str, String) {
    (code, msg.into())
}

pub(crate) fn dispatch_tool(
    ctx: &BridgeContext,
    allowed_tools: &HashSet<String>,
    context_budget: &Mutex<GroupContextBudget>,
    tool: &str,
    args: Value,
    req_key: Option<&str>,
) -> ToolResult<Value> {
    if ctx.cancel.load(Ordering::SeqCst) {
        return Err(err("CANCELLED", "运行已停止，桥接通道已关闭"));
    }
    if !allowed_tools.contains(tool) {
        return Err(err("DENIED", format!("当前运行无权调用工具 {tool}")));
    }
    match tool {
        "submit_handoff" => submit_handoff(ctx, args, req_key),
        "peer_list" => peer_list(ctx),
        "peer_call" => peer_call(ctx, args, req_key),
        "peer_batch" => peer_batch(ctx, args, req_key),
        "peer_dispatch" => peer_dispatch(ctx, args, req_key),
        "peer_wait" => peer_wait(ctx, args),
        "peer_read" => peer_read(ctx, args),
        "peer_hot_swap" => peer_hot_swap(ctx, args),
        "group_context_search" => group_context_search(ctx, context_budget, args),
        "group_context_read" => group_context_read(ctx, context_budget, args),
        "group_attachment_read" => group_attachment_read(ctx, context_budget, args),
        _ => Err(err("UNKNOWN_TOOL", format!("未知工具 {tool}"))),
    }
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct HandoffArtifact {
    pub path: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SubmitHandoffArgs {
    status: String,
    summary: String,
    #[serde(default)]
    artifacts: Vec<HandoffArtifact>,
    #[serde(default)]
    evidence: Vec<String>,
    #[serde(default)]
    open_issues: Vec<String>,
    #[serde(default)]
    unblock: Option<String>,
    #[serde(default)]
    idempotency_key: Option<String>,
}

pub(crate) fn submit_handoff(
    ctx: &BridgeContext,
    args: Value,
    req_key: Option<&str>,
) -> ToolResult<Value> {
    let parsed: SubmitHandoffArgs = serde_json::from_value(args)
        .map_err(|e| err("INVALID_REQUEST", format!("submit_handoff 参数无效：{e}")))?;
    if !matches!(parsed.status.as_str(), "done" | "partial" | "blocked" | "failed") {
        return Err(err("INVALID_REQUEST", "handoff status 无效"));
    }
    let summary_bytes = parsed.summary.len();
    if parsed.summary.trim().is_empty() || summary_bytes > 6144 || parsed.summary.contains('\0') {
        return Err(err("INVALID_REQUEST", "summary 须为 1–6144 UTF-8 字节"));
    }
    if parsed.artifacts.len() > 16 {
        return Err(err("INVALID_REQUEST", "artifacts 最多 16 项"));
    }
    for a in &parsed.artifacts {
        if a.path.is_empty()
            || a.path.len() > 512
            || !a.path.split('/').all(crate::attachments::safe_component)
            || !matches!(a.kind.as_str(), "file" | "screenshot" | "report" | "diff" | "other")
            || a.note.as_ref().is_some_and(|n| n.encode_utf16().count() > 240 || n.contains('\0'))
        {
            return Err(err("INVALID_REQUEST", "artifacts 项路径、类型或备注无效"));
        }
    }
    if parsed.evidence.len() > 8
        || parsed.evidence.iter().any(|e| e.trim().is_empty() || e.encode_utf16().count() > 240 || e.contains('\0'))
        || parsed.open_issues.len() > 8
        || parsed.open_issues.iter().any(|e| e.trim().is_empty() || e.encode_utf16().count() > 240 || e.contains('\0'))
        || parsed.unblock.as_ref().is_some_and(|u| u.encode_utf16().count() > 400 || u.contains('\0'))
    {
        return Err(err("INVALID_REQUEST", "evidence/openIssues/unblock 超出范围"));
    }

    let handoff = json!({
        "status": parsed.status,
        "summary": parsed.summary,
        "artifacts": parsed.artifacts,
        "evidence": parsed.evidence,
        "openIssues": parsed.open_issues,
        "unblock": parsed.unblock,
        "source": "mcp_tool",
    });
    let intent = parsed
        .idempotency_key
        .as_deref()
        .or(req_key)
        .map(str::to_owned)
        .unwrap_or_else(new_uuid);
    let digest = sha256_hex(
        &serde_json::to_vec(&(&ctx.caller_run_id, ctx.caller_epoch, &handoff))
            .map_err(|e| err("INTERNAL_ERROR", e.to_string()))?,
    );

    let mut st = ctx.storage.lock().expect("storage mutex poisoned");
    let tx = st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;

    let scope = format!("handoff:{}", ctx.caller_run_id);
    if let Some((old_digest, old_res)) = tx
        .query_row(
            "SELECT digest, result_json FROM swarm_ops WHERE actor='peer' AND scope=?1 AND op='submit_handoff' AND intent=?2",
            params![scope, intent],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        )
        .optional()
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?
    {
        if old_digest != digest {
            return Err(err("IDEMPOTENCY_CONFLICT", "submit_handoff 幂等键冲突"));
        }
        if let Some(res) = old_res {
            return serde_json::from_str(&res).map_err(|e| err("INTERNAL_ERROR", e.to_string()));
        }
    }

    let active: bool = tx
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM swarm_slots s
                JOIN swarm_turn_runs r ON r.run_id=s.current_run_id
                WHERE s.id=?1 AND s.current_run_id=?2 AND s.epoch=?3 AND s.phase='active'
                  AND r.terminal_receipt_json IS NULL
            )",
            params![ctx.caller_slot_id, ctx.caller_run_id, ctx.caller_epoch],
            |r| r.get(0),
        )
        .map_err(|e| err("handoff_persist_failed", e.to_string()))?;
    if !active {
        return Err(err("handoff_persist_failed", "父运行已非活跃状态或代次已失效"));
    }

    if parsed.status == "done" {
        let pending_children: bool = tx
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM swarm_turn_runs c
                    JOIN swarm_slots s ON s.id = c.slot_id
                    WHERE c.parent_run_id = ?1 AND s.current_run_id = c.run_id
                      AND s.phase IN ('waiting','active','replacing','closing')
                ) OR EXISTS(
                    SELECT 1 FROM swarm_slots s
                    WHERE s.parent_slot_id = ?2 AND s.phase IN ('waiting','active','replacing')
                )",
                params![ctx.caller_run_id, ctx.caller_slot_id],
                |r| r.get(0),
            )
            .map_err(|e| err("handoff_persist_failed", e.to_string()))?;
        if pending_children {
            return Err(err(
                "active_children_pending",
                "仍有直接子任务在途或未收口，禁止提交 done 交接",
            ));
        }
    }

    let now = now_ms();
    let rev: i64 = tx
        .query_row(
            "SELECT handoff_revision + 1 FROM swarm_turn_runs WHERE run_id=?1",
            [&ctx.caller_run_id],
            |r| r.get(0),
        )
        .map_err(|e| err("handoff_persist_failed", e.to_string()))?;
    tx.execute(
        "UPDATE swarm_turn_runs SET handoff_revision=?2, latest_handoff_json=?3, last_activity_ms=?4 WHERE run_id=?1",
        params![ctx.caller_run_id, rev, handoff.to_string(), now],
    )
    .map_err(|e| err("handoff_persist_failed", e.to_string()))?;
    let next_seq: i64 = tx
        .query_row(
            "SELECT COALESCE(MAX(run_seq), 0) + 1 FROM swarm_events WHERE run_id=?1",
            [&ctx.caller_run_id],
            |r| r.get(0),
        )
        .map_err(|e| err("handoff_persist_failed", e.to_string()))?;
    tx.execute(
        "INSERT INTO swarm_events(root_run_id,run_id,run_seq,kind,at_ms,payload_json) VALUES(?1,?2,?3,'handoff',?4,?5)",
        params![ctx.root_run_id, ctx.caller_run_id, next_seq, now, handoff.to_string()],
    )
    .map_err(|e| err("handoff_persist_failed", e.to_string()))?;

    let reply = json!({
        "accepted": true,
        "status": parsed.status,
        "handoffRevision": rev,
        "source": "mcp_tool",
    });
    tx.execute(
        "INSERT INTO swarm_ops(id,actor,scope,op,intent,digest,state,target_id,result_json,updated_ms)
         VALUES(?1,'peer',?2,'submit_handoff',?3,?4,'done',?5,?6,?7)",
        params![new_uuid(), scope, intent, digest, ctx.caller_run_id, reply.to_string(), now],
    )
    .map_err(|e| err("handoff_persist_failed", e.to_string()))?;
    tx.commit()
        .map_err(|e| err("handoff_persist_failed", e.to_string()))?;
    Ok(reply)
}

fn eligible_peers(conn: &Connection, ctx: &BridgeContext) -> ToolResult<Vec<Value>> {
    if ctx.depth >= ctx.max_depth {
        return Ok(Vec::new());
    }
    let caller_id = ctx.caller_bot["id"].as_str().unwrap_or("");
    let mode = ctx.caller_bot["permissionMode"].as_str().unwrap_or("chat");
    if mode == "chat" {
        return Ok(Vec::new());
    }
    let allowed_opt: Option<Vec<String>> = ctx
        .caller_bot
        .get("allowedPeerIds")
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    if let Some(arr) = &allowed_opt {
        if arr.is_empty() {
            return Ok(Vec::new());
        }
    } else if matches!(mode, "plan" | "ask") {
        return Ok(Vec::new());
    }

    let team: Option<Value> = conn
        .query_row(
            "SELECT json_extract(config_snapshot_json,'$.team') FROM swarm_group_turns
         WHERE id=?1 AND json_extract(config_snapshot_json,'$.dispatchV4') IS 1",
            [&ctx.turn_id],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?
        .map(|raw| serde_json::from_str(&raw))
        .transpose()
        .map_err(|e| err("INVALID_REQUEST", e.to_string()))?;
    let mut stmt = conn
        .prepare("SELECT config_json FROM swarm_bots WHERE retired_ms IS NULL ORDER BY id")
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
    let mut peers = Vec::new();
    for r in rows {
        let raw = r.map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
        let bot: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
        let id = bot["id"].as_str().unwrap_or("");
        if id.is_empty()
            || team
                .as_ref()
                .is_some_and(|v| !v.as_array().is_some_and(|ids| ids.contains(&bot["id"])))
            || id == caller_id
            || bot["enabled"] != true
            || ctx.chain.iter().any(|a| a == id)
        {
            continue;
        }
        if let Some(arr) = &allowed_opt {
            if !arr.iter().any(|x| x == id) {
                continue;
            }
        }
        peers.push(bot);
    }
    Ok(peers)
}

pub(crate) fn peer_list(ctx: &BridgeContext) -> ToolResult<Value> {
    let conn = crate::storage::readonly_connection(&ctx.data_dir)
        .map_err(|e| err(e.code, e.message))?;
    let peers = eligible_peers(&conn, ctx)?;
    let list: Vec<Value> = peers
        .into_iter()
        .map(|b| {
            json!({
                "id": b["id"],
                "name": b["name"],
                "agent": b["agent"],
                "permissionMode": b["permissionMode"],
                "routingPrompt": b["routingPrompt"],
            })
        })
        .collect();
    Ok(json!({ "peers": list, "depth": ctx.depth, "maxDepth": ctx.max_depth }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PeerInvokeArgs {
    bot_id: String,
    task: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    from_run_ids: Vec<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    idle_timeout_ms: Option<u64>,
    #[serde(default)]
    idempotency_key: Option<String>,
    #[serde(default)]
    multi_model: Option<bool>,
    #[serde(default)]
    models: Option<Vec<Value>>,
}

fn spawn_peer_child(
    ctx: &BridgeContext,
    args: PeerInvokeArgs,
    namespace: &'static str,
    req_key: Option<&str>,
) -> ToolResult<(Vec<Value>, Value)> {
    if ctx.depth >= ctx.max_depth {
        return Err(err(
            "PEER_DEPTH_EXCEEDED",
            format!("Peer 调用深度已达上限 {}", ctx.max_depth),
        ));
    }
    if args.task.trim().is_empty() || args.task.contains('\0') {
        return Err(err("INVALID_REQUEST", "task 不能为空"));
    }
    if args
        .context
        .as_ref()
        .is_some_and(|c| c.encode_utf16().count() > 8000 || c.contains('\0'))
    {
        return Err(err("INVALID_REQUEST", "context 超过 8000 UTF-16 字符"));
    }
    if args.from_run_ids.len() > 6 {
        return Err(err("INVALID_REQUEST", "fromRunIds 最多 6 项"));
    }
    if let Some(key) = &args.idempotency_key {
        if key.trim().is_empty() || key.len() > 128 || key.chars().any(char::is_control) {
            return Err(err("INVALID_REQUEST", "idempotencyKey 须为 1–128 字符"));
        }
    }
    if args.multi_model == Some(false) && args.models.is_some() {
        return Err(err("INVALID_REQUEST", "multiModel=false 时不可传 models"));
    }

    let intent = args
        .idempotency_key
        .as_deref()
        .or(req_key)
        .map(str::to_owned)
        .unwrap_or_else(new_uuid);
    let op_name = if namespace == "dispatch" {
        "peer_dispatch"
    } else {
        "peer_call"
    };
    let scope = format!("peer:{}:{namespace}", ctx.caller_run_id);
    let digest = sha256_hex(
        &serde_json::to_vec(&json!({
            "botId": args.bot_id,
            "task": args.task,
            "cwd": args.cwd,
            "context": args.context,
            "fromRunIds": args.from_run_ids,
            "multiModel": args.multi_model,
            "models": args.models,
        }))
        .map_err(|e| err("INTERNAL_ERROR", e.to_string()))?,
    );

    let mut st = ctx.storage.lock().expect("storage mutex poisoned");
    let tx = st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
    let dispatch_v4 = ctx.group_id.is_some()
        && ledger::dispatch_enabled(&tx, &ctx.turn_id)
            .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
    let mut intent = intent;
    if dispatch_v4 {
        ledger::check_dispatch_grants(&tx, &ctx.turn_id)
            .map_err(|e| err("POLICY_REVOKED", e.to_string()))?;
        if args.idempotency_key.is_none() && req_key.is_none() {
            // Tool batches may repeat a previously identified call. Reuse the
            // receipt (including failures) instead of manufacturing another ID.
            intent = tx.query_row("SELECT intent FROM swarm_ops WHERE actor='peer' AND scope=?1 AND op=?2 AND digest=?3
                ORDER BY updated_ms DESC LIMIT 1",params![scope,op_name,digest],|r|r.get(0))
                .optional().map_err(|e|err("STORAGE_UNAVAILABLE",e.to_string()))?.unwrap_or_else(||digest.clone());
        }
    }

    if let Some((old_digest, old_res)) = tx
        .query_row(
            "SELECT digest, result_json FROM swarm_ops WHERE actor='peer' AND scope=?1 AND op=?2 AND intent=?3",
            params![scope, op_name, intent],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        )
        .optional()
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?
    {
        if old_digest != digest {
            return Err(err("IDEMPOTENCY_CONFLICT", "idempotencyKey 已用于其他参数"));
        }
        if let Some(raw) = old_res {
            let cached: Value =
                serde_json::from_str(&raw).map_err(|e| err("INTERNAL_ERROR", e.to_string()))?;
            let runs = cached
                .get("runs")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_else(|| vec![cached.clone()]);
            return Ok((runs, cached));
        }
    }

    let caller_active: bool = tx
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM swarm_slots s
                JOIN swarm_turn_runs r ON r.run_id=s.current_run_id
                WHERE s.id=?1 AND s.current_run_id=?2 AND s.epoch=?3 AND s.phase='active'
                  AND r.terminal_receipt_json IS NULL
            )",
            params![ctx.caller_slot_id, ctx.caller_run_id, ctx.caller_epoch],
            |r| r.get(0),
        )
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
    if !caller_active {
        return Err(err("DENIED", "父运行已结束或被替换，禁止派发子任务"));
    }

    let peers = eligible_peers(&tx, ctx)?;
    let target_bot = peers
        .into_iter()
        .find(|b| b["id"] == args.bot_id)
        .ok_or_else(|| err("DENIED", format!("目标 Bot {} 不在可调用 Peer 白名单中或存在环路", args.bot_id)))?;
    if dispatch_v4 && matches!(target_bot["permissionMode"].as_str(),Some("agent"|"full")) {
        return Err(err("DENIED","写入成员必须在轮次任务中单独分配范围，禁止通过 Peer 重复写入"));
    }
    if !ledger::no_escalation(&ctx.caller_bot, &target_bot, false) {
        return Err(err("POLICY_REVOKED", "子任务不得超过父运行权限或预算"));
    }

    // Verify fromRunIds belong to the same tree.
    for rid in &args.from_run_ids {
        let same_tree: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM swarm_turn_runs WHERE run_id=?1 AND root_run_id=?2)",
                params![rid, ctx.root_run_id],
                |r| r.get(0),
            )
            .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
        if !same_tree {
            return Err(err("DENIED", format!("fromRunIds 中的运行 {rid} 不属于同一任务树")));
        }
    }

    if let Some(cwd) = &args.cwd {
        let req_path = Path::new(cwd);
        if !req_path.is_absolute() || req_path != ctx.cwd {
            return Err(err("DENIED", "Peer cwd 超出已授权工作根"));
        }
    }

    let profiles = resolve_peer_profiles(&target_bot, args.multi_model, args.models.as_deref())?;
    let mut full_task = args.task.clone();
    if let Some(c) = &args.context {
        full_task.push_str("\n\n上下文：\n");
        full_task.push_str(c);
    }
    let mut launched = Vec::new();
    let mut run_views = Vec::new();
    for mut prof_bot in profiles {
        if let Some(ms) = args.timeout_ms {
            if ms == 0 || (1000..=3600000).contains(&ms) {
                let cap = prof_bot["timeoutMs"].as_u64().unwrap_or(0);
                if cap == 0 || (ms > 0 && ms < cap) {
                    prof_bot["timeoutMs"] = json!(ms);
                }
            }
        }
        if let Some(ms) = args.idle_timeout_ms {
            if ms == 0 || (1000..=3600000).contains(&ms) {
                prof_bot["idleTimeoutMs"] = json!(ms);
            }
        }
        let assignment = if dispatch_v4 {
            let parent: String = tx
                .query_row(
                    "SELECT branch_key FROM swarm_slots WHERE id=?1",
                    [&ctx.caller_slot_id],
                    |r| r.get(0),
                )
                .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
            Some(json!({"parentKey":parent,"request":digest,"from":args.from_run_ids}))
        } else {
            None
        };
        let attempt = ledger::Attempt::open_task(
            &tx,
            ledger::OpenAttempt {
                turn_id: &ctx.turn_id,
                group_id: ctx.group_id.as_deref(),
                root_run_id: Some(&ctx.root_run_id),
                parent_run_id: Some(&ctx.caller_run_id),
                parent_slot_id: Some(&ctx.caller_slot_id),
                bot: &prof_bot,
                task: &full_task,
                phase: "member",
                model_key: prof_bot["model"].as_str(),
                root_identity: ctx.workspace_identity.as_deref(),
                max_epochs: 4,
            },
            assignment.as_ref(),
        )
        .map_err(|e| err("BUSY", e.to_string()))?;
        for rid in &args.from_run_ids {
            let _ = tx.execute(
                "INSERT OR IGNORE INTO swarm_relations(src,kind,dst,epoch,payload_json) VALUES(?1,'context',?2,?3,'{}')",
                params![attempt.id, rid, attempt.epoch],
            );
        }
        run_views.push(json!({
            "runId": attempt.id,
            "botId": prof_bot["id"],
            "agent": prof_bot["agent"],
            "permissionMode": prof_bot["permissionMode"],
            "status": "running",
            "startedAt": attempt.started,
        }));
        launched.push((attempt, prof_bot));
    }

    let reply = if run_views.len() == 1 {
        run_views[0].clone()
    } else {
        json!({ "runs": run_views, "status": "running" })
    };
    tx.execute(
        "INSERT INTO swarm_ops(id,actor,scope,op,intent,digest,state,target_id,result_json,updated_ms)
         VALUES(?1,'peer',?2,?3,?4,?5,'done',?6,?7,?8)",
        params![
            new_uuid(),
            scope,
            op_name,
            intent,
            digest,
            launched[0].0.id,
            reply.to_string(),
            now_ms()
        ],
    )
    .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
    tx.commit()
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
    drop(st);

    let mut next_chain = ctx.chain.clone();
    next_chain.push(ctx.caller_bot["id"].as_str().unwrap_or("").to_owned());
    for (attempt, prof_bot) in launched {
        let (child_cancel, child_fence) = if let Some(reg) = &ctx.direct_runs {
            // Each child owns its cancel flag and fence so peer_hot_swap never cancels the parent.
            let c = Arc::new(AtomicBool::new(false));
            let f = crate::workspace::RootFence::default();
            let ancestors = reg.ancestors_for(Some(&ctx.caller_run_id));
            reg.insert(
                attempt.id.clone(),
                super::direct::ActiveDirectRun {
                    turn_id: ctx.turn_id.clone(),
                    root_run_id: ctx.root_run_id.clone(),
                    ancestors,
                    cancel: Arc::clone(&c),
                    fence: f.clone(),
                },
            );
            if ctx.cancel.load(Ordering::SeqCst) || ctx.fence.is_stopped() {
                f.stop();
                c.store(true, Ordering::SeqCst);
            }
            (c, f)
        } else {
            (Arc::clone(&ctx.cancel), ctx.fence.clone())
        };
        let child_ctx = PeerChildSpec {
            storage: Arc::clone(&ctx.storage),
            paths: Arc::clone(&ctx.paths),
            cwd: ctx.cwd.clone(),
            workspace_identity: ctx.workspace_identity.clone(),
            attempt,
            bot: prof_bot,
            task: full_task.clone(),
            depth: ctx.depth + 1,
            max_depth: ctx.max_depth,
            chain: next_chain.clone(),
            cancel: child_cancel,
            fence: child_fence,
            grant_op_id: ctx.grant_op_id.clone(),
            grant_epoch: ctx.grant_epoch.clone(),
            scope_val: ctx.scope_val.clone(),
            direct_runs: ctx.direct_runs.clone(),
            turn_staging: ctx.turn_staging.clone(),
            publish_mode: if run_views.len() > 1 {
                crate::workspace::PublishMode::PatchOnly
            } else {
                ctx.turn_publish_mode
            },
        };
        thread::spawn(move || execute_peer_child(child_ctx));
    }

    Ok((run_views, reply))
}

fn resolve_peer_profiles(
    bot: &Value,
    multi_model: Option<bool>,
    models: Option<&[Value]>,
) -> ToolResult<Vec<Value>> {
    if multi_model != Some(true) && models.is_none() {
        return Ok(vec![bot.clone()]);
    }
    let mut all_profiles = vec![json!({
        "agent": bot["agent"],
        "model": bot.get("model"),
        "contextWindow": bot.get("contextWindow"),
        "reasoningEffort": bot.get("reasoningEffort"),
        "speedMode": bot.get("speedMode"),
    })];
    if let Some(extras) = bot.get("extraModels").and_then(Value::as_array) {
        all_profiles.extend(extras.iter().cloned());
    }
    let chosen: Vec<Value> = if let Some(requested) = models {
        if !(2..=5).contains(&requested.len()) {
            return Err(err("INVALID_REQUEST", "比较模型数须为 2–5"));
        }
        let mut out = Vec::new();
        for req in requested {
            let matched = all_profiles
                .iter()
                .find(|p| {
                    req.as_str().is_some_and(|s| p["model"].as_str() == Some(s) || p["agent"].as_str() == Some(s))
                        || p == &req
                })
                .ok_or_else(|| err("INVALID_REQUEST", "所选比较模型不在 Bot 配置中"))?;
            out.push(matched.clone());
        }
        out
    } else {
        if all_profiles.len() < 2 {
            return Err(err("INVALID_REQUEST", "未配置足够比较模型 (至少 2 项)"));
        }
        all_profiles.into_iter().take(5).collect()
    };
    let mut bots = Vec::with_capacity(chosen.len());
    for prof in chosen {
        let mut b = bot.clone();
        if let Some(map) = b.as_object_mut() {
            for k in ["agent", "model", "contextWindow", "reasoningEffort", "speedMode"] {
                if let Some(v) = prof.get(k).filter(|v| !v.is_null()) {
                    map.insert(k.to_owned(), v.clone());
                } else if k != "agent" {
                    map.remove(k);
                }
            }
        }
        bots.push(b);
    }
    Ok(bots)
}

struct PeerChildSpec {
    storage: Arc<Mutex<Storage>>,
    paths: Arc<Paths>,
    cwd: PathBuf,
    workspace_identity: Option<String>,
    attempt: ledger::Attempt,
    bot: Value,
    task: String,
    depth: usize,
    max_depth: usize,
    chain: Vec<String>,
    cancel: Arc<AtomicBool>,
    fence: crate::workspace::RootFence,
    grant_op_id: Option<String>,
    grant_epoch: Option<String>,
    scope_val: Option<Value>,
    direct_runs: Option<Arc<super::direct::DirectRegistry>>,
    turn_staging: Option<Arc<crate::workspace::cow_sandbox::TurnStagingOverlay>>,
    publish_mode: crate::workspace::PublishMode,
}

fn execute_peer_child(spec: PeerChildSpec) {
    let mut drained = true;
    let res = run::execute_single_attempt(
        &spec.storage,
        &spec.paths,
        &spec.cwd,
        spec.workspace_identity.as_deref(),
        &spec.bot,
        &spec.task,
        "[]",
        &spec.attempt,
        spec.publish_mode,
        &spec.cancel,
        &spec.fence,
        &mut drained,
        spec.depth,
        spec.max_depth,
        &spec.chain,
        spec.grant_op_id.as_deref(),
        spec.grant_epoch.as_deref(),
        spec.scope_val.as_ref(),
        spec.direct_runs.as_ref(),
        spec.turn_staging.as_ref(),
    );
    // Validation can reject the child before it reaches stage_run_changes.
    if res.is_err() {
        if let Some(overlay) = &spec.turn_staging {
            overlay.block_publication("子运行失败或未通过工作区门禁");
        }
    }
    let _ = run::ledger_write(&spec.storage, |tx| spec.attempt.finish(tx, &res, drained));
    if let Some(reg) = &spec.direct_runs {
        reg.remove(&spec.attempt.id);
    }
    if spec.attempt.group.is_none() {
        let _ = super::direct::settle_direct_turn_by_id(
            &spec.storage,
            &spec.attempt.turn,
            &spec.attempt.root,
        );
    }
}

pub(crate) fn peer_dispatch(
    ctx: &BridgeContext,
    args: Value,
    req_key: Option<&str>,
) -> ToolResult<Value> {
    let parsed: PeerInvokeArgs = serde_json::from_value(args)
        .map_err(|e| err("INVALID_REQUEST", format!("peer_dispatch 参数无效：{e}")))?;
    let (_, reply) = spawn_peer_child(ctx, parsed, "dispatch", req_key)?;
    Ok(reply)
}

pub(crate) fn peer_call(
    ctx: &BridgeContext,
    args: Value,
    req_key: Option<&str>,
) -> ToolResult<Value> {
    let parsed: PeerInvokeArgs = serde_json::from_value(args)
        .map_err(|e| err("INVALID_REQUEST", format!("peer_call 参数无效：{e}")))?;
    let wait_ms = parsed.timeout_ms.unwrap_or(150_000).min(3_600_000);
    let (runs, _) = spawn_peer_child(ctx, parsed, "call", req_key)?;
    let ids: Vec<String> = runs
        .iter()
        .filter_map(|r| r["runId"].as_str().map(str::to_owned))
        .collect();
    let waited = peer_wait_inner(ctx, &ids, "all", wait_ms)?;
    if ids.len() == 1 {
        if let Some(first) = waited["results"].as_array().and_then(|a| a.first()) {
            return Ok(truncate_handoff_utf8(first.clone(), MAX_HANDOFF_RESPONSE_BYTES));
        }
    }
    Ok(truncate_handoff_utf8(waited, MAX_HANDOFF_RESPONSE_BYTES))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PeerBatchArgs {
    calls: Vec<PeerInvokeArgs>,
    #[serde(default)]
    concurrency: Option<usize>,
}

pub(crate) fn peer_batch(
    ctx: &BridgeContext,
    args: Value,
    req_key: Option<&str>,
) -> ToolResult<Value> {
    let parsed: PeerBatchArgs = serde_json::from_value(args)
        .map_err(|e| err("INVALID_REQUEST", format!("peer_batch 参数无效：{e}")))?;
    if parsed.calls.is_empty() || parsed.calls.len() > 5 {
        return Err(err("INVALID_REQUEST", "peer_batch calls 须为 1–5 项"));
    }
    let conc = parsed
        .concurrency
        .unwrap_or(parsed.calls.len())
        .clamp(1, parsed.calls.len().min(5));
    let mut results = vec![Value::Null; parsed.calls.len()];
    let mut idx = 0usize;
    while idx < parsed.calls.len() {
        let end = (idx + conc).min(parsed.calls.len());
        let batch_slice = &parsed.calls[idx..end];
        let mut spawned = Vec::with_capacity(batch_slice.len());
        for (offset, item) in batch_slice.iter().enumerate() {
            let item_key = item
                .idempotency_key
                .clone()
                .or_else(|| req_key.map(|k| format!("{k}:{}", idx + offset)));
            let val = serde_json::to_value(json!({
                "botId": item.bot_id,
                "task": item.task,
                "cwd": item.cwd,
                "context": item.context,
                "fromRunIds": item.from_run_ids,
                "timeoutMs": item.timeout_ms,
                "idleTimeoutMs": item.idle_timeout_ms,
                "idempotencyKey": item_key,
                "multiModel": item.multi_model,
                "models": item.models,
            }))
            .map_err(|e| err("INTERNAL_ERROR", e.to_string()))?;
            let item_parsed: PeerInvokeArgs = serde_json::from_value(val)
                .map_err(|e| err("INVALID_REQUEST", e.to_string()))?;
            let wait_ms = item_parsed.timeout_ms.unwrap_or(150_000).min(3_600_000);
            match spawn_peer_child(ctx, item_parsed, "call", item_key.as_deref()) {
                Ok((runs, _)) => {
                    let ids: Vec<String> = runs
                        .iter()
                        .filter_map(|r| r["runId"].as_str().map(str::to_owned))
                        .collect();
                    spawned.push((idx + offset, Ok((ids, wait_ms))));
                }
                Err((code, msg)) => {
                    spawned.push((idx + offset, Err(json!({"ok":false,"code":code,"error":msg}))));
                }
            }
        }
        for (slot_idx, item) in spawned {
            match item {
                Ok((ids, wait_ms)) => match peer_wait_inner(ctx, &ids, "all", wait_ms) {
                    Ok(waited) => {
                        let out = if ids.len() == 1 {
                            waited["results"]
                                .as_array()
                                .and_then(|a| a.first())
                                .cloned()
                                .unwrap_or(waited)
                        } else {
                            waited
                        };
                        results[slot_idx] = truncate_handoff_utf8(out, MAX_HANDOFF_RESPONSE_BYTES);
                    }
                    Err((code, msg)) => {
                        results[slot_idx] = json!({"ok":false,"code":code,"error":msg});
                    }
                },
                Err(e) => results[slot_idx] = e,
            }
        }
        idx = end;
    }
    Ok(truncate_handoff_utf8(
        json!({ "results": results }),
        MAX_HANDOFF_RESPONSE_BYTES,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PeerWaitArgs {
    #[serde(default)]
    run_ids: Option<Vec<String>>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    wait_ms: Option<u64>,
}

pub(crate) fn peer_wait(ctx: &BridgeContext, args: Value) -> ToolResult<Value> {
    let parsed: PeerWaitArgs = serde_json::from_value(args)
        .map_err(|e| err("INVALID_REQUEST", format!("peer_wait 参数无效：{e}")))?;
    let mode = parsed.mode.as_deref().unwrap_or("all");
    if !matches!(mode, "all" | "any") {
        return Err(err("INVALID_REQUEST", "mode 仅支持 all 或 any"));
    }
    let wait_ms = parsed.wait_ms.unwrap_or(0);
    if wait_ms > 3_600_000 {
        return Err(err("INVALID_REQUEST", "waitMs 上限 3600000 ms"));
    }
    let ids = match parsed.run_ids {
        Some(ids) => {
            if ids.is_empty() || ids.len() > 10 {
                return Err(err("INVALID_REQUEST", "runIds 须为 1–10 项"));
            }
            ids
        }
        None => {
            let conn = crate::storage::readonly_connection(&ctx.data_dir)
                .map_err(|e| err(e.code, e.message))?;
            let mut stmt = conn
                .prepare(
                    "SELECT s.current_run_id FROM swarm_turn_runs r
                     JOIN swarm_slots s ON s.id=r.slot_id
                     WHERE r.parent_run_id=?1 AND r.root_run_id=?2 AND s.current_run_id IS NOT NULL
                     GROUP BY s.id ORDER BY r.created_at_ms",
                )
                .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
            let list = stmt
                .query_map(params![ctx.caller_run_id, ctx.root_run_id], |r| r.get(0))
                .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?
                .collect::<rusqlite::Result<Vec<String>>>()
                .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
            list
        }
    };
    peer_wait_inner(ctx, &ids, mode, wait_ms)
}

fn peer_wait_inner(
    ctx: &BridgeContext,
    run_ids: &[String],
    mode: &str,
    wait_ms: u64,
) -> ToolResult<Value> {
    if run_ids.is_empty() {
        return Ok(json!({ "settled": true, "results": [] }));
    }
    let deadline = if wait_ms == 0 {
        Instant::now() + Duration::from_secs(3600)
    } else {
        Instant::now() + Duration::from_millis(wait_ms)
    };
    loop {
        if ctx.cancel.load(Ordering::SeqCst) || ctx.closed.load(Ordering::SeqCst) {
            return Err(err("CANCELLED", "运行已停止，等待中断"));
        }
        let conn = crate::storage::readonly_connection(&ctx.data_dir)
            .map_err(|e| err(e.code, e.message))?;
        let mut results = Vec::with_capacity(run_ids.len());
        let mut terminal_count = 0usize;
        for requested_id in run_ids {
            // Follow hot-swap / fallback epochs via the slot's current_run_id.
            let row = conn
                .query_row(
                    "SELECT COALESCE(s.current_run_id, r.run_id), cur.bot_id, cur.slot_id, cur.slot_epoch,
                            cur.terminal_receipt_json, cur.latest_handoff_json, s.phase
                     FROM swarm_turn_runs r
                     LEFT JOIN swarm_slots s ON s.id = r.slot_id AND s.root_run_id = r.root_run_id
                     JOIN swarm_turn_runs cur ON cur.run_id = COALESCE(s.current_run_id, r.run_id)
                     WHERE r.run_id = ?1 AND r.root_run_id = ?2",
                    params![requested_id, ctx.root_run_id],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                            r.get::<_, Option<i64>>(3)?,
                            r.get::<_, Option<String>>(4)?,
                            r.get::<_, Option<String>>(5)?,
                            r.get::<_, Option<String>>(6)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?
                .ok_or_else(|| err("DENIED", format!("运行 {requested_id} 不存在或不属于同一任务树")))?;
            let (cur_id, bot_id, slot_id, epoch, term_raw, handoff_raw, phase) = row;
            let term: Option<Value> = term_raw.as_deref().and_then(|s| serde_json::from_str(s).ok());
            let handoff: Option<Value> = handoff_raw.as_deref().and_then(|s| serde_json::from_str(s).ok());
            let is_terminal = term.is_some() && phase.as_deref() == Some("closed");
            if is_terminal {
                terminal_count += 1;
            }
            let status = term
                .as_ref()
                .and_then(|t| t["status"].as_str())
                .unwrap_or("running");
            let summary = handoff
                .as_ref()
                .and_then(|h| h["summary"].as_str())
                .or_else(|| term.as_ref().and_then(|t| t["summary"].as_str()))
                .unwrap_or("");
            results.push(json!({
                "runId": cur_id,
                "requestedRunId": requested_id,
                "botId": bot_id,
                "slotId": slot_id,
                "slotEpoch": epoch,
                "status": status,
                "settled": is_terminal,
                "summary": summary,
                "handoff": handoff,
            }));
        }
        let satisfied = if mode == "any" {
            terminal_count > 0
        } else {
            terminal_count == run_ids.len()
        };
        if satisfied || Instant::now() >= deadline {
            return Ok(truncate_handoff_utf8(
                json!({ "settled": satisfied, "results": results }),
                MAX_HANDOFF_RESPONSE_BYTES,
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PeerReadArgs {
    run_id: String,
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    limit: Option<usize>,
}

pub(crate) fn peer_read(ctx: &BridgeContext, args: Value) -> ToolResult<Value> {
    let parsed: PeerReadArgs = serde_json::from_value(args)
        .map_err(|e| err("INVALID_REQUEST", format!("peer_read 参数无效：{e}")))?;
    let offset = parsed.offset.unwrap_or(0);
    let limit = parsed.limit.unwrap_or(4000);
    if !(1..=8000).contains(&limit) {
        return Err(err("INVALID_REQUEST", "limit 须为 1–8000"));
    }
    let mut st = ctx.storage.lock().expect("storage mutex poisoned");
    let tx = st
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
    let row: Option<(Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT json_extract(terminal_receipt_json,'$.summary'), json_extract(latest_handoff_json,'$.summary')
             FROM swarm_turn_runs WHERE run_id=?1 AND root_run_id=?2",
            params![parsed.run_id, ctx.root_run_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
    let Some((term_sum, handoff_sum)) = row else {
        return Err(err("DENIED", "目标运行不存在或不在同一任务树"));
    };
    let full = term_sum
        .or(handoff_sum)
        .ok_or_else(|| err("UNAVAILABLE", "目标运行尚无可读输出"))?;
    let _ = tx.execute(
        "INSERT OR IGNORE INTO swarm_relations(src,kind,dst,epoch,payload_json) VALUES(?1,'read',?2,?3,'{}')",
        params![ctx.caller_run_id, parsed.run_id, ctx.caller_epoch],
    );
    tx.commit()
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;

    let utf16: Vec<u16> = full.encode_utf16().collect();
    let total_chars = utf16.len();
    let total_bytes = full.len();
    if offset >= total_chars {
        return Ok(json!({
            "runId": parsed.run_id,
            "text": "",
            "nextOffset": Value::Null,
            "totalChars": total_chars,
            "totalBytes": total_bytes,
        }));
    }
    let mut start = offset;
    // Never split a UTF-16 surrogate pair on the boundary.
    if start < total_chars && (0xDC00..=0xDFFF).contains(&utf16[start]) && start > 0 {
        start -= 1;
    }
    let mut end = (start + limit).min(total_chars);
    if end < total_chars && end > start && (0xD800..=0xDBFF).contains(&utf16[end - 1]) {
        end -= 1;
    }
    let mut slice = String::from_utf16_lossy(&utf16[start..end]);
    while slice.len() > MAX_HANDOFF_RESPONSE_BYTES - 512 && end > start {
        end -= 1;
        if end > start && (0xD800..=0xDBFF).contains(&utf16[end - 1]) {
            end -= 1;
        }
        slice = String::from_utf16_lossy(&utf16[start..end]);
    }
    let next_offset = if end < total_chars { Some(end) } else { None };
    Ok(json!({
        "runId": parsed.run_id,
        "text": slice,
        "nextOffset": next_offset,
        "totalChars": total_chars,
        "totalBytes": total_bytes,
    }))
}

pub(crate) fn peer_hot_swap(ctx: &BridgeContext, args: Value) -> ToolResult<Value> {
    let conn = crate::storage::readonly_connection(&ctx.data_dir)
        .map_err(|e| err(e.code, e.message))?;
    let active: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM swarm_slots WHERE id=?1 AND current_run_id=?2 AND phase='active')",
            params![ctx.caller_slot_id, ctx.caller_run_id],
            |r| r.get(0),
        )
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
    if !active {
        return Err(err("DENIED", "当前父运行已非活跃状态"));
    }
    let run_id = args.get("runId").and_then(Value::as_str);
    let slot_id = args.get("slotId").and_then(Value::as_str);
    let is_direct_child: bool = conn
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM swarm_turn_runs r
                JOIN swarm_slots s ON s.id=r.slot_id
                WHERE r.parent_run_id=?1 AND r.root_run_id=?2
                  AND (?3 IS NULL OR r.run_id=?3)
                  AND (?4 IS NULL OR s.id=?4)
                  AND (?3 IS NOT NULL OR ?4 IS NOT NULL)
            )",
            params![ctx.caller_run_id, ctx.root_run_id, run_id, slot_id],
            |r| r.get(0),
        )
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
    if !is_direct_child {
        return Err(err("DENIED", "peer_hot_swap 仅限同一物理根的直接子槽"));
    }
    drop(conn);
    super::direct::hot_swap_slot_internal(
        &ctx.storage,
        &ctx.paths,
        ctx.direct_runs.as_ref(),
        args,
        true,
    )
    .map_err(|e| err("STATE_CONFLICT", e))
}

/// Keeps only identifiers and statuses (recursing into `results`) so callers can still `peer_read` each child.
fn skeleton(val: &Value) -> Value {
    let mut out = json!({
        "truncated": true,
        "summary": "交接内容超过 8192 字节，已裁剪，请使用 peer_read 分页读取",
    });
    let Some(src) = val.as_object() else {
        return out;
    };
    for key in ["runId", "status", "settled", "ok", "code"] {
        if let Some(v) = src.get(key) {
            out[key] = v.clone();
        }
    }
    out["runId"] = src.get("runId").cloned().unwrap_or(Value::Null);
    out["status"] = src.get("status").cloned().unwrap_or(json!("unknown"));
    if let Some(items) = src.get("results").and_then(Value::as_array) {
        out["results"] = Value::Array(items.iter().map(skeleton).collect());
    }
    out
}

pub(crate) fn truncate_handoff_utf8(mut val: Value, max_bytes: usize) -> Value {
    let encoded = serde_json::to_vec(&val).unwrap_or_default();
    if encoded.len() <= max_bytes {
        return val;
    }
    if let Some(obj) = val.as_object_mut() {
        obj.insert("truncated".into(), json!(true));
        if let Some(summary) = obj.get("summary").and_then(Value::as_str).map(str::to_owned) {
            let mut end = summary.len().min(max_bytes / 2);
            while end > 0 && !summary.is_char_boundary(end) {
                end -= 1;
            }
            obj.insert("summary".into(), json!(summary[..end]));
        }
        if let Some(results) = obj.get_mut("results").and_then(Value::as_array_mut) {
            let per = (max_bytes / results.len().max(1)).max(256);
            for item in results.iter_mut() {
                if let Some(m) = item.as_object_mut() {
                    m.insert("truncated".into(), json!(true));
                    if let Some(s) = m.get("summary").and_then(Value::as_str).map(str::to_owned) {
                        let mut end = s.len().min(per / 2);
                        while end > 0 && !s.is_char_boundary(end) {
                            end -= 1;
                        }
                        m.insert("summary".into(), json!(s[..end]));
                    }
                    m.remove("handoff");
                }
            }
        }
    }
    // Final hard safety check
    let mut final_bytes = serde_json::to_vec(&val).unwrap_or_default();
    if final_bytes.len() > max_bytes {
        let minimal = skeleton(&val);
        final_bytes = serde_json::to_vec(&minimal).unwrap_or_default();
        if final_bytes.len() <= max_bytes {
            return minimal;
        }
    }
    val
}

fn floor_utf8(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_utf8(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn snippet_around(haystack: &str, needle_lower: &str, window: usize) -> Option<String> {
    let lower = haystack.to_lowercase();
    let pos = lower.find(needle_lower)?;
    // Map lowercase byte offset conservatively onto original UTF-8 char boundaries.
    let approx = floor_utf8(haystack, pos.min(haystack.len()));
    let half = window / 2;
    let start = floor_utf8(haystack, approx.saturating_sub(half));
    let end = floor_utf8(haystack, (approx + half).min(haystack.len()));
    Some(haystack[start..end].to_owned())
}

fn charge_group_context_budget(
    budget: &Mutex<GroupContextBudget>,
    mut payload: Value,
) -> ToolResult<Value> {
    let mut g = budget.lock().expect("group context budget poisoned");
    if g.calls >= MAX_GROUP_CONTEXT_CALLS {
        return Err(err(
            "BUDGET_EXCEEDED",
            format!("单次运行群上下文检索次数已达上限（{MAX_GROUP_CONTEXT_CALLS} 次）"),
        ));
    }
    if let Some(obj) = payload.as_object_mut() {
        obj.insert(
            "budget".into(),
            json!({
                "callsUsed": g.calls + 1,
                "maxCalls": MAX_GROUP_CONTEXT_CALLS,
                "maxBytes": MAX_GROUP_CONTEXT_BYTES,
            }),
        );
    }
    let bytes = serde_json::to_vec(&payload)
        .map_err(|e| err("INTERNAL_ERROR", e.to_string()))?
        .len();
    if g.bytes + bytes > MAX_GROUP_CONTEXT_BYTES {
        return Err(err(
            "BUDGET_EXCEEDED",
            format!(
                "单次运行群上下文检索累计字节超出 32 KiB 上限（已用 {} B，本次 {} B）",
                g.bytes, bytes
            ),
        ));
    }
    g.calls += 1;
    g.bytes += bytes;
    if let Some(b) = payload.get_mut("budget").and_then(Value::as_object_mut) {
        b.insert("bytesUsed".into(), json!(g.bytes));
    }
    Ok(payload)
}

pub(crate) fn group_owns_attachment(
    conn: &Connection,
    group_id: &str,
    asset_id: &str,
) -> ToolResult<bool> {
    if !crate::attachments::valid_asset_id(asset_id) {
        return Err(err("INVALID_REQUEST", "assetId 格式无效"));
    }
    let direct_turn_owned: bool = conn
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM swarm_assets a
                JOIN swarm_group_turns t ON t.id = a.turn_id
                WHERE t.group_id = ?1 AND a.id = ?2 AND a.kind = 'group_attachment' AND a.state = 'live'
            )",
            params![group_id, asset_id],
            |r| r.get(0),
        )
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
    if direct_turn_owned {
        return Ok(true);
    }
    // Check structured `attachments[].assetId` fields only — never match `text` or `preview` prose!
    let mut msg_stmt = conn
        .prepare(
            "SELECT attachments_json FROM swarm_group_messages
             WHERE group_id = ?1 AND instr(attachments_json, ?2) > 0",
        )
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
    let msg_rows = msg_stmt
        .query_map(params![group_id, asset_id], |r| r.get::<_, String>(0))
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
    for row in msg_rows {
        let raw = row.map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
        if serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|v| v.as_array().cloned())
            .is_some_and(|arr| {
                arr.iter()
                    .any(|a| a.get("assetId").and_then(Value::as_str) == Some(asset_id))
            })
        {
            return Ok(true);
        }
    }
    let mut turn_stmt = conn
        .prepare(
            "SELECT input_snapshot_json FROM swarm_group_turns
             WHERE group_id = ?1 AND instr(input_snapshot_json, ?2) > 0",
        )
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
    let turn_rows = turn_stmt
        .query_map(params![group_id, asset_id], |r| r.get::<_, String>(0))
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
    for row in turn_rows {
        let raw = row.map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
        if serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|v| v.get("attachments").and_then(Value::as_array).cloned())
            .is_some_and(|arr| {
                arr.iter()
                    .any(|a| a.get("assetId").and_then(Value::as_str) == Some(asset_id))
            })
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GroupContextSearchArgs {
    query: String,
    #[serde(default)]
    after_seq: Option<i64>,
    #[serde(default)]
    before_seq: Option<i64>,
    #[serde(default)]
    limit: Option<usize>,
}

fn group_messages_version_sha(conn: &Connection, group_id: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT seq, content_md, coalesce(merge_status,''), coalesce(patch_ref,''), attachments_json
         FROM swarm_group_messages WHERE group_id=?1 ORDER BY seq",
    ) {
        if let Ok(rows) = stmt.query_map([group_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        }) {
            for row in rows.flatten() {
                hasher.update(&row.0.to_be_bytes());
                for s in [row.1, row.2, row.3, row.4] {
                    hasher.update(&(s.len() as u64).to_be_bytes());
                    hasher.update(s.as_bytes());
                }
            }
        }
    }
    hasher.finalize().to_hex().to_string()
}

fn group_context_search(
    ctx: &BridgeContext,
    budget: &Mutex<GroupContextBudget>,
    args: Value,
) -> ToolResult<Value> {
    let parsed: GroupContextSearchArgs = serde_json::from_value(args)
        .map_err(|e| err("INVALID_REQUEST", format!("group_context_search 参数无效：{e}")))?;
    let q = parsed.query.trim();
    if q.is_empty() || q.len() > 512 || q.contains('\0') {
        return Err(err("INVALID_REQUEST", "query 须为 1–512 字节非空文本"));
    }
    let group_id = ctx
        .group_id
        .as_deref()
        .ok_or_else(|| err("DENIED", "当前运行不属于群会话"))?;
    {
        let g = budget.lock().expect("group context budget poisoned");
        if g.calls >= MAX_GROUP_CONTEXT_CALLS || g.bytes >= MAX_GROUP_CONTEXT_BYTES {
            return Err(err("BUDGET_EXCEEDED", "单次运行群上下文检索预算已用尽"));
        }
    }
    let limit = parsed.limit.unwrap_or(8).clamp(1, 15);
    let q_lower = q.to_lowercase();
    let tokens: Vec<String> = q_lower
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect();
    let conn = crate::storage::readonly_connection(&ctx.data_dir)
        .map_err(|e| err(e.code, e.message))?;
    let binding_epoch = crate::storage::artifacts::binding_epoch(&conn, group_id).ok();
    let msg_ver_sha = if ctx.execution_v5 {
        group_messages_version_sha(&conn, group_id)
    } else {
        String::new()
    };
    let search_key = if ctx.execution_v5 {
        let root_id = std::fs::metadata(&ctx.data_dir)
            .map(|m| {
                use std::os::unix::fs::MetadataExt;
                format!("data-dir:v1:{}:{}", m.dev(), m.ino())
            })
            .unwrap_or_else(|_| "data-dir:v1:unknown".into());
        Some(crate::workbench::run::evidence::EvidenceKey {
            workspace_identity: root_id,
            visibility_scope: format!("group:{group_id}|vis:member"),
            permission_epoch: crate::workbench::run::evidence::policy_perm_epoch(
                binding_epoch.as_deref(),
                "attachment_only",
                &WorkspacePolicy::default(),
            ),
            snapshot_version: "live".into(),
            tool_and_args: format!(
                "group_context_search:{}",
                serde_json::to_string(&json!({
                    "afterSeq": parsed.after_seq,
                    "beforeSeq": parsed.before_seq,
                    "limit": limit,
                    "query": q,
                }))
                .unwrap_or_default()
            ),
            content_sha256: msg_ver_sha.clone(),
            tool_version: crate::workbench::run::evidence::TOOL_IMPL_VERSION,
        })
    } else {
        None
    };
    let compute_matches = || -> ToolResult<Value> {
        let mut stmt = conn
            .prepare(
                "SELECT seq, turn_id, sender_type, sender_name, msg_kind, content_md, attachments_json, patch_ref, created_at_ms
                 FROM swarm_group_messages
                 WHERE group_id = ?1
                   AND (?2 IS NULL OR seq > ?2)
                   AND (?3 IS NULL OR seq < ?3)
                 ORDER BY seq DESC",
            )
            .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
        let rows = stmt
            .query_map(params![group_id, parsed.after_seq, parsed.before_seq], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, i64>(8)?,
                ))
            })
            .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;

        let mut matches = Vec::new();
        for row in rows {
            let (seq, turn_id, sender_type, sender_name, msg_kind, content_md, att_raw, patch_ref, at) =
                row.map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
            if msg_kind == "progress"
                && (content_md.is_empty() || content_md == "未参与：判断这条消息不需要我回复")
            {
                continue;
            }
            let combined = format!("{sender_name}\n{content_md}\n{att_raw}");
            let lower = combined.to_lowercase();
            let mut snippet = if lower.contains(&q_lower) {
                snippet_around(&content_md, &q_lower, 360)
                    .or_else(|| Some(content_md[..floor_utf8(&content_md, 360)].to_owned()))
            } else if tokens.len() > 1 && tokens.iter().any(|t| lower.contains(t)) {
                let hit = tokens.iter().find(|t| lower.contains(t.as_str())).unwrap();
                snippet_around(&content_md, hit, 360)
                    .or_else(|| Some(content_md[..floor_utf8(&content_md, 360)].to_owned()))
            } else {
                None
            };
            let mut matched_asset = None;
            let atts: Value = serde_json::from_str(&att_raw).unwrap_or_else(|_| json!([]));
            if snippet.is_none() {
                if let Some(arr) = atts.as_array() {
                    'att_scan: for a in arr {
                        let Some(aid) = a.get("assetId").and_then(Value::as_str) else {
                            continue;
                        };
                        if !group_owns_attachment(&conn, group_id, aid).unwrap_or(false) {
                            continue;
                        }
                        let meta: Option<(String, usize)> = conn
                            .query_row(
                                "SELECT seal_sha, coalesce(json_extract(proof_json,'$.chunkCount'),0) FROM swarm_assets WHERE id=?1 AND kind='group_attachment' AND state='live'",
                                [aid],
                                |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as usize)),
                            )
                            .optional()
                            .ok()
                            .flatten();
                        let Some((real_sha, chunk_count)) = meta else {
                            continue;
                        };
                        for cidx in 0..chunk_count {
                            let Ok(chunk) = (if ctx.execution_v5 {
                                ctx.paths
                                    .evidence
                                    .read_attachment_chunk_cached(
                                        &ctx.data_dir,
                                        group_id,
                                        &crate::workbench::run::evidence::policy_perm_epoch(
                                            binding_epoch.as_deref(),
                                            "attachment_only",
                                            &WorkspacePolicy::default(),
                                        ),
                                        aid,
                                        cidx,
                                        &real_sha,
                                        &ctx.cancel,
                                        None,
                                    )
                                    .map_err(|_| crate::storage::ApiError::new("UNAVAILABLE", "附件分块不可用"))
                            } else {
                                crate::attachments::read_attachment_chunk(&ctx.data_dir, aid, cidx)
                            }) else {
                                break;
                            };
                            let clower = chunk.to_lowercase();
                            let hit_tok = if clower.contains(&q_lower) {
                                Some(q_lower.as_str())
                            } else {
                                tokens
                                    .iter()
                                    .find(|t| t.len() >= 2 && clower.contains(t.as_str()))
                                    .map(String::as_str)
                            };
                            if let Some(tok) = hit_tok {
                                let match_off = clower.find(tok).unwrap_or(0);
                                snippet = snippet_around(&chunk, tok, 360);
                                matched_asset = Some(json!({
                                    "assetId": aid,
                                    "name": a.get("name").cloned().unwrap_or(Value::Null),
                                    "chunkIndex": cidx,
                                    "matchOffset": floor_utf8(&chunk, match_off.saturating_sub(512)),
                                }));
                                break 'att_scan;
                            }
                        }
                    }
                }
            }
            if let Some(snip) = snippet {
                matches.push(json!({
                    "seq": seq,
                    "turnId": turn_id,
                    "senderType": sender_type,
                    "senderName": sender_name,
                    "createdAtMs": at,
                    "snippet": snip,
                    "patchId": patch_ref,
                    "matchedAttachment": matched_asset,
                }));
                if matches.len() >= limit {
                    break;
                }
            }
        }
        Ok(json!({
            "groupId": group_id,
            "query": q,
            "matches": matches,
        }))
    };
    let payload = if let Some(key) = search_key {
        let bytes = ctx
            .paths
            .evidence
            .get_or_load(key, &ctx.cancel, None, || {
                let v = compute_matches().map_err(|(c, m)| format!("{c}: {m}"))?;
                Ok(serde_json::to_vec(&v)?)
            })
            .map_err(|e| err("UNAVAILABLE", e.to_string()))?;
        serde_json::from_slice(&bytes).map_err(|e| err("INTERNAL_ERROR", e.to_string()))?
    } else {
        compute_matches()?
    };
    charge_group_context_budget(budget, payload)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GroupContextReadArgs {
    #[serde(default)]
    seq: Option<i64>,
    #[serde(default)]
    after_seq: Option<i64>,
    #[serde(default)]
    before_seq: Option<i64>,
    #[serde(default)]
    turn_id: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    max_bytes: Option<usize>,
}

fn group_context_read(
    ctx: &BridgeContext,
    budget: &Mutex<GroupContextBudget>,
    args: Value,
) -> ToolResult<Value> {
    let parsed: GroupContextReadArgs = serde_json::from_value(args)
        .map_err(|e| err("INVALID_REQUEST", format!("group_context_read 参数无效：{e}")))?;
    let group_id = ctx
        .group_id
        .as_deref()
        .ok_or_else(|| err("DENIED", "当前运行不属于群会话"))?;
    let limit = parsed.limit.unwrap_or(8).clamp(1, 20);
    let max_bytes = parsed.max_bytes.unwrap_or(8192).clamp(512, 16384);
    let conn = crate::storage::readonly_connection(&ctx.data_dir)
        .map_err(|e| err(e.code, e.message))?;
    let binding_epoch = crate::storage::artifacts::binding_epoch(&conn, group_id).ok();
    let msg_ver_sha = if ctx.execution_v5 {
        group_messages_version_sha(&conn, group_id)
    } else {
        String::new()
    };
    let read_key = if ctx.execution_v5 {
        let root_id = std::fs::metadata(&ctx.data_dir)
            .map(|m| {
                use std::os::unix::fs::MetadataExt;
                format!("data-dir:v1:{}:{}", m.dev(), m.ino())
            })
            .unwrap_or_else(|_| "data-dir:v1:unknown".into());
        Some(crate::workbench::run::evidence::EvidenceKey {
            workspace_identity: root_id,
            visibility_scope: format!("group:{group_id}|vis:member"),
            permission_epoch: crate::workbench::run::evidence::policy_perm_epoch(
                binding_epoch.as_deref(),
                "attachment_only",
                &WorkspacePolicy::default(),
            ),
            snapshot_version: "live".into(),
            tool_and_args: format!(
                "group_context_read:{}",
                serde_json::to_string(&json!({
                    "afterSeq": parsed.after_seq,
                    "beforeSeq": parsed.before_seq,
                    "limit": limit,
                    "maxBytes": max_bytes,
                    "seq": parsed.seq,
                    "turnId": parsed.turn_id,
                }))
                .unwrap_or_default()
            ),
            content_sha256: msg_ver_sha,
            tool_version: crate::workbench::run::evidence::TOOL_IMPL_VERSION,
        })
    } else {
        None
    };
    let compute_read = || -> ToolResult<Value> {
        let order_asc = parsed.after_seq.is_some() || parsed.seq.is_some() || parsed.turn_id.is_some();
        let sql = if order_asc {
            "SELECT seq, turn_id, sender_type, sender_name, msg_kind, content_md, attachments_json, merge_status, patch_ref, created_at_ms
             FROM swarm_group_messages
             WHERE group_id = ?1
               AND (?2 IS NULL OR seq = ?2)
               AND (?3 IS NULL OR seq > ?3)
               AND (?4 IS NULL OR seq < ?4)
               AND (?5 IS NULL OR turn_id = ?5)
             ORDER BY seq ASC LIMIT ?6"
        } else {
            "SELECT seq, turn_id, sender_type, sender_name, msg_kind, content_md, attachments_json, merge_status, patch_ref, created_at_ms
             FROM swarm_group_messages
             WHERE group_id = ?1
               AND (?2 IS NULL OR seq = ?2)
               AND (?3 IS NULL OR seq > ?3)
               AND (?4 IS NULL OR seq < ?4)
               AND (?5 IS NULL OR turn_id = ?5)
             ORDER BY seq DESC LIMIT ?6"
        };
        let mut stmt = conn
            .prepare(sql)
            .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
        let mut raw_rows = Vec::new();
        let mapped = stmt
            .query_map(
                params![
                    group_id,
                    parsed.seq,
                    parsed.after_seq,
                    parsed.before_seq,
                    parsed.turn_id,
                    (limit + 4) as i64
                ],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, Option<String>>(7)?,
                        r.get::<_, Option<String>>(8)?,
                        r.get::<_, i64>(9)?,
                    ))
                },
            )
            .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?;
        for r in mapped {
            raw_rows.push(r.map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?);
        }
        if !order_asc {
            raw_rows.reverse();
        }
        let mut messages = Vec::new();
        let mut used = 0usize;
        let mut has_more = false;
        for (seq, turn_id, sender_type, sender_name, msg_kind, content_md, att_raw, merge_status, patch_ref, at) in raw_rows {
            if msg_kind == "progress"
                && (content_md.is_empty() || content_md == "未参与：判断这条消息不需要我回复")
            {
                continue;
            }
            if messages.len() >= limit || used >= max_bytes {
                has_more = true;
                break;
            }
            let rem = max_bytes.saturating_sub(used).max(128);
            let clip_end = floor_utf8(&content_md, rem);
            let text_truncated = clip_end < content_md.len();
            let text_slice = &content_md[..clip_end];
            used += text_slice.len() + 128;
            let atts: Value = serde_json::from_str(&att_raw).unwrap_or_else(|_| json!([]));
            let att_summary: Vec<Value> = atts
                .as_array()
                .into_iter()
                .flatten()
                .map(|a| {
                    json!({
                        "kind": a.get("kind"),
                        "name": a.get("name").or_else(|| a.get("path")),
                        "assetId": a.get("assetId"),
                    })
                })
                .collect();
            messages.push(json!({
                "seq": seq,
                "turnId": turn_id,
                "senderType": sender_type,
                "senderName": sender_name,
                "text": text_slice,
                "truncated": text_truncated,
                "mergeStatus": merge_status,
                "patchId": patch_ref,
                "attachments": att_summary,
                "createdAtMs": at,
            }));
        }
        Ok(json!({
            "groupId": group_id,
            "messages": messages,
            "hasMore": has_more,
        }))
    };
    let payload = if let Some(key) = read_key {
        let bytes = ctx
            .paths
            .evidence
            .get_or_load(key, &ctx.cancel, None, || {
                let v = compute_read().map_err(|(c, m)| format!("{c}: {m}"))?;
                Ok(serde_json::to_vec(&v)?)
            })
            .map_err(|e| err("UNAVAILABLE", e.to_string()))?;
        serde_json::from_slice(&bytes).map_err(|e| err("INTERNAL_ERROR", e.to_string()))?
    } else {
        compute_read()?
    };
    charge_group_context_budget(budget, payload)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GroupAttachmentReadArgs {
    asset_id: String,
    #[serde(default)]
    chunk_index: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    query: Option<String>,
}

fn group_attachment_read(
    ctx: &BridgeContext,
    budget: &Mutex<GroupContextBudget>,
    args: Value,
) -> ToolResult<Value> {
    let parsed: GroupAttachmentReadArgs = serde_json::from_value(args)
        .map_err(|e| err("INVALID_REQUEST", format!("group_attachment_read 参数无效：{e}")))?;
    let group_id = ctx
        .group_id
        .as_deref()
        .ok_or_else(|| err("DENIED", "当前运行不属于群会话"))?;
    let conn = crate::storage::readonly_connection(&ctx.data_dir)
        .map_err(|e| err(e.code, e.message))?;
    if !group_owns_attachment(&conn, group_id, &parsed.asset_id)? {
        return Err(err("DENIED", "目标附件不属于当前群会话或无权访问"));
    }
    let (proof_raw, seal_sha): (String, String) = conn
        .query_row(
            "SELECT proof_json, seal_sha FROM swarm_assets WHERE id=?1 AND kind='group_attachment' AND state='live'",
            [&parsed.asset_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| err("STORAGE_UNAVAILABLE", e.to_string()))?
        .ok_or_else(|| err("NOT_FOUND", "附件资产不存在或已回收"))?;
    let proof: Value = serde_json::from_str(&proof_raw).unwrap_or_else(|_| json!({}));
    let chunk_count = proof["chunkCount"].as_u64().unwrap_or(0) as usize;
    let total_bytes = proof["byteLen"].as_u64().unwrap_or(0) as usize;
    let name = proof["name"].as_str().unwrap_or("").to_owned();
    let limit = parsed.limit.unwrap_or(8192).clamp(256, 16384);
    let binding_epoch = crate::storage::artifacts::binding_epoch(&conn, group_id).ok();
    let att_perm_epoch = crate::workbench::run::evidence::policy_perm_epoch(
        binding_epoch.as_deref(),
        "attachment_only",
        &WorkspacePolicy::default(),
    );
    let read_chunk = |idx: usize| -> std::result::Result<String, (&'static str, String)> {
        if ctx.execution_v5 {
            ctx.paths.evidence.read_attachment_chunk_cached(
                &ctx.data_dir,
                group_id,
                &att_perm_epoch,
                &parsed.asset_id,
                idx,
                &seal_sha,
                &ctx.cancel,
                None,
            )
        } else {
            crate::attachments::read_attachment_chunk(&ctx.data_dir, &parsed.asset_id, idx)
                .map_err(|e| err(e.code, e.message))
        }
    };

    let mut target_chunk = parsed.chunk_index.unwrap_or(0);
    let mut query_offset = None;
    if let Some(q) = parsed.query.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let ql = q.to_lowercase();
        let range = if let Some(ci) = parsed.chunk_index {
            ci..ci.saturating_add(1)
        } else {
            0..chunk_count
        };
        for idx in range {
            if let Ok(ch) = read_chunk(idx) {
                if let Some(pos) = ch.to_lowercase().find(&ql) {
                    target_chunk = idx;
                    query_offset = Some(pos.saturating_sub(limit / 4));
                    break;
                }
            }
        }
    }
    let chunk = read_chunk(target_chunk)?;
    let raw_start = parsed.offset.or(query_offset).unwrap_or(0).min(chunk.len());
    let start = ceil_utf8(&chunk, raw_start);
    let end = floor_utf8(&chunk, (start + limit).min(chunk.len()));
    let slice = &chunk[start..end];
    let next_offset = if end < chunk.len() { Some(end) } else { None };

    charge_group_context_budget(
        budget,
        json!({
            "assetId": parsed.asset_id,
            "name": name,
            "chunkIndex": target_chunk,
            "chunkCount": chunk_count,
            "offset": start,
            "nextOffset": next_offset,
            "totalChunkBytes": chunk.len(),
            "totalAttachmentBytes": total_bytes,
            "text": slice,
        }),
    )
}
