use super::*;
use crate::workspace::{WorkspaceReport, WorkspaceStatus};
use serde::{Deserialize, Serialize};
use std::ffi::{CStr, CString, OsStr};
use std::io::{self, Write};
use std::os::fd::FromRawFd;
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::sync::Mutex;

static SETTINGS: Mutex<()> = Mutex::new(());
const SETTINGS_FILE: &str = "settings.json";
const PREVIEW_TTL_MS: i64 = 5 * 60_000;
const WORKSPACES: &str = ".swarmbot-workspaces";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
    pub global_limit: usize,
    pub engine_limit: usize,
    pub bot_limit: usize,
    pub retention: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            global_limit: 10,
            engine_limit: 6,
            bot_limit: 5,
            retention: 500,
        }
    }
}

impl Settings {
    pub fn validate(&self) -> ApiResult<()> {
        for (label, value, min, max) in [
            ("全局并发上限", self.global_limit, 1, 50),
            ("每引擎并发上限", self.engine_limit, 1, 30),
            ("每 Bot 并发上限", self.bot_limit, 1, 5),
            ("历史保留窗口", self.retention, 20, 5000),
        ] {
            if !(min..=max).contains(&value) {
                return Err(ApiError::new(
                    "INVALID_SETTINGS",
                    format!("{label}须为 {min}–{max} 的整数。"),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
enum Request {
    Get,
    Save { settings: Settings },
    Diagnose,
    PreviewCleanup,
    ConfirmCleanup { token: String },
}

fn io_error(error: io::Error) -> ApiError {
    ApiError::new(
        "SETTINGS_IO",
        format!("独立设置或辅助文件操作失败：{error}"),
    )
}

fn open_at(dir: &File, name: &OsStr, flags: libc::c_int) -> io::Result<File> {
    let name = CString::new(name.as_bytes())?;
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn open_dir(dir: &File, name: &OsStr) -> io::Result<File> {
    open_at(dir, name, libc::O_RDONLY | libc::O_DIRECTORY)
}

fn open_root(path: &Path) -> ApiResult<File> {
    let path = validate_data_dir(path)?;
    let mut dir = File::open("/").map_err(io_error)?;
    let mut components = path.components();
    if components.next() != Some(Component::RootDir) {
        return Err(ApiError::new(
            "INVALID_SETTINGS",
            "数据根目录必须为绝对路径。",
        ));
    }
    for part in components {
        let Component::Normal(name) = part else {
            return Err(ApiError::new(
                "INVALID_SETTINGS",
                "拒绝访问非正规数据根路径。",
            ));
        };
        dir = open_dir(&dir, name).map_err(io_error)?;
    }
    let meta = dir.metadata().map_err(io_error)?;
    if path == Path::new("/")
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o077 != 0
    {
        return Err(ApiError::new(
            "SETTINGS_IO",
            "数据根目录必须由当前用户独占。",
        ));
    }
    Ok(dir)
}

fn read_settings(root: &File) -> ApiResult<Settings> {
    let file = match open_at(
        root,
        OsStr::new(SETTINGS_FILE),
        libc::O_RDONLY | libc::O_NONBLOCK,
    ) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Settings::default()),
        Err(e) => return Err(io_error(e)),
    };
    let meta = file.metadata().map_err(io_error)?;
    if !meta.is_file()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.nlink() != 1
        || meta.len() > 4096
    {
        return Err(ApiError::new(
            "INVALID_SETTINGS",
            "独立 settings.json 必须是普通单链接文件，且不超过 4096 字节。",
        ));
    }
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes).map_err(io_error)?;
    if bytes.len() > 4096 {
        return Err(ApiError::new(
            "INVALID_SETTINGS",
            "独立 settings.json 超过 4096 字节。",
        ));
    }
    let settings: Settings = serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::new(
            "INVALID_SETTINGS",
            format!("独立 settings.json 无法读取：{e}"),
        )
    })?;
    settings.validate()?;
    Ok(settings)
}

// Inspect names without following links or opening non-owned inodes (including SQLite hard links).
fn stat_at(dir: &File, name: &str) -> io::Result<libc::stat> {
    let name = CString::new(name)?;
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { stat.assume_init() })
}

fn unlink_at(dir: &File, name: &str, flags: libc::c_int) -> io::Result<()> {
    let name = CString::new(name)?;
    if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), flags) } == 0 {
        return Ok(());
    }
    Err(io::Error::last_os_error())
}

