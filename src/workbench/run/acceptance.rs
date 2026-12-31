//! Pre-execution deterministic acceptance criteria extraction, freezing and evaluation (v5 Phase 2).
//! Model prose (P4) never proves delivery; empty or out-of-scope edits fail closed before merge.
use super::*;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::workbench) enum Priority {
    P0,
    P1,
    P2,
    P3,
    P4,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::workbench) struct Criterion {
    pub id: String,
    pub priority: Priority,
    pub source: String,
    pub check: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::workbench) struct CriterionResult {
    pub id: String,
    pub priority: Priority,
    pub check: String,
    pub passed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::workbench) enum DeclKind {
    Func,
    Type,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::workbench) struct SymbolRule {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enclosing_type: Option<String>,
    pub kind: DeclKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signature_tokens: Vec<String>,
    pub absent_in_base: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::workbench) struct SwiftUuidUrlBoundary {
    pub module_name: String,
    pub test_target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enclosing_type: Option<String>,
    pub func_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub param_label: Option<String>,
    pub url_prefix: String,
    pub preserve_case: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trim_whitespace: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lowercase_output: bool,
}

pub(in crate::workbench) const EPHEMERAL_SWIFT_SUITE: &str = "SwarmHostAcceptanceV5Tests";

impl SwiftUuidUrlBoundary {
    pub(super) fn rel_test_path(&self) -> String {
        format!("Tests/{}/{EPHEMERAL_SWIFT_SUITE}.swift", self.test_target)
    }

    pub(super) fn render_xctest(&self) -> String {
        let arg = match &self.param_label {
            Some(label) if label != "_" => format!("{label}: value"),
            _ => "value".to_owned(),
        };
        let target = match &self.enclosing_type {
            Some(ty) => format!("{ty}.{}", self.func_name),
            None => self.func_name.clone(),
        };
        let call_mixed = target.clone() + "(" + &arg.replace("value", "mixed") + ")";
        let case_check = if self.lowercase_output {
            format!(
                "        let mixed = \"01234567-89AB-7cde-8123-456789ABCDEF\"\n        XCTAssertEqual({call_mixed}?.absoluteString, \"{prefix}\\(lower)\")\n",
                prefix = self.url_prefix,
            )
        } else if self.preserve_case {
            format!(
                "        let mixed = \"01234567-89AB-7cde-8123-456789ABCDEF\"\n        XCTAssertEqual({call_mixed}?.absoluteString, \"{prefix}\\(mixed)\")\n",
                prefix = self.url_prefix,
            )
        } else {
            String::new()
        };
        let trim_check = if self.trim_whitespace {
            format!(
                "        XCTAssertEqual(call(\"  \\(lower)\\n\")?.absoluteString, \"{prefix}\\(lower)\")\n",
                prefix = self.url_prefix,
            )
        } else {
            String::new()
        };
        let ws_invalid = if self.trim_whitespace {
            ""
        } else {
            "            \" \\(lower)\",\n            \"\\(lower) \"\n"
        };
        let trailing_no_ws = if self.trim_whitespace {
            "            \"\\(lower)#other\"\n"
        } else {
            "            \"\\(lower)#other\",\n"
        };
        format!(
            "import XCTest\nimport {module}\n\nfinal class {EPHEMERAL_SWIFT_SUITE}: XCTestCase {{\n    func testGeneratedAcceptanceBoundaries() {{\n        let call: (String) -> URL? = {{ value in {target}({arg}) }}\n        let lower = \"01234567-89ab-7cde-8123-456789abcdef\"\n        XCTAssertEqual(call(lower)?.absoluteString, \"{prefix}\\(lower)\")\n{case_check}{trim_check}        let invalidInputs = [\n            \"\",\n            \" \",\n            \"\\n\",\n            \"new\",\n            \"01234567\",\n            \"0123456789ab7cde8123456789abcdef\",\n            \"01234567-89ab-7cde-8123-456789abcdeg\",\n            \"wake/\\(lower)\",\n            \"\\(lower)/extra\",\n            \"\\(lower)?prompt=run\",\n{trailing_no_ws}{ws_invalid}        ]\n        for bad in invalidInputs {{\n            XCTAssertNil(call(bad), bad)\n        }}\n    }}\n}}\n",
            module = self.module_name,
            prefix = self.url_prefix,
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::workbench) struct Spec {
    pub requires_mutation: bool,
    pub authorized_paths: BTreeMap<String, Option<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub authorized_skip_counts: BTreeMap<String, usize>,
    pub protected_files: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbol_rules: Vec<SymbolRule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swift_boundary: Option<SwiftUuidUrlBoundary>,
    pub criteria: Vec<Criterion>,
    pub p4_note: String,
}

fn strip_comments_only(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let mut depth = 1usize;
            i += 2;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
            out.push(' ');
            continue;
        }
        if b == b'"' {
            out.push('"');
            i += 1;
            while i < bytes.len() && bytes[i] != b'\n' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    let ch = src[i..].chars().next().unwrap_or('\\');
                    out.push(ch);
                    i += ch.len_utf8();
                    let next = src[i..].chars().next().unwrap_or(' ');
                    out.push(next);
                    i += next.len_utf8();
                    continue;
                }
                let ch = src[i..].chars().next().unwrap_or(' ');
                out.push(ch);
                i += ch.len_utf8();
                if ch == '"' {
                    break;
                }
            }
            continue;
        }
        let ch = src[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
pub(in crate::workbench) fn strip_comments_and_strings(src: &str) -> String {
    strip_comments_and_strings_for(src, false)
}

/// Strips line comments (`//`), nested block comments (`/* ... */`), normal/multiline strings
/// (`"..."`, `"""..."""`), Swift `#"""..."""#`/`#"..."#`, Rust `r#"..."#`/`r"..."`/char literals,
/// and JS/TS `'...'`/`` `...` `` while preserving Rust `'a` lifetimes, newlines and braces.
pub(in crate::workbench) fn strip_comments_and_strings_for(src: &str, is_rust: bool) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let mut depth = 1usize;
            i += 2;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
            out.push(' ');
            continue;
        }
        // Rust raw string: r"...", r#"..."#, br"...", br#"..."#
        let raw_prefix = if b == b'r' && (i == 0 || !ident_char(bytes[i - 1])) {
            Some(1usize)
        } else if b == b'b'
            && bytes.get(i + 1) == Some(&b'r')
            && (i == 0 || !ident_char(bytes[i - 1]))
        {
            Some(2usize)
        } else {
            None
        };
        if let Some(plen) = raw_prefix {
            let mut hashes = 0usize;
            while bytes.get(i + plen + hashes) == Some(&b'#') {
                hashes += 1;
            }
            if bytes.get(i + plen + hashes) == Some(&b'"') {
                i += plen + hashes + 1;
                out.push_str("\"\"");
                while i < bytes.len() {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    if bytes[i] == b'"'
                        && bytes
                            .get(i + 1..i + 1 + hashes)
                            .is_some_and(|tail| tail.iter().all(|&c| c == b'#'))
                    {
                        i += 1 + hashes;
                        break;
                    }
                    i += 1;
                }
                continue;
            }
        }
        // Swift raw strings: #"""..."""# and #"..."#
        if b == b'#' {
            let mut hashes = 0usize;
            while bytes.get(i + hashes) == Some(&b'#') {
                hashes += 1;
            }
            if bytes.get(i + hashes..i + hashes + 3) == Some(b"\"\"\"") {
                i += hashes + 3;
                out.push_str("\"\"");
                while i < bytes.len() {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    if bytes.get(i..i + 3) == Some(b"\"\"\"")
                        && bytes
                            .get(i + 3..i + 3 + hashes)
                            .is_some_and(|tail| tail.iter().all(|&c| c == b'#'))
                    {
                        i += 3 + hashes;
                        break;
                    }
                    i += 1;
                }
                continue;
            }
            if bytes.get(i + hashes) == Some(&b'"') {
                i += hashes + 1;
                out.push_str("\"\"");
                while i < bytes.len() {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    if bytes[i] == b'"'
                        && bytes
                            .get(i + 1..i + 1 + hashes)
                            .is_some_and(|tail| tail.iter().all(|&c| c == b'#'))
                    {
                        i += 1 + hashes;
                        break;
                    }
                    i += 1;
                }
                continue;
            }
        }
        if b == b'`' {
            i += 1;
            out.push_str("\"\"");
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    if bytes.get(i + 1) == Some(&b'\n') {
                        out.push('\n');
                    }
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                if bytes[i] == b'`' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b'\'' {
            if is_rust {
                // Strip Rust char literals ('x', '\'', '\u{...}') while keeping lifetimes ('a, 'static).
                if bytes.get(i + 1) == Some(&b'\\') {
                    let mut j = i + 3;
                    while j < bytes.len() && j <= i + 12 && bytes[j - 1] != b'\'' && bytes[j - 1] != b'\n' {
                        j += 1;
                    }
                    if j <= bytes.len() && bytes.get(j - 1) == Some(&b'\'') {
                        out.push_str("''");
                        i = j;
                        continue;
                    }
                } else if let Some(ch) = src.get(i + 1..).and_then(|s| s.chars().next()) {
                    let close = i + 1 + ch.len_utf8();
                    if ch != '\'' && ch != '\n' && bytes.get(close) == Some(&b'\'') {
                        out.push_str("''");
                        i = close + 1;
                        continue;
                    }
                }
            } else {
                i += 1;
                out.push_str("''");
                while i < bytes.len() && bytes[i] != b'\n' {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(bytes.len());
                        continue;
                    }
                    if bytes[i] == b'\'' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                continue;
            }
        }
        if b == b'"' {
            if bytes.get(i..i + 3) == Some(b"\"\"\"") {
                i += 3;
                out.push_str("\"\"");
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(bytes.len());
                        continue;
                    }
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    if bytes.get(i..i + 3) == Some(b"\"\"\"") {
                        i += 3;
                        break;
                    }
                    i += 1;
                }
            } else {
                i += 1;
                out.push_str("\"\"");
                while i < bytes.len() && bytes[i] != b'\n' {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(bytes.len());
                        continue;
                    }
                    if bytes[i] == b'"' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            continue;
        }
        let ch = src[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn contains_word(haystack: &str, word: &str) -> bool {
    let hb = haystack.as_bytes();
    for (pos, _) in haystack.match_indices(word) {
        let before_ok = pos == 0 || !ident_char(hb[pos - 1]);
        let end = pos + word.len();
        let after_ok = end >= hb.len() || !ident_char(hb[end]);
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

fn extract_type_bodies<'a>(stripped: &'a str, ty: &str) -> Vec<&'a str> {
    let mut bodies = Vec::new();
    for kw in ["enum", "struct", "class", "extension", "actor", "protocol", "impl"] {
        let needle = format!("{kw} {ty}");
        let mut offset = 0usize;
        while let Some(rel) = stripped[offset..].find(&needle) {
            let start = offset + rel;
            let after_ty = start + needle.len();
            offset = after_ty;
            let before_ok = start == 0 || !ident_char(stripped.as_bytes()[start - 1]);
            let after_ok = after_ty >= stripped.len() || !ident_char(stripped.as_bytes()[after_ty]);
            if !before_ok || !after_ok {
                continue;
            }
            let Some(open_rel) = stripped[after_ty..].find('{') else {
                break;
            };
            let open = after_ty + open_rel;
            let mut depth = 0usize;
            for (idx, ch) in stripped[open..].char_indices() {
                if ch == '{' {
                    depth += 1;
                } else if ch == '}' {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        bodies.push(&stripped[open + 1..open + idx]);
                        offset = open + idx + 1;
                        break;
                    }
                }
            }
        }
    }
    bodies
}

