//! Group attachments are frozen data, never a filesystem or execution grant.
use crate::storage::{ApiError, ApiResult};
use crate::{now_ms, sha256_hex};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Component, Path},
    time::Duration,
};

pub const MAX_ATTACHMENTS: usize = 32;
pub const MAX_PREVIEW_BYTES: usize = 2_048;
pub const MAX_ATTACHMENT_TEXT_BYTES: usize = 16 * 1024 * 1024;
pub const ATTACHMENT_CHUNK_BYTES: usize = 32 * 1024;
pub const ATTACHMENT_QUOTA_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Attachment {
    File {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        preview: Option<String>,
        truncated: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        asset_id: Option<String>,
    },
    WorkspacePath {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_revision: Option<String>,
    },
}

fn invalid() -> ApiError {
    ApiError::new(
        "INVALID_ATTACHMENT",
        "附件格式、数量或大小不合法；请勿关联绝对路径或凭据。",
    )
}

pub fn valid_asset_id(id: &str) -> bool {
    id.strip_prefix("att:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

pub(crate) fn sensitive_component(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    [
        ".ssh",
        ".aws",
        ".gnupg",
        ".env",
        ".netrc",
        "settings.json",
        "credentials",
        "secrets",
        "id_rsa",
        "id_ed25519",
        "keychain",
    ]
    .iter()
    .any(|v| lower.contains(v))
        || [".pem", ".key", ".p12", ".pfx", ".kdbx"]
            .iter()
            .any(|ext| lower.ends_with(ext))
}

pub(crate) fn safe_component(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.starts_with('.')
        && s.trim() == s
        && !s.contains(['/', '\\', ':', '~', '%'])
        && !s.chars().any(char::is_control)
        && !sensitive_component(s)
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

fn is_b64url_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

fn is_bearer_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'-' | b'=')
}

fn redact_pem_blocks(input: &str) -> (String, usize) {
    let mut out = String::with_capacity(input.len());
    let mut count = 0usize;
    let mut rest = input;
    while let Some(begin_rel) = rest.find("-----BEGIN ") {
        let after_begin = &rest[begin_rel + "-----BEGIN ".len()..];
        let line_end = after_begin.find('\n').unwrap_or(after_begin.len());
        let header_line = &after_begin[..line_end];
        let is_priv = header_line.contains("PRIVATE KEY-----")
            || header_line.contains("PRIVATE KEY BLOCK-----");
        if !is_priv {
            let step = begin_rel + "-----BEGIN ".len();
            out.push_str(&rest[..step]);
            rest = &rest[step..];
            continue;
        }
        out.push_str(&rest[..begin_rel]);
        out.push_str("[REDACTED:PRIVATE_KEY]");
        count += 1;
        let body_after = &rest[begin_rel + "-----BEGIN ".len() + line_end..];
        if let Some(end_rel) = body_after.find("-----END ") {
            let after_end = &body_after[end_rel..];
            let close_end = after_end
                .find("-----")
                .and_then(|first| {
                    let tail = &after_end[first + 5..];
                    tail.find("-----").map(|second| first + 5 + second + 5)
                })
                .unwrap_or(after_end.len());
            rest = &after_end[close_end..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    (out, count)
}

fn redact_url_credentials(input: &str) -> (String, usize) {
    let mut out = String::with_capacity(input.len());
    let mut count = 0usize;
    let mut cursor = 0usize;
    let bytes = input.as_bytes();
    while let Some(rel) = input[cursor..].find("://") {
        let pos = cursor + rel;
        // Validate URL scheme immediately before `://`.
        let mut scheme_start = pos;
        while scheme_start > cursor
            && (bytes[scheme_start - 1].is_ascii_alphanumeric()
                || matches!(bytes[scheme_start - 1], b'+' | b'.' | b'-'))
        {
            scheme_start -= 1;
        }
        let scheme = &input[scheme_start..pos];
        if scheme.is_empty() || !scheme.as_bytes()[0].is_ascii_alphabetic() {
            out.push_str(&input[cursor..pos + 3]);
            cursor = pos + 3;
            continue;
        }
        let auth_start = pos + 3;
        let auth_end = input[auth_start..]
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(
                        c,
                        '/' | '?' | '#' | '"' | '\'' | ')' | ',' | ';' | ']' | '}' | '>' | '<' | '`' | '|'
                    )
            })
            .map(|o| auth_start + o)
            .unwrap_or(input.len());
        let authority = &input[auth_start..auth_end];
        if let Some(at_rel) = authority.rfind('@') {
            let userinfo = &authority[..at_rel];
            if let Some(colon_rel) = userinfo.find(':') {
                let pass = &userinfo[colon_rel + 1..];
                if !pass.is_empty() && !pass.starts_with("[REDACTED:") {
                    out.push_str(&input[cursor..auth_start + colon_rel + 1]);
                    out.push_str("[REDACTED:URL_CREDENTIAL]");
                    out.push_str(&authority[at_rel..]);
                    count += 1;
                    cursor = auth_end;
                    continue;
                }
            }
        }
        out.push_str(&input[cursor..auth_end]);
        cursor = auth_end;
    }
    out.push_str(&input[cursor..]);
    (out, count)
}

fn match_prefixed_token(s: &str) -> Option<(usize, &'static str)> {
    let b = s.as_bytes();
    // 1. 3-part JWT: eyJ<b64url>.eyJ<b64url>.<b64url>
    if s.starts_with("eyJ") {
        let p1 = b.iter().take_while(|&&c| is_b64url_byte(c)).count();
        if p1 >= 8 && b.get(p1) == Some(&b'.') && s[p1 + 1..].starts_with("eyJ") {
            let p2 = b[p1 + 1..]
                .iter()
                .take_while(|&&c| is_b64url_byte(c))
                .count();
            let dot2 = p1 + 1 + p2;
            if p2 >= 8 && b.get(dot2) == Some(&b'.') {
                let p3 = b[dot2 + 1..]
                    .iter()
                    .take_while(|&&c| is_b64url_byte(c))
                    .count();
                if p3 >= 6 {
                    return Some((dot2 + 1 + p3, "[REDACTED:JWT]"));
                }
            }
        }
    }
    // 2. OpenAI / Anthropic / Stripe sk-...
    if s.starts_with("sk-") {
        let len = 3 + b[3..].iter().take_while(|&&c| is_token_byte(c)).count();
        if len >= 19 {
            return Some((len, "[REDACTED:API_KEY]"));
        }
    }
    if s.starts_with("sk_live_") || s.starts_with("rk_live_") {
        let len = 8 + b[8..]
            .iter()
            .take_while(|&&c| c.is_ascii_alphanumeric())
            .count();
        if len >= 24 {
            return Some((len, "[REDACTED:API_KEY]"));
        }
    }
    // 3. GitHub classic & fine-grained PATs
    if s.len() > 4
        && b[0] == b'g'
        && b[1] == b'h'
        && matches!(b[2], b'p' | b'o' | b'u' | b's' | b'r')
        && b[3] == b'_'
    {
        let len = 4
            + b[4..]
                .iter()
                .take_while(|&&c| c.is_ascii_alphanumeric() || c == b'_')
                .count();
        if len >= 20 {
            return Some((len, "[REDACTED:GITHUB_TOKEN]"));
        }
    }
    if s.starts_with("github_pat_") {
        let len = 11
            + b[11..]
                .iter()
                .take_while(|&&c| c.is_ascii_alphanumeric() || c == b'_')
                .count();
        if len >= 31 {
            return Some((len, "[REDACTED:GITHUB_TOKEN]"));
        }
    }
    // 4. AWS Access Key ID: AKIA / ASIA + 16 uppercase alphanumeric
    if s.starts_with("AKIA") || s.starts_with("ASIA") {
        let tail = b[4..]
            .iter()
            .take_while(|&&c| c.is_ascii_uppercase() || c.is_ascii_digit())
            .count();
        if tail == 16 && !b.get(20).is_some_and(|c| c.is_ascii_alphanumeric()) {
            return Some((20, "[REDACTED:AWS_KEY]"));
        }
    }
    // 5. Slack tokens: xox[baprs]-...
    if s.len() > 5
        && s.starts_with("xox")
        && matches!(b[3], b'b' | b'a' | b'p' | b'r' | b's')
        && b[4] == b'-'
    {
        let len = 5 + b[5..].iter().take_while(|&&c| is_token_byte(c)).count();
        if len >= 21 {
            return Some((len, "[REDACTED:SLACK_TOKEN]"));
        }
    }
    // 6. Google API key: AIza + 35 base64url chars
    if s.starts_with("AIza") {
        let tail = b[4..].iter().take_while(|&&c| is_token_byte(c)).count();
        if tail == 35 && !b.get(39).is_some_and(|&c| is_token_byte(c)) {
            return Some((39, "[REDACTED:GOOGLE_API_KEY]"));
        }
    }
    None
}

fn redact_inline_tokens_and_bearer(input: &str) -> (String, usize) {
    let mut out = String::with_capacity(input.len());
    let mut count = 0usize;
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let at_boundary = i == 0 || ! (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if at_boundary {
            if let Some((tok_len, label)) = match_prefixed_token(&input[i..]) {
                out.push_str(label);
                count += 1;
                i += tok_len;
                continue;
            }
            // Case-insensitive `Bearer <token>`
            if bytes.len() >= i + 7 && bytes[i..i + 6].eq_ignore_ascii_case(b"bearer") {
                let mut ws = i + 6;
                while ws < bytes.len() && matches!(bytes[ws], b' ' | b'\t') {
                    ws += 1;
                }
                if ws > i + 6 {
                    if input[ws..].starts_with("[REDACTED:") {
                        let end = input[ws..]
                            .find(']')
                            .map(|e| ws + e + 1)
                            .unwrap_or(bytes.len());
                        out.push_str(&input[i..end]);
                        i = end;
                        continue;
                    }
                    let tok_len = bytes[ws..]
                        .iter()
                        .take_while(|&&c| is_bearer_char(c))
                        .count();
                    if tok_len >= 8 {
                        let tok = &input[ws..ws + tok_len];
                        let line_start = input[..i].rfind('\n').map_or(0, |p| p + 1);
                        let line_prefix = input[line_start..i].to_ascii_lowercase();
                        let has_auth_ctx = line_prefix.contains("authorization")
                            && (line_prefix.contains(':') || line_prefix.contains('='));
                        let pure_lower_word = tok.bytes().all(|b| b.is_ascii_lowercase());
                        if !pure_lower_word || tok_len >= 20 || has_auth_ctx {
                            out.push_str(&input[i..ws]);
                            out.push_str("[REDACTED:BEARER_TOKEN]");
                            count += 1;
                            i = ws + tok_len;
                            continue;
                        }
                    }
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, count)
}

fn camel_to_snake_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b.is_ascii_uppercase() {
            if i > 0
                && (bytes[i - 1].is_ascii_lowercase()
                    || bytes[i - 1].is_ascii_digit()
                    || (bytes[i - 1].is_ascii_uppercase()
                        && bytes.get(i + 1).is_some_and(|n| n.is_ascii_lowercase())))
            {
                out.push('_');
            }
            out.push(b.to_ascii_lowercase() as char);
        } else if b == b'-' {
            out.push('_');
        } else {
            out.push((b as char).to_ascii_lowercase());
        }
    }
    out
}

fn classify_secret_key(raw_key: &str) -> Option<bool> {
    // Returns Some(strict_secret) where `true` = unambiguous secret key (password, api_key, 密钥...),
    // `false` = generic key (`token`, `secret`, `authorization`) that excludes numeric counters/booleans.
    let trimmed = raw_key
        .trim()
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '-' | ' ' | '\t'));
    if trimmed.is_empty() || trimmed.chars().count() > 64 {
        return None;
    }
    for zh in ["密码", "口令", "密钥", "凭据", "令牌"] {
        if trimmed.ends_with(zh) {
            return Some(true);
        }
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return None;
    }
    let norm = camel_to_snake_ascii(trimmed);
    // Never flag plural token counters like `maxTotalTokens`, `input_tokens`, `cached_tokens`.
    if norm.ends_with("tokens") {
        return None;
    }
    let last_seg = norm.rsplit('.').next().unwrap_or(&norm);
    if matches!(
        last_seg,
        "password"
            | "passwd"
            | "passphrase"
            | "apikey"
            | "api_key"
            | "access_key"
            | "secret_access_key"
            | "secret_key"
            | "client_secret"
            | "private_key"
            | "access_token"
            | "auth_token"
            | "refresh_token"
            | "id_token"
            | "bot_token"
            | "api_token"
            | "bearer_token"
            | "credential"
    ) || [
        "_password",
        "_passwd",
        "_passphrase",
        "_apikey",
        "_api_key",
        "_access_key",
        "_secret_key",
        "_client_secret",
        "_private_key",
        "_access_token",
        "_auth_token",
        "_refresh_token",
    ]
    .iter()
    .any(|suf| last_seg.ends_with(suf))
    {
        return Some(true);
    }
    if matches!(last_seg, "token" | "secret" | "authorization")
        || last_seg.ends_with("_secret")
        || (last_seg.ends_with("_token") && !last_seg.ends_with("preview_token"))
    {
        return Some(false);
    }
    None
}

fn is_pure_redacted_placeholder(s: &str) -> bool {
    s.starts_with("[REDACTED:")
        && s.ends_with(']')
        && s.len() > "[REDACTED:]".len()
        && s[10..s.len() - 1]
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b == b'_')
}

