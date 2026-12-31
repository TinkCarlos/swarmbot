//! Desktop only. No executable, URL, package or arguments come from the model or RPC.
use semver::Version;
use std::cmp::Ordering;
use std::env;
use std::fs::{self, File};
use std::io::{Read, Seek};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Codex,
    Claude,
    Pi,
    OpenCode,
    Cursor,
    Agy,
}
use Tool::*;
pub const ALL: [Tool; 6] = [Codex, Claude, Pi, OpenCode, Cursor, Agy];

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Codex => "Codex",
            Claude => "Claude Code",
            Pi => "Pi",
            OpenCode => "OpenCode",
            Cursor => "Cursor Agent",
            Agy => "Antigravity / ACP",
        }
    }
    /// Stable id shared with the desktop app's agent names.
    pub fn id(self) -> &'static str {
        match self {
            Codex => "codex",
            Claude => "claude",
            Pi => "pi",
            OpenCode => "opencode",
            Cursor => "cursor",
            Agy => "antigravity",
        }
    }
    fn bin(self) -> &'static str {
        match self {
            Codex => "codex",
            Claude => "claude",
            Pi => "pi",
            OpenCode => "opencode",
            Cursor => "cursor-agent",
            Agy => "agy",
        }
    }
    fn package(self) -> Option<&'static str> {
        Some(match self {
            Pi => "@earendil-works/pi-coding-agent",
            Codex => "@openai/codex",
            Claude => "@anthropic-ai/claude-code",
            OpenCode => "@opencode/cli",
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    Npm(PathBuf),
    Native,
    ReadOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installation {
    pub tool: Tool,
    pub path: Option<PathBuf>,
    pub current: Option<String>,
    pub latest: Option<String>,
    source: Option<Source>,
    identity: Option<(u64, u64, i64, i64)>,
}

impl Installation {
    pub fn status(&self) -> &'static str {
        if self.path.is_none() {
            return "未检测到";
        }
        if self.source.is_none() {
            return "来源未核实，未启动";
        }
        let Some(now) = &self.current else {
            return "启动或版本检查失败";
        };
        let Some(latest) = &self.latest else {
            return "未查到最新版";
        };
        match compare(self.tool, now, latest) {
            Some(Ordering::Equal) => "已是最新版",
            Some(Ordering::Greater) => "高于发布版",
            Some(Ordering::Less) if self.source == Some(Source::ReadOnly) => "请从原渠道升级",
            Some(Ordering::Less) => "可升级",
            None => "版本无法比较",
        }
    }
    pub fn can_upgrade(&self) -> bool {
        matches!(self.source, Some(Source::Native | Source::Npm(_)))
            && self
                .current
                .as_deref()
                .zip(self.latest.as_deref())
                .is_some_and(|(now, latest)| {
                    compare(self.tool, now, latest) == Some(Ordering::Less)
                })
    }
}

fn cursor_build(s: &str) -> Option<(u32, u32, u32)> {
    let (date, hash) = s.split_once('-')?;
    if !(7..=40).contains(&hash.len()) || !hash.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut parts = date.split('.');
    let date = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    (parts.next().is_none() && (1..=12).contains(&date.1) && (1..=31).contains(&date.2))
        .then_some(date)
}
fn compare(tool: Tool, a: &str, b: &str) -> Option<Ordering> {
    if tool == Cursor {
        let order = cursor_build(a)?.cmp(&cursor_build(b)?);
        return (order != Ordering::Equal || a == b).then_some(order);
    }
    Some(
        Version::parse(a)
            .ok()?
            .cmp_precedence(&Version::parse(b).ok()?),
    )
}

fn version(tool: Tool, s: &str) -> Option<String> {
    if s.len() > 128 || s.trim().lines().count() != 1 {
        return None;
    }
    let mut fields = s.split_whitespace();
    let first = fields.next()?;
    let s = match (tool, first) {
        (Codex, "codex-cli") | (OpenCode, "opencode") => fields.next()?,
        _ => first,
    };
    let s = s.strip_prefix('v').unwrap_or(s);
    compare(tool, s, s)?;
    Some(s.to_owned())
}

const CLAUDE_FEED:&str="https://storage.googleapis.com/claude-code-dist-86c565f3-f756-42ad-8dfa-d59b1c096819/claude-code-releases";

fn latest(tool: Tool, source: &Source) -> Option<String> {
    let url = match tool {
        Agy => "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/darwin_arm64.json".to_owned(),
        Cursor => "https://cursor.com/install".to_owned(),
        Claude if *source==Source::Native => format!("{CLAUDE_FEED}/latest"),
        _ => format!("https://registry.npmjs.org/{}/latest",tool.package()?.replace('/',"%2f")),
    };
    let output = Command::new("/usr/bin/curl")
        .env_clear()
        .current_dir("/")
        .args([
            "-q",
            "-fsSL",
            "--proto",
            "=https",
            "--connect-timeout",
            "5",
            "--max-time",
            "12",
            "--retry",
            "1",
            "--retry-max-time",
            "16",
            "--max-filesize",
            "524288",
            &url,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let body = std::str::from_utf8(&output.stdout).ok()?;
    match tool {
        // Read the release ID as data. Never evaluate the installer.
        Cursor => version(
            tool,
            body.split_once("DOWNLOAD_URL=\"https://downloads.cursor.com/lab/")?
                .1
                .split('/')
                .next()?,
        ),
        Claude if *source == Source::Native => version(tool, body),
        _ => version(
            tool,
            serde_json::from_str::<serde_json::Value>(body).ok()?["version"].as_str()?,
        ),
    }
}

fn signed(path: &Path, team: &str, id: &str) -> bool {
    Command::new("/usr/bin/codesign").env_clear().args(["--verify","--strict"])
        .arg(format!(r#"-R=anchor apple generic and identifier "{id}" and certificate leaf[subject.OU] = "{team}""#))
        .arg(path).stderr(Stdio::null()).status().is_ok_and(|s|s.success())
}

fn source(tool: Tool, path: &Path, home: &Path) -> Option<Source> {
    if let Some(pkg) = tool.package() {
        for prefix in [
            home.join(".local/share/fnm/aliases/default"),
            home.join(".npm-global"),
            home.join(".local"),
            PathBuf::from("/opt/homebrew"),
            PathBuf::from("/usr/local"),
        ] {
            let Ok(prefix) = prefix.canonicalize() else {
                continue;
            };
            let package = prefix.join("lib/node_modules").join(pkg);
            if !path.starts_with(&package)
                || prefix
                    .join("bin")
                    .join(tool.bin())
                    .canonicalize()
                    .ok()
                    .as_deref()
                    != Some(path)
            {
                continue;
            }
            let file = package.join("package.json");
            let meta = fs::symlink_metadata(&file).ok()?;
            if !meta.is_file() || meta.len() > 512 * 1024 {
                return None;
            }
            let manifest: serde_json::Value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
            if manifest["name"] != pkg
                || package
                    .join(manifest["bin"].as_str().or_else(|| manifest["bin"][tool.bin()].as_str())?)
                    .canonicalize()
                    .ok()
                    .as_deref()
                    != Some(path)
            {
                return None;
            }
            return Some(
                if prefix.join("bin/npm").is_file() && prefix.join("bin/node").is_file() {
                    Source::Npm(prefix)
                } else {
                    Source::ReadOnly
                },
            );
        }
    }
    let native = match tool {
        Cursor
            if path.parent()?.parent()? == home.join(".local/share/cursor-agent/versions")
                && path.file_name()? == "cursor-agent"
                && cursor_build(path.parent()?.file_name()?.to_str()?).is_some()
                && home.join(".local/bin/cursor-agent").canonicalize().ok()? == path =>
        {
            true
        }
        Claude if signed(path, "Q6L2SF6YDW", "com.anthropic.claude-code") => {
            path.parent()? == home.join(".local/share/claude/versions")
        }
        OpenCode if signed(path, "5NZ4Q7NXJ4", "opencode") => {
            path == home.join(".opencode/bin/opencode")
        }
        OpenCode if signed(path, "5NZ4Q7NXJ4", "opencode-cli") => false,
        Agy if signed(path, "EQHXZ8M8AV", "cli") => path == home.join(".local/bin/agy"),
        Codex if signed(path, "2DC432GLL2", "codex") => false,
        _ => return None,
    };
    Some(if native {
        Source::Native
    } else {
        Source::ReadOnly
    })
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// Version probes run without network or the user's configuration. Only an explicit
// upgrade gets network and write access to its own installation channel.
fn invoke(
    tool: Tool,
    path: &Path,
    source: &Source,
    home: &Path,
    update: Option<&Installation>,
) -> Option<String> {
    let target = update.and_then(|i| i.latest.as_deref());
    let mut base = env::temp_dir().canonicalize().ok()?;
    if update.is_some() {
        // Atomic swaps need a staging directory on the installation volume.
        let device = fs::metadata(path).ok()?.dev();
        if fs::metadata(&base).ok()?.dev() != device {
            base = match source {
                Source::Npm(prefix) => prefix.clone(),
                Source::Native => home.join(".local"),
                Source::ReadOnly => return None,
            };
        }
        if fs::metadata(&base).ok()?.dev() != device {
            return None;
        }
        if *source == Source::Native && matches!(tool, Cursor | Claude) {
            let link = home.join(".local/bin").join(tool.bin());
            if !link.is_symlink()
                || link.canonicalize().ok()? != path
                || fs::symlink_metadata(&link).ok()?.dev() != device
            {
                return None;
            }
        }
    }
    let dir = base.join(crate::new_uuid());
    fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
    let scratch = Scratch(dir);
    let tmp = &scratch.0;
    if let (Claude, Source::Native, Some(old)) = (tool, source, update) {
        install_claude(tmp, home, old)?;
        return Some(String::new());
    }
    let mut cmd = Command::new("/usr/bin/sandbox-exec");
    let prefix = match source {
        Source::Npm(p) => p.as_path(),
        _ => path.parent()?,
    };
    let scope = match (source, tool) {
        (Source::Npm(_), _) => path
            .ancestors()
            .find(|p| p.ends_with("lib/node_modules"))?
            .to_owned(),
        (_, Cursor) => home.join(".local/share/cursor-agent"),
        (_, Claude) => home.join(".local/share/claude"),
        (_, OpenCode) => home.join(".opencode"),
        _ => prefix.to_owned(),
    };
    let bin = if matches!(source, Source::Npm(_)) {
        prefix.join("bin")
    } else {
        home.join(".local/bin")
    };
    let mut profile = String::from(
        r#"(version 1)(deny default)(import "dyld-support.sb")(allow process-fork file-read-metadata sysctl-read mach-lookup ipc-posix-shm-read-data)
        (allow file-read* file-map-executable process-exec (subpath "/System" "/usr" "/bin" "/private/etc" "/private/var/db/dyld" "/Library/Apple" "/Library/Preferences" "/opt/homebrew/Cellar" (param "SCOPE") (param "BIN")) (literal (param "CLI") "/dev/null" "/dev/random" "/dev/urandom" "/opt/homebrew/etc/openssl@3/openssl.cnf"))
        (allow file-read* file-write* (subpath (param "TMP")) (literal "/dev/null"))"#,
    );
    let in_place = target.is_some() && *source == Source::Native && tool != Cursor;
    if target.is_some() {
        profile.push_str("(allow network-outbound)");
        if in_place {
            profile.push_str(
                r#"(allow file-write* (subpath (param "SCOPE")) (literal (param "LINK")))"#,
            );
        }
    }
    cmd.env_clear()
        .current_dir(tmp)
        .env("HOME", if in_place { home } else { tmp })
        .env("TMPDIR", tmp)
        .env(
            "PATH",
            if matches!(source, Source::Npm(_)) {
                env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")]).ok()?
            } else {
                "/usr/bin:/bin".into()
            },
        )
        .env("CI", "1")
        .env("XDG_STATE_HOME", tmp)
        .env("XDG_CONFIG_HOME", tmp)
        .env("XDG_CACHE_HOME", tmp)
        .env("XDG_DATA_HOME", tmp)
        .env("AGENT_CLI_CREDENTIAL_STORE", "file")
        .env("NODE_COMPILE_CACHE", tmp);
    for (key, value) in [
        ("CLI", path),
        ("TMP", tmp),
        ("SCOPE", &scope),
        ("BIN", &bin),
        ("LINK", &bin.join(tool.bin())),
    ] {
        cmd.arg("-D").arg(format!("{key}={}", value.to_str()?));
    }
    cmd.args(["-p", &profile]);
    match (source, target) {
        (Source::Npm(_), Some(v)) => {
            cmd.arg(bin.join("npm"))
                .args(["install", "--global", "--prefix"])
                .arg(tmp)
                .args([
                    "--registry=https://registry.npmjs.org",
                    "--no-audit",
                    "--no-fund",
                    "--fetch-retries=0",
                ])
                .arg(format!("{}@{v}", tool.package()?));
            if matches!(tool, Pi | Codex) {
                cmd.arg("--ignore-scripts");
            }
        }
        (Source::Native, Some(v)) => {
            cmd.arg(path);
            match tool {
                OpenCode => {
                    cmd.args(["upgrade", v, "--method", "curl"]);
                }
                Cursor | Agy => {
                    cmd.arg("update");
                }
                _ => return None,
            }
        }
        (_, None) => {
            cmd.arg(path).arg("--version");
        }
        _ => return None,
    }
    let mut output = File::create_new(tmp.join("stdout")).ok()?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(output.try_clone().ok()?)
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let limit = Duration::from_secs(if target.is_some() { 600 } else { 6 });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(30)),
            _ => {
                // The unreaped child is the leader of the private group created above.
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.wait();
                return None;
            }
        }
    }
    if let Some(old) = update {
        if let Source::Npm(prefix) = source {
            // npm removes the active binary before downloading. Stage and verify first.
            let relative = Path::new("lib/node_modules").join(tool.package()?);
            let live = prefix.join(&relative);
            let staged = tmp.join(relative);
            let candidate = staged.join(path.strip_prefix(&live).ok()?);
            if tmp.join("bin").join(tool.bin()).canonicalize().ok()? != candidate
                || invoke(tool, &candidate, source, home, None).as_deref() != target
                || crate::admin::cli_path(tool.bin(), &search_dirs()).as_deref()
                    != Some(path)
                || identity(path) != old.identity
            {
                return None;
            }
            publish(&staged, &live, libc::RENAME_SWAP)?;
        } else if tool == Cursor {
            // Cursor's own updater also replaces unrelated shell shims. Run in a clean
            // HOME, then switch just the approved cursor-agent symlink.
            let dest = scope.join("versions").join(target?);
            let staged = tmp.join(dest.strip_prefix(home).ok()?);
            let candidate = staged.join(tool.bin());
            if candidate.canonicalize().ok()? != candidate
                || invoke(tool, &candidate, source, tmp, None).as_deref() != target
                || identity(path) != old.identity
            {
                return None;
            }
            publish(&staged, &dest, libc::RENAME_EXCL)?;
            switch_link(tmp, home, old, &dest.join(tool.bin()))?;
        }
        return Some(String::new());
    }
    output.rewind().ok()?;
    let mut raw = String::new();
    output.take(4096).read_to_string(&mut raw).ok()?;
    version(tool, &raw)
}

fn switch_link(tmp: &Path, home: &Path, old: &Installation, dest: &Path) -> Option<()> {
    let link = home.join(".local/bin").join(old.tool.bin());
    let next = tmp.join("next");
    std::os::unix::fs::symlink(dest, &next).ok()?;
    if link.canonicalize().ok().as_ref() != old.path.as_ref()
        || !link.is_symlink()
        || identity(&link) != old.identity
    {
        return None;
    }
    fs::rename(next, link).ok()
}

// Pin the native build to the same signed release channel used by the version check.
fn install_claude(tmp: &Path, home: &Path, old: &Installation) -> Option<()> {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;
    let goal = old.latest.as_deref()?;
    let url = format!("{CLAUDE_FEED}/{goal}");
    let curl = || {
        let mut cmd = Command::new("/usr/bin/curl");
        cmd.current_dir(tmp).env_clear().args([
            "-q",
            "-fsSL",
            "--proto",
            "=https",
            "--connect-timeout",
            "10",
        ]);
        cmd
    };
    let reply = curl()
        .args(["--max-time", "20", "--max-filesize", "524288"])
        .arg(format!("{url}/manifest.json"))
        .output()
        .ok()?;
    if !reply.status.success() {
        return None;
    }
    let manifest: serde_json::Value = serde_json::from_slice(&reply.stdout).ok()?;
    let info = &manifest["platforms"]["darwin-arm64"];
    if manifest["version"] != goal || info["binary"] != "claude" {
        return None;
    }
    let staged = tmp.join("claude");
    let dest = home.join(".local/share/claude/versions").join(goal);
    let file = if dest.try_exists().ok()? {
        &dest
    } else {
        let status = curl()
            .args([
                "--max-time",
                "480",
                "--max-filesize",
                "536870912",
                "--output",
                "claude",
            ])
            .arg(format!("{url}/darwin-arm64/claude"))
            .status()
            .ok()?;
        if !status.success() {
            return None;
        }
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755)).ok()?;
        &staged
    };
    if !fs::symlink_metadata(file).ok()?.is_file() {
        return None;
    }
    let mut hash = Sha256::new();
    let bytes = std::io::copy(&mut File::open(file).ok()?, &mut hash).ok()?;
    if info["size"] != bytes
        || info["checksum"] != format!("{:x}", hash.finalize())
        || !signed(file, "Q6L2SF6YDW", "com.anthropic.claude-code")
        || invoke(Claude, file, &Source::Native, home, None).as_deref() != Some(goal)
    {
        return None;
    }
    if file == &staged {
        publish(&staged, &dest, libc::RENAME_EXCL)?;
    }
    switch_link(tmp, home, old, &dest)
}

fn publish(from: &Path, to: &Path, flags: u32) -> Option<()> {
    let from = std::ffi::CString::new(from.as_os_str().as_encoded_bytes()).ok()?;
    let to = std::ffi::CString::new(to.as_os_str().as_encoded_bytes()).ok()?;
    // Both paths remain NUL-terminated through this atomic, same-volume operation.
    (unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), flags) } == 0).then_some(())
}