pub(in crate::workbench) fn symbol_present_in_stripped(stripped: &str, rule: &SymbolRule) -> bool {
    let scopes: Vec<&str> = match &rule.enclosing_type {
        Some(ty) => extract_type_bodies(stripped, ty),
        None => vec![stripped],
    };
    if scopes.is_empty() {
        return false;
    }
    let keywords: &[&str] = match rule.kind {
        DeclKind::Func => &["func", "fn", "function"],
        DeclKind::Type => &["enum", "struct", "class", "protocol", "trait", "interface", "type"],
    };
    for scope in scopes {
        for kw in keywords {
            let pat = format!("{kw} {}", rule.name);
            let mut pos = 0usize;
            while let Some(rel) = scope[pos..].find(&pat) {
                let hit = pos + rel;
                let after = hit + pat.len();
                pos = after;
                let before_ok = hit == 0 || !ident_char(scope.as_bytes()[hit - 1]);
                let after_ok = after >= scope.len() || !ident_char(scope.as_bytes()[after]);
                if !before_ok || !after_ok {
                    continue;
                }
                let line_start = scope[..hit].rfind('\n').map_or(0, |i| i + 1);
                let prefix = &scope[line_start..hit];
                let header_end = scope[after..]
                    .find(['{', ';'])
                    .map_or_else(|| after + floor_str_utf8(&scope[after..], 256), |i| after + i);
                let tail = &scope[after..header_end];
                if rule.kind == DeclKind::Func && !tail.trim_start().starts_with(['(', '<']) {
                    continue;
                }
                let mut cursor = 0usize;
                let ok = rule.signature_tokens.iter().all(|tok| {
                    if matches!(tok.as_str(), "public" | "static" | "pub" | "export" | "async") {
                        contains_word(prefix, tok)
                    } else if let Some(found) = tail[cursor..].find(tok.as_str()) {
                        cursor += found + tok.len();
                        true
                    } else {
                        false
                    }
                });
                if ok {
                    return true;
                }
            }
        }
    }
    false
}