fn is_non_secret_rhs(val: &str, strict: bool) -> bool {
    let unquoted = val.trim().trim_matches(|c: char| matches!(c, '"' | '\'' | '`'));
    if unquoted.is_empty()
        || is_pure_redacted_placeholder(unquoted)
        || unquoted.eq_ignore_ascii_case("bearer")
    {
        return true;
    }
    if matches!(
        unquoted,
        "true" | "false" | "null" | "None" | "none" | "undefined" | "{}" | "[]" | "0"
    ) {
        return true;
    }
    if !strict && unquoted.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    false
}

fn redact_assignment_line(line: &str) -> (String, usize) {
    // Scan `=` / `:` / `：` assignments on a single line while preserving surrounding delimiters.
    let mut out = String::with_capacity(line.len());
    let mut count = 0usize;
    let mut cursor = 0usize;
    while cursor < line.len() {
        let rest = &line[cursor..];
        let sep_match = rest
            .char_indices()
            .find(|&(idx, ch)| {
                if ch == '：' {
                    true
                } else if ch == '=' {
                    let prev = rest[..idx].chars().next_back();
                    let next = rest[idx + 1..].chars().next();
                    !matches!(prev, Some('=' | '!' | '<' | '>')) && next != Some('=')
                } else if ch == ':' {
                    let prev = rest[..idx].chars().next_back();
                    let next = rest[idx + 1..].chars().next();
                    prev != Some(':') && !matches!(next, Some(':' | '/'))
                } else {
                    false
                }
            });
        let Some((sep_rel, sep_ch)) = sep_match else {
            out.push_str(rest);
            break;
        };
        let sep_pos = cursor + sep_rel;
        let sep_end = sep_pos + sep_ch.len_utf8();
        // Extract candidate key token preceding separator.
        let before = &line[cursor..sep_pos];
        let trimmed_before = before.trim_end_matches([' ', '\t']);
        let key_start_rel = trimmed_before
            .char_indices()
            .rev()
            .take_while(|&(_, c)| {
                c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '"' | '\'' | '`')
            })
            .last()
            .map(|(idx, _)| idx)
            .unwrap_or(trimmed_before.len());
        let candidate_key = &trimmed_before[key_start_rel..];
        let Some(strict) = classify_secret_key(candidate_key) else {
            out.push_str(&line[cursor..sep_end]);
            cursor = sep_end;
            continue;
        };
        let after_sep = &line[sep_end..];
        let ws_bytes = after_sep.len() - after_sep.trim_start_matches([' ', '\t']).len();
        let val_start = sep_end + ws_bytes;
        let val_rest = &line[val_start..];
        if val_rest.is_empty() {
            out.push_str(&line[cursor..val_start]);
            cursor = val_start;
            continue;
        }
        let first_ch = val_rest.chars().next().unwrap();
        let (raw_val, val_end, keep_quotes) = if matches!(first_ch, '"' | '\'' | '`') {
            if let Some(close_rel) = val_rest[first_ch.len_utf8()..].find(first_ch) {
                let inner_end = first_ch.len_utf8() + close_rel;
                (
                    &val_rest[first_ch.len_utf8()..inner_end],
                    val_start + inner_end + first_ch.len_utf8(),
                    Some(first_ch),
                )
            } else {
                let end_rel = val_rest
                    .find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ')'))
                    .unwrap_or(val_rest.len());
                (&val_rest[..end_rel], val_start + end_rel, None)
            }
        } else {
            let end_rel = val_rest
                .find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ')' | '}'))
                .unwrap_or(val_rest.len());
            (&val_rest[..end_rel], val_start + end_rel, None)
        };
        // Reject code expressions such as `token = foo.bar()` unless strictly a secret key without parens.
        let looks_like_code_expr = !strict
            && keep_quotes.is_none()
            && (raw_val.contains('(') || raw_val.contains("::") || raw_val.ends_with('?'));
        if raw_val.len() < 3 || looks_like_code_expr || is_non_secret_rhs(raw_val, strict) {
            out.push_str(&line[cursor..val_end]);
            cursor = val_end;
            continue;
        }
        out.push_str(&line[cursor..val_start]);
        if let Some(q) = keep_quotes {
            out.push(q);
            out.push_str("[REDACTED:SECRET]");
            out.push(q);
        } else {
            out.push_str("[REDACTED:SECRET]");
        }
        count += 1;
        cursor = val_end;
    }
    (out, count)
}