fn write_settings(root: &File, settings: &Settings) -> ApiResult<()> {
    settings.validate()?;
    let bytes = serde_json::to_vec_pretty(settings)
        .map_err(io::Error::other)
        .map_err(io_error)?;
    // Never overwrite a symlink or another non-settings object already at the destination.
    match open_at(
        root,
        OsStr::new(SETTINGS_FILE),
        libc::O_RDONLY | libc::O_NONBLOCK,
    ) {
        Ok(file) => {
            let meta = file.metadata().map_err(io_error)?;
            if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } || meta.nlink() != 1 {
                return Err(ApiError::new("SETTINGS_IO", "拒绝覆盖非独占普通配置文件。"));
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_error(e)),
    }
    let temp = format!(".settings-{}.tmp", new_uuid());
    let mut file = open_at(
        root,
        OsStr::new(&temp),
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
    )
    .map_err(io_error)?;
    let result = (|| -> io::Result<()> {
        file.write_all(&bytes)?;
        file.sync_all()?;
        let from = CString::new(temp.as_str())?;
        let to = CString::new(SETTINGS_FILE)?;
        let fd = root.as_raw_fd();
        if unsafe { libc::renameat(fd, from.as_ptr(), fd, to.as_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })();
    if let Err(error) = result {
        if let Err(cleanup) = unlink_at(root, &temp, 0) {
            return Err(ApiError::new(
                "SETTINGS_IO",
                format!("保存失败：{error}；清理临时配置失败：{cleanup}"),
            ));
        }
        return Err(io_error(error));
    }
    root.sync_all().map_err(|error| {
        ApiError::new(
            "SETTINGS_IO",
            format!("设置已写入但未确认目录落盘，请刷新核对：{error}"),
        )
    })
}

pub fn check_submit(dir: &Path) -> ApiResult<()> {
    if !read_settings(&open_root(dir)?)?.enabled {
        return Err(ApiError::new(
            "EXECUTION_DISABLED",
            "SwarmBot 总开关已关闭；可查看历史、停止已有运行，不能提交新轮次。",
        ));
    }
    Ok(())
}

struct Occupant {
    bot: String,
    engine: Option<String>,
    group: String,
    dispatch: String,
}

fn occupants(conn: &Connection) -> ApiResult<Vec<Occupant>> {
    let mut statement = conn.prepare(
        "SELECT d.root_bot_id, (SELECT json_extract(frozen.value, '$.agent')
                                FROM (SELECT value, type FROM json_each(CASE WHEN json_valid(t.config_snapshot_json)
                                                    THEN t.config_snapshot_json END, '$.targetBots')
                                      UNION ALL
                                      SELECT value, type FROM json_each(CASE WHEN json_valid(t.config_snapshot_json)
                                                    THEN t.config_snapshot_json END, '$.memberBots')) frozen
                                WHERE CASE WHEN frozen.type='object'
                                      THEN json_extract(frozen.value, '$.id')=d.root_bot_id END LIMIT 1),
                COALESCE(g.name, t.group_id), d.id
         FROM swarm_turn_dispatches d
         JOIN swarm_group_turns t ON t.id=d.turn_id
         LEFT JOIN swarm_groups g ON g.id=t.group_id
         WHERE d.dispatch_state IN ('starting','accepted')
            OR (d.dispatch_state='queued' AND t.status IN ('pending','planning','running','verifying','recovering'))
            OR (d.dispatch_state='unknown' AND NOT EXISTS (
                  SELECT 1 FROM swarm_turn_runs r WHERE r.turn_id=t.id AND r.dispatch_id=d.id
                ))
            OR (d.dispatch_state='unknown' AND EXISTS (
                  SELECT 1 FROM swarm_turn_runs r WHERE r.turn_id=t.id AND r.dispatch_id=d.id
                    AND NOT COALESCE(CASE WHEN json_valid(r.drain_receipt_json) THEN (
                      json_extract(r.drain_receipt_json,'$.v')=1
                      AND json_extract(r.drain_receipt_json,'$.executionId')=t.execution_id
                      AND json_extract(r.drain_receipt_json,'$.runId')=r.run_id
                      AND json_extract(r.drain_receipt_json,'$.attemptEpoch')=r.admitted_epoch
                      AND json_extract(r.drain_receipt_json,'$.verdict') IN ('tree_exited','never_started')
                      AND json_type(r.drain_receipt_json,'$.observedAtMs')='integer'
                      AND json_extract(r.drain_receipt_json,'$.observedAtMs')>0
                      AND json_type(r.drain_receipt_json,'$.ownerBootId')='text'
                      AND length(json_extract(r.drain_receipt_json,'$.ownerBootId'))>0
                    ) END, 0)
                ))
         ORDER BY d.updated_at_ms, d.id",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok(Occupant {
                bot: row.get(0)?,
                engine: row.get(1)?,
                group: row.get(2)?,
                dispatch: row.get(3)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

pub fn check_capacity(
    tx: &rusqlite::Transaction<'_>,
    dir: &Path,
    bots: &[String],
) -> ApiResult<()> {
    if bots.is_empty() {
        return Ok(());
    }
    let settings = read_settings(&open_root(dir)?)?;
    let configured = load_bots(dir)?;
    let active = occupants(tx)?;
    let mut by_engine = BTreeMap::new();
    let mut by_bot = BTreeMap::new();
    for bot in bots {
        let engine = &configured
            .get(bot)
            .ok_or_else(|| ApiError::new("POLICY_REVOKED", format!("目标 Bot 已不存在：{bot}")))?
            .agent;
        *by_engine.entry(engine.as_str()).or_insert(0) += 1;
        *by_bot.entry(bot.as_str()).or_insert(0) += 1;
    }
    fn quota<'a>(
        label: &str,
        requested: usize,
        limit: usize,
        current: impl Iterator<Item = &'a Occupant>,
    ) -> ApiResult<()> {
        let mut sample = Vec::new();
        let mut count = 0;
        for run in current {
            count += 1;
            if sample.len() < 5 {
                sample.push(format!(
                    "{} / {}（{}）",
                    run.group.chars().take(80).collect::<String>(),
                    run.bot.chars().take(80).collect::<String>(),
                    run.dispatch
                ));
            }
        }
        if count + requested > limit {
            let occupied = if sample.is_empty() {
                "无".to_owned()
            } else {
                sample.join("、")
            };
            return Err(ApiError::new(
                "BUSY",
                format!(
                    "{label}上限 {limit}：已占 {count}，本次需 {requested}。占用节点：{occupied}。"
                ),
            ));
        }
        Ok(())
    }
    quota("全局", bots.len(), settings.global_limit, active.iter())?;
    for (bot, requested) in by_bot {
        quota(
            &format!("单 Bot {bot} "),
            requested,
            settings.bot_limit,
            active.iter().filter(|r| r.bot == bot),
        )?;
    }
    for (engine, requested) in by_engine {
        quota(
            &format!("引擎 {engine} "),
            requested,
            settings.engine_limit,
            active
                .iter()
                .filter(|r| r.engine.as_deref().is_none_or(|e| e == engine)),
        )?;
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostics {
    pub platform: String,
    pub filesystem: String,
    pub apfs: Option<bool>,
    pub sqlite_version: String,
    pub journal_mode: String,
    pub synchronous: i64,
    pub foreign_keys: bool,
    pub database_bytes: u64,
    pub active_dispatches: usize,
}

#[cfg(target_os = "macos")]
fn filesystem(root: &File) -> ApiResult<(String, Option<bool>)> {
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::fstatfs(root.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return Err(io_error(io::Error::last_os_error()));
    }
    let stat = unsafe { stat.assume_init() };
    let name = unsafe { CStr::from_ptr(stat.f_fstypename.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    let apfs = name == "apfs";
    Ok((name, Some(apfs)))
}

#[cfg(not(target_os = "macos"))]
fn filesystem(_root: &File) -> ApiResult<(String, Option<bool>)> {
    Ok(("未检测（非 macOS）".into(), None))
}

pub fn check_volume(path: &Path) -> ApiResult<()> {
    let dir = path
        .ancestors()
        .find(|d| d.is_dir())
        .ok_or_else(|| ApiError::new("INVALID_DATA_DIR", "找不到数据卷。"))?;
    let (name, ok) = filesystem(&File::open(dir).map_err(io_error)?)?;
    if ok != Some(true) || !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return Err(ApiError::new(
            "UNSUPPORTED_VOLUME",
            format!("需要 Apple Silicon 与 APFS；当前卷：{name}。未开放工作区写入。"),
        ));
    }
    Ok(())
}

fn diagnose(storage: &Storage, root: &File) -> ApiResult<Diagnostics> {
    let (sqlite_version, journal_mode, synchronous, foreign_keys) = storage.sqlite_diagnostics()?;
    let (filesystem, apfs) = filesystem(root)?;
    let mut database_bytes = 0u64;
    for file in ["swarm.db", "swarm.db-wal", "swarm.db-shm"] {
        let stat = match stat_at(root, file) {
            Ok(stat) => stat,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(io_error(error)),
        };
        if stat.st_mode & libc::S_IFMT != libc::S_IFREG {
            return Err(ApiError::new("SETTINGS_IO", "数据库文件不是普通文件。"));
        }
        database_bytes = database_bytes.saturating_add(stat.st_size.max(0) as u64);
    }
    Ok(Diagnostics {
        platform: format!("{} / {}", env::consts::OS, env::consts::ARCH),
        filesystem,
        apfs,
        sqlite_version,
        journal_mode,
        synchronous,
        foreign_keys: foreign_keys != 0,
        database_bytes,
        active_dispatches: occupants(&storage.conn)?.len(),
    })
}

const AUXILIARIES: &[&str] = &[
    "cleanup-witness",
    "finish",
    "fixture-output",
    "agent-output",
    "agent-error",
    "guard.id",
    "job.id",
    "leaf.id",
    "trigger-finish",
];

// Private provider trees and preserved sandboxes are not disposable auxiliaries.
fn auxiliary_name(name: &str) -> bool {
    if AUXILIARIES.contains(&name) {
        return true;
    }
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    name.split_once(".tmp.").is_some_and(|(base, tail)| {
        AUXILIARIES.contains(&base)
            && tail
                .split_once('.')
                .is_some_and(|(pid, seq)| digits(pid) && digits(seq))
    })
}

fn with_dir_entries(dir: &File, mut visit: impl FnMut(&CStr) -> io::Result<()>) -> io::Result<()> {
    let fd = open_dir(dir, OsStr::new("."))?;
    let entries = unsafe { libc::fdopendir(fd.as_raw_fd()) };
    if entries.is_null() {
        return Err(io::Error::last_os_error());
    }
    std::mem::forget(fd); // fdopendir now owns the descriptor.
    let result = loop {
        #[cfg(target_os = "macos")]
        let errno = unsafe { libc::__error() };
        #[cfg(not(target_os = "macos"))]
        let errno = unsafe { libc::__errno_location() };
        unsafe { *errno = 0 };
        let entry = unsafe { libc::readdir(entries) };
        if entry.is_null() {
            break if unsafe { *errno } == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            };
        }
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        if !matches!(name.to_bytes(), b"." | b"..") {
            if let Err(error) = visit(name) {
                break Err(error);
            }
        }
    };
    if unsafe { libc::closedir(entries) } != 0 && result.is_ok() {
        return Err(io::Error::last_os_error());
    }
    result
}

#[derive(Serialize, PartialEq, Eq)]
struct Fingerprint(
    libc::dev_t,
    libc::ino_t,
    u64,
    libc::time_t,
    libc::c_long,
    libc::time_t,
    libc::c_long,
);

impl Fingerprint {
    fn new(stat: &libc::stat) -> Self {
        Self(
            stat.st_dev,
            stat.st_ino,
            stat.st_size.max(0) as u64,
            stat.st_mtime,
            stat.st_mtime_nsec,
            stat.st_ctime,
            stat.st_ctime_nsec,
        )
    }
}

#[derive(Serialize, PartialEq, Eq)]
struct AuxFile {
    name: String,
    directory: bool,
    fingerprint: Fingerprint,
}

#[derive(Serialize, PartialEq, Eq)]
struct RunFiles {
    id: String,
    fingerprint: Fingerprint,
    files: Vec<AuxFile>,
}

fn scan_run(runs: &File, id: &str) -> io::Result<Option<RunFiles>> {
    let dir = match open_dir(runs, OsStr::new(id)) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let parent = stat_at(runs, ".")?;
    let meta = stat_at(&dir, ".")?;
    let private = |entry: &libc::stat| {
        entry.st_dev == parent.st_dev && entry.st_uid == parent.st_uid && entry.st_mode & 0o077 == 0
    };
    if !private(&meta) {
        return Err(io::Error::other("非独占运行目录"));
    }
    let mut files = Vec::new();
    with_dir_entries(&dir, |name| {
        let name = name.to_str().map_err(io::Error::other)?;
        let directory = matches!(name, "home" | "tmp");
        if !directory && !auxiliary_name(name) {
            return Err(io::Error::other("存在未知运行文件"));
        }
        let meta = stat_at(&dir, name)?;
        let kind = meta.st_mode & libc::S_IFMT;
        if !private(&meta)
            || if directory {
                kind != libc::S_IFDIR
            } else {
                kind != libc::S_IFREG || meta.st_nlink != 1
            }
        {
            return Err(io::Error::other("存在非独占辅助文件"));
        }
        if directory {
            let entry = open_dir(&dir, OsStr::new(name))?;
            with_dir_entries(&entry, |_| Err(io::Error::other("运行沙盒非空，需保留")))?;
        }
        files.push(AuxFile {
            name: name.to_owned(),
            directory,
            fingerprint: Fingerprint::new(&meta),
        });
        Ok(())
    })?;
    files.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Ok(Some(RunFiles {
        id: id.to_owned(),
        fingerprint: Fingerprint::new(&meta),
        files,
    }))
}

struct Artifact {
    id: String,
    target: String,
    binding: Option<String>,
    comparison: bool,
    export_sha: Option<String>,
    superseded: bool,
}

#[derive(Deserialize)]
struct ArtifactManifest {
    version: u32,
    root: String,
    root_id: (u64, u64),
    entries: Vec<ArtifactEntry>,
    report: WorkspaceReport,
}

#[derive(Deserialize)]
struct ArtifactEntry {
    path: String,
    parent_id: (u64, u64),
    base_id: Option<(u64, u64)>,
    base_sha256: Option<String>,
    work_sha256: String,
}

fn workspace_entries(state: &File, mut visit: impl FnMut(&CStr)) -> io::Result<()> {
    with_dir_entries(state, |name| {
        let bytes = name.to_bytes();
        if bytes.eq_ignore_ascii_case(b"commit.pending")
            || (bytes.len() >= 15
                && bytes[..7].eq_ignore_ascii_case(b"commit-")
                && bytes[bytes.len() - 8..].eq_ignore_ascii_case(b".pending"))
        {
            return Err(io::Error::other("存在待对账的工件提交"));
        }
        visit(name);
        Ok(())
    })
}

fn scan_artifact(state: &File, artifact: &Artifact) -> io::Result<Option<RunFiles>> {
    let invalid = || io::Error::other("成员工件缺少确认、内容不符或包含非白名单文件");
    if !valid_run_id(&artifact.id) || artifact.binding.is_none() {
        return Err(invalid());
    }
    let dir = match open_dir(state, OsStr::new(&artifact.id)) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let parent = stat_at(state, ".")?;
    let meta = stat_at(&dir, ".")?;
    let owned = |entry: &libc::stat| entry.st_dev == parent.st_dev && entry.st_uid == parent.st_uid;
    if !owned(&meta) || meta.st_mode & 0o7777 != 0o700 {
        return Err(invalid());
    }
    // SubmitArtifactTurn creates exactly one new Markdown file, never a base or backup.
    let mut files = BTreeMap::new();
    with_dir_entries(&dir, |name| {
        let name = name.to_str().map_err(|_| invalid())?;
        let limit = match name {
            "manifest.json" | "published.json" | "work-0" => 512 * 1024,
            "changes.patch" => 4 * 1024 * 1024,
            _ => return Err(invalid()),
        };
        let before = stat_at(&dir, name)?;
        if !owned(&before)
            || before.st_mode != (libc::S_IFREG | 0o600)
            || before.st_nlink != 1
            || !(0..=limit).contains(&before.st_size)
        {
            return Err(invalid());
        }
        let fingerprint = Fingerprint::new(&before);
        let file = open_at(&dir, OsStr::new(name), libc::O_RDONLY | libc::O_NONBLOCK)?;
        let opened = file.metadata()?;
        if !opened.is_file()
            || opened.uid() != before.st_uid
            || opened.nlink() != 1
            || opened.dev() != before.st_dev as u64
            || opened.ino() != before.st_ino
        {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != fingerprint.2
            || Fingerprint::new(&stat_at(&dir, name)?) != fingerprint
        {
            return Err(invalid());
        }
        files.insert(name.to_owned(), (fingerprint, bytes));
        Ok(())
    })?;
    let contents = |name: &str| {
        files
            .get(name)
            .map(|(_, bytes)| bytes.as_slice())
            .ok_or_else(invalid)
    };
    let manifest: ArtifactManifest =
        serde_json::from_slice(contents("manifest.json")?).map_err(|_| invalid())?;
    let published = if artifact.superseded {
        if files.contains_key("published.json") {
            return Err(invalid());
        }
        None
    } else {
        Some(
            serde_json::from_slice::<WorkspaceReport>(contents("published.json")?)
                .map_err(|_| invalid())?,
        )
    };
    let patch_hash = sha256_hex(contents("changes.patch")?);
    let work_hash = sha256_hex(contents("work-0")?);
    let (dev, ino) = manifest.root_id;
    let binding =
        sha256_hex(format!("swarmbot-workspace-v1\n{dev}:{ino}\n{}", manifest.root).as_bytes());
    let report_matches = |report: &WorkspaceReport| {
        report.patch_id.as_ref() == Some(&artifact.id)
            && report.sha256.as_ref() == Some(&patch_hash)
            && report.changed_paths == [artifact.target.as_str()]
            && report.conflicting_paths.is_empty()
            && report.reason.is_none()
    };
    let staged_status = if artifact.comparison {
        WorkspaceStatus::Skipped
    } else {
        WorkspaceStatus::Unknown
    };
    if manifest.version != 1
        || artifact.binding.as_ref() != Some(&binding)
        || !matches!(&manifest.entries[..], [entry] if entry.path == artifact.target
            && entry.parent_id == manifest.root_id && entry.base_id.is_none()
            && entry.base_sha256.is_none() && entry.work_sha256 == work_hash)
        || manifest.report.status != staged_status
        || artifact
            .export_sha
            .as_ref()
            .is_some_and(|s| s != &patch_hash)
        || !report_matches(&manifest.report)
        || published
            .as_ref()
            .is_some_and(|p| p.status != WorkspaceStatus::Merged || !report_matches(p))
        || Fingerprint::new(&stat_at(&dir, ".")?) != Fingerprint::new(&meta)
    {
        return Err(invalid());
    }
    Ok(Some(RunFiles {
        id: artifact.id.clone(),
        fingerprint: Fingerprint::new(&meta),
        files: files
            .into_iter()
            .map(|(name, (fingerprint, _))| AuxFile {
                name,
                directory: false,
                fingerprint,
            })
            .collect(),
    }))
}

#[derive(Default, Serialize)]
struct TreeFiles {
    runs: BTreeMap<String, Option<RunFiles>>,
    artifacts: Vec<RunFiles>,
}

#[derive(Default)]
struct CleanupPlan {
    trees: Vec<TreeFiles>,
    skipped_trees: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupSummary {
    pub trees: usize,
    pub files: usize,
    pub bytes: u64,
    pub skipped_trees: usize,
}

impl CleanupPlan {
    fn summary(&self) -> CleanupSummary {
        let mut summary = CleanupSummary {
            trees: self.trees.len(),
            files: 0,
            bytes: 0,
            skipped_trees: self.skipped_trees,
        };
        for file in self
            .trees
            .iter()
            .flat_map(|tree| tree.runs.values().flatten().chain(&tree.artifacts))
            .flat_map(|run| &run.files)
            .filter(|f| !f.directory)
        {
            summary.files += 1;
            summary.bytes = summary.bytes.saturating_add(file.fingerprint.2);
        }
        summary
    }

    fn fingerprint(
        &self,
        runs: &File,
        workspaces: Option<&File>,
        retention: usize,
    ) -> ApiResult<String> {
        let identity = |dir: &File| dir.metadata().map(|m| (m.dev(), m.ino())).map_err(io_error);
        let bytes = serde_json::to_vec(&(
            identity(runs)?,
            workspaces.map(identity).transpose()?,
            retention,
            self.skipped_trees,
            &self.trees,
        ))
        .map_err(io::Error::other)
        .map_err(io_error)?;
        Ok(sha256_hex(&bytes))
    }
}

fn valid_run_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id)
        .is_ok_and(|uuid| uuid.get_version_num() == 4 && uuid.to_string() == id)
}

struct TreeCandidate {
    runs: Vec<String>,
    artifacts: Vec<Artifact>,
}

fn candidate_trees(conn: &Connection, retention: usize) -> ApiResult<Vec<TreeCandidate>> {
    let mut stmt = conn.prepare(
        "WITH refs AS (
           SELECT lower(json_extract(CASE WHEN json_valid(terminal_receipt_json)
                                     THEN terminal_receipt_json END, '$.outputRef')) AS patch, count(*) AS uses
           FROM swarm_turn_runs WHERE terminal_receipt_json IS NOT NULL GROUP BY patch
         )
         SELECT t.id, t.execution_id, t.stop_id, r.run_id, r.root_run_id, r.dispatch_id, r.admitted_epoch,
                d.dispatch_state, r.terminal_receipt_json, r.drain_receipt_json,
                CASE WHEN d.phase='member' AND d.receipt_id=r.run_id AND refs.uses=1
                      AND NOT EXISTS (SELECT 1 FROM swarm_patch_applies p WHERE lower(p.patch_ref)=refs.patch
                                      AND p.status IN ('queued','starting','unknown'))
                     THEN CAST(json_extract(CASE WHEN json_valid(t.config_snapshot_json)
                                      THEN t.config_snapshot_json END, '$.artifacts.binding') AS TEXT) END,
                t.user_message_seq, d.plan_order, d.model_key IS NOT NULL
         FROM swarm_group_turns t JOIN swarm_turn_runs r ON r.turn_id=t.id
         LEFT JOIN swarm_turn_dispatches d ON d.id=r.dispatch_id AND d.turn_id=t.id
         LEFT JOIN refs ON refs.patch=lower(json_extract(CASE WHEN json_valid(r.terminal_receipt_json)
                                                        THEN r.terminal_receipt_json END, '$.outputRef'))
         WHERE t.status IN ('completed','partial','failed','stopped') AND t.finished_at_ms IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM swarm_turn_dispatches u WHERE u.turn_id=t.id
                           AND u.dispatch_state NOT IN ('settled','cancelled'))
           AND NOT EXISTS (SELECT 1 FROM swarm_patch_applies p WHERE p.turn_id=t.id
                           AND p.status IN ('queued','starting','unknown'))
         ORDER BY t.finished_at_ms DESC, t.id DESC, r.run_id",
    )?;
    let mut rows = stmt.query([])?;
    let mut candidates = Vec::new();
    // A replaced preview is no longer applicable. Current unapplied previews stay intact.
    let mut exports = BTreeMap::<String, Vec<Artifact>>::new();
    let mut export_stmt=conn.prepare("SELECT e.turn_id,e.patch_id,e.target,e.binding,e.sha256,a.status IS NULL,m.group_id,m.patch_ref
        FROM swarm_export_previews e JOIN swarm_group_messages m ON m.turn_id=e.turn_id AND m.seq=e.anchor
        LEFT JOIN swarm_patch_applies a ON a.turn_id=e.turn_id AND a.patch_ref=e.patch_id
        WHERE e.generated=0 AND ((a.status='applied' AND a.expected_sha256=e.sha256) OR
        (a.status IS NULL AND m.patch_ref IS NOT NULL))")?;
    let mut export_rows = export_stmt.query([])?;
    let mut epochs = BTreeMap::new();
    while let Some(row) = export_rows.next()? {
        if row.get::<_, bool>(5)? {
            let group: String = row.get(6)?;
            if !epochs.contains_key(&group) {
                epochs.insert(
                    group.clone(),
                    super::artifacts::binding_epoch(conn, &group)?,
                );
            }
            if row.get::<_, String>(7)?
                == format!("{}:{}", epochs[&group], row.get::<_, String>(1)?)
            {
                continue;
            }
        }
        exports.entry(row.get(0)?).or_default().push(Artifact {
            id: row.get(1)?,
            target: row.get(2)?,
            binding: row.get(3)?,
            comparison: true,
            export_sha: row.get(4)?,
            superseded: row.get(5)?,
        });
    }
    let mut current_turn = String::new();
    let mut members = BTreeMap::new();
    let mut artifacts = Vec::new();
    let mut known = true;
    let mut retained = 0usize;
    let mut finish_tree =
        |members: &BTreeMap<String, String>, artifacts: &mut Vec<Artifact>, known: bool| {
            let artifacts = std::mem::take(artifacts);
            if !known
                || members.is_empty()
                || members.values().any(|root| members.get(root) != Some(root))
            {
                return;
            }
            if retained < retention {
                retained = retained.saturating_add(members.len());
                return;
            }
            candidates.push(TreeCandidate {
                runs: members.keys().cloned().collect(),
                artifacts,
            });
        };
    while let Some(row) = rows.next()? {
        let turn: String = row.get(0)?;
        if current_turn != turn {
            finish_tree(&members, &mut artifacts, known);
            members.clear();
            known = true;
            artifacts = exports.remove(&turn).unwrap_or_default();
            current_turn = turn;
        }
        let execution: String = row.get(1)?;
        let stop: Option<String> = row.get(2)?;
        let id: String = row.get(3)?;
        let root_id: String = row.get(4)?;
        let dispatch: String = row.get(5)?;
        let epoch: i64 = row.get(6)?;
        let state: Option<String> = row.get(7)?;
        let terminal: Option<String> = row.get(8)?;
        let drain: Option<String> = row.get(9)?;
        let terminal = terminal
            .as_deref()
            .and_then(|raw| serde_json::from_str::<RunReceipt>(raw).ok());
        let drain = drain
            .as_deref()
            .and_then(|raw| serde_json::from_str::<DrainReceipt>(raw).ok());
        known &= valid_run_id(&id)
            && terminal.as_ref().is_some_and(|r| {
                r.v == PROTOCOL_VERSION
                    && r.execution_id == execution
                    && r.dispatch_id == dispatch
                    && r.run_id == id
                    && r.attempt_epoch == epoch
                    && r.finished_at_ms > 0
                    && matches!(
                        (state.as_deref(), r.status.as_str()),
                        (Some("settled"), "completed" | "failed")
                            | (Some("cancelled"), "cancelled")
                    )
            })
            && drain.as_ref().is_some_and(|r| {
                r.v == PROTOCOL_VERSION
                    && r.execution_id == execution
                    && r.run_id == id
                    && r.attempt_epoch == epoch
                    && r.observed_at_ms > 0
                    && !r.owner_boot_id.is_empty()
                    && matches!(r.verdict.as_str(), "never_started" | "tree_exited")
                    && (if state.as_deref() == Some("cancelled") {
                        stop.is_some() && r.stop_id == stop
                    } else {
                        r.stop_id.is_none()
                    })
            });
        if let Some(r) = terminal {
            if let Some(patch) = r.output_ref {
                let seq: i64 = row.get(11)?;
                let order: Option<i64> = row.get(12)?;
                let binding = if matches!(r.status.as_str(), "completed" | "cancelled")
                    && drain.is_some_and(|d| d.verdict == "tree_exited")
                {
                    row.get(10)?
                } else {
                    None
                };
                artifacts.push(Artifact {
                    id: patch,
                    target: format!("SwarmBot-{seq}-result-{}.md", order.unwrap_or(-1)),
                    binding,
                    comparison: row.get(13)?,
                    export_sha: None,
                    superseded: false,
                });
            }
        }
        members.insert(id, root_id);
    }
    finish_tree(&members, &mut artifacts, known);
    Ok(candidates)
}

#[cfg(test)]
thread_local! {
    pub(crate) static BEFORE_CLEANUP_SCAN: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        std::cell::Cell::new(None);
}

fn make_plan(
    conn: &Connection,
    runs: &File,
    workspaces: Option<&File>,
    retention: usize,
) -> ApiResult<CleanupPlan> {
    let candidates = candidate_trees(conn, retention)?;
    #[cfg(test)]
    BEFORE_CLEANUP_SCAN.with(|hook| {
        if let Some(pause) = hook.take() {
            pause();
        }
    });
    let mut plan = CleanupPlan::default();
    let mut workspace_names = BTreeSet::new();
    let ready_workspaces = workspaces.filter(|state| {
        workspace_entries(state, |name| {
            if let Ok(name) = name.to_str() {
                if valid_run_id(name) {
                    workspace_names.insert(name.to_owned());
                }
            }
        })
        .is_ok()
    });
    for candidate in candidates {
        let tree = (|| -> io::Result<TreeFiles> {
            let mut tree = TreeFiles::default();
            for id in candidate.runs {
                let run = scan_run(runs, &id)?;
                tree.runs.insert(id, run);
            }
            for artifact in candidate.artifacts {
                let state =
                    ready_workspaces.ok_or_else(|| io::Error::other("成员工件目录不可清理"))?;
                if let Some(files) = scan_artifact(state, &artifact)? {
                    // APFS can resolve a differently cased directory name to the same UUID.
                    if !workspace_names.contains(&files.id) {
                        return Err(io::Error::other("成员工件目录名与引用不一致"));
                    }
                    tree.artifacts.push(files);
                }
            }
            Ok(tree)
        })();
        match tree {
            Ok(tree) if tree.runs.values().any(Option::is_some) || !tree.artifacts.is_empty() => {
                plan.trees.push(tree)
            }
            Ok(_) => {}
            // Unknown, linked, or unreadable content keeps every sibling in the tree.
            Err(_) => plan.skipped_trees += 1,
        }
    }
    Ok(plan)
}

fn remove_run(runs: &File, run: &RunFiles, files: &mut usize) -> io::Result<()> {
    let dir = open_dir(runs, OsStr::new(&run.id))?;
    if Fingerprint::new(&stat_at(&dir, ".")?) != run.fingerprint {
        return Err(io::Error::other("运行目录已变更"));
    }
    for file in &run.files {
        let stat = stat_at(&dir, &file.name)?;
        let regular = stat.st_mode & libc::S_IFMT == libc::S_IFREG && stat.st_nlink == 1;
        let directory = stat.st_mode & libc::S_IFMT == libc::S_IFDIR;
        if !(if file.directory { directory } else { regular })
            || Fingerprint::new(&stat) != file.fingerprint
        {
            return Err(io::Error::other("辅助文件已变更"));
        }
        unlink_at(
            &dir,
            &file.name,
            if file.directory {
                libc::AT_REMOVEDIR
            } else {
                0
            },
        )?;
        if !file.directory {
            *files += 1;
        }
    }
    let current = stat_at(runs, &run.id)?;
    if (current.st_dev, current.st_ino) != (run.fingerprint.0, run.fingerprint.1) {
        return Err(io::Error::other("运行目录已被替换"));
    }
    unlink_at(runs, &run.id, libc::AT_REMOVEDIR)
}

fn cleanup_root(root: &File, name: &str) -> ApiResult<File> {
    let runs = open_dir(root, OsStr::new(name)).map_err(io_error)?;
    let meta = runs.metadata().map_err(io_error)?;
    let root_meta = root.metadata().map_err(io_error)?;
    if meta.dev() != root_meta.dev() || meta.uid() != root_meta.uid() || meta.mode() & 0o077 != 0 {
        return Err(ApiError::new(
            "SETTINGS_IO",
            "拒绝清理非独占或跨卷运行目录。",
        ));
    }
    Ok(runs)
}

pub fn handle(
    storage: &Mutex<Storage>,
    data_dir: &Path,
    actor: &str,
    request_id: &str,
    body: Value,
) -> ApiResult<Value> {
    let request: Request = serde_json::from_value(body)
        .map_err(|err| ApiError::new("INVALID_REQUEST", format!("设置请求无效：{err}")))?;
    // Keep settings saves and cleanup confirmations mutually exclusive, without gating StopTurn.
    let _settings = SETTINGS.lock().expect("settings mutex poisoned");
    let lock = || storage.lock().expect("storage mutex poisoned");
    let root = open_root(data_dir)?;
    let audit = |action, id, outcome, summary| AuditEntry {
        actor_source: "desktop",
        actor_user: actor,
        request_id,
        action,
        target_type: "settings",
        target_id: id,
        outcome,
        error_code: None,
        summary,
    };
    match request {
        Request::Get => Ok(json!({"ok": true, "settings": read_settings(&root)?})),
        Request::Save { settings } => {
            let mut st = lock();
            write_settings(&root, &settings)?;
            st.record_audit(audit("settings.save", None, "ok", json!(&settings)))
                .map_err(|e| {
                    ApiError::new(
                        "SETTINGS_IO",
                        format!("设置已保存，审计记录失败，请刷新核对：{e}"),
                    )
                })?;
            Ok(json!({"ok": true, "settings": settings}))
        }
        Request::Diagnose => Ok(json!({"ok": true, "diagnostics": diagnose(&lock(), &root)?})),
        Request::PreviewCleanup => {
            let retention = read_settings(&root)?.retention;
            let runs = cleanup_root(&root, "runs")?;
            let workspaces = cleanup_root(&root, WORKSPACES).ok();
            let conn = readonly_connection(data_dir)?;
            let plan = make_plan(&conn, &runs, workspaces.as_ref(), retention)?;
            let preview = plan.summary();
            let token = if preview.trees == 0 {
                None
            } else {
                let token = new_uuid();
                let fingerprint = plan.fingerprint(&runs, workspaces.as_ref(), retention)?;
                lock().record_audit(audit(
                    "settings.cleanup.preview",
                    Some(&token),
                    "ok",
                    json!({"fingerprint": fingerprint}),
                ))?;
                Some(token)
            };
            Ok(json!({"ok": true, "preview": preview, "token": token}))
        }
        Request::ConfirmCleanup { token } => {
            if !valid_run_id(&token) {
                return Err(ApiError::new(
                    "INVALID_REQUEST",
                    "确认令牌无效，请重新预览。",
                ));
            }
            let expected_fingerprint = |conn: &Connection| -> ApiResult<String> {
                let preview: Option<String> = conn.query_row(
                "SELECT json_extract(summary_json, '$.fingerprint') FROM swarm_audit_logs
                 WHERE target_type='settings' AND target_id=?1 AND actor_user=?2 AND action='settings.cleanup.preview'
                   AND at_ms>=?3 AND NOT EXISTS (SELECT 1 FROM swarm_audit_logs used
                      WHERE used.target_type='settings' AND used.target_id=?1 AND used.action='settings.cleanup.begin')",
                params![token, actor, now_ms() - PREVIEW_TTL_MS], |row| row.get(0),
            ).optional()?;
                preview.ok_or_else(|| {
                    ApiError::new(
                        "STALE_PREVIEW",
                        "预览已过期、已用过或不属于当前请求者，请重新预览。",
                    )
                })
            };
            let conn = readonly_connection(data_dir)?;
            let expected = expected_fingerprint(&conn)?;
            let data_version = || -> ApiResult<i64> {
                Ok(conn.pragma_query_value(None, "data_version", |row| row.get(0))?)
            };
            let version = data_version()?;
            let retention = read_settings(&root)?.retention;
            let runs = cleanup_root(&root, "runs")?;
            let workspaces = cleanup_root(&root, WORKSPACES).ok();
            let plan = make_plan(&conn, &runs, workspaces.as_ref(), retention)?;
            if plan.fingerprint(&runs, workspaces.as_ref(), retention)? != expected {
                return Err(ApiError::new(
                    "STALE_PREVIEW",
                    "辅助文件范围已变化，未删除文件，请重新预览。",
                ));
            }
            let summary = plan.summary();
            {
                let mut st = lock();
                // Use the same reader for both version checks; any concurrent commit invalidates the scan.
                if data_version()? != version || expected_fingerprint(&st.conn)? != expected {
                    return Err(ApiError::new(
                        "STALE_PREVIEW",
                        "清理依据已变化，请重新预览。",
                    ));
                }
                st.record_audit(audit(
                    "settings.cleanup.begin",
                    Some(&token),
                    "accepted",
                    json!(&summary),
                ))?;
            }
            // Only fully settled terminal turns qualify; later cancellation cannot reactivate these runs.
            let mut removed_files = 0;
            let mut removed_trees = 0;
            for tree in plan.trees {
                let result = (|| -> io::Result<()> {
                    let current = stat_at(&root, "runs")?;
                    let opened = stat_at(&runs, ".")?;
                    if (current.st_dev, current.st_ino) != (opened.st_dev, opened.st_ino) {
                        return Err(io::Error::other("运行根目录已被替换"));
                    }
                    for (id, run) in &tree.runs {
                        if scan_run(&runs, id)? != *run {
                            return Err(io::Error::other("树内辅助文件范围已变化"));
                        }
                    }
                    if !tree.artifacts.is_empty() {
                        let state = workspaces.as_ref().expect("scanned artifact root");
                        let current = stat_at(&root, WORKSPACES)?;
                        let opened = stat_at(state, ".")?;
                        if (current.st_dev, current.st_ino) != (opened.st_dev, opened.st_ino) {
                            return Err(io::Error::other("工件根目录已被替换"));
                        }
                        let mut names: BTreeSet<_> = tree
                            .artifacts
                            .iter()
                            .map(|files| files.id.as_str())
                            .collect();
                        workspace_entries(state, |name| {
                            if let Ok(name) = name.to_str() {
                                names.remove(name);
                            }
                        })?;
                        if !names.is_empty()
                            || Fingerprint::new(&stat_at(state, ".")?) != Fingerprint::new(&opened)
                        {
                            return Err(io::Error::other("成员工件根目录已变化"));
                        }
                        for files in &tree.artifacts {
                            let dir = open_dir(state, OsStr::new(&files.id))?;
                            if Fingerprint::new(&stat_at(&dir, ".")?) != files.fingerprint {
                                return Err(io::Error::other("树内工件目录已变化"));
                            }
                            for file in &files.files {
                                if Fingerprint::new(&stat_at(&dir, &file.name)?) != file.fingerprint
                                {
                                    return Err(io::Error::other("树内工件文件已变化"));
                                }
                            }
                        }
                        for files in &tree.artifacts {
                            remove_run(state, files, &mut removed_files)?;
                            state.sync_all()?;
                            if !matches!(stat_at(state,&files.id),Err(e) if e.kind()==io::ErrorKind::NotFound)
                            {
                                return Err(io::Error::other("工件移除未确认"));
                            }
                            if tree.runs.contains_key(&files.id) {
                                lock()
                                    .record_audit(AuditEntry {
                                        action: "artifact.gc",
                                        target_type: "run",
                                        target_id: Some(&files.id),
                                        ..audit("artifact.gc", None, "ok", json!({}))
                                    })
                                    .map_err(io::Error::other)?;
                            }
                        }
                    }
                    for run in tree.runs.values().flatten() {
                        remove_run(&runs, run, &mut removed_files)?;
                    }
                    Ok(())
                })();
                if let Err(error) = result {
                    let audit_result = lock().record_audit(audit(
                        "settings.cleanup.finish",
                        Some(&token),
                        "failed",
                        json!({"trees":removed_trees,"files":removed_files}),
                    ));
                    let audit_warning = if audit_result.is_err() {
                        "；审计结果也未写入"
                    } else {
                        ""
                    };
                    return Err(ApiError::new("CLEANUP_INTERRUPTED", format!("清理已停止，完整清理 {removed_trees} 树、已删 {removed_files} 个文件：{error}{audit_warning}。请重新预览。")));
                }
                removed_trees += 1;
            }
            lock().record_audit(audit("settings.cleanup.finish", Some(&token), "ok", json!(&summary)))
                .map_err(|e| ApiError::new("SETTINGS_IO", format!("已清理 {removed_trees} 树、{removed_files} 个文件，审计结果未写入：{e}；请重新预览核对。")))?;
            Ok(json!({"ok": true, "removed": summary}))
        }
    }
}