pub(in crate::workbench) fn read_regular_utf8_opt(root: &Path, rel: &str) -> Result<Option<Vec<u8>>> {
    crate::workspace::validate_path(rel).map_err(|e| format!("{}: {}", e.code, e.message))?;
    let mut cur = root.to_path_buf();
    let parts: Vec<&str> = rel.split('/').collect();
    for &dir_part in &parts[..parts.len().saturating_sub(1)] {
        cur.push(dir_part);
        match fs::symlink_metadata(&cur) {
            Ok(m) if !m.file_type().is_symlink() && m.is_dir() => {}
            Ok(_) => return Err(format!("UNSAFE_PATH: 父路径包含符号链接或非目录：{rel}").into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    }
    cur.push(parts[parts.len() - 1]);
    let meta = match fs::symlink_metadata(&cur) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!("UNSAFE_PATH: 目标不是普通文件：{rel}").into());
    }
    if meta.len() > 512 * 1024 {
        return Err(format!("FILE_LIMIT: 文件超过 512 KiB：{rel}").into());
    }
    let mut f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&cur)?;
    let actual = f.metadata()?;
    if !actual.is_file() || actual.ino() != meta.ino() || actual.len() > 512 * 1024 {
        return Err(format!("WORKSPACE_CHANGED: 读取时文件状态异常：{rel}").into());
    }
    let mut bytes = Vec::with_capacity(actual.len() as usize);
    (&mut f).take(512 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 512 * 1024
        || !std::str::from_utf8(&bytes).is_ok_and(|s| !s.contains('\0'))
    {
        return Err(format!("UNSUPPORTED_FILE: 仅支持 UTF-8 文本文件：{rel}").into());
    }
    Ok(Some(bytes))
}

fn count_skip_markers(stripped: &str) -> usize {
    ["XCTSkip(", "#[ignore", ".skip(", ".todo("]
        .iter()
        .map(|m| stripped.matches(m).count())
        .sum()
}

fn collect_protected_files(
    cwd: &Path,
    authorized: &BTreeMap<String, Option<String>>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut seen_inodes = HashSet::new();
    let auth_lower: HashSet<String> = authorized.keys().map(|p| p.to_ascii_lowercase()).collect();
    for p in authorized.keys() {
        if let Ok(m) = fs::symlink_metadata(cwd.join(p)) {
            if m.is_file() {
                seen_inodes.insert((m.dev(), m.ino()));
            }
        }
    }
    for manifest in [
        "Package.swift",
        "Package.resolved",
        "Cargo.toml",
        "package.json",
        "tsconfig.json",
    ] {
        if !auth_lower.contains(&manifest.to_ascii_lowercase()) {
            if let Ok(m) = fs::symlink_metadata(cwd.join(manifest)) {
                if !m.file_type().is_symlink() && m.is_file() && seen_inodes.insert((m.dev(), m.ino())) {
                    if let Ok(Some(bytes)) = read_regular_utf8_opt(cwd, manifest) {
                        out.insert(manifest.to_owned(), sha256_hex(&bytes));
                    }
                }
            }
        }
    }
    fn walk_tests(
        root: &Path,
        rel_dir: &str,
        depth: usize,
        auth_lower: &HashSet<String>,
        seen_inodes: &mut HashSet<(u64, u64)>,
        out: &mut BTreeMap<String, String>,
    ) {
        if depth > 4 || out.len() >= 64 {
            return;
        }
        let dir = root.join(rel_dir);
        let Ok(meta) = fs::symlink_metadata(&dir) else {
            return;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            return;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            if out.len() >= 64 {
                break;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name.starts_with('.') || matches!(name.as_str(), "node_modules" | "target") {
                continue;
            }
            let rel = format!("{rel_dir}/{name}");
            let Ok(m) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                walk_tests(root, &rel, depth + 1, auth_lower, seen_inodes, out);
            } else if m.is_file()
                && !auth_lower.contains(&rel.to_ascii_lowercase())
                && seen_inodes.insert((m.dev(), m.ino()))
            {
                if let Ok(Some(bytes)) = read_regular_utf8_opt(root, &rel) {
                    out.insert(rel, sha256_hex(&bytes));
                }
            }
        }
    }
    if let Ok(rd) = fs::read_dir(cwd) {
        let mut roots: Vec<_> = rd.flatten().collect();
        roots.sort_by_key(|e| e.file_name());
        for entry in roots {
            if let Some(name) = entry.file_name().to_str() {
                if name.eq_ignore_ascii_case("tests") {
                    walk_tests(cwd, name, 0, &auth_lower, &mut seen_inodes, &mut out);
                }
            }
        }
    }
    out
}

fn parse_enclosing_type(text: &str) -> Option<String> {
    for marker in ["在 ", "在", "于 ", "in "] {
        let mut pos = 0usize;
        while let Some(rel) = text[pos..].find(marker) {
            let start = pos + rel + marker.len();
            pos = start;
            let rest = text[start..].trim_start_matches([' ', '`']);
            let len = rest
                .bytes()
                .take_while(|&b| ident_char(b))
                .count();
            if len >= 2 && rest.as_bytes()[0].is_ascii_uppercase() {
                let candidate = &rest[..len];
                let after = rest[len..].trim_start_matches(['`', ' ']);
                if ["中", "内", "里"]
                    .iter()
                    .any(|s| after.starts_with(s))
                    && ["增加", "新增", "添加", "实现", "补充", "定义"]
                        .iter()
                        .any(|v| after[..floor_str_utf8(after, 36)].contains(v))
                {
                    return Some(candidate.to_owned());
                }
            }
        }
    }
    None
}

fn extract_url_prefix(text: &str) -> Option<String> {
    let mut pos = 0usize;
    while let Some(rel) = text[pos..].find("://") {
        let sep = pos + rel;
        pos = sep + 3;
        let scheme_start = text[..sep]
            .char_indices()
            .rev()
            .find(|&(_, c)| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
            .map_or(0, |(i, c)| i + c.len_utf8());
        let scheme = &text[scheme_start..sep];
        if scheme.len() < 2 || !scheme.as_bytes()[0].is_ascii_alphabetic() {
            continue;
        }
        let tail = &text[sep + 3..];
        let path_len = tail
            .bytes()
            .take_while(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'/' | b'.'))
            .count();
        if path_len > 0 {
            let prefix = format!("{scheme}://{}", &tail[..path_len]);
            if prefix.ends_with('/') {
                return Some(prefix);
            }
        }
    }
    None
}

fn parse_swift_test_target(package_swift: &str) -> Option<String> {
    let clean = strip_comments_only(package_swift);
    let idx = clean.find(".testTarget")?;
    let after = &clean[idx..];
    let name_idx = after.find("name:")?;
    let rest = after[name_idx + 5..].trim_start();
    let body = rest.strip_prefix('"')?;
    let end = body.find('"')?;
    let name = &body[..end];
    (!name.is_empty() && name.bytes().all(ident_char)).then(|| name.to_owned())
}