/// Redacts high-confidence credentials into `[REDACTED:<KIND>]` placeholders while preserving
/// pure hex digests (32/40/64-char MD5 / Git SHA / SHA-256), UUIDs, and ordinary prose/code words.
pub fn redact_credentials(s: &str) -> (String, usize) {
    let (s1, c1) = redact_pem_blocks(s);
    let (s2, c2) = redact_url_credentials(&s1);
    let (s3, c3) = redact_inline_tokens_and_bearer(&s2);
    let mut total = c1 + c2 + c3;
    let mut lines_out = String::with_capacity(s3.len());
    for (idx, line) in s3.split('\n').enumerate() {
        if idx > 0 {
            lines_out.push('\n');
        }
        let (redacted_line, c) = redact_assignment_line(line);
        total += c;
        lines_out.push_str(&redacted_line);
    }
    (lines_out, total)
}

pub(crate) fn may_contain_credentials(s: &str) -> bool {
    redact_credentials(s).1 > 0
}

fn unsafe_path_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    if [
        "%2f",
        "%5c",
        "file://",
        "/users/",
        "/home/",
        "/etc/",
        "/private/",
        "/tmp/",
        "/var/",
        "/volumes/",
    ]
    .iter()
    .any(|part| lower.contains(part))
    {
        return true;
    }
    let bytes = line.as_bytes();
    let mut previous = ' ';
    let mut idx = 0usize;
    while idx < bytes.len() {
        let ch = line[idx..].chars().next().unwrap();
        let next_idx = idx + ch.len_utf8();
        if ch.is_control() && ch != '\t' {
            return true;
        }
        // Permit non-file URL `scheme://...` without relaxing POSIX path blocks.
        if ch == '/'
            && idx >= 1
            && bytes[idx - 1] == b':'
            && bytes.get(next_idx) == Some(&b'/')
            && idx >= 2
            && bytes[idx - 2].is_ascii_alphanumeric()
        {
            previous = '/';
            idx = next_idx + 1;
            continue;
        }
        // Permit the literal chat instruction as data; never interpret it from a preview.
        let rest_chars = line[next_idx..].chars();
        let literal_direct = ch == '/'
            && rest_chars.clone().take(2).eq("直答".chars())
            && rest_chars.clone().nth(2).is_none_or(char::is_whitespace);
        if ch == '\\'
            || (ch == '~' && line[next_idx..].starts_with('/'))
            || (ch == '/'
                && !literal_direct
                && !previous.is_alphanumeric()
                && !matches!(previous, '_' | '-' | '.'))
        {
            return true;
        }
        previous = ch;
        idx = next_idx;
    }
    false
}