fn identity(path: &Path) -> Option<(u64, u64, i64, i64)> {
    let m = fs::metadata(path).ok()?;
    Some((m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))
}

fn home_dir() -> Option<PathBuf> {
    env::home_dir()?.canonicalize().ok()
}

fn inspect(tool: Tool) -> Installation {
    let path = crate::admin::cli_path(tool.bin(), &search_dirs());
    let home = home_dir();
    let source = path
        .as_ref()
        .and_then(|p| source(tool, p, home.as_deref()?));
    let identity = path.as_deref().and_then(identity);
    let current = source
        .as_ref()
        .and_then(|s| invoke(tool, path.as_ref()?, s, home.as_deref()?, None));
    Installation {
        tool,
        path,
        source,
        identity,
        current,
        latest: None,
    }
}

pub fn scan() -> Vec<Installation> {
    std::thread::scope(|s| {
        let jobs = ALL.map(|tool| s.spawn(move || inspect(tool)));
        jobs.into_iter()
            .map(|j| j.join().expect("CLI inspection failed"))
            .collect()
    })
}

pub fn check_updates(items: &mut [Installation]) {
    std::thread::scope(|s| {
        for item in items {
            s.spawn(move || {
                item.latest = item.source.as_ref().and_then(|s| latest(item.tool, s));
            });
        }
    });
}

