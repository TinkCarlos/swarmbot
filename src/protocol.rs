use crate::os_proc::ProcIdentity;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use subtle::ConstantTimeEq;

// An empty payload authenticates the writer; a nonempty one authenticates the host grant.
pub fn stage_proof(secret: &str, challenge: &[u8; 16], run: &str, payload: &[u8]) -> blake3::Hash {
    let key = blake3::derive_key("SwarmBot private stage v1", secret.as_bytes());
    blake3::Hasher::new_keyed(&key)
        .update(challenge)
        .update(&(run.len() as u64).to_be_bytes())
        .update(run.as_bytes())
        .update(payload)
        .finalize()
}

pub fn read_frame<R: Read>(reader: &mut R, max_bytes: usize) -> io::Result<Vec<u8>> {
    read_frame_opt(reader, max_bytes)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "stream closed at frame boundary"))
}

pub fn read_frame_opt<R: Read>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<Option<Vec<u8>>> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf[..1]) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    reader.read_exact(&mut len_buf[1..])?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame length {len} outside 1..={max_bytes}"),
        ));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    Ok(Some(payload))
}

pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k_block = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        k_block[..32].copy_from_slice(&digest);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

pub fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn handshake_mac(
    secret: &[u8],
    tag: &str,
    client_nonce: &str,
    server_nonce: &str,
    boot_id: &str,
    protocol_version: u32,
    role: &str,
) -> String {
    let msg = format!("{tag}:{client_nonce}|{server_nonce}|{boot_id}|{protocol_version}|{role}");
    hex_encode(&hmac_sha256(secret, msg.as_bytes()))
}

