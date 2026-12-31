//! Only look at the read-approved, frozen paths. No subprocess, sync or source export.
use super::{
    error, fs,
    review::{checked_dir, read_checked},
    Identity, Result,
};
use crate::sha256_hex;
use rusqlite::{Connection, OptionalExtension};
use std::{
    collections::BTreeSet,
    fs::File,
    time::{Duration, Instant},
};

// An index is an untrusted hint. Query a bounded in-memory snapshot; never open a
// repository database by path, create sidecars or trust the index for file access.
fn indexed_locations(
    dir: &File,
    scope: &[(String, Option<Vec<u8>>)],
    words: &[String],
) -> Result<BTreeSet<(String, usize, String)>> {
    use rusqlite::{limits::Limit, DatabaseName};
    let root = Identity::of(dir)?;
    let graph =
        checked_dir(dir, c".codegraph", root).map_err(|e| error("UNAVAILABLE", e.message))?;
    if fs::stat_at(&graph, c"codegraph.db-wal").is_ok_and(|m| m.st_size > 0) {
        return Err(error("UNAVAILABLE", "索引有未合入记录"));
    }
    let mut db = read_checked(&graph, c"codegraph.db", root, 16 * 1024 * 1024)
        .map_err(|e| error("UNAVAILABLE", e.message))?
        .ok_or_else(|| error("UNAVAILABLE", "无索引"))?
        .bytes;
    if db.len() < 100 || !db.starts_with(b"SQLite format 3\0") {
        return Err(error("UNAVAILABLE", "未知索引"));
    }
    // SQLite cannot attach a WAL to a deserialized image. Only the private copy is changed.
    if db[18..20] == [2, 2] {
        db[18] = 1;
        db[19] = 1;
    }
    let read = || -> rusqlite::Result<_> {
        let mut conn = Connection::open_in_memory()?;
        conn.deserialize_read_exact(DatabaseName::Main, db.as_slice(), db.len(), true)?;
        conn.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; PRAGMA temp_store=MEMORY;",
        )?;
        conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, 512 * 1024)?;
        conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
        let start = Instant::now();
        conn.progress_handler(
            1024,
            Some(move || start.elapsed() > Duration::from_millis(30)),
        );
        let ordinary:i64=conn.query_row("SELECT count(*) FROM sqlite_schema WHERE type='table' AND name IN ('files','nodes') AND upper(sql) LIKE 'CREATE TABLE%'",[],|r|r.get(0))?;
        let mut hits = BTreeSet::new();
        if ordinary != 2 {
            return Ok(hits);
        }
        let mut q = conn.prepare(
            "SELECT name,start_line FROM nodes WHERE file_path=?1 AND kind<>'file' LIMIT 512",
        )?;
        for (path, src) in scope {
            let Some(src) = src else { continue };
            let digest: Option<String> = conn
                .query_row(
                    "SELECT content_hash FROM files WHERE path=?1",
                    [path],
                    |r| r.get(0),
                )
                .optional()?;
            if digest.as_deref() != Some(&sha256_hex(src)) {
                continue;
            }
            let rows = q.query_map([path], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, usize>(1)?))
            })?;
            for row in rows {
                let (name, line) = row?;
                if words.iter().any(|w| w.eq_ignore_ascii_case(&name)) {
                    hits.insert((path.clone(), line, name.to_ascii_lowercase()));
                }
            }
        }
        Ok(hits)
    };
    read().map_err(|e| error("UNAVAILABLE", e.to_string()))
}

pub(crate) fn locations(
    dir: &File,
    scope: &[(String, Option<Vec<u8>>)],
    words: &[String],
) -> (Vec<String>, bool) {
    let terms: Vec<_> = words
        .iter()
        .filter(|k| k.len() >= 3 && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .take(12)
        .cloned()
        .collect();
    if terms.is_empty() || scope.is_empty() {
        return (vec![], false);
    }
    // An unavailable, oversized or stale index is not a failure of the local search.
    let indexed = indexed_locations(dir, scope, &terms).unwrap_or_default();
    let mut out = BTreeSet::new();
    // Real caller/test locations come only from already validated frozen preimages.
    // Do not send source text, symbols from other files or raw index records.
    for (path, src) in scope {
        if out.len() >= 48 {
            break;
        }
        let Some(text) = src.as_deref().and_then(|s| std::str::from_utf8(s).ok()) else {
            continue;
        };
        let version = sha256_hex(text.as_bytes());
        for (i, line) in text.lines().enumerate() {
            for word in line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
                if !terms.iter().any(|t| t.eq_ignore_ascii_case(word)) {
                    continue;
                }
                let hit = indexed.contains(&(path.clone(), i + 1, word.to_ascii_lowercase()));
                let kind = if path.contains("test") || path.contains("spec.") {
                    "test"
                } else if hit {
                    "indexed hint"
                } else if line.contains(&format!("{word}(")) {
                    "call/signature"
                } else {
                    "reference"
                };
                out.insert((
                    !hit,
                    format!("{}:{} {kind} {} [{}]", path, i + 1, word, &version[..12]),
                ));
                if out.len() >= 48 {
                    break;
                }
            }
            if out.len() >= 48 {
                break;
            }
        }
    }
    let used = out.iter().any(|(fallback, _)| !*fallback);
    (
        out.into_iter().take(12).map(|(_, line)| line).collect(),
        used,
    )
}