pub fn upgrade(old: &Installation) -> &'static str {
    let (Some(path), Some(source), Some(home), Some(goal)) =
        (&old.path, &old.source, home_dir(), &old.latest)
    else {
        return "缺少安装信息，请重新检测。";
    };
    let Ok(lock) = File::open(&home) else {
        return "无法锁定安装目录。";
    };
    if lock.try_lock().is_err() {
        return "另一项升级正在进行，请稍后重新检测。";
    }
    if !old.can_upgrade() || old.identity.is_none() {
        return "没有可确认的升级目标。";
    }
    let Some(current_goal) = latest(old.tool, source) else {
        return "暂时无法核实最新版，请稍后重新检测。";
    };
    let mut current = inspect(old.tool);
    current.latest = Some(current_goal);
    if current != *old {
        return "安装或版本信息已变化，请重新核对。";
    }
    if invoke(old.tool, path, source, &home, Some(old)).is_none() {
        return "升级未确认。请检查网络、权限和实际版本，不会自动重试。";
    }
    let new = inspect(old.tool);
    let same_installation = new.source == old.source
        && match (source, old.tool) {
            (Source::Native, Cursor) => {
                new.path
                    == Some(
                        home.join(".local/share/cursor-agent/versions")
                            .join(goal)
                            .join("cursor-agent"),
                    )
            }
            (Source::Native, Claude) => {
                new.path == Some(home.join(".local/share/claude/versions").join(goal))
            }
            _ => new.path == old.path,
        };
    if same_installation && new.current.as_ref() == Some(goal) {
        "升级完成，已重新启动工具核对版本。"
    } else {
        "尚未验证目标版本，请检查原安装渠道。"
    }
}