fn non_reference_clauses(q: &str) -> String {
    const REF_MARKERS: &[&str] = &[
        "参考",
        "参阅",
        "对照",
        "仅读",
        "只读",
        "请勿修改",
        "不要修改",
        "禁止修改",
        "read only",
        "refer to",
        "for reference",
    ];
    q.split(['，', '。', '；', ',', ';', '\n'])
        .filter(|cl| {
            let t = cl.trim().to_ascii_lowercase();
            let excluded = ["不要改", "不得改", "不得修改"].iter().any(|w| {
                t.strip_prefix(w)
                    .is_some_and(router::excludes_non_target_files)
            });
            !t.is_empty() && !REF_MARKERS.iter().any(|m| t.starts_with(m)) && !excluded
        })
        .collect::<Vec<_>>()
        .join("。 ")
}

fn has_write_intent(q: &str) -> bool {
    if router::explicit_edit(q) {
        return true;
    }
    if router::review_requested(q) && !router::ordered(q) {
        return false;
    }
    let active = non_reference_clauses(q).to_ascii_lowercase();
    [
        "修复",
        "修改",
        "新增",
        "增加",
        "添加",
        "实现",
        "重构",
        "删除",
        "更新",
        "改一下",
        "编写",
        "补充",
        "新建",
        "创建",
        "fix ",
        "add ",
        "implement ",
        "update ",
        "refactor ",
        "delete ",
        "create ",
    ]
    .iter()
    .any(|v| active.contains(v))
}

fn infer_unique_top_level_swift_type(stripped: &str) -> Option<String> {
    let bytes = stripped.as_bytes();
    let mut depth = 0usize;
    let mut i = 0usize;
    let mut found: Option<String> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'{' {
            depth += 1;
            i += 1;
            continue;
        }
        if b == b'}' {
            depth = depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if depth == 0 && (i == 0 || !ident_char(bytes[i - 1])) {
            for kw in ["enum ", "struct ", "class "] {
                if stripped[i..].starts_with(kw) {
                    let rest = stripped[i + kw.len()..].trim_start();
                    let len = rest.bytes().take_while(|&c| ident_char(c)).count();
                    if len > 0 && rest.as_bytes()[0].is_ascii_uppercase() {
                        let name = &rest[..len];
                        if let Some(prev) = &found {
                            if prev != name {
                                return None;
                            }
                        } else {
                            found = Some(name.to_owned());
                        }
                        break;
                    }
                }
            }
        }
        let ch = stripped[i..].chars().next().unwrap_or(' ');
        i += ch.len_utf8();
    }
    found
}

fn extract_symbol_rules(
    instruction: &str,
    enclosing_type: Option<&str>,
    target_path: &str,
    base_bytes: Option<&[u8]>,
) -> (Vec<SymbolRule>, Option<Option<String>>) {
    let base_sha = base_bytes.map(sha256_hex);
        let base_stripped = base_bytes
            .and_then(|b| std::str::from_utf8(b).ok())
            .map(|s| strip_comments_and_strings_for(s, target_path.ends_with(".rs")))
            .unwrap_or_default();
    let mut rules = Vec::new();
    let mut first_swift_param: Option<Option<String>> = None;

    for kw in ["func ", "fn ", "function "] {
        let mut pos = 0usize;
        while let Some(rel) = instruction[pos..].find(kw) {
            let hit = pos + rel;
            let after_kw = hit + kw.len();
            pos = after_kw;
            if hit > 0 && ident_char(instruction.as_bytes()[hit - 1]) {
                continue;
            }
            let rest = instruction[after_kw..].trim_start();
            let name_len = rest.bytes().take_while(|&b| ident_char(b)).count();
            if name_len == 0 || rest.as_bytes()[0].is_ascii_digit() {
                continue;
            }
            let name = &rest[..name_len];
            let after_name = &rest[name_len..];
            let lookahead = &after_name[..floor_str_utf8(after_name, 72)];
            if ["开头的行", "之前插入", "之后插入", "前插入", "后插入"]
                .iter()
                .any(|anchor| lookahead.contains(anchor))
            {
                continue;
            }
            if rules.iter().any(|r: &SymbolRule| r.name == name) {
                continue;
            }
            let prefix_start = floor_str_utf8(instruction, hit.saturating_sub(40));
            let prefix = &instruction[prefix_start..hit];
            let mut sig_tokens = Vec::new();
            for m in ["public", "static", "pub", "export", "async"] {
                if contains_word(prefix, m) {
                    sig_tokens.push(m.to_owned());
                }
            }
            let mut swift_label: Option<String> = None;
            let trimmed_after = after_name.trim_start();
            if let Some(inside) = trimmed_after.strip_prefix('(') {
                if let Some(close) = inside.find(')') {
                    let params = inside[..close].trim();
                    if !params.is_empty() {
                        if let Some((lhs, rhs)) = params.split_once(':') {
                            let label = lhs.split_whitespace().next().unwrap_or("").trim();
                            let ty = rhs
                                .split([',', '='])
                                .next()
                                .unwrap_or("")
                                .trim();
                            if !label.is_empty() && label != "_" && label.bytes().all(ident_char) {
                                sig_tokens.push(label.to_owned());
                                swift_label = Some(label.to_owned());
                            }
                            if !ty.is_empty()
                                && ty.bytes().all(|b| {
                                    ident_char(b)
                                        || matches!(b, b'?' | b'[' | b']' | b'<' | b'>' | b'&')
                                })
                            {
                                sig_tokens.push(ty.to_owned());
                            }
                        }
                    }
                    let after_paren = inside[close + 1..].trim_start();
                    if let Some(ret_rest) = after_paren.strip_prefix("->") {
                        let ret_trimmed = ret_rest.trim_start();
                        let ret_len = ret_trimmed
                            .bytes()
                            .take_while(|&b| {
                                ident_char(b)
                                    || matches!(b, b'?' | b'[' | b']' | b'<' | b'>' | b'.')
                            })
                            .count();
                        if ret_len > 0 {
                            sig_tokens.push("->".into());
                            sig_tokens.push(ret_trimmed[..ret_len].to_owned());
                        }
                    }
                }
            }
            let rule_enclosing = enclosing_type.map(str::to_owned).or_else(|| {
                (target_path.ends_with(".swift") && sig_tokens.iter().any(|t| t == "static"))
                    .then(|| infer_unique_top_level_swift_type(&base_stripped))
                    .flatten()
            });
            let mut rule = SymbolRule {
                path: target_path.to_owned(),
                base_sha256: base_sha.clone(),
                enclosing_type: rule_enclosing,
                kind: DeclKind::Func,
                name: name.to_owned(),
                signature_tokens: sig_tokens,
                absent_in_base: true,
            };
            rule.absent_in_base = !symbol_present_in_stripped(&base_stripped, &rule);
            if first_swift_param.is_none() && kw == "func " {
                first_swift_param = Some(swift_label);
            }
            rules.push(rule);
        }
    }

    if rules.is_empty() {
        for verb in ["增加", "新增", "添加", "实现", "补充"] {
            if let Some(idx) = instruction.find(verb) {
                let rest = instruction[idx + verb.len()..].trim_start_matches([' ', '`']);
                let len = rest.bytes().take_while(|&b| ident_char(b)).count();
                if len >= 2 && !rest.as_bytes()[0].is_ascii_digit() {
                    let cand = &rest[..len];
                    if !matches!(cand, "public" | "static" | "func" | "fn" | "export" | "async") {
                        let tail = rest[len..].trim_start_matches(['`', ' ']);
                        let tail_head = &tail[..floor_str_utf8(tail, 32)];
                        if tail.starts_with('(')
                            || ["方法", "函数", "接口"].iter().any(|k| tail_head.starts_with(k))
                        {
                            let mut rule = SymbolRule {
                                path: target_path.to_owned(),
                                base_sha256: base_sha.clone(),
                                enclosing_type: enclosing_type.map(str::to_owned),
                                kind: DeclKind::Func,
                                name: cand.to_owned(),
                                signature_tokens: Vec::new(),
                                absent_in_base: true,
                            };
                            rule.absent_in_base = !symbol_present_in_stripped(&base_stripped, &rule);
                            rules.push(rule);
                            break;
                        }
                    }
                }
            }
        }
    }
    (rules, first_swift_param)
}