impl Attachment {
    pub fn label(&self) -> &str {
        match self {
            Self::File { name, .. } => name,
            Self::WorkspacePath { path, .. } => path,
        }
    }

    pub fn asset_id(&self) -> Option<&str> {
        match self {
            Self::File { asset_id, .. } => asset_id.as_deref(),
            Self::WorkspacePath { .. } => None,
        }
    }

    pub(crate) fn validate(&self) -> ApiResult<()> {
        let valid = match self {
            Self::File {
                name,
                preview: Some(preview),
                truncated,
                asset_id,
            } => {
                safe_component(name)
                    && !may_contain_credentials(name)
                    && !preview.trim().is_empty()
                    && preview.len() <= MAX_PREVIEW_BYTES
                    && !may_contain_credentials(preview)
                    && !preview.lines().any(unsafe_path_line)
                    && asset_id
                        .as_deref()
                        .is_none_or(|id| *truncated && valid_asset_id(id))
            }
            Self::WorkspacePath {
                path,
                workspace_revision: Some(revision),
            } => {
                path.len() <= 200
                    && path.split('/').all(safe_component)
                    && !may_contain_credentials(path)
                    && uuid::Uuid::parse_str(revision).is_ok_and(|id| id.to_string() == *revision)
            }
            _ => false,
        };
        if valid {
            Ok(())
        } else {
            Err(invalid())
        }
    }

    pub(crate) fn for_read(mut self, full: bool) -> Self {
        match &mut self {
            Self::File { preview, .. } if !full => *preview = None,
            Self::WorkspacePath {
                workspace_revision, ..
            } => *workspace_revision = None,
            _ => {}
        }
        self
    }
}

