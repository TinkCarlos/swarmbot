pub mod access;
pub mod admin;
pub mod agent;
pub mod attachments;
pub mod desktop;
pub mod os_proc;
pub mod personal;
pub mod protocol;
pub mod runtime;
pub mod storage;
pub mod tool_update;
pub mod workbench;
pub mod workspace;

use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const PROTOCOL_VERSION: u32 = 1;
pub const PROTOCOL_VERSION_V2: u32 = 2;
pub const SCHEMA_VERSION: i64 = 5;
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
pub const MAX_RESPONSE_BYTES: usize = 512 * 1024;
pub const MAX_TEXT_UTF16: usize = 32_768;
pub const MAX_GROUP_NAME_UTF16: usize = 80;
pub const MAX_ACTIVE_GROUPS: i64 = 200;
pub const MAX_GROUP_MEMBERS: usize = 20;
pub const DEFAULT_SNAPSHOT_LIMIT: usize = 50;
pub const MAX_SNAPSHOT_LIMIT: usize = 100;
pub const MAX_WATCH_SEQS: usize = 100;
pub const MAX_RECENT_TURNS: usize = 20;
pub const OFFLINE_STUB_AGENT: &str = "offline_stub";

pub const PROTECTED_PLUGIN_REL_PATHS: &[&str] = &[
    ".gemini/config/plugins/zerogrok",
    ".gemini/antigravity/plugin_data/zerogrok",
];

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn new_uuid() -> String {
    Uuid::new_v4().to_string()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}