pub fn constant_time_eq_hex(a: &str, b: &str) -> bool {
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

pub fn write_frame<W: Write>(writer: &mut W, payload: &[u8], max_bytes: usize) -> io::Result<()> {
    if payload.is_empty() || payload.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("response length {} outside 1..={max_bytes}", payload.len()),
        ));
    }
    let len = payload.len() as u32;
    writer.write_all(&len.to_be_bytes())?;
    writer.write_all(payload)?;
    writer.flush()
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RequestEnvelope {
    pub v: u32,
    #[serde(rename = "requestId")]
    pub request_id: String,
    pub op: String,
    pub body: Value,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RequestEnvelopeV2 {
    pub v: u32,
    #[serde(rename = "requestId")]
    pub request_id: String,
    pub op: String,
    pub body: Value,
    #[serde(default, rename = "intentId")]
    pub intent_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HandshakeClient {
    pub nonce: String,
    pub role: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HandshakeServer {
    pub ok: bool,
    pub nonce: String,
    #[serde(rename = "bootId")]
    pub boot_id: String,
    #[serde(rename = "protocolVersion")]
    pub protocol_version: u32,
    pub mac: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HandshakeVerify {
    pub mac: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorBody {
    pub ok: bool,
    pub code: String,
    pub error: String,
    #[serde(rename = "requestId")]
    pub request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<BTreeMap<String, String>>,
}

impl ErrorBody {
    pub fn new(
        code: impl Into<String>,
        error: impl Into<String>,
        request_id: impl Into<String>,
    ) -> Self {
        Self {
            ok: false,
            code: code.into(),
            error: error.into(),
            request_id: request_id.into(),
            fields: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreateGroupReq {
    pub name: String,
    #[serde(rename = "coordinatorBotId")]
    pub coordinator_bot_id: String,
    #[serde(rename = "memberBotIds")]
    pub member_bot_ids: Vec<String>,
    #[serde(rename = "workspaceRef", default)]
    pub workspace_ref: Option<String>,
    #[serde(rename = "defaultMultiModelEnabled", default)]
    pub default_multi_model_enabled: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitTurnReq {
    #[serde(rename = "groupId")]
    pub group_id: String,
    #[serde(rename = "clientMessageId")]
    pub client_message_id: String,
    pub text: String,
    #[serde(default)]
    pub mentions: Option<Vec<String>>,
    #[serde(default)]
    pub attachments: Option<Value>,
    #[serde(default)]
    pub comparison: Option<Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StopTurnReq {
    #[serde(rename = "groupId")]
    pub group_id: String,
    #[serde(rename = "turnId")]
    pub turn_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReadSnapshotReq {
    #[serde(rename = "groupId")]
    pub group_id: String,
    #[serde(rename = "turnId", default)]
    pub turn_id: Option<String>,
    #[serde(rename = "watchSeqs", default)]
    pub watch_seqs: Option<Vec<String>>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ListGroupsReq {}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BotSummaryView {
    pub id: String,
    pub name: String,
    pub agent: String,
    pub enabled: bool,
    #[serde(rename = "executableOfflineStub")]
    pub executable_offline_stub: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ListGroupsResp {
    pub ok: bool,
    pub items: Vec<GroupView>,
    pub bots: Vec<BotSummaryView>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ShutdownReq {}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BotEntry {
    pub id: String,
    pub name: String,
    pub agent: String,
    pub enabled: bool,
    #[serde(rename = "customCommand", default)]
    pub custom_command: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BotStoreFile {
    pub bots: Vec<BotEntry>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProcessIdentityRecord {
    pub v: u32,
    #[serde(rename = "ownerBootId")]
    pub owner_boot_id: String,
    pub stage: String,
    pub guard: ProcIdentity,
    #[serde(default)]
    pub job: Option<ProcIdentity>,
    #[serde(default)]
    pub leaf: Option<ProcIdentity>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RunReceipt {
    pub v: u32,
    #[serde(rename = "executionId")]
    pub execution_id: String,
    #[serde(rename = "dispatchId")]
    pub dispatch_id: String,
    #[serde(rename = "runId")]
    pub run_id: String,
    #[serde(rename = "attemptEpoch")]
    pub attempt_epoch: i64,
    pub status: String,
    #[serde(rename = "reasonCode")]
    pub reason_code: String,
    #[serde(rename = "exitCode")]
    pub exit_code: Option<i32>,
    #[serde(rename = "finishedAtMs")]
    pub finished_at_ms: i64,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(rename = "outputRef", default)]
    pub output_ref: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DrainReceipt {
    pub v: u32,
    #[serde(rename = "executionId")]
    pub execution_id: String,
    #[serde(rename = "runId")]
    pub run_id: String,
    #[serde(rename = "attemptEpoch")]
    pub attempt_epoch: i64,
    #[serde(rename = "stopId")]
    pub stop_id: Option<String>,
    pub verdict: String,
    #[serde(rename = "observedAtMs")]
    pub observed_at_ms: i64,
    #[serde(rename = "ownerBootId")]
    pub owner_boot_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GroupView {
    pub id: String,
    pub name: String,
    #[serde(rename = "coordinatorBotId")]
    pub coordinator_bot_id: String,
    #[serde(rename = "memberBotIds")]
    pub member_bot_ids: Vec<String>,
    #[serde(rename = "defaultMultiModelEnabled")]
    pub default_multi_model_enabled: bool,
    pub status: String,
    #[serde(rename = "lastReadSeq")]
    pub last_read_seq: String,
    pub revision: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CreateGroupResp {
    pub ok: bool,
    pub group: GroupView,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SubmitTurnResp {
    pub ok: bool,
    pub accepted: bool,
    pub deduplicated: bool,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    pub status: String,
    #[serde(rename = "triggerMode")]
    pub trigger_mode: String,
    #[serde(rename = "userMessageSeq")]
    pub user_message_seq: String,
    pub revision: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct StopTurnResp {
    pub ok: bool,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    pub status: String,
    #[serde(rename = "stopId")]
    pub stop_id: Option<String>,
    #[serde(rename = "cancelEpoch")]
    pub cancel_epoch: i64,
    pub revision: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TurnSummaryView {
    pub id: String,
    #[serde(rename = "groupId")]
    pub group_id: String,
    #[serde(rename = "executionId")]
    pub execution_id: String,
    pub status: String,
    #[serde(rename = "triggerMode")]
    pub trigger_mode: String,
    #[serde(rename = "cancelEpoch")]
    pub cancel_epoch: i64,
    #[serde(rename = "stopId")]
    pub stop_id: Option<String>,
    #[serde(rename = "errorCode")]
    pub error_code: Option<String>,
    #[serde(rename = "errorMessage")]
    pub error_message: Option<String>,
    #[serde(rename = "summaryText")]
    pub summary_text: Option<String>,
    #[serde(rename = "userMessageSeq")]
    pub user_message_seq: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DispatchView {
    pub id: String,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "planOrder")]
    pub plan_order: i64,
    pub phase: String,
    #[serde(rename = "planItemId")]
    pub plan_item_id: Option<String>,
    #[serde(default, rename = "modelKey")]
    pub model_key: Option<String>,
    #[serde(rename = "rootBotId")]
    pub root_bot_id: String,
    #[serde(rename = "dispatchState")]
    pub dispatch_state: String,
    #[serde(rename = "observedEpoch")]
    pub observed_epoch: i64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RunView {
    #[serde(rename = "runId")]
    pub run_id: String,
    #[serde(
        default,
        rename = "senderModel",
        skip_serializing_if = "Option::is_none"
    )]
    pub sender_model: Option<String>,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "dispatchId")]
    pub dispatch_id: String,
    #[serde(rename = "rootRunId")]
    pub root_run_id: String,
    #[serde(default, rename = "slotEpoch")]
    pub slot_epoch: Option<i64>,
    #[serde(rename = "botId")]
    pub bot_id: String,
    #[serde(rename = "admittedEpoch")]
    pub admitted_epoch: i64,
    #[serde(rename = "throughSourceSeq")]
    pub through_source_seq: i64,
    #[serde(rename = "processStage")]
    pub process_stage: Option<String>,
    #[serde(rename = "terminalReceipt")]
    pub terminal_receipt: Option<RunReceipt>,
    #[serde(rename = "drainReceipt")]
    pub drain_receipt: Option<DrainReceipt>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SelectedTurnView {
    #[serde(
        default,
        rename = "workspaceTurn",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub workspace_turn: bool,
    pub turn: TurnSummaryView,
    pub dispatches: Vec<DispatchView>,
    pub runs: Vec<RunView>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MessageView {
    pub seq: String,
    pub id: String,
    #[serde(rename = "turnId")]
    pub turn_id: String,
    #[serde(rename = "senderType")]
    pub sender_type: String,
    #[serde(rename = "senderBotId")]
    pub sender_bot_id: Option<String>,
    #[serde(rename = "senderName")]
    pub sender_name: String,
    #[serde(
        default,
        rename = "senderModel",
        skip_serializing_if = "Option::is_none"
    )]
    pub sender_model: Option<String>,
    #[serde(rename = "msgKind")]
    pub msg_kind: String,
    #[serde(rename = "contentMd")]
    pub content_md: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<crate::attachments::Attachment>,
    #[serde(rename = "runId")]
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ReadSnapshotResp {
    pub ok: bool,
    pub revision: String,
    #[serde(rename = "lastReadSeq")]
    pub last_read_seq: String,
    #[serde(rename = "latestSeq")]
    pub latest_seq: String,
    pub group: GroupView,
    #[serde(rename = "activeTurns")]
    pub active_turns: Vec<TurnSummaryView>,
    #[serde(rename = "recentTurns")]
    pub recent_turns: Vec<TurnSummaryView>,
    #[serde(rename = "selectedTurn")]
    pub selected_turn: Option<SelectedTurnView>,
    #[serde(rename = "recentMessages")]
    pub recent_messages: Vec<MessageView>,
    #[serde(rename = "watchedMessages")]
    pub watched_messages: Vec<MessageView>,
}