pub(crate) fn parse(value: Option<&Value>) -> ApiResult<Vec<Attachment>> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(vec![]);
    };
    let values = value
        .as_array()
        .filter(|v| v.len() <= MAX_ATTACHMENTS)
        .ok_or_else(invalid)?;
    values
        .iter()
        .map(|value| {
            let item: Attachment = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
            item.validate()?;
            Ok(item)
        })
        .collect()
}

pub(crate) fn task_text(text: &str, attachments: &[Attachment]) -> String {
    let mut result = text.to_owned();
    for item in attachments {
        result.push_str("\n附件资料：");
        result.push_str(item.label());
        if let Some(aid) = item.asset_id() {
            result.push_str(" [asset=");
            result.push_str(aid);
            result.push(']');
        }
        if let Attachment::File {
            preview: Some(preview),
            ..
        } = item
        {
            result.push('\n');
            result.push_str(preview);
        }
    }
    result
}

pub fn split_utf8_chunks(text: &str, max_chunk_bytes: usize) -> Vec<&str> {
    if text.is_empty() {
        return vec![""];
    }
    let step = max_chunk_bytes.max(4);
    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < text.len() {
        let mut end = (start + step).min(text.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        chunks.push(&text[start..end]);
        start = end;
    }
    chunks
}

fn ensure_private_dir(path: &Path) -> ApiResult<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(invalid()),
    }
    let m = fs::symlink_metadata(path).map_err(|_| invalid())?;
    if m.file_type().is_symlink()
        || !m.is_dir()
        || m.uid() != unsafe { libc::geteuid() }
        || (m.mode() & 0o777) != 0o700
    {
        return Err(invalid());
    }
    Ok(())
}

fn lock_attachment_store(data_dir: &Path) -> ApiResult<fs::File> {
    let root = crate::storage::validate_data_dir(data_dir)?;
    ensure_private_dir(&root)?;
    let assets_dir = root.join("assets");
    ensure_private_dir(&assets_dir)?;
    let att_root = assets_dir.join("attachments");
    ensure_private_dir(&att_root)?;
    let dir = OpenOptions::new().read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(att_root).map_err(|_| invalid())?;
    dir.lock().map_err(|_| invalid())?;
    Ok(dir)
}

struct NewAssetDirs<'a> {
    root: &'a Path,
    keys: Vec<String>,
}

impl Drop for NewAssetDirs<'_> {
    fn drop(&mut self) {
        for key in &self.keys {
            safe_remove_attachment_rel(self.root, key);
        }
    }
}

fn write_atomic_0600(dir: &Path, filename: &str, bytes: &[u8]) -> ApiResult<()> {
    let dest = dir.join(filename);
    if let Ok(meta) = fs::symlink_metadata(&dest) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(invalid());
        }
    }
    let tmp = dir.join(format!(".tmp-{}", crate::new_uuid()));
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|_| invalid())?;
    let write_res = f.write_all(bytes).and_then(|()| f.sync_all());
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
        return Err(invalid());
    }
    fs::rename(&tmp, &dest).map_err(|_| {
        let _ = fs::remove_file(&tmp);
        invalid()
    })
}