impl Spec {
    pub(super) fn extract(turn: &Turn) -> Result<Option<Self>> {
        if !turn.execution_v5
            || turn.social_v4()
            || turn.host_reply().is_some()
            || turn.comparison.is_some()
        {
            return Ok(None);
        }
        let mut authorized_paths = BTreeMap::new();
        let mut preimages: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
        if let Some(scope) = &turn.scope {
            for (path, bytes) in scope {
                if turn.policy.write_allowed(path, None).is_ok()
                    && turn.tasks.as_ref().is_none_or(|jobs| {
                        jobs.iter().any(|j| {
                            !j.read_only() && j.paths().is_none_or(|ps| ps.contains(path))
                        })
                    })
                {
                    authorized_paths.insert(path.clone(), bytes.as_deref().map(sha256_hex));
                    preimages.insert(path.clone(), bytes.clone());
                }
            }
        } else if turn.workspace_identity.is_some() {
            for g in &turn.policy.write_scope_globs {
                if !g.contains(['*', '?'])
                    && crate::workspace::validate_path(g).is_ok()
                    && turn.policy.write_allowed(g, None).is_ok()
                {
                    let bytes = read_regular_utf8_opt(&turn.cwd, g)?;
                    authorized_paths.insert(g.clone(), bytes.as_deref().map(sha256_hex));
                    preimages.insert(g.clone(), bytes);
                }
            }
            if authorized_paths.is_empty() {
                let mut_text = non_reference_clauses(&turn.raw_user_query);
                let lower_mut = mut_text.to_ascii_lowercase();
                let exclusive = ["只修改", "仅修改", "只改", "仅改", "only modify", "only edit"]
                    .iter()
                    .any(|k| lower_mut.contains(k));
                if exclusive {
                    let mut mentioned = BTreeSet::new();
                    extract_paths_from_line(&mut_text, &mut mentioned);
                    for p in mentioned {
                        if crate::workspace::validate_path(&p).is_ok()
                            && turn.policy.write_allowed(&p, None).is_ok()
                        {
                            if let Ok(bytes_opt) = read_regular_utf8_opt(&turn.cwd, &p) {
                                authorized_paths.insert(p.clone(), bytes_opt.as_deref().map(sha256_hex));
                                preimages.insert(p, bytes_opt);
                            }
                        }
                    }
                }
            }
        }

        let mut authorized_skip_counts = BTreeMap::new();
        for (path, bytes_opt) in &preimages {
            if let Some(text) = bytes_opt.as_deref().and_then(|b| std::str::from_utf8(b).ok()) {
                let cnt = count_skip_markers(&strip_comments_and_strings_for(
                    text,
                    path.ends_with(".rs"),
                ));
                if cnt > 0 {
                    authorized_skip_counts.insert(path.clone(), cnt);
                }
            }
        }

        let protected_files = if turn.workspace_identity.is_some() {
            collect_protected_files(&turn.cwd, &authorized_paths)
        } else {
            BTreeMap::new()
        };

        let writable_bot = |b: &Value| {
            matches!(b["permissionMode"].as_str(), Some("agent" | "full"))
                && b["seatbeltProfile"] != "read_only"
        };
        let has_writable_actor = if turn.members.is_empty() {
            writable_bot(&turn.owner)
        } else if let Some(jobs) = &turn.tasks {
            jobs.iter().any(|j| !j.read_only())
        } else if !turn.direct.is_empty() {
            turn.direct.iter().any(|&i| writable_bot(&turn.members[i]))
        } else {
            turn.members
                .iter()
                .any(|b| b["enabled"] == true && writable_bot(b))
        };

        let instruction = if let Some(jobs) = &turn.tasks {
            let mut s = jobs
                .iter()
                .filter(|j| !j.read_only())
                .map(|j| j.goal())
                .collect::<Vec<_>>()
                .join("\n");
            if !turn.raw_user_query.trim_start().starts_with("```taskPlan") {
                s.push('\n');
                s.push_str(&turn.raw_user_query);
            }
            s
        } else {
            turn.raw_user_query.clone()
        };

        let is_read_only = turn.verification_only()
            || !has_writable_actor
            || (turn.tasks.is_none() && router::read_only_request(&turn.raw_user_query))
            || turn
                .tasks
                .as_ref()
                .is_some_and(|jobs| jobs.iter().all(dispatch::Job::read_only));

        let mut symbol_rules = Vec::new();
        let mut swift_param: Option<Option<String>> = None;
        if !is_read_only && authorized_paths.len() == 1 {
            let path = authorized_paths.keys().next().unwrap();
            let enclosing = parse_enclosing_type(&instruction);
            let (rules, param) = extract_symbol_rules(
                &instruction,
                enclosing.as_deref(),
                path,
                preimages.get(path).and_then(|b| b.as_deref()),
            );
            symbol_rules = rules;
            swift_param = param;
        } else if !is_read_only && authorized_paths.len() > 1 {
            if let Some(jobs) = &turn.tasks {
                for j in jobs.iter().filter(|j| !j.read_only()) {
                    if let Some([path]) = j.paths() {
                        if authorized_paths.contains_key(path) {
                            let enc = parse_enclosing_type(j.goal());
                            let (rules, _) = extract_symbol_rules(
                                j.goal(),
                                enc.as_deref(),
                                path,
                                preimages.get(path).and_then(|b| b.as_deref()),
                            );
                            symbol_rules.extend(rules);
                        }
                    }
                }
            } else {
                for clause in instruction.split(['。', '；', '\n']) {
                    let active = non_reference_clauses(clause);
                    let matched: Vec<&String> = authorized_paths
                        .keys()
                        .filter(|p| active.contains(p.as_str()))
                        .collect();
                    if let [path] = matched.as_slice() {
                        let enc = parse_enclosing_type(&active);
                        let (rules, _) = extract_symbol_rules(
                            &active,
                            enc.as_deref(),
                            path,
                            preimages.get(*path).and_then(|b| b.as_deref()),
                        );
                        symbol_rules.extend(rules);
                    }
                }
            }
        }

        let mut file_gate_count = 0usize;
        let mut has_unsatisfied_file_gate = false;
        for gate in &turn.policy.objective_gates {
            if let crate::workspace::ObjectiveGate::FileSha256 { path, sha256 } = gate {
                file_gate_count += 1;
                if authorized_paths.get(path).and_then(|v| v.as_ref()) != Some(sha256) {
                    has_unsatisfied_file_gate = true;
                }
            }
        }
        let all_file_gates_satisfied = file_gate_count > 0 && !has_unsatisfied_file_gate;
        let lower_inst = instruction.to_ascii_lowercase();
        let allow_idempotent_noop = [
            "若该段已存在",
            "若已存在",
            "如果已存在",
            "已存在则不",
            "if already present",
            "if it already exists",
        ]
        .iter()
        .any(|k| lower_inst.contains(k));

        let symbols_already_present =
            !symbol_rules.is_empty() && symbol_rules.iter().all(|r| !r.absent_in_base);
        let requires_mutation = !is_read_only
            && (has_unsatisfied_file_gate
                || symbol_rules.iter().any(|r| r.absent_in_base)
                || ((turn
                    .tasks
                    .as_ref()
                    .is_some_and(|js| js.iter().any(|j| !j.read_only()))
                    || has_write_intent(&instruction))
                    && !all_file_gates_satisfied
                    && !(allow_idempotent_noop
                        && (symbols_already_present || symbol_rules.is_empty()))));

        let mut swift_boundary = None;
        if !is_read_only && symbol_rules.len() == 1 {
            let rule = &symbol_rules[0];
            let has_exact_sha = turn.policy.objective_gates.iter().any(|g| {
                matches!(g, crate::workspace::ObjectiveGate::FileSha256 { path, .. } if path == &rule.path)
            });
            if rule.path.ends_with(".swift")
                && !has_exact_sha
                && lower_inst.contains("uuid")
                && rule
                    .signature_tokens
                    .iter()
                    .any(|t| t == "URL?")
            {
                let parts: Vec<&str> = rule.path.split('/').collect();
                let module_name = (parts.len() >= 3 && parts[0] == "Sources").then(|| parts[1]);
                let pkg_text = read_regular_utf8_opt(&turn.cwd, "Package.swift")
                    .ok()
                    .flatten()
                    .and_then(|b| String::from_utf8(b).ok());
                let test_target = pkg_text.as_deref().and_then(parse_swift_test_target);
                let url_prefix = extract_url_prefix(&instruction);
                if let (Some(module_name), Some(test_target), Some(url_prefix)) =
                    (module_name, test_target, url_prefix)
                {
                    let preserve_case = ["大小写", "preserve case", "original case"]
                        .iter()
                        .any(|k| lower_inst.contains(k));
                    let trim_whitespace = [
                        "去首尾空白",
                        "去除首尾空白",
                        "去掉首尾空白",
                        "trimmingcharacters",
                        "trim whitespace",
                    ]
                    .iter()
                    .any(|k| lower_inst.contains(k));
                    let lowercase_output = !preserve_case
                        && ["统一小写", "输出小写", "转为小写", "lowercased"]
                            .iter()
                            .any(|k| lower_inst.contains(k));
                    swift_boundary = Some(SwiftUuidUrlBoundary {
                        module_name: module_name.to_owned(),
                        test_target,
                        enclosing_type: rule.enclosing_type.clone(),
                        func_name: rule.name.clone(),
                        param_label: swift_param.flatten(),
                        url_prefix,
                        preserve_case,
                        trim_whitespace,
                        lowercase_output,
                    });
                }
            }
        }

        let mut criteria = Vec::new();
        let first_base = authorized_paths.iter().next();
        if requires_mutation {
            criteria.push(Criterion {
                id: "AC-P0-EDIT".into(),
                priority: Priority::P0,
                source: "user_request".into(),
                check: "授权目标文件必须产生非空有效修改，且越权修改数为 0".into(),
                path: first_base.map(|(p, _)| p.clone()),
                base_sha256: first_base.and_then(|(_, h)| h.clone()),
            });
        } else {
            criteria.push(Criterion {
                id: "AC-P0-SCOPE".into(),
                priority: Priority::P0,
                source: "workspace_scope".into(),
                check: if is_read_only {
                    "只读或验证轮次禁止修改任何工作区文件（越权修改数为 0）".into()
                } else {
                    "仅允许在授权路径范围内操作（越权修改数为 0）".into()
                },
                path: first_base.map(|(p, _)| p.clone()),
                base_sha256: first_base.and_then(|(_, h)| h.clone()),
            });
        }
        if !protected_files.is_empty() {
            criteria.push(Criterion {
                id: "AC-P1-CONTRACT".into(),
                priority: Priority::P1,
                source: "project_contract".into(),
                check: format!(
                    "保持项目构建清单与 {} 份受保护基线/测试文件未篡改、未跳过或弱化",
                    protected_files.len()
                ),
                path: None,
                base_sha256: None,
            });
        }
        for (idx, rule) in symbol_rules.iter().enumerate() {
            criteria.push(Criterion {
                id: format!("AC-P2-DECL-{}", idx + 1),
                priority: Priority::P2,
                source: "declaration_signature".into(),
                check: format!(
                    "授权文件 {} 剥离注释与字符串后包含有效声明 {}",
                    rule.path, rule.name
                ),
                path: Some(rule.path.clone()),
                base_sha256: rule.base_sha256.clone(),
            });
        }
        if let Some(boundary) = &swift_boundary {
            criteria.push(Criterion {
                id: "AC-P3-BOUNDARY".into(),
                priority: Priority::P3,
                source: "deterministic_template".into(),
                check: format!(
                    "隔离克隆确定性边界测试：{} 合法 UUID、大小写保留及空值/短 ID/动作路由/查询串/片段返回 nil",
                    boundary.func_name
                ),
                path: Some(boundary.rel_test_path()),
                base_sha256: None,
            });
        }

        Ok(Some(Self {
            requires_mutation,
            authorized_paths,
            authorized_skip_counts,
            protected_files,
            symbol_rules,
            swift_boundary,
            criteria,
            p4_note: "P4 模型自述与补充条件仅作待核实信息，不独立作为验收通过或发布依据".into(),
        }))
    }