pub fn search_dirs() -> Vec<PathBuf> {
    env::var_os("PATH")
        .into_iter()
        .flat_map(|p| env::split_paths(&p).collect::<Vec<_>>())
        .filter(|p| p.is_absolute() && p.as_os_str().len() <= 512 && p.to_str().is_some())
        .take(64)
        .collect()
}

/// Machine-readable snapshot for the desktop app. Paths and sources stay inside this process.
pub fn report(items: &[Installation]) -> serde_json::Value {
    serde_json::Value::Array(
        items
            .iter()
            .filter(|i| i.path.is_some())
            .map(|i| {
                serde_json::json!({
                    "agent": i.tool.id(),
                    "name": i.tool.name(),
                    "current": i.current,
                    "latest": i.latest,
                    "canUpgrade": i.can_upgrade(),
                    "status": i.status(),
                })
            })
            .collect(),
    )
}

/// Fresh scan plus feed lookup, so a click never trusts a stale snapshot.
pub fn scan_with_updates() -> Vec<Installation> {
    let mut items = scan();
    check_updates(&mut items);
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_cli_versions_and_unavailable_feeds() {
        assert_eq!(
            version(Codex, "codex-cli 0.177.4\n").as_deref(),
            Some("0.177.4")
        );
        assert_eq!(
            version(Claude, "2.1.346 (Claude Code)").as_deref(),
            Some("2.1.346")
        );
        assert_eq!(
            version(OpenCode, "opencode v2.4.5").as_deref(),
            Some("2.4.5")
        );
        assert_eq!(version(Pi, "1.10.0").as_deref(), Some("1.10.0"));
        assert_eq!(version(Agy, "1.5.30").as_deref(), Some("1.5.30"));
        assert_eq!(compare(Codex, "0.169.0", "0.177.4"), Some(Ordering::Less));
        assert_eq!(
            compare(Cursor, "2026.11.22-e9042b2", "2026.12.10-bbb5732"),
            Some(Ordering::Less)
        );
        assert!(version(Cursor, "").is_none());
        assert!(version(Codex, "0.177.4\n0.169.0").is_none());
        assert!(source(
            Cursor,
            &env::current_exe().unwrap(),
            &env::home_dir().unwrap()
        )
        .is_none());
    }

    #[test]
    fn report_lists_only_found_tools_without_paths() {
        let found = Installation {
            tool: Codex,
            path: Some(PathBuf::from("/x")),
            source: Some(Source::Native),
            current: version(Codex, "0.1.0"),
            latest: version(Codex, "0.2.0"),
            identity: None,
        };
        let missing = Installation {
            tool: Pi,
            path: None,
            source: None,
            current: None,
            latest: None,
            identity: None,
        };
        let r = report(&[found, missing]);
        assert_eq!(r.as_array().unwrap().len(), 1);
        assert_eq!(r[0]["agent"], "codex");
        assert_eq!(r[0]["canUpgrade"], true);
        assert!(r[0].get("path").is_none());
        assert_eq!(
            ALL.map(Tool::id),
            ["codex", "claude", "pi", "opencode", "cursor", "antigravity"]
        );
    }

    #[test]
    fn unknown_or_mismatched_versions_never_enable_update() {
        let mut i = Installation {
            tool: OpenCode,
            path: Some(env::current_exe().unwrap()),
            source: Some(Source::Native),
            current: version(OpenCode, "opencode v2.4.5"),
            latest: None,
            identity: None,
        };
        assert!(!i.can_upgrade());
        i.latest = version(OpenCode, "2.5.1");
        assert!(i.can_upgrade());
        i.source = Some(Source::ReadOnly);
        assert!(!i.can_upgrade());
        i.source = Some(Source::Native);
        std::mem::swap(&mut i.current, &mut i.latest);
        assert!(!i.can_upgrade());
        i.current = None;
        assert!(!i.can_upgrade());
    }
}