fn sanitize_open_text(original: &str) -> ApiResult<(String, usize, bool)> {
    let mut source = original;
    let over_max = source.len() > MAX_ATTACHMENT_TEXT_BYTES;
    if over_max {
        let mut end = MAX_ATTACHMENT_TEXT_BYTES;
        while !source.is_char_boundary(end) {
            end -= 1;
        }
        source = &source[..end];
    }
    let (redacted, redacted_count) = redact_credentials(source);
    let sanitized = redacted
        .lines()
        .map(|line| {
            if unsafe_path_line(line) {
                "[已省略含路径的行]"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    if sanitized.trim().is_empty() {
        return Err(invalid());
    }
    Ok((sanitized, redacted_count, over_max))
}

fn clip_preview(sanitized: &str) -> (String, bool) {
    if sanitized.len() <= MAX_PREVIEW_BYTES {
        return (sanitized.to_owned(), false);
    }
    let mut end = MAX_PREVIEW_BYTES;
    while end > 0 && !sanitized.is_char_boundary(end) {
        end -= 1;
    }
    // Never slice through the middle of a `[REDACTED:...]` placeholder (or its closing quote).
    if let Some(open_rel) = sanitized[..end].rfind('[') {
        let tail = &sanitized[open_rel..];
        if tail.starts_with("[REDACTED:") || "[REDACTED:".starts_with(&sanitized[open_rel..end]) {
            let close_need = tail
                .find(']')
                .map(|idx| {
                    let after = open_rel + idx + 1;
                    if sanitized[after..].starts_with(['"', '\'', '`']) {
                        after + 1
                    } else {
                        after
                    }
                })
                .unwrap_or(sanitized.len());
            if end < close_need {
                let mut back = open_rel;
                if back > 0 && matches!(sanitized.as_bytes()[back - 1], b'"' | b'\'' | b'`') {
                    back -= 1;
                }
                end = back;
            }
        }
    }
    // If backing off a placeholder left an incomplete assignment on the last line that triggers
    // `may_contain_credentials`, trim back to the last safe line boundary.
    while end > 0 && may_contain_credentials(&sanitized[..end]) {
        if let Some(nl) = sanitized[..end].rfind('\n') {
            if !sanitized[..nl].trim().is_empty() {
                end = nl;
                continue;
            }
        }
        end -= 1;
        while end > 0 && !sanitized.is_char_boundary(end) {
            end -= 1;
        }
    }
    if sanitized[..end].trim().is_empty() {
        // Fallback when the very first line had a placeholder spanning byte 2048: cut cleanly at line or first safe prefix.
        end = MAX_PREVIEW_BYTES;
        while end > 0 && !sanitized.is_char_boundary(end) {
            end -= 1;
        }
    }
    (sanitized[..end].to_owned(), true)
}

fn safe_remove_attachment_rel(data_dir: &Path, rel_key: &str) {
    let Some(sha) = rel_key.strip_prefix("assets/attachments/") else {
        return;
    };
    if sha.len() != 64
        || !sha
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return;
    }
    let p = Path::new(rel_key);
    if p.is_absolute() || p.components().any(|c| !matches!(c, Component::Normal(_))) {
        return;
    }
    let target = data_dir.join(p);
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if !meta.file_type().is_symlink() && meta.is_dir() {
            let _ = fs::remove_dir_all(&target);
        }
    }
}

fn enforce_attachment_quota_tx(
    tx: &Transaction<'_>,
    quota_bytes: u64,
    keep: &[&str],
) -> ApiResult<Vec<String>> {
    let rows: Vec<(String, String, u64, bool)> = {
        let mut stmt = tx.prepare(
            "SELECT a.id,
                    a.relative_key,
                    COALESCE(CAST(json_extract(a.proof_json,'$.byteLen') AS INTEGER), 0),
                    (EXISTS(
                        SELECT 1 FROM swarm_group_turns t
                        WHERE t.status IN ('pending','planning','running','verifying','recovering','waiting_user','stopping')
                          AND (t.id = a.turn_id OR instr(t.input_snapshot_json, a.id) > 0)
                    ) OR EXISTS(
                        SELECT 1 FROM swarm_direct_turns dt
                        WHERE dt.status IN ('pending','planning','running','verifying','recovering','waiting_user','stopping')
                          AND (dt.id = a.turn_id OR instr(dt.input_json, a.id) > 0)
                    ))
             FROM swarm_assets a
             WHERE a.kind='group_attachment' AND a.state='live'
             ORDER BY a.updated_ms ASC, a.id ASC",
        )?;
        let mapped = stmt.query_map([], |r| {
            let len: i64 = r.get(2)?;
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                len.max(0) as u64,
                r.get::<_, bool>(3)?,
            ))
        })?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut total: u64 = rows.iter().map(|(_, _, len, _)| *len).sum();
    let now = now_ms();
    let mut evicted = Vec::new();
    for (id, rel_key, byte_len, active) in rows {
        if total <= quota_bytes {
            break;
        }
        if active || keep.contains(&id.as_str()) {
            continue;
        }
        tx.execute(
            "UPDATE swarm_assets SET state='removed', updated_ms=?2 WHERE id=?1 AND kind='group_attachment'",
            params![id, now],
        )?;
        evicted.push(rel_key);
        total = total.saturating_sub(byte_len);
    }
    Ok(evicted)
}