    pub(super) fn verify_protected_root(&self, root: &Path) -> Result<()> {
        for (rel, expected_sha) in &self.protected_files {
            let actual = read_regular_utf8_opt(root, rel)?
                .map(|b| sha256_hex(&b))
                .ok_or_else(|| format!("GATE_FAILED: P1 受保护清单或既有测试缺失：{rel}"))?;
            if &actual != expected_sha {
                return Err(
                    format!("GATE_FAILED: P1 受保护清单或既有测试已被篡改：{rel}").into(),
                );
            }
        }
        Ok(())
    }

    pub(super) fn evaluate_candidates<'a>(
        &self,
        cwd: &Path,
        changed_paths: &[String],
        lookup_final: impl Fn(&str) -> Option<&'a [u8]>,
        p3_verified: bool,
    ) -> Result<Vec<CriterionResult>> {
        for changed in changed_paths {
            let changed_lower = changed.to_ascii_lowercase();
            if self
                .protected_files
                .keys()
                .any(|p| p.eq_ignore_ascii_case(changed))
                || (!self.authorized_paths.is_empty()
                    && !self.authorized_paths.contains_key(changed))
            {
                return Err(
                    format!("GATE_FAILED: P0 越权修改非授权或受保护文件：{changed}").into(),
                );
            }
            if changed_lower.starts_with("tests/")
                || changed.ends_with("Tests.swift")
                || changed.ends_with(".test.ts")
                || changed.ends_with(".test.tsx")
            {
                if let Some(bytes) = lookup_final(changed) {
                    let stripped = strip_comments_and_strings_for(
                        std::str::from_utf8(bytes)
                            .map_err(|_| "GATE_FAILED: 测试文件不是有效 UTF-8")?,
                        changed.ends_with(".rs"),
                    );
                    let base_skips = self.authorized_skip_counts.get(changed).copied().unwrap_or(0);
                    if count_skip_markers(&stripped) > base_skips {
                        return Err(format!(
                            "GATE_FAILED: P1 禁止跳过或弱化测试断言：{changed}"
                        )
                        .into());
                    }
                }
            }
        }
        if self.requires_mutation {
            let mutated = !changed_paths.is_empty()
                && (self.authorized_paths.is_empty()
                    || self.authorized_paths.iter().any(|(path, base_sha)| {
                        changed_paths.contains(path)
                            && lookup_final(path)
                                .map(sha256_hex)
                                .as_ref()
                                != base_sha.as_ref()
                    }));
            if !mutated {
                return Err(
                    "GATE_FAILED: P0 验收未通过——未产生有效的授权文件代码修改".into(),
                );
            }
        }
        if !self.protected_files.is_empty() {
            self.verify_protected_root(cwd)?;
        }
        for rule in &self.symbol_rules {
            let bytes = lookup_final(&rule.path).ok_or_else(|| {
                format!("GATE_FAILED: P2 验收未通过——缺少授权目标文件 {}", rule.path)
            })?;
            let text = std::str::from_utf8(bytes)
                .map_err(|_| "GATE_FAILED: P2 目标文件不是有效 UTF-8")?;
            let stripped = strip_comments_and_strings_for(text, rule.path.ends_with(".rs"));
            if !symbol_present_in_stripped(&stripped, rule) {
                return Err(format!(
                    "GATE_FAILED: P2 验收未通过——{} 缺少有效声明或签名 {}",
                    rule.path, rule.name
                )
                .into());
            }
        }
        Ok(self
            .criteria
            .iter()
            .map(|c| CriterionResult {
                id: c.id.clone(),
                priority: c.priority,
                check: c.check.clone(),
                passed: c.priority != Priority::P3 || p3_verified,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_and_strings_never_masquerade_as_symbol_declarations() {
        let prompt = "后端开发负责。只修改 Sources/TodoNotchCore/DesktopNavigationRules.swift。在 DesktopNavigationRules 中增加 public static func codexThreadURL(sessionId: String) -> URL?，用于打开 Codex 原对话。只接受完整 UUID，保留原字符串大小写，生成 codex://threads/ 加该 ID 的链接。";
        let base = "import Foundation\npublic enum DesktopNavigationRules {\n    public static func codexURL(nativeId: String) -> URL? { nil }\n}\n";
        let enc = parse_enclosing_type(prompt);
        assert_eq!(enc.as_deref(), Some("DesktopNavigationRules"));
        let (rules, param) = extract_symbol_rules(
            prompt,
            enc.as_deref(),
            "Sources/TodoNotchCore/DesktopNavigationRules.swift",
            Some(base.as_bytes()),
        );
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].name, "codexThreadURL");
        assert!(rules[0].absent_in_base);
        assert_eq!(param, Some(Some("sessionId".into())));
        assert_eq!(extract_url_prefix(prompt).as_deref(), Some("codex://threads/"));

        for spoof in [
            "public enum DesktopNavigationRules {\n    // public static func codexThreadURL(sessionId: String) -> URL? { nil }\n}\n",
            "public enum DesktopNavigationRules {\n    /* public static func codexThreadURL(sessionId: String) -> URL? { nil } */\n}\n",
            "public enum DesktopNavigationRules {\n    let s = \"public static func codexThreadURL(sessionId: String) -> URL?\"\n}\n",
            "public enum OtherType {\n    public static func codexThreadURL(sessionId: String) -> URL? { nil }\n}\n",
            "public enum DesktopNavigationRules {\n    private static func codexThreadURL(sessionId: String) -> URL? { nil }\n}\n",
            "public enum DesktopNavigationRules {\n    public static func codexThreadURL(id: String) -> URL? { nil }\n}\n",
        ] {
            let stripped = strip_comments_and_strings(spoof);
            assert!(!symbol_present_in_stripped(&stripped, &rules[0]), "{spoof}");
        }
        let real = "public enum DesktopNavigationRules {\n    public static func codexThreadURL(sessionId: String) -> URL? {\n        guard UUID(uuidString: sessionId) != nil else { return nil }\n        return URL(string: \"codex://threads/\\(sessionId)\")\n    }\n}\n";
        assert!(symbol_present_in_stripped(
            &strip_comments_and_strings(real),
            &rules[0]
        ));
    }

    #[test]
    fn anchor_mentions_in_controlled_prompts_are_not_mistaken_for_target_symbols() {
        let controlled = "只修改 Sources/TodoNotchCore/DesktopNavigationRules.swift，在以四个空格及 public static func detailMatches( 开头的行的行首之前插入下述文本：\"    public static func codexThreadURL(sessionId: String) -> URL? {\\n\"";
        let (rules, _) = extract_symbol_rules(
            controlled,
            Some("DesktopNavigationRules"),
            "Sources/TodoNotchCore/DesktopNavigationRules.swift",
            None,
        );
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].name, "codexThreadURL");
    }

    #[test]
    fn multibyte_utf8_boundaries_raw_strings_lifetimes_and_apfs_tests_stay_safe() {
        assert_eq!(
            extract_url_prefix("只接受完整 UUID，生成codex://threads/链接").as_deref(),
            Some("codex://threads/")
        );
        assert_eq!(
            extract_url_prefix("前缀：codex://threads/").as_deref(),
            Some("codex://threads/")
        );
        assert_eq!(
            parse_swift_test_target("// .testTarget(name: \"FakeInComment\")\nlet p = Package(targets: [.testTarget(name: \"RealTests\")])").as_deref(),
            Some("RealTests")
        );
        assert!(has_write_intent("修复 Sources/TodoNotchCore/DesktopNavigationRules.swift 中 UUID 大小写问题"));
        assert!(has_write_intent("在 DesktopNavigationRules 中增加 codexThreadURL 方法，无效输入返回 nil。"));
        assert!(!has_write_intent("请独立审查刚刚修复的 Sources/TodoNotchCore/DesktopNavigationRules.swift"));

        // TS single-quote & template literal spoofs
        let ts_rule = SymbolRule {
            path: "src/nav.ts".into(),
            base_sha256: None,
            enclosing_type: None,
            kind: DeclKind::Func,
            name: "codexThreadURL".into(),
            signature_tokens: vec!["export".into()],
            absent_in_base: true,
        };
        for ts_spoof in [
            "export const S = 'export function codexThreadURL(s: string) {}';",
            "export const T = `export function codexThreadURL(s: string) {}`;",
        ] {
            let s = strip_comments_and_strings_for(ts_spoof, false);
            assert!(!symbol_present_in_stripped(&s, &ts_rule), "{ts_spoof}");
        }
        // Swift #"""..."""# multiline raw string spoof & char brace '}' inside type
        let sw_rule = SymbolRule {
            path: "Sources/A.swift".into(),
            base_sha256: None,
            enclosing_type: Some("DesktopNavigationRules".into()),
            kind: DeclKind::Func,
            name: "codexThreadURL".into(),
            signature_tokens: vec!["public".into(), "static".into()],
            absent_in_base: true,
        };
        let sw_spoof = "public enum DesktopNavigationRules {\n    let s = #\"\"\"\n\"#\"\npublic static func codexThreadURL(sessionId: String) -> URL? { nil }\n\"\"\"#\n}\n";
        assert!(!symbol_present_in_stripped(
            &strip_comments_and_strings_for(sw_spoof, false),
            &sw_rule
        ));
        // 256-byte header truncation landing on multibyte UTF-8 without '{' or ';'
        let unicode_proto = format!(
            "protocol P {{\n    func target(a: String) -> String {}",
            "中".repeat(120)
        );
        let proto_rule = SymbolRule {
            path: "Sources/P.swift".into(),
            base_sha256: None,
            enclosing_type: None,
            kind: DeclKind::Func,
            name: "target".into(),
            signature_tokens: vec![],
            absent_in_base: true,
        };
        assert!(symbol_present_in_stripped(&unicode_proto, &proto_rule));

        // Rust '"' / r"\" spoofs vs legitimate lifetimes <'a, 'b> + '}' char literal
        let rs_rule = SymbolRule {
            path: "src/lib.rs".into(),
            base_sha256: None,
            enclosing_type: Some("Foo".into()),
            kind: DeclKind::Func,
            name: "target".into(),
            signature_tokens: vec!["pub".into()],
            absent_in_base: true,
        };
        for rs_spoof in [
            "impl Foo {\n    fn f() { let q = '\"'; let s = \"pub fn target() {}\"; }\n}\n",
            "impl Foo {\n    fn f() { let a = r\"\\\"; let b = \"pub fn target() {}\"; }\n}\n",
        ] {
            let s = strip_comments_and_strings_for(rs_spoof, true);
            assert!(!symbol_present_in_stripped(&s, &rs_rule), "{rs_spoof}");
        }
        let rs_valid = "impl Foo {\n    fn helper<'a, 'b>(x: &'a str, y: &'b str) -> char { '}' }\n    pub fn target<'a>(s: &'a str) -> &'a str { s }\n}\n";
        assert!(symbol_present_in_stripped(
            &strip_comments_and_strings_for(rs_valid, true),
            &rs_rule
        ));
    }

    #[test]
    fn swift_uuid_boundary_defaults_preserve_case_and_opt_in_trim_lowercase() {
        let default_b = SwiftUuidUrlBoundary {
            module_name: "TodoNotchCore".into(),
            test_target: "TodoNotchTests".into(),
            enclosing_type: Some("DesktopNavigationRules".into()),
            func_name: "codexThreadURL".into(),
            param_label: Some("sessionId".into()),
            url_prefix: "codex://threads/".into(),
            preserve_case: true,
            trim_whitespace: false,
            lowercase_output: false,
        };
        let default_src = default_b.render_xctest();
        assert!(default_src.contains(r#""codex://threads/\(mixed)""#));
        assert!(default_src.contains(r#"" \(lower)""#));
        assert!(default_src.contains(r#""\(lower) ""#));

        let trim_lower_b = SwiftUuidUrlBoundary {
            param_label: Some("threadID".into()),
            preserve_case: false,
            trim_whitespace: true,
            lowercase_output: true,
            ..default_b
        };
        let tl_src = trim_lower_b.render_xctest();
        assert!(tl_src.contains(r#""codex://threads/\(lower)""#));
        assert!(tl_src.contains(r#"call("  \(lower)\n")"#));
        assert!(!tl_src.contains(r#"" \(lower)""#));
        assert!(!tl_src.contains(r#""\(lower) ""#));
    }

    #[test]
    fn infers_unique_top_level_swift_type_for_static_func_without_affecting_free_func() {
        let src = b"import Foundation\npublic enum DesktopNavigationRules {\n    public enum RowDecision { case wait }\n    public static func codexURL(nativeId: String) -> URL? { nil }\n}\n";
        let tc3 = "@dev 请在 Sources/TodoNotchCore/DesktopNavigationRules.swift 新增 public static func codexThreadURL(threadID: String) -> URL?：仅接受去首尾空白后满足 8-4-4-4-12 十六进制格式的完整 UUID；不要改测试文件。";
        let (rules, _) = extract_symbol_rules(
            tc3,
            None,
            "Sources/TodoNotchCore/DesktopNavigationRules.swift",
            Some(src),
        );
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].enclosing_type.as_deref(), Some("DesktopNavigationRules"));

        let free_prompt = "在 Sources/TodoNotchCore/DesktopNavigationRules.swift 新增 public func topLevel() -> Bool";
        let (free_rules, _) = extract_symbol_rules(
            free_prompt,
            None,
            "Sources/TodoNotchCore/DesktopNavigationRules.swift",
            Some(src),
        );
        assert_eq!(free_rules.len(), 1);
        assert_eq!(free_rules[0].enclosing_type, None);
    }
}
