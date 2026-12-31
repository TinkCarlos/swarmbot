//! Private JSONL control channel from main. Only the PTY stream goes to stdout.
use serde::Deserialize;
use std::{
    collections::VecDeque,
    env,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    num::NonZeroU16,
    os::{
        fd::{AsFd, AsRawFd, FromRawFd},
        unix::{
            fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            process::CommandExt,
        },
    },
    path::PathBuf,
    process::{Child, Command, ExitCode, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const LIMIT: usize = 1024 * 1024;
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Start {
    agent: String,
    workspace: PathBuf,
    identity: String,
    native_id: Option<String>,
    pi_dialog: Option<String>,
    cols: NonZeroU16,
    rows: NonZeroU16,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Frame {
    Input { input: String },
    Resize { cols: NonZeroU16, rows: NonZeroU16 },
    Close { close: bool },
}

fn tool(agent: &str) -> Result<(&'static str, &'static str)> {
    Ok(match agent {
        "pi" => ("pi", "--session"),
        "cursor" => ("cursor-agent", "--resume"),
        "codex" => ("codex", "resume"),
        "claude" => ("claude", "--resume"),
        "opencode" => ("opencode", "--session"),
        "antigravity" => ("agy", "--conversation"),
        _ => return Err("不支持的终端工具".into()),
    })
}

fn shell_binary(agent: &str) -> Option<(&'static str, &'static [&'static str])> {
    match agent {
        "zsh" => Some(("/bin/zsh", &["-l"])),
        "bash" => Some(("/bin/bash", &["-l"])),
        "sh" => Some(("/bin/sh", &[])),
        _ => None,
    }
}

// Main verifies ownership and existence. Never allow paths, partial UUIDs or CLI options.
fn valid_id(agent: &str, id: &str) -> bool {
    if agent == "opencode" {
        return id.strip_prefix("ses_").is_some_and(|s| {
            (1..=128).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        });
    }
    id.len() == 36 && uuid::Uuid::parse_str(id).is_ok_and(|u| !u.is_nil())
}

fn directory(path: &std::path::Path, identity: &str) -> Result<File> {
    if !path.is_absolute() || path.canonicalize()? != path {
        return Err("工作区必须为规范绝对目录".into());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?;
    let m = file.metadata()?;
    if identity != format!("{}:{}", m.dev(), m.ino()) {
        return Err("工作区身份已变化".into());
    }
    Ok(file)
}

fn command(start: &Start) -> Result<Command> {
    let home = PathBuf::from(env::var_os("HOME").ok_or("缺少 HOME")?);
    if !home.is_absolute() {
        return Err("HOME 必须为绝对路径".into());
    }
    // Resolve before fchdir. Relative PATH elements could select a project executable.
    let mut dirs: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .collect();
    dirs.extend([
        home.join(".local/bin"),
        home.join(".opencode/bin"),
        home.join(".local/share/fnm/aliases/default/bin"),
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
        "/usr/bin".into(),
        "/bin".into(),
    ]);
    if let Some(name) = start.pi_dialog.as_deref() {
        if start.agent != "pi"
            || (name == "tree") != start.native_id.is_some()
            || !matches!(
                name,
                "login" | "logout" | "settings" | "scoped-models" | "tree" | "resume" | "trust"
            )
        {
            return Err("无效的 Pi 交互命令".into());
        }
    }
    if let Some((shell_path, args)) = shell_binary(&start.agent) {
        if start.native_id.is_some() {
            return Err("Shell 终端不支持原生会话 ID".into());
        }
        let binary = PathBuf::from(shell_path);
        if !binary
            .metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        {
            return Err(format!("找不到可执行 Shell {shell_path}").into());
        }
        let mut cmd = Command::new(binary);
        cmd.args(args)
            .env_clear()
            .env("HOME", home)
            .env("PATH", env::join_paths(dirs)?)
            .env("SHELL", shell_path)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env(
                "LANG",
                env::var_os("LANG")
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| "en_US.UTF-8".into()),
            );
        for key in [
            "USER",
            "LOGNAME",
            "TMPDIR",
            "LC_ALL",
            "LC_CTYPE",
            "SSH_AUTH_SOCK",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
        ] {
            if let Some(value) = env::var_os(key).filter(|v| !v.is_empty()) {
                cmd.env(key, value);
            }
        }
        return Ok(cmd);
    }
    let (name, resume) = tool(&start.agent)?;
    if start
        .native_id
        .as_ref()
        .is_some_and(|id| !valid_id(&start.agent, id))
    {
        return Err("无效的原生会话 ID".into());
    }
    let binary = dirs
        .iter()
        .map(|d| d.join(name))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .ok_or_else(|| format!("找不到可执行工具 {name}"))?;
    let mut cmd = Command::new(binary);
    cmd.env_clear()
        .env("HOME", home)
        .env("PATH", env::join_paths(dirs)?)
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("LANG", "en_US.UTF-8");
    for key in [
        "USER",
        "LOGNAME",
        "TMPDIR",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
    ] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    let storage: &[&str] = match start.agent.as_str() {
        "pi" => &["PI_CODING_AGENT_DIR", "PI_CODING_AGENT_SESSION_DIR"],
        "codex" => &["CODEX_HOME"],
        "claude" => &["CLAUDE_CONFIG_DIR"],
        "cursor" => &["CURSOR_CONFIG_DIR"],
        "opencode" => &["OPENCODE_DB"],
        _ => &[],
    };
    configure_storage(&mut cmd, storage, env::vars_os());
    if let Some(name) = &start.pi_dialog {
        // Only the packaged controller may submit a command. Never feed chat text to a PTY.
        let controller = env::current_exe()?.with_file_name("pi-dialog.mjs");
        if !controller.symlink_metadata()?.is_file() {
            return Err("Pi 交互组件不可用".into());
        }
        if start.native_id.is_none() {
            cmd.arg("--no-session");
        }
        cmd.args([
            "--offline",
            "--no-tools",
            "--no-mcp",
            "--no-approve",
            "--no-extensions",
            "--no-skills",
            "--no-context-files",
            "--no-prompt-templates",
            "--tui-mode",
            "fullscreen",
            "-e",
        ])
        .arg(controller)
        .env("SWARM_PI_DIALOG", name);
    }
    if let Some(id) = &start.native_id {
        cmd.args([resume, id]);
    }
    Ok(cmd)
}

// Match the history reader's data root without passing provider credentials or shell settings.
fn configure_storage(
    cmd: &mut Command,
    keys: &[&str],
    inherited: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) {
    for (key, value) in inherited {
        if key.to_str().is_some_and(|key| keys.contains(&key)) && !value.is_empty() {
            cmd.env(key, value);
        }
    }
}

fn check(rc: libc::c_int) -> io::Result<()> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn size(cols: NonZeroU16, rows: NonZeroU16) -> libc::winsize {
    libc::winsize {
        ws_col: cols.get(),
        ws_row: rows.get(),
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

fn pty(mut dimensions: libc::winsize) -> io::Result<(File, File)> {
    let (mut m, mut s) = (-1, -1);
    // openpty transfers both descriptors on success. Take ownership before any fallible setup.
    unsafe {
        check(libc::openpty(
            &mut m,
            &mut s,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut dimensions,
        ))?;
        let pair = (File::from_raw_fd(m), File::from_raw_fd(s));
        for fd in [m, s] {
            check(libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC))?;
        }
        check(libc::fcntl(m, libc::F_SETFL, libc::O_NONBLOCK))?;
        Ok(pair)
    }
}

struct Terminal {
    master: File,
    child: Child,
}

impl Terminal {
    fn spawn(start: Start) -> Result<Self> {
        let cmd = command(&start)?;
        let dir = directory(&start.workspace, &start.identity)?;
        Self::launch(cmd, dir, size(start.cols, start.rows))
    }

    fn launch(mut cmd: Command, dir: File, dimensions: libc::winsize) -> Result<Self> {
        let fd = dir.as_raw_fd();
        let (master, slave) = pty(dimensions)?;
        cmd.stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        // stdio is already duplicated in the child. Only async-signal-safe calls before exec.
        unsafe {
            cmd.pre_exec(move || {
                check(libc::setsid())?;
                check(libc::ioctl(0, libc::TIOCSCTTY.into(), 0))?;
                check(libc::fchdir(fd))
            });
        }
        let child = cmd.spawn()?;
        Ok(Self { master, child })
    }

    fn resize(&self, dimensions: libc::winsize) -> io::Result<()> {
        unsafe {
            check(libc::ioctl(
                self.master.as_raw_fd(),
                libc::TIOCSWINSZ,
                &dimensions,
            ))
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let group = -(self.child.id() as libc::pid_t);
        for signal in [libc::SIGHUP, libc::SIGTERM, libc::SIGKILL] {
            let _ = self.child.try_wait();
            if unsafe { libc::kill(group, signal) } < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::ESRCH) {
                    break;
                }
                eprintln!("终端进程组清理失败: {err}");
            }
            if signal != libc::SIGKILL {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        if let Err(err) = self.child.wait() {
            eprintln!("终端回收失败: {err}");
        }
    }
}

fn watch(fd: i32, events: i16) -> libc::pollfd {
    libc::pollfd {
        fd,
        events,
        revents: 0,
    }
}

fn write_pending(file: &mut File, queue: &mut VecDeque<u8>) -> io::Result<()> {
    match file.write(queue.as_slices().0) {
        Ok(0) => Err(io::ErrorKind::WriteZero.into()),
        Ok(n) => {
            queue.drain(..n);
            Ok(())
        }
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
            ) =>
        {
            Ok(())
        }
        Err(e) => Err(e),
    }
}

fn run() -> Result<ExitCode> {
    for sig in [libc::SIGHUP, libc::SIGINT, libc::SIGTERM] {
        if unsafe { libc::signal(sig, stop as *const () as libc::sighandler_t) } == libc::SIG_ERR {
            return Err(io::Error::last_os_error().into());
        }
    }
    let stdin = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let stdout = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    pump(stdin, stdout, None)
}

fn pump(mut stdin: File, mut stdout: File, mut terminal: Option<Terminal>) -> Result<ExitCode> {
    // Electron owns the other end of this pipe/socket. A blocking large write could
    // otherwise prevent processing close or EOF after poll reports a little space.
    let meta = stdout.metadata()?;
    if meta.file_type().is_fifo() || meta.file_type().is_socket() {
        unsafe {
            let fd = stdout.as_raw_fd();
            let flags = libc::fcntl(fd, libc::F_GETFL);
            check(flags)?;
            check(libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK))?;
        }
    }
    let mut line = Vec::new();
    let mut input = VecDeque::new();
    let mut output = VecDeque::new();
    let mut buf = [0; 16384];
    let mut ended = None;
    let mut eof = false;

    // Keep control frames responsive even when either end stops consuming bytes.
    while !STOP.load(Ordering::Relaxed) {
        let mut events = if output.len() < LIMIT {
            libc::POLLIN
        } else {
            0
        };
        if !input.is_empty() {
            events |= libc::POLLOUT;
        }
        let mut fds = [
            // Backpressure must reach the parent instead of terminating a busy terminal.
            watch(
                stdin.as_raw_fd(),
                if input.len() < LIMIT / 2 {
                    libc::POLLIN
                } else {
                    0
                },
            ),
            watch(
                if events == 0 || eof {
                    -1
                } else {
                    terminal.as_ref().map_or(-1, |t| t.master.as_raw_fd())
                },
                events,
            ),
            watch(
                stdout.as_raw_fd(),
                if output.is_empty() { 0 } else { libc::POLLOUT },
            ),
        ];
        if let Err(e) = check(unsafe { libc::poll(fds.as_mut_ptr(), 3, 50) }) {
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e.into());
        }
        if fds[0].revents != 0 {
            let n = match stdin.read(&mut buf) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            };
            if n == 0 {
                if terminal.is_none() {
                    return Err("缺少启动帧".into());
                }
                break;
            }
            for part in buf[..n].split_inclusive(|b| *b == b'\n') {
                line.extend_from_slice(part);
                if line.len() > LIMIT / 4 {
                    return Err("终端帧过长".into());
                }
                if !line.ends_with(b"\n") {
                    continue;
                }
                if let Some(t) = &terminal {
                    match serde_json::from_slice(&line)? {
                        Frame::Close { close: true } => return Ok(ExitCode::SUCCESS),
                        Frame::Close { close: false } => return Err("关闭帧无效".into()),
                        Frame::Resize { cols, rows } => t.resize(size(cols, rows))?,
                        Frame::Input { input: bytes } => {
                            if input.len() + bytes.len() > LIMIT {
                                return Err("终端输入积压".into());
                            }
                            input.extend(bytes.bytes());
                        }
                    }
                } else {
                    terminal = Some(Terminal::spawn(serde_json::from_slice(&line)?)?);
                }
                line.clear();
            }
        }
        if fds[2].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            break;
        }
        if fds[2].revents & libc::POLLOUT != 0 {
            write_pending(&mut stdout, &mut output)?;
        }
        let Some(t) = terminal.as_mut() else { continue };
        if fds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
            match t.master.read(&mut buf) {
                Ok(0) => eof = true,
                Ok(n) => output.extend(&buf[..n]),
                Err(e) if e.raw_os_error() == Some(libc::EIO) => eof = true,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    // Read again after the next readiness notification.
                }
                Err(e) => return Err(e.into()),
            }
        }
        if !eof && fds[1].revents & libc::POLLOUT != 0 {
            write_pending(&mut t.master, &mut input)?;
        }
        if let Some(status) = t.child.try_wait()? {
            let elapsed = ended.get_or_insert_with(Instant::now).elapsed();
            if (output.is_empty()
                && (eof || (elapsed >= Duration::from_millis(50) && fds[1].revents == 0)))
                || elapsed > Duration::from_secs(1)
            {
                if !output.is_empty() {
                    return Err("终端输出排空超时".into());
                }
                if !status.success() {
                    return Err(format!("终端工具退出: {status}").into());
                }
                break;
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    run().unwrap_or_else(|e| {
        eprintln!("swarm-terminal: {e}");
        ExitCode::FAILURE
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::{fd::OwnedFd, unix::net::UnixStream};

    #[test]
    fn binds_only_the_authorized_directory() -> Result<()> {
        let cwd = env::current_dir()?.canonicalize()?;
        let m = cwd.metadata()?;
        let id = format!("{}:{}", m.dev(), m.ino());
        let dir = directory(&cwd, &id)?;
        assert_eq!(dir.metadata()?.ino(), m.ino());
        assert!(directory(&cwd.join("src"), &id).is_err());
        assert!(directory(std::path::Path::new("."), &id).is_err());
        Ok(())
    }

    #[test]
    fn executable_paths_and_flags_are_never_ids() -> Result<()> {
        for agent in ["pi", "cursor", "codex", "claude", "opencode", "antigravity"] {
            let (program, flag) = tool(agent)?;
            assert!(!valid_id(agent, flag));
            assert!(!valid_id(agent, program));
            assert!(!valid_id(agent, env::current_exe()?.to_str().unwrap()));
        }
        Ok(())
    }

    #[test]
    fn native_resume_keeps_the_selected_store_only() -> Result<()> {
        let store = env::temp_dir().canonicalize()?;
        let mut cmd = Command::new(tool("codex")?.0);
        configure_storage(
            &mut cmd,
            &["CODEX_HOME"],
            [
                ("CODEX_HOME".into(), store.clone().into_os_string()),
                ("CLAUDE_CONFIG_DIR".into(), store.clone().into_os_string()),
                ("OPENAI_API_KEY".into(), store.clone().into_os_string()),
            ],
        );
        assert_eq!(
            cmd.get_envs().collect::<Vec<_>>(),
            vec![(std::ffi::OsStr::new("CODEX_HOME"), Some(store.as_os_str()))]
        );
        Ok(())
    }

    #[test]
    fn shell_commands_use_fixed_system_paths_and_reject_native_id() -> Result<()> {
        let cwd = env::current_dir()?.canonicalize()?;
        let m = cwd.metadata()?;
        let identity = format!("{}:{}", m.dev(), m.ino());
        for (shell, expected_bin) in [
            ("zsh", "/bin/zsh"),
            ("bash", "/bin/bash"),
            ("sh", "/bin/sh"),
        ] {
            let start = Start {
                agent: shell.into(),
                workspace: cwd.clone(),
                identity: identity.clone(),
                native_id: None,
                pi_dialog: None,
                cols: 80.try_into()?,
                rows: 24.try_into()?,
            };
            let cmd = command(&start)?;
            assert_eq!(cmd.get_program(), std::ffi::OsStr::new(expected_bin));
            assert!(cmd
                .get_envs()
                .any(|(k, v)| k == "SHELL" && v == Some(std::ffi::OsStr::new(expected_bin))));

            let rejected = Start {
                native_id: Some("00000000-0000-4000-8000-000000000001".into()),
                ..start
            };
            assert!(command(&rejected).is_err());
        }
        Ok(())
    }

    #[test]
    fn shell_pty_runs_in_bound_directory_and_exits() -> Result<()> {
        let cwd = env::current_dir()?.canonicalize()?;
        let m = cwd.metadata()?;
        let start = Start {
            agent: "sh".into(),
            workspace: cwd.clone(),
            identity: format!("{}:{}", m.dev(), m.ino()),
            native_id: None,
            pi_dialog: None,
            cols: 80.try_into()?,
            rows: 24.try_into()?,
        };
        let t = Terminal::spawn(start)?;
        let (control, mut peer) = UnixStream::pair()?;
        let (sink, mut reader) = UnixStream::pair()?;
        control.set_write_timeout(Some(Duration::from_secs(2)))?;
        peer.set_write_timeout(Some(Duration::from_secs(2)))?;
        reader.set_read_timeout(Some(Duration::from_secs(5)))?;
        let handle = std::thread::spawn(move || {
            pump(
                File::from(OwnedFd::from(control)),
                File::from(OwnedFd::from(sink)),
                Some(t),
            )
            .map_err(|e| e.to_string())
        });
        peer.write_all(b"{\"input\":\"pwd\\nexit\\n\"}\n")?;
        let mut output = Vec::new();
        reader.read_to_end(&mut output)?;
        assert_eq!(handle.join().unwrap()?, ExitCode::SUCCESS);
        let text = String::from_utf8_lossy(&output);
        assert!(
            text.contains(cwd.to_str().unwrap()),
            "expected cwd in PTY output: {text:?}"
        );
        Ok(())
    }

    #[test]
    fn pty_size_and_slash_input_round_trip() -> Result<()> {
        let (mut master, mut slave) = pty(size(80.try_into()?, 24.try_into()?))?;
        let mut actual = std::mem::MaybeUninit::<libc::winsize>::uninit();
        for (cols, rows) in [(80u16, 24u16), (120, 40)] {
            unsafe {
                check(libc::ioctl(
                    master.as_raw_fd(),
                    libc::TIOCSWINSZ,
                    &size(cols.try_into()?, rows.try_into()?),
                ))?;
                check(libc::ioctl(
                    slave.as_raw_fd(),
                    libc::TIOCGWINSZ,
                    actual.as_mut_ptr(),
                ))?;
                let read = actual.assume_init();
                assert_eq!((read.ws_col, read.ws_row), (cols, rows));
            }
        }
        // Exercise the requested slash on the terminal line discipline only, never a model.
        let mut input = VecDeque::from(*b"/\n");
        write_pending(&mut master, &mut input)?;
        assert!(input.is_empty());
        let mut ready = watch(slave.as_raw_fd(), libc::POLLIN);
        assert_eq!(unsafe { libc::poll(&mut ready, 1, 1000) }, 1);
        let mut bytes = [0; 2];
        assert_eq!(slave.read(&mut bytes)?, 2);
        assert_eq!(&bytes, b"/\n");
        Ok(())
    }

    fn installed_help() -> Result<Terminal> {
        let cwd = env::current_dir()?.canonicalize()?;
        let m = cwd.metadata()?;
        let start = Start {
            agent: "antigravity".into(),
            workspace: cwd,
            identity: format!("{}:{}", m.dev(), m.ino()),
            native_id: None,
            pi_dialog: None,
            cols: 100.try_into()?,
            rows: 30.try_into()?,
        };
        let mut cmd = command(&start)?;
        assert_eq!(cmd.get_args().len(), 0);
        cmd.arg("--help");
        Terminal::launch(
            cmd,
            directory(&start.workspace, &start.identity)?,
            size(start.cols, start.rows),
        )
    }

    #[test]
    #[ignore = "requires locally installed agy"]
    fn control_eof_reaps_tool_group() -> Result<()> {
        let (control, peer) = UnixStream::pair()?;
        let (sink, _reader) = UnixStream::pair()?;
        let t = installed_help()?;
        let pid = t.child.id() as libc::pid_t;
        assert_eq!(unsafe { libc::getpgid(pid) }, pid);
        assert_eq!(unsafe { libc::tcgetpgrp(t.master.as_raw_fd()) }, pid);
        drop(peer);
        assert_eq!(
            pump(
                File::from(OwnedFd::from(control)),
                File::from(OwnedFd::from(sink)),
                Some(t)
            )?,
            ExitCode::SUCCESS
        );
        assert_eq!(unsafe { libc::kill(-pid, 0) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
        Ok(())
    }

    #[test]
    #[ignore = "requires locally installed agy"]
    fn installed_help_runs_on_controlling_tty() -> Result<()> {
        let t = installed_help()?;
        let (control, peer) = UnixStream::pair()?;
        let (sink, mut reader) = UnixStream::pair()?;
        let handle = std::thread::spawn(move || {
            pump(
                File::from(OwnedFd::from(control)),
                File::from(OwnedFd::from(sink)),
                Some(t),
            )
            .map_err(|e| e.to_string())
        });
        reader.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut output = Vec::new();
        let read = reader.read_to_end(&mut output);
        drop(peer);
        assert_eq!(handle.join().unwrap()?, ExitCode::SUCCESS);
        read?;
        assert!(String::from_utf8_lossy(&output).contains("--conversation"));
        Ok(())
    }
}