pub fn enforce_attachment_quota(
    data_dir: &Path,
    quota_bytes: u64,
    keep_asset_id: Option<&str>,
) -> ApiResult<usize> {
    let root = crate::storage::validate_data_dir(data_dir)?;
    let _gate = lock_attachment_store(&root)?;
    let db_path = root.join("swarm.db");
    let mut conn = Connection::open(db_path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let evicted = enforce_attachment_quota_tx(&tx, quota_bytes, keep_asset_id.as_slice())?;
    tx.commit()?;
    for key in &evicted { safe_remove_attachment_rel(&root, key); }
    Ok(evicted.len())
}

pub(crate) fn bind_turn_attachments(
    tx: &Transaction<'_>,
    turn_id: &str,
    group: Option<&str>,
    attachments: &[Attachment],
) -> ApiResult<()> {
    let now = now_ms();
    for item in attachments {
        let Some(aid) = item.asset_id() else {
            continue;
        };
        if !valid_asset_id(aid) {
            return Err(invalid());
        }
        let raw: Option<String> = tx.query_row(
            "SELECT proof_json FROM swarm_assets WHERE id=?1 AND kind='group_attachment' AND state='live'",
            [aid], |r| r.get(0),
        ).optional()?;
        let proof: Value = serde_json::from_str(&raw.ok_or_else(invalid)?).map_err(|_| invalid())?;
        if let Some(grants) = proof.get("grants") {
            let Attachment::File { name, preview: Some(preview), .. } = item else { return Err(invalid()) };
            let allowed = |scope: &str| {
                let key = sha256_hex(format!("{scope}\0{}", json!(name)).as_bytes());
                grants[key] == true
            };
            if proof["previewSha"] != sha256_hex(preview.as_bytes())
                || !(allowed("draft") || group.map_or_else(|| allowed("desktop"), |g| allowed(&format!("group:{g}"))))
            {
                return Err(invalid());
            }
        } else {
            return Err(ApiError::new("INVALID_ATTACHMENT", "旧版附件缺少准备凭据，请重新添加。"));
        }
        let updated = tx.execute(
            "UPDATE swarm_assets SET turn_id=?2, updated_ms=?3
             WHERE id=?1 AND kind='group_attachment' AND state='live'",
            params![aid, turn_id, now],
        )?;
        if updated != 1 {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(crate) struct PreparedText {
    item: Attachment,
    text: String,
    redactions: usize,
    truncated: bool,
}

pub(crate) fn prepare_open_text(name: String, original: &str, truncated: bool) -> ApiResult<PreparedText> {
    if !safe_component(&name) || may_contain_credentials(&name) {
        return Err(invalid());
    }
    let (text, redactions, over_max) = sanitize_open_text(original)?;
    if text.len() > MAX_ATTACHMENT_TEXT_BYTES {
        return Err(ApiError::new("INVALID_ATTACHMENT", "脱敏后附件正文超过 16 MiB。"));
    }
    let (preview, clipped) = clip_preview(&text);
    let item = Attachment::File {
        name,
        preview: Some(preview),
        truncated: clipped || truncated || over_max,
        asset_id: clipped.then(|| format!("att:{}", sha256_hex(text.as_bytes()))),
    };
    item.validate()?;
    Ok(PreparedText { item, text, redactions, truncated: truncated || over_max })
}

pub(crate) fn store_open_text(
    data_dir: &Path,
    scope: &str,
    name: String,
    original: &str,
    truncated: bool,
) -> ApiResult<Attachment> {
    let file = prepare_open_text(name, original, truncated)?;
    store_prepared(data_dir, scope, vec![file], &[])?.pop().ok_or_else(invalid)
}

// Validate the whole selection and its binding before creating any asset. Hold
// the writer only while committing metadata and choosing eviction candidates.
pub(crate) fn store_prepared(
    data_dir: &Path,
    scope: &str,
    files: Vec<PreparedText>,
    retained: &[String],
) -> ApiResult<Vec<Attachment>> {
    if retained.len() + files.len() > MAX_ATTACHMENTS || !retained.iter().all(|id| valid_asset_id(id)) {
        return Err(invalid());
    }
    if files.iter().all(|f| f.item.asset_id().is_none()) {
        return Ok(files.into_iter().map(|f| f.item).collect());
    }
    let root = crate::storage::validate_data_dir(data_dir)?;
    let db_path = root.join("swarm.db");
    if !db_path.is_file() {
        let _ = crate::storage::Storage::open(&root)?;
    }
    let _gate = lock_attachment_store(&root)?;
    let mut pending_dirs = NewAssetDirs { root: &root, keys: Vec::new() };
    let mut prepared = Vec::new();
    for file in &files {
        let Attachment::File { name, preview: Some(preview), asset_id: Some(id), .. } = &file.item else {
            continue;
        };
        let sha = id.strip_prefix("att:").ok_or_else(invalid)?;
        let key = format!("assets/attachments/{sha}");
        let dir = root.join(&key);
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => pending_dirs.keys.push(key),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => ensure_private_dir(&dir)?,
            Err(_) => return Err(invalid()),
        }
        let chunks = split_utf8_chunks(&file.text, ATTACHMENT_CHUNK_BYTES);
        for (idx, chunk) in chunks.iter().enumerate() {
            write_atomic_0600(&dir, &format!("chunk-{idx:04}.txt"), chunk.as_bytes())?;
        }
        let proof = json!({
            "name":name, "byteLen":file.text.len(), "chunkBytes":ATTACHMENT_CHUNK_BYTES,
            "chunkCount":chunks.len(), "redactedCount":file.redactions,
            "sourceTruncated":file.truncated, "previewSha":sha256_hex(preview.as_bytes()),
        });
        prepared.push((id, sha, proof));
    }
    let mut conn = Connection::open(&db_path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = now_ms();
    for (id, sha, mut proof) in prepared {
        let prior: Option<String> = tx.query_row(
            "SELECT proof_json FROM swarm_assets WHERE id=?1 AND kind='group_attachment' AND state='live'",
            [id], |r| r.get(0),
        ).optional()?;
        let mut grants = match prior {
            Some(raw) => serde_json::from_str::<Value>(&raw).map_err(|_| invalid())?
                .get("grants").cloned().unwrap_or_else(|| json!({})),
            None => json!({}),
        };
        let key = sha256_hex(format!("{scope}\0{}", proof["name"]).as_bytes());
        if !grants.is_object() { return Err(invalid()); }
        grants[key] = json!(true);
        proof["grants"] = grants;
        tx.execute(
            "INSERT INTO swarm_assets(id,run_id,turn_id,kind,relative_key,seal_sha,state,proof_json,updated_ms)
             VALUES (?1,NULL,?2,'group_attachment',?3,?4,'live',?5,?6)
             ON CONFLICT(id) DO UPDATE SET state='live',seal_sha=excluded.seal_sha,
                 proof_json=excluded.proof_json,updated_ms=excluded.updated_ms",
            params![id,scope,format!("assets/attachments/{sha}"),sha,proof.to_string(),now],
        )?;
    }
    // Only the actual selection is protected. LRU order also contains removed chips.
    let keep: Vec<_> = files.iter().filter_map(|f| f.item.asset_id())
        .chain(retained.iter().map(String::as_str)).collect();
    let evicted = enforce_attachment_quota_tx(&tx, ATTACHMENT_QUOTA_BYTES, &keep)?;
    tx.commit()?;
    pending_dirs.keys.clear();
    for key in &evicted { safe_remove_attachment_rel(&root, key); }
    Ok(files.into_iter().map(|f| f.item).collect())
}

pub fn read_attachment_chunk(
    data_dir: &Path,
    asset_id: &str,
    chunk_index: usize,
) -> ApiResult<String> {
    if !valid_asset_id(asset_id) {
        return Err(invalid());
    }
    let root = crate::storage::validate_data_dir(data_dir)?;
    let conn = crate::storage::readonly_connection(&root)?;
    let (rel_key, proof_raw): (String, String) = conn
        .query_row(
            "SELECT relative_key, proof_json FROM swarm_assets WHERE id=?1 AND kind='group_attachment' AND state='live'",
            [asset_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| ApiError::new("NOT_FOUND", "附件资产不存在或已回收。"))?;
    let proof: Value = serde_json::from_str(&proof_raw).map_err(|_| invalid())?;
    let chunk_count = proof["chunkCount"].as_u64().unwrap_or(0) as usize;
    if chunk_index >= chunk_count {
        return Err(ApiError::new("NOT_FOUND", "附件分块索引越界。"));
    }
    let Some(sha) = rel_key.strip_prefix("assets/attachments/") else {
        return Err(invalid());
    };
    if format!("att:{sha}") != asset_id {
        return Err(invalid());
    }
    let chunk_path = root
        .join("assets")
        .join("attachments")
        .join(sha)
        .join(format!("chunk-{chunk_index:04}.txt"));
    let meta = fs::symlink_metadata(&chunk_path)
        .map_err(|_| ApiError::new("NOT_FOUND", "附件分块文件缺失。"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(invalid());
    }
    crate::storage::read_nofollow_text(&chunk_path, ATTACHMENT_CHUNK_BYTES as u64).ok_or_else(invalid)
}

pub fn read_attachment_full(data_dir: &Path, asset_id: &str) -> ApiResult<String> {
    read_attachment_text(data_dir, asset_id).map(|(text, _)| text)
}

pub(crate) fn read_attachment_text(data_dir: &Path, asset_id: &str) -> ApiResult<(String, bool)> {
    if !valid_asset_id(asset_id) {
        return Err(invalid());
    }
    let root = crate::storage::validate_data_dir(data_dir)?;
    let conn = crate::storage::readonly_connection(&root)?;
    let (rel_key, seal_sha, proof_raw): (String, String, String) = conn
        .query_row(
            "SELECT relative_key, seal_sha, proof_json FROM swarm_assets WHERE id=?1 AND kind='group_attachment' AND state='live'",
            [asset_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or_else(|| ApiError::new("NOT_FOUND", "附件资产不存在或已回收。"))?;
    let proof: Value = serde_json::from_str(&proof_raw).map_err(|_| invalid())?;
    let chunk_count = proof["chunkCount"].as_u64().unwrap_or(0) as usize;
    let byte_len = proof["byteLen"].as_u64().unwrap_or(0) as usize;
    if chunk_count == 0 || byte_len > MAX_ATTACHMENT_TEXT_BYTES {
        return Err(invalid());
    }
    let Some(sha) = rel_key.strip_prefix("assets/attachments/") else {
        return Err(invalid());
    };
    if sha != seal_sha || format!("att:{sha}") != asset_id {
        return Err(invalid());
    }
    let dir = root.join("assets").join("attachments").join(sha);
    let mut full = String::with_capacity(byte_len);
    for idx in 0..chunk_count {
        let chunk_path = dir.join(format!("chunk-{idx:04}.txt"));
        let meta = fs::symlink_metadata(&chunk_path)
            .map_err(|_| ApiError::new("NOT_FOUND", "附件分块文件缺失。"))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(invalid());
        }
        let chunk = crate::storage::read_nofollow_text(&chunk_path, ATTACHMENT_CHUNK_BYTES as u64)
            .ok_or_else(invalid)?;
        if full.len() + chunk.len() > byte_len { return Err(invalid()); }
        full.push_str(&chunk);
    }
    if full.len() != byte_len || sha256_hex(full.as_bytes()) != seal_sha {
        return Err(ApiError::new("INVALID_ATTACHMENT", "附件资产摘要校验失败。"));
    }
    Ok((full,proof["sourceTruncated"].as_bool().unwrap_or(true)))
}

pub fn selected_file(data_dir: &Path, selected: &Path) -> ApiResult<Attachment> {
    let filename = selected
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(invalid)?;
    if !safe_component(filename)
        || may_contain_credentials(filename)
        || selected
            .iter()
            .any(|part| sensitive_component(&part.to_string_lossy()))
    {
        return Err(invalid());
    }
    let extracted = crate::personal::files::extract_attachment_text(
        data_dir,
        selected,
        MAX_ATTACHMENT_TEXT_BYTES,
    )
    .map_err(|_| {
        ApiError::new(
            "INVALID_ATTACHMENT",
            "无法生成只读预览：请选择受支持、可读取的普通文本或 Office 文件。",
        )
    })?;
    store_open_text(
        data_dir,
        "draft",
        extracted.name,
        &extracted.text,
        extracted.truncated,
    )
}

pub fn selected_workspace_path(
    data_dir: &Path,
    selected: &Path,
    group: crate::storage::groups::GroupDetails,
) -> ApiResult<Attachment> {
    let work = group
        .form
        .workspace_dir
        .filter(|_| group.status == "active")
        .ok_or_else(|| ApiError::new("INVALID_ATTACHMENT", "当前群没有可用的绑定工作区。"))?;
    let path = crate::storage::validate_data_dir(selected).map_err(|_| invalid())?;
    let work = crate::storage::validate_data_dir(Path::new(&work)).map_err(|_| invalid())?;
    if path.starts_with(data_dir) || !work.is_dir() {
        return Err(invalid());
    }
    let relative = path
        .strip_prefix(work)
        .ok()
        .and_then(|p| p.to_str())
        .ok_or_else(invalid)?;
    let item = Attachment::WorkspacePath {
        path: relative.to_owned(),
        workspace_revision: Some(group.config_revision),
    };
    item.validate()?;
    let meta = fs::symlink_metadata(path).map_err(|_| invalid())?;
    if !meta.is_file() && !meta.is_dir() {
        return Err(invalid());
    }
    Ok(item)
}
