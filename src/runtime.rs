use crate::os_proc::{self, ProcIdentity};
use crate::protocol::{
    constant_time_eq_hex, handshake_mac, read_frame, read_frame_opt, write_frame, CreateGroupReq,
    DrainReceipt, ErrorBody, HandshakeClient, HandshakeServer, HandshakeVerify, ListGroupsReq,
    ProcessIdentityRecord, ReadSnapshotReq, RequestEnvelope, RequestEnvelopeV2, RunReceipt,
    ShutdownReq, StopTurnReq, SubmitTurnReq,
};
use crate::storage::recovery::{ReadFailureReportsReq, ReplaceRunReq, RECOVERABLE_REASON};
use crate::storage::{self, ApiError, ApiResult, AuditEntry, ClaimedRun, MutationSource, Storage};
use crate::{now_ms, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES, PROTOCOL_VERSION, PROTOCOL_VERSION_V2};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

#[path = "offline.rs"]
pub(crate) mod offline;
mod review;

static PERSONAL: Mutex<()> = Mutex::new(());
static SHUTDOWN_GATE: Mutex<()> = Mutex::new(());
static V2_DAEMONS: OnceLock<Mutex<HashMap<PathBuf, [u8; 32]>>> = OnceLock::new();

struct V2RegistryGuard(PathBuf);

impl Drop for V2RegistryGuard {
    fn drop(&mut self) {
        if let Some(map) = V2_DAEMONS.get() {
            if let Ok(mut guard) = map.lock() {
                guard.remove(&self.0);
            }
        }
    }
}
// Legacy Delivery and runtime artifact publication share this queue; Stop never needs it.
static PUBLISH: Mutex<()> = Mutex::new(());
const RECOVERY_STUB_PAYLOAD: &str = "\"offline-recoverable-failure\"";
const RECOVERY_STUB_MARKER: &str = "fixture-recoverable-failure";
const WAIT_SHORT: Duration = Duration::from_secs(5);
const WAIT_CONTROL: Duration = Duration::from_secs(30);
const UDS_IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONCURRENT_UDS_CONNS: usize = 64;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct V2Config {
    pub handshake_secret: [u8; 32],
    pub node: Option<PathBuf>,
    pub worker: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct RuntimeConfig {
    pub allow_offline_stub: bool,
    pub offline_hold_until_finish: bool,
    pub offline_fault: Option<OfflineFaultMode>,
    pub parent_pid: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfflineFaultMode {
    QueuedBeforeClaim,
    BeforePermit,
    AfterStartAck,
    LostStartAck,
    LostFinalReceipt,
    BeforePublish,
    AfterPublish,
    SiblingsHoldBot(String),
    RecoverableMember(Vec<String>),
}

impl OfflineFaultMode {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "queued" => Ok(Self::QueuedBeforeClaim),
            "before" => Ok(Self::BeforePermit),
            "after" => Ok(Self::AfterStartAck),
            "lost-start" => Ok(Self::LostStartAck),
            "lost-final" => Ok(Self::LostFinalReceipt),
            "before-publish" => Ok(Self::BeforePublish),
            "after-publish" => Ok(Self::AfterPublish),
            other => {
                if let Some(bot) = other.strip_prefix("siblings-hold-bot:") {
                    if !bot.is_empty() {
                        return Ok(Self::SiblingsHoldBot(bot.to_owned()));
                    }
                }
                if let Some(raw_ids) = other.strip_prefix("recoverable-member:") {
                    let ids: Vec<_> = raw_ids.split(',').map(str::to_owned).collect();
                    if ids.iter().all(|id| !id.is_empty() && id.trim() == id) {
                        return Ok(Self::RecoverableMember(ids));
                    }
                }
                Err(format!("unknown offline fault mode: {other}"))
            }
        }
    }
}

struct SupervisorHandle {
    dispatch_id: String,
    bot_id: String,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    stop_sent: Arc<AtomicBool>,
}

impl SupervisorHandle {
    fn send_stop_once(&self) -> bool {
        if let Ok(mut guard) = self.stdin.lock() {
            if self.stop_sent.swap(true, Ordering::SeqCst) {
                return true;
            }
            if let Some(ref mut pipe) = *guard {
                if writeln!(pipe, "STOP").is_ok() && pipe.flush().is_ok() {
                    return true;
                }
            }
        }
        false
    }

    fn send_finish_if_allowed(&self, gate: &Mutex<TurnGate>, work: &str) -> bool {
        let g = gate.lock().expect("turn gate poisoned");
        if g.stopping {
            return false;
        }
        if let Ok(mut guard) = self.stdin.lock() {
            if self.stop_sent.load(Ordering::SeqCst) {
                return false;
            }
            if let Some(ref mut pipe) = *guard {
                return writeln!(pipe, "FINISH {work}").is_ok() && pipe.flush().is_ok();
            }
        }
        false
    }

    fn close_stdin(&self) {
        if let Ok(mut guard) = self.stdin.lock() {
            guard.take();
        }
    }
}

#[derive(Default)]
struct TurnGate {
    files: crate::workspace::RootFence,
    group_id: Option<String>,
    cancel_epoch: i64,
    stopping: bool,
    stop_id: Option<String>,
    supervisors: HashMap<String, Arc<SupervisorHandle>>,
}

struct DaemonState {
    data_dir: PathBuf,
    sock_dir: PathBuf,
    actor_id: String,
    boot_id: String,
    config: RuntimeConfig,
    v2_secret: Option<[u8; 32]>,
    changes: storage::history::Changes,
    storage: Arc<Mutex<Storage>>,
    workbench: Arc<crate::workbench::Coordinator>,
    gates: Mutex<HashMap<String, Arc<Mutex<TurnGate>>>>,
    active_workers: AtomicUsize,
    active_conns: AtomicUsize,
    shutdown: AtomicBool,
}

impl DaemonState {
    fn gate_for(&self, turn_id: &str) -> Arc<Mutex<TurnGate>> {
        let mut map = self.gates.lock().expect("gates mutex poisoned");
        map.entry(turn_id.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(TurnGate::default())))
            .clone()
    }

    fn prune_gate(&self, turn_id: &str, require_not_stopping: bool) {
        let mut map = self.gates.lock().expect("gates mutex poisoned");
        let removable = map.get(turn_id).is_some_and(|g| {
            // A sibling may already hold this gate without having registered its supervisor.
            Arc::strong_count(g) <= 2
                && g.try_lock().is_ok_and(|locked| {
                    locked.supervisors.is_empty() && (!require_not_stopping || !locked.stopping)
                })
        });
        if removable {
            map.remove(turn_id);
        }
    }

    fn fault_dir(&self) -> PathBuf {
        self.data_dir.join("fault")
    }
}

struct WorkerGuard {
    state: Arc<DaemonState>,
}

impl WorkerGuard {
    fn enter(state: Arc<DaemonState>) -> Self {
        state.active_workers.fetch_add(1, Ordering::SeqCst);
        Self { state }
    }

    /// Refuses new work once Shutdown has been accepted; pairs with the same lock in Shutdown.
    fn enter_unless_shutdown(state: Arc<DaemonState>) -> Option<Self> {
        let _gate = SHUTDOWN_GATE.lock().expect("shutdown gate poisoned");
        (!state.shutdown.load(Ordering::SeqCst)).then(|| Self::enter(state))
    }
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.state.active_workers.fetch_sub(1, Ordering::SeqCst);
    }
}

struct ConnGuard {
    state: Arc<DaemonState>,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.state.active_conns.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn atomic_write_line(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_name = OsString::from(path.as_os_str());
    tmp_name.push(format!(".tmp.{}.{seq}", std::process::id()));
    let tmp = PathBuf::from(tmp_name);
    let write_res = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)?;
        writeln!(file, "{text}")?;
        file.sync_all()?;
        os_proc::set_mode(&tmp, 0o600)?;
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_res
}

fn clean_child_command(exe: &Path, run_dir: &Path) -> io::Result<Command> {
    let home = run_dir.join("home");
    let tmp = run_dir.join("tmp");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&tmp)?;
    let _ = os_proc::set_mode(&home, 0o700);
    let _ = os_proc::set_mode(&tmp, 0o700);
    let mut cmd = Command::new(exe);
    cmd.current_dir(run_dir)
        .env_clear()
        .env("HOME", &home)
        .env("TMPDIR", &tmp)
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8")
        .env("LC_ALL", "en_US.UTF-8");
    Ok(cmd)
}

// Install before publishing readiness and before reading any submitted text.
#[cfg(target_os = "macos")]
fn confine_worker(run_dir: &Path) -> io::Result<()> {
    use std::ffi::{c_char, CString};
    #[link(name = "sandbox")]
    unsafe extern "C" {
        fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> i32;
        fn sandbox_free_error(error: *mut c_char);
    }
    let path = run_dir.canonicalize()?;
    let name = path
        .to_str()
        .filter(|s| !s.chars().any(char::is_control))
        .ok_or_else(|| io::Error::other("invalid worker path"))?;
    let quoted = serde_json::to_string(name)?;
    let profile = CString::new(format!("(version 1)(deny default)(allow file-read* file-write* (subpath {quoted}))(allow signal (target children))"))?;
    let mut error = std::ptr::null_mut();
    // The profile lives through the call. The framework owns the returned diagnostic.
    let rc = unsafe { sandbox_init(profile.as_ptr(), 0, &mut error) };
    if !error.is_null() {
        unsafe { sandbox_free_error(error) };
    }
    if rc != 0 {
        return Err(io::Error::other("Seatbelt initialization failed"));
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn confine_worker(_: &Path) -> io::Result<()> {
    Err(io::Error::other("Seatbelt unavailable"))
}

/// Internal offline-stub grandchild process that deliberately ignores SIGTERM.
pub fn run_internal_stub_leaf(run_dir: &Path) -> io::Result<()> {
    os_proc::ignore_sigterm();
    let me = os_proc::own_identity()?;
    confine_worker(run_dir)?;
    atomic_write_line(&run_dir.join("leaf.id"), &me.encode())?;
    thread::sleep(Duration::from_secs(40));
    Err(io::Error::other("offline stub leaf TTL expired"))
}

/// Internal offline-stub worker process in its own PGID that spawns a SIGTERM-ignoring leaf.
pub fn run_internal_stub_worker(run_dir: &Path) -> io::Result<()> {
    os_proc::ignore_sigterm();
    let exe = env::current_exe()?;
    let mut leaf = clean_child_command(&exe, run_dir)?
        .arg("internal-stub-leaf")
        .arg(run_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let leaf_mark = run_dir.join("leaf.id");
    let res = (|| -> io::Result<()> {
        os_proc::wait_until(|| leaf_mark.exists(), WAIT_SHORT, "stub leaf identity")?;
        let me = os_proc::own_identity()?;
        confine_worker(run_dir)?;
        atomic_write_line(&run_dir.join("job.id"), &me.encode())?;
        os_proc::wait_until(
            || run_dir.join("finish").exists(),
            Duration::from_secs(35),
            "stub finish signal",
        )?;
        Ok(())
    })();
    let _ = leaf.kill();
    let _ = leaf.wait();
    res?;
    let input = run_dir.join("finish");
    let raw = fs::read_to_string(&input)?;
    fs::remove_file(&input)?;
    if raw.trim() == RECOVERY_STUB_PAYLOAD {
        atomic_write_line(&run_dir.join(RECOVERY_STUB_MARKER), RECOVERABLE_REASON)?;
        return Err(io::Error::other(RECOVERABLE_REASON));
    }
    let work: offline::Work = serde_json::from_str(&raw).map_err(io::Error::other)?;
    let result = work.run().map_err(io::Error::other)?;
    atomic_write_line(&run_dir.join("fixture-output"), &result)
}

/// Lightweight same-package supervisor subprocess.
/// Never opens SQLite; waits for pipe PERMIT before spawning worker, drains tree on STOP or owner EOF.
pub fn run_internal_supervisor(run_dir: &Path) -> io::Result<()> {
    storage::validate_data_dir(&run_dir.join("guard.id"))
        .map_err(|e| io::Error::other(e.to_string()))?;
    let binary = env::var_os("SWARMBOT_SIGNED_CODEX");
    let guard_id = os_proc::own_identity()?;
    let boot = os_proc::boot_id()?;
    atomic_write_line(&run_dir.join("guard.id"), &guard_id.encode())?;

    let (tx, rx) = mpsc::channel::<String>();
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(s) = line else {
                break;
            };
            if tx.send(s).is_err() {
                break;
            }
        }
    });

    let write_witness = |kind: &str, reason: &str| {
        atomic_write_line(
            &run_dir.join("cleanup-witness"),
            &format!("{kind} {reason} {} {} {boot}", guard_id.pid, guard_id.stamp),
        )
    };

    match rx.recv_timeout(WAIT_CONTROL).as_deref() {
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            write_witness("never_started", "owner_eof")?;
            return Ok(());
        }
        Ok("STOP") => {
            write_witness("never_started", "stop")?;
            println!("DRAIN never_started");
            let _ = io::stdout().flush();
            return Ok(());
        }
        Ok("PERMIT") => {}
        other => {
            return Err(io::Error::other(format!(
                "invalid initial supervisor control: {other:?}"
            )));
        }
    }

    let exe = env::current_exe()?;
    let mut command = clean_child_command(&exe, run_dir)?;
    if let Some(path) = &binary {
        command
            .arg("internal-agent")
            .arg(run_dir)
            .arg(path)
            .stdin(Stdio::piped());
    } else {
        command
            .arg("internal-stub-worker")
            .arg(run_dir)
            .stdin(Stdio::null());
    }
    let mut child = command
        .process_group(0)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    let observed = (|| -> io::Result<(ProcIdentity, ProcIdentity)> {
        os_proc::wait_until(
            || run_dir.join("job.id").exists() && run_dir.join("leaf.id").exists(),
            WAIT_SHORT,
            "stub descendants",
        )?;
        let job = ProcIdentity::decode(&fs::read_to_string(run_dir.join("job.id"))?)?;
        let leaf = ProcIdentity::decode(&fs::read_to_string(run_dir.join("leaf.id"))?)?;
        if job.pid != child.id() as i32
            || job.ppid != guard_id.pid
            || job.pgid != job.pid
            || leaf.ppid != job.pid
            || leaf.pgid != job.pgid
            || os_proc::identity(job.pid) != Some(job.clone())
            || os_proc::identity(leaf.pid) != Some(leaf.clone())
        {
            return Err(io::Error::other("unproven stub descendant ancestry"));
        }
        Ok((job, leaf))
    })();
    let (job, leaf) = match observed {
        Ok(pair) => pair,
        Err(err) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
    };

    let ready_ok = writeln!(
        io::stdout(),
        "READY {} {} {} {}",
        job.pid,
        job.stamp,
        leaf.pid,
        leaf.stamp
    )
    .and_then(|_| io::stdout().flush())
    .is_ok();

    let next = if ready_ok {
        rx.recv_timeout(WAIT_CONTROL)
    } else {
        Err(mpsc::RecvTimeoutError::Disconnected)
    };
    match next.as_deref() {
        Ok("STOP") => {
            os_proc::drain_verified_tree(&mut child, &job, &leaf)?;
            write_witness("tree_exited", "stop")?;
            println!("DRAIN tree_exited");
            let _ = io::stdout().flush();
        }
        Ok(line) if line.starts_with("FINISH ") => {
            if binary.is_some() {
                // The worker owns the only CLI child. Continue listening for Stop and daemon EOF during inference.
                let sent = child
                    .stdin
                    .take()
                    .is_some_and(|mut p| p.write_all(&line.as_bytes()[7..]).is_ok());
                let deadline = std::time::Instant::now() + Duration::from_secs(180);
                loop {
                    if let Some(status) = child.try_wait()? {
                        os_proc::confirm_gone(&job, &leaf)?;
                        write_witness("tree_exited", "normal_exit")?;
                        println!(
                            "FINAL {}",
                            if status.success() {
                                "completed"
                            } else {
                                "failed"
                            }
                        );
                        return Ok(());
                    }
                    let control = rx.recv_timeout(Duration::from_millis(25));
                    if matches!(control, Err(mpsc::RecvTimeoutError::Timeout))
                        && sent
                        && std::time::Instant::now() < deadline
                    {
                        continue;
                    }
                    os_proc::drain_verified_tree(&mut child, &job, &leaf)?;
                    match control.as_deref() {
                        Ok("STOP") => {
                            write_witness("tree_exited", "stop")?;
                            println!("DRAIN tree_exited");
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            write_witness("tree_exited", "owner_eof")?
                        }
                        _ => {
                            write_witness("tree_exited", "normal_exit")?;
                            // Keep the precise error the worker already recorded.
                            if !run_dir.join("agent-error").exists() {
                                atomic_write_line(&run_dir.join("agent-error"), "AGENT_TIMEOUT")?;
                            }
                            println!("FINAL failed");
                        }
                    }
                    return Ok(());
                }
            }
            if let Err(err) = atomic_write_line(&run_dir.join("finish"), &line[7..]) {
                os_proc::drain_verified_tree(&mut child, &job, &leaf)?;
                write_witness("tree_exited", "supervisor_error")?;
                return Err(err);
            }
            let status = child.wait()?;
            os_proc::confirm_gone(&job, &leaf)?;
            write_witness("tree_exited", "normal_exit")?;
            println!(
                "FINAL {}",
                if status.success() {
                    "completed"
                } else {
                    "failed"
                }
            );
            let _ = io::stdout().flush();
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            os_proc::drain_verified_tree(&mut child, &job, &leaf)?;
            write_witness("tree_exited", "owner_eof")?;
        }
        other => {
            let _ = os_proc::drain_verified_tree(&mut child, &job, &leaf);
            let _ = write_witness("tree_exited", "supervisor_error");
            return Err(io::Error::other(format!(
                "invalid live supervisor control: {other:?}"
            )));
        }
    }
    Ok(())
}

pub(crate) fn socket_dir_path(resolved_dir: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    if resolved_dir
        .join("runtime.sock")
        .as_os_str()
        .as_encoded_bytes()
        .len()
        <= 96
    {
        return resolved_dir.to_path_buf();
    }
    let digest = Sha256::digest(resolved_dir.as_os_str().as_encoded_bytes());
    let hex16: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    let euid = unsafe { libc::geteuid() };
    PathBuf::from(format!("/tmp/swarmbot-s-{euid}-{hex16}"))
}

pub(crate) fn socket_dir_for(resolved_dir: &Path) -> ApiResult<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let short_dir = socket_dir_path(resolved_dir);
    if short_dir == resolved_dir {
        return Ok(short_dir);
    }
    let euid = unsafe { libc::geteuid() };
    storage::reject_if_symlink(&short_dir)?;
    if !short_dir.exists() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&short_dir)
            .map_err(|e| {
                ApiError::new(
                    "STORAGE_UNAVAILABLE",
                    format!("创建短 socket 目录失败：{e}"),
                )
            })?;
    }
    storage::reject_if_symlink(&short_dir)?;
    let meta = fs::symlink_metadata(&short_dir).map_err(|e| {
        ApiError::new(
            "STORAGE_UNAVAILABLE",
            format!("读取短 socket 目录元数据失败：{e}"),
        )
    })?;
    if !meta.is_dir() || meta.uid() != euid {
        return Err(ApiError::new(
            "STORAGE_UNAVAILABLE",
            "短 socket 目录归属异常，拒绝使用。",
        ));
    }
    if meta.mode() & 0o077 != 0 {
        os_proc::set_mode(&short_dir, 0o700).map_err(|e| {
            ApiError::new(
                "STORAGE_UNAVAILABLE",
                format!("修正短 socket 目录权限 0700 失败：{e}"),
            )
        })?;
    }
    Ok(short_dir)
}

fn bind_private_socket(sock_path: &Path) -> ApiResult<UnixListener> {
    use std::os::unix::fs::FileTypeExt;
    storage::reject_if_symlink(sock_path)?;
    if let Ok(meta) = fs::symlink_metadata(sock_path) {
        if !meta.file_type().is_socket() {
            return Err(ApiError::new(
                "STORAGE_UNAVAILABLE",
                "已有同名普通文件，拒绝覆盖。",
            ));
        }
        fs::remove_file(sock_path)
            .map_err(|e| ApiError::new("STORAGE_UNAVAILABLE", e.to_string()))?;
    }
    let listener = UnixListener::bind(sock_path).map_err(|e| {
        ApiError::new(
            "STORAGE_UNAVAILABLE",
            format!("绑定私有 Unix socket 失败：{e}"),
        )
    })?;
    os_proc::set_cloexec(listener.as_raw_fd()).map_err(|e| {
        ApiError::new(
            "STORAGE_UNAVAILABLE",
            format!("设置 socket FD_CLOEXEC 失败：{e}"),
        )
    })?;
    os_proc::set_mode(sock_path, 0o600).map_err(|e| {
        ApiError::new(
            "STORAGE_UNAVAILABLE",
            format!("设置 socket 权限 0600 失败：{e}"),
        )
    })?;

    Ok(listener)
}

// A normal connection can hold a frame open for five seconds. Keep Stop independent.
fn serve_control(listener: UnixListener, state: Arc<DaemonState>) {
    let slots = Arc::new(());
    for incoming in listener.incoming() {
        if state.shutdown.load(Ordering::SeqCst) {
            break;
        }
        let Ok(mut stream) = incoming else { break };
        if stream
            .set_read_timeout(Some(Duration::from_millis(500)))
            .is_err()
            || stream
                .set_write_timeout(Some(Duration::from_millis(500)))
                .is_err()
        {
            continue;
        }
        if Arc::strong_count(&slots) > 8 {
            let body = ErrorBody::new("BUSY", "本地连接并发已达上限，请稍后重试。", "none");
            if let Ok(bytes) = serde_json::to_vec(&body) {
                let _ = write_frame(&mut stream, &bytes, MAX_RESPONSE_BYTES);
            }
            continue;
        }
        let slot = slots.clone();
        let owner = state.clone();
        let guard = WorkerGuard::enter(owner.clone());
        thread::spawn(move || {
            let _guards = (slot, guard);
            handle_connection(owner, stream, true);
        });
    }
}

pub fn run_daemon(data_dir: &Path, config: RuntimeConfig) -> ApiResult<()> {
    run_daemon_inner(data_dir, config, None)
}

pub fn run_daemon_v2(data_dir: &Path, config: RuntimeConfig, v2: V2Config) -> ApiResult<()> {
    run_daemon_inner(data_dir, config, Some(v2))
}

fn run_daemon_inner(
    data_dir: &Path,
    config: RuntimeConfig,
    v2: Option<V2Config>,
) -> ApiResult<()> {
    if (config.offline_fault.is_some() || config.offline_hold_until_finish)
        && !config.allow_offline_stub
    {
        return Err(ApiError::new(
            "INVALID_CONFIG",
            "离线故障检查点或保持模式仅允许与 --allow-offline-stub 同时开启。",
        ));
    }
    let parent_watch = match config.parent_pid {
        Some(pid) => {
            let direct = unsafe { libc::getppid() } == pid;
            let Some(parent_id) = os_proc::identity(pid) else {
                return Ok(());
            };
            Some((parent_id, direct))
        }
        None => None,
    };
    let mut storage = Storage::open(data_dir)?;
    let (sqlite_ver, journal, sync, fk) = storage.sqlite_diagnostics()?;
    let resolved_dir = storage.data_dir.clone();
    let auto_launch_dispatches = storage.reconcile_on_startup(config.allow_offline_stub)?;
    let boot_id = os_proc::boot_id().unwrap_or_else(|_| crate::new_uuid());
    let changes = storage.changes();
    let storage = Arc::new(Mutex::new(storage));
    let (v2_secret, wb_paths) = match v2 {
        Some(cfg) => {
            let paths = match (cfg.node, cfg.worker) {
                (Some(node), Some(worker)) => {
                    let mut paths = crate::workbench::Paths::new(resolved_dir.clone(), node, worker)
                        .map_err(|e| ApiError::new("INVALID_CONFIG", e.to_string()))?;
                    paths.changes = changes.clone();
                    Some(Arc::new(paths))
                }
                (None, None) => None,
                _ => {
                    return Err(ApiError::new(
                        "INVALID_CONFIG",
                        "workbench 必须同时提供 --node 与 --worker 绝对路径。",
                    ))
                }
            };
            (Some(cfg.handshake_secret), paths)
        }
        None => (None, None),
    };
    let _v2_guard = v2_secret.map(|secret| {
        V2_DAEMONS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .expect("v2 registry poisoned")
            .insert(resolved_dir.clone(), secret);
        V2RegistryGuard(resolved_dir.clone())
    });
    let workbench = crate::workbench::Coordinator::spawn(Arc::clone(&storage), wb_paths)
        .map_err(|e| ApiError::new("STORAGE_UNAVAILABLE", format!("workbench 初始化失败：{e}")))?;

    let sock_dir = socket_dir_for(&resolved_dir)?;
    let sock_path = sock_dir.join("runtime.sock");
    let control_path = sock_dir.join("stop.sock");
    let control = bind_private_socket(&control_path)?;
    let listener = bind_private_socket(&sock_path)?;

    let state = Arc::new(DaemonState {
        data_dir: resolved_dir.clone(),
        sock_dir: sock_dir.clone(),
        actor_id: format!("uid:{}", unsafe { libc::geteuid() }),
        boot_id,
        config,
        v2_secret,
        changes,
        storage,
        workbench,
        gates: Mutex::new(HashMap::new()),
        active_workers: AtomicUsize::new(0),
        active_conns: AtomicUsize::new(0),
        shutdown: AtomicBool::new(false),
    });

    for dispatch_id in auto_launch_dispatches {
        if state.config.allow_offline_stub || crate::agent::binary().is_some() {
            spawn_dispatch_worker(Arc::clone(&state), dispatch_id);
        }
    }

    println!(
        "DAEMON_READY pid={} sqlite={} journal={} synchronous={} fk={}",
        std::process::id(),
        sqlite_ver,
        journal,
        sync,
        fk
    );
    let _ = io::stdout().flush();

    listener.set_nonblocking(false).map_err(|e| {
        ApiError::new(
            "STORAGE_UNAVAILABLE",
            format!("设置 socket 阻塞模式失败：{e}"),
        )
    })?;

    let ticking = state.clone();
    let timer = thread::spawn(move || {
        let mut last_tick = Instant::now() - Duration::from_secs(1);
        while !ticking.shutdown.load(Ordering::SeqCst) {
            if let Some((ref parent, direct)) = parent_watch {
                if (direct && unsafe { libc::getppid() } != parent.pid)
                    || os_proc::identity_gone(parent)
                {
                    ticking.shutdown.store(true, Ordering::SeqCst);
                    ticking.changes.1.notify_all();
                    let _ = UnixStream::connect(ticking.sock_dir.join("runtime.sock"));
                    break;
                }
            }
            if last_tick.elapsed() >= Duration::from_secs(1) {
                last_tick = Instant::now();
                if let Ok(_lock) = PERSONAL.try_lock() {
                    if let Err(e) = crate::personal::tick(&ticking.data_dir) {
                        eprintln!("personal: {}", e.code);
                    }
                }
            }
            thread::park_timeout(Duration::from_millis(if parent_watch.is_some() {
                250
            } else {
                1_000
            }));
        }
    });
    let control_state = state.clone();
    let control_worker = thread::spawn(move || serve_control(control, control_state));
    for incoming in listener.incoming() {
        if state.shutdown.load(Ordering::SeqCst) {
            break;
        }
        match incoming {
            Ok(mut stream) => {
                let _ = os_proc::set_cloexec(stream.as_raw_fd());
                let _ = stream.set_read_timeout(Some(UDS_IO_TIMEOUT));
                let _ = stream.set_write_timeout(Some(UDS_IO_TIMEOUT));
                let prev = state.active_conns.fetch_add(1, Ordering::SeqCst);
                if prev >= MAX_CONCURRENT_UDS_CONNS {
                    state.active_conns.fetch_sub(1, Ordering::SeqCst);
                    let body = ErrorBody::new("BUSY", "本地连接并发已达上限，请稍后重试。", "none");
                    if let Ok(bytes) = serde_json::to_vec(&body) {
                        let _ = write_frame(&mut stream, &bytes, MAX_RESPONSE_BYTES);
                    }
                    continue;
                }
                let st = Arc::clone(&state);
                thread::spawn(move || {
                    let _guard = ConnGuard {
                        state: Arc::clone(&st),
                    };
                    handle_connection(st, stream, false);
                });
            }
            Err(err) => {
                if state.shutdown.load(Ordering::SeqCst) {
                    break;
                }
                eprintln!("daemon accept error: {err}");
            }
        }
    }
    crate::access::shutdown(&resolved_dir);
    state.workbench.shutdown();
    timer.thread().unpark();
    timer
        .join()
        .map_err(|_| ApiError::new("INTERNAL_ERROR", "个人定时器异常退出。"))?;
    let _ = os_proc::wait_until(
        || {
            state.active_workers.load(Ordering::SeqCst) == 0
                && state.active_conns.load(Ordering::SeqCst) == 0
        },
        Duration::from_secs(5),
        "drain active workers and connections before shutdown",
    );
    let _ = UnixStream::connect(&control_path);
    control_worker
        .join()
        .map_err(|_| ApiError::new("INTERNAL_ERROR", "停止通道异常退出。"))?;
    let _ = fs::remove_file(&control_path);
    let _ = fs::remove_file(&sock_path);
    Ok(())
}

pub fn run_reconcile_once(data_dir: &Path, allow_offline_stub: bool) -> ApiResult<usize> {
    let mut storage = Storage::open(data_dir)?;
    let (sqlite_ver, journal, sync, fk) = storage.sqlite_diagnostics()?;
    let resolved_dir = storage.data_dir.clone();
    let auto_launch_dispatches = storage.reconcile_on_startup(allow_offline_stub)?;
    println!(
        "RECONCILE_START sqlite={} journal={} synchronous={} fk={} queued_first_launch={}",
        sqlite_ver,
        journal,
        sync,
        fk,
        auto_launch_dispatches.len()
    );
    if auto_launch_dispatches.is_empty() || !allow_offline_stub {
        return Ok(0);
    }

    let changes = storage.changes();
    let storage = Arc::new(Mutex::new(storage));
    let workbench = crate::workbench::Coordinator::spawn(Arc::clone(&storage), None)
        .map_err(|e| ApiError::new("STORAGE_UNAVAILABLE", format!("workbench 初始化失败：{e}")))?;

    let state = Arc::new(DaemonState {
        sock_dir: resolved_dir.clone(),
        data_dir: resolved_dir,
        actor_id: format!("uid:{}", unsafe { libc::geteuid() }),
        boot_id: os_proc::boot_id().unwrap_or_else(|_| crate::new_uuid()),
        config: RuntimeConfig {
            allow_offline_stub: true,
            offline_hold_until_finish: false,
            offline_fault: None,
            parent_pid: None,
        },
        v2_secret: None,
        changes,
        storage,
        workbench,
        gates: Mutex::new(HashMap::new()),
        active_workers: AtomicUsize::new(0),
        active_conns: AtomicUsize::new(0),
        shutdown: AtomicBool::new(false),
    });

    let count = auto_launch_dispatches.len();
    for dispatch_id in auto_launch_dispatches {
        spawn_dispatch_worker(Arc::clone(&state), dispatch_id);
    }
    os_proc::wait_until(
        || state.active_workers.load(Ordering::SeqCst) == 0,
        Duration::from_secs(90),
        "drain reconciled offline work",
    )
    .map_err(|err| ApiError::new("OUTCOME_UNKNOWN", err.to_string()))?;
    Ok(count)
}

fn send_json_response(stream: &mut UnixStream, req_id: &str, response_value: &Value) {
    let bytes = match serde_json::to_vec(response_value) {
        Ok(b) => b,
        Err(err) => {
            let fallback = ErrorBody::new("INTERNAL_ERROR", format!("响应编码失败：{err}"), req_id);
            if let Ok(fb) = serde_json::to_vec(&fallback) {
                let _ = write_frame(stream, &fb, MAX_RESPONSE_BYTES);
            }
            return;
        }
    };
    if bytes.len() > MAX_RESPONSE_BYTES {
        let fallback = ErrorBody::new(
            "RESPONSE_TOO_LARGE",
            format!("响应超过 512 KiB 上限（{} 字节）。", bytes.len()),
            req_id,
        );
        if let Ok(fb) = serde_json::to_vec(&fallback) {
            let _ = write_frame(stream, &fb, MAX_RESPONSE_BYTES);
        }
        return;
    }
    let _ = write_frame(stream, &bytes, MAX_RESPONSE_BYTES);
}

// Large mixed workbench states and a single long reply can exceed one frame.
// Only clients opting into workbench pagination understand the continuation header.
fn send_desktop_reply(
    stream: &mut UnixStream,
    id: &str,
    reply: &Value,
    limit: usize,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(reply)?;
    if bytes.len() > 64 * 1024 * 1024 {
        return write_frame(stream, &serde_json::to_vec(&ErrorBody::new(
            "RESPONSE_TOO_LARGE", "工作台响应超过接收预算。", id,
        ))?, limit);
    }
    if bytes.len() > limit {
        let head = json!({"requestId":id,"workbenchReplyBytes":bytes.len()});
        write_frame(stream, head.to_string().as_bytes(), limit)?;
    }
    for part in bytes.chunks(limit) {
        write_frame(stream, part, limit)?;
    }
    Ok(())
}

fn perform_v2_server_handshake(
    stream: &mut UnixStream,
    secret: &[u8; 32],
    boot_id: &str,
    control: bool,
) -> std::result::Result<(), ErrorBody> {
    let expected_role = if control { "stop" } else { "runtime" };
    let denied = |msg: &str| ErrorBody::new("DENIED", msg, "none");

    let client_bytes = read_frame(stream, 4096)
        .map_err(|_| denied("未通过私有 UDS v2 身份握手"))?;
    let client: HandshakeClient = serde_json::from_slice(&client_bytes)
        .map_err(|_| denied("UDS v2 握手请求格式无效"))?;
    if client.role != expected_role
        || client.nonce.trim().is_empty()
        || client.nonce.len() > 128
    {
        return Err(denied("UDS v2 握手角色或 nonce 无效"));
    }

    let server_nonce = crate::new_uuid();
    let server_mac = handshake_mac(
        secret,
        "S",
        &client.nonce,
        &server_nonce,
        boot_id,
        PROTOCOL_VERSION_V2,
        expected_role,
    );
    let challenge = HandshakeServer {
        ok: true,
        nonce: server_nonce.clone(),
        boot_id: boot_id.to_owned(),
        protocol_version: PROTOCOL_VERSION_V2,
        mac: server_mac,
    };
    let challenge_bytes = serde_json::to_vec(&challenge)
        .map_err(|_| denied("UDS v2 握手编码失败"))?;
    write_frame(stream, &challenge_bytes, MAX_RESPONSE_BYTES)
        .map_err(|_| denied("UDS v2 握手发送失败"))?;

    let verify_bytes = read_frame(stream, 4096)
        .map_err(|_| denied("缺少 UDS v2 客户端确认帧"))?;
    let verify: HandshakeVerify = serde_json::from_slice(&verify_bytes)
        .map_err(|_| denied("UDS v2 握手确认格式无效"))?;
    let expected_client_mac = handshake_mac(
        secret,
        "C",
        &client.nonce,
        &server_nonce,
        boot_id,
        PROTOCOL_VERSION_V2,
        expected_role,
    );
    if !constant_time_eq_hex(&verify.mac, &expected_client_mac) {
        return Err(denied("UDS v2 双向 HMAC 校验失败"));
    }
    Ok(())
}

fn handle_connection(state: Arc<DaemonState>, mut stream: UnixStream, control: bool) {
    if let Err(err) = os_proc::verify_peer_same_uid(&stream) {
        let body = ErrorBody::new("FORBIDDEN", format!("拒绝非同所有者连接：{err}"), "none");
        if let Ok(bytes) = serde_json::to_vec(&body) {
            let _ = write_frame(&mut stream, &bytes, MAX_RESPONSE_BYTES);
        }
        return;
    }

    if let Some(secret) = state.v2_secret {
        if let Err(err_body) =
            perform_v2_server_handshake(&mut stream, &secret, &state.boot_id, control)
        {
            if let Ok(bytes) = serde_json::to_vec(&err_body) {
                let _ = write_frame(&mut stream, &bytes, MAX_RESPONSE_BYTES);
            }
            return;
        }
        while !state.shutdown.load(Ordering::SeqCst) {
            let raw = match read_frame_opt(&mut stream, MAX_REQUEST_BYTES) {
                Ok(Some(b)) => b,
                Ok(None) => return,
                Err(err) => {
                    let body = ErrorBody::new("INVALID_FRAME", format!("请求帧非法：{err}"), "none");
                    if let Ok(bytes) = serde_json::to_vec(&body) {
                        let _ = write_frame(&mut stream, &bytes, MAX_RESPONSE_BYTES);
                    }
                    return;
                }
            };
            let mut env: RequestEnvelopeV2 = match serde_json::from_slice(&raw) {
                Ok(e) => e,
                Err(err) => {
                    let body = ErrorBody::new("INVALID_REQUEST", format!("v2 请求解析失败：{err}"), "none");
                    if let Ok(bytes) = serde_json::to_vec(&body) {
                        let _ = write_frame(&mut stream, &bytes, MAX_RESPONSE_BYTES);
                    }
                    return;
                }
            };
            if env.v != PROTOCOL_VERSION_V2 {
                send_json_response(
                    &mut stream,
                    &env.request_id,
                    &serde_json::to_value(ErrorBody::new(
                        "UNSUPPORTED_PROTOCOL_VERSION",
                        format!("v2 通道拒绝降级协议版本：{}", env.v),
                        &env.request_id,
                    ))
                    .unwrap_or(Value::Null),
                );
                return;
            }
            let stop_op = matches!(
                env.op.as_str(),
                "StopTurn"
                    | "WebStopTurn"
                    | "WorkbenchStop"
                    | "StopDirect"
                    | "StopSelection"
                    | "CancelBotRun"
            );
            if control != stop_op {
                send_json_response(
                    &mut stream,
                    &env.request_id,
                    &json!({"ok":false,"code":"FORBIDDEN","error":"停止与普通操作必须使用各自的通道。","requestId":env.request_id}),
                );
                return;
            }
            let req_id = env.request_id.clone();
            if req_id.trim().is_empty() || req_id.len() > 128 {
                send_json_response(&mut stream, "invalid", &json!(ErrorBody::new(
                    "INVALID_REQUEST", "requestId 不能为空且不超过 128 字符。", "invalid"
                )));
                return;
            }
            if env.intent_id.as_ref().is_some_and(|id| {
                env.op == "PrepareLocalAttachment" || id.trim().is_empty() || id.len() > 128 || id.chars().any(char::is_control)
            }) {
                send_json_response(&mut stream, &req_id, &json!(ErrorBody::new("INVALID_REQUEST", "intentId 无效。", &req_id)));
                return;
            }
            if env.op == "PrepareLocalAttachment" || (env.op == "WorkbenchSend" && env.body.get("attachmentBytes").is_some()) {
                match receive_attachments(&mut stream, &state.data_dir, &mut env) {
                    Ok(Some(reply)) => {
                        send_json_response(&mut stream, &req_id, &reply);
                        return;
                    }
                    Err(err) => {
                        send_json_response(&mut stream, &req_id, &json!(ErrorBody::new(err.code, err.message, &req_id)));
                        return;
                    }
                    Ok(None) => {}
                }
            }
            let web = matches!(env.op.as_str(), "WebSubmitTurn" | "WebStopTurn");
            if web && !is_daemon_peer(&stream) {
                let response = json!(ErrorBody::new(
                    "FORBIDDEN",
                    "此操作仅允许守护进程内部调用。",
                    &req_id
                ));
                send_json_response(&mut stream, &req_id, &response);
                return;
            }
            let source = if web {
                MutationSource::WebUi
            } else {
                MutationSource::Desktop
            };
            let desktop = (workbench_op_name(&env.op).is_some() && env.body["pagedGroups"] == true)
                || (env.op == "ReadHistory" && env.body["view"] == "workbench");
            let reply_limit = if matches!(env.op.as_str(), "WorkbenchSnapshot" | "ReadHistory") { 31 * 1024 } else { MAX_RESPONSE_BYTES };
            let response_value = dispatch_request_v2(&state, env, source);
            if desktop {
                if send_desktop_reply(&mut stream, &req_id, &response_value, reply_limit).is_err() {
                    return;
                }
            } else {
                send_json_response(&mut stream, &req_id, &response_value);
            }
        }
        return;
    }

    let raw = match read_frame(&mut stream, MAX_REQUEST_BYTES) {
        Ok(b) => b,
        Err(err) => {
            let body = ErrorBody::new("INVALID_FRAME", format!("请求帧非法：{err}"), "none");
            if let Ok(bytes) = serde_json::to_vec(&body) {
                let _ = write_frame(&mut stream, &bytes, MAX_RESPONSE_BYTES);
            }
            return;
        }
    };

    let envelope: RequestEnvelope = match serde_json::from_slice(&raw) {
        Ok(e) => e,
        Err(err) => {
            let body = ErrorBody::new("INVALID_REQUEST", format!("请求解析失败：{err}"), "none");
            if let Ok(bytes) = serde_json::to_vec(&body) {
                let _ = write_frame(&mut stream, &bytes, MAX_RESPONSE_BYTES);
            }
            return;
        }
    };

    let stop_op = matches!(
        envelope.op.as_str(),
        "StopTurn" | "WebStopTurn" | "StopDirect" | "StopSelection" | "CancelBotRun"
    );
    if control != stop_op {
        send_json_response(
            &mut stream,
            &envelope.request_id,
            &json!({"ok":false,"code":"FORBIDDEN","error":"停止与普通操作必须使用各自的通道。","requestId":envelope.request_id}),
        );
        return;
    }
    let req_id = envelope.request_id.clone();
    let web = matches!(envelope.op.as_str(), "WebSubmitTurn" | "WebStopTurn");
    if web && !is_daemon_peer(&stream) {
        let response = json!(ErrorBody::new(
            "FORBIDDEN",
            "此操作仅允许守护进程内部调用。",
            &req_id
        ));
        send_json_response(&mut stream, &req_id, &response);
        return;
    }
    let source = if web {
        MutationSource::WebUi
    } else {
        MutationSource::Desktop
    };
    let response_value = dispatch_request(&state, envelope, source);
    send_json_response(&mut stream, &req_id, &response_value);
}

fn parse_body<T: serde::de::DeserializeOwned>(value: Value) -> ApiResult<T> {
    serde_json::from_value(value)
        .map_err(|e| ApiError::new("INVALID_REQUEST", format!("参数无效：{e}")))
}

fn is_daemon_peer(stream: &UnixStream) -> bool {
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of_val(&pid) as libc::socklen_t;
    // Same UID is checked before this; only this daemon may label mutations as WebUI.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut libc::pid_t).cast(),
            &mut len,
        )
    };
    rc == 0 && len as usize == std::mem::size_of_val(&pid) && pid as u32 == std::process::id()
}

fn dispatch_request(
    state: &Arc<DaemonState>,
    env: RequestEnvelope,
    source: MutationSource,
) -> Value {
    let req_id = env.request_id.clone();
    if env.v != PROTOCOL_VERSION {
        return serde_json::to_value(ErrorBody::new(
            "UNSUPPORTED_PROTOCOL_VERSION",
            format!("不支持的协议版本：{}", env.v),
            req_id,
        ))
        .unwrap_or(Value::Null);
    }
    if req_id.trim().is_empty() || req_id.len() > 128 {
        return serde_json::to_value(ErrorBody::new(
            "INVALID_REQUEST",
            "requestId 不能为空且不超过 128 字符。",
            "invalid",
        ))
        .unwrap_or(Value::Null);
    }

    let result: ApiResult<Value> = match env.op.as_str() {
        "Delivery" => {
            let _queue=PUBLISH.lock().expect("publish mutex poisoned");
            storage::delivery::handle(&state.storage,&state.data_dir,&state.actor_id,&req_id,env.body)
        }
        "WorkspacePatch" => storage::delivery::handle_review_patch(
            &state.storage,&state.data_dir,&state.actor_id,&req_id,env.body,
        ),
        "Personal" => {
            let _lock = PERSONAL.lock().expect("personal mutex poisoned");
            crate::personal::handle(&state.data_dir, env.body)
        }
        "Admin" => {
            let _lock = state.storage.lock().expect("storage mutex poisoned");
            crate::admin::handle(&state.data_dir, env.body)
        }
        "Settings" => storage::settings::handle(
            &state.storage,
            &state.data_dir,
            &state.actor_id,
            &req_id,
            env.body,
        ),
        "ManageGroup" => storage::groups::handle(
            &mut state.storage.lock().expect("storage mutex poisoned"),
            &state.actor_id,
            &req_id,
            env.body,
        ),
        "Access" if !state.shutdown.load(Ordering::SeqCst) => {
            crate::access::handle(&state.data_dir, env.body)
        }
        "Ping" => parse_body::<ListGroupsReq>(env.body)
            .map(|_| json!({"ok":true,"codexEnabled":crate::agent::binary().is_some()})),
        "CreateGroup" => {
            let parsed: Result<CreateGroupReq, _> = serde_json::from_value(env.body);
            match parsed {
                Ok(req) => match storage::load_bots(&state.data_dir) {
                    Ok(bots) => {
                        let mut st = state.storage.lock().expect("storage mutex poisoned");
                        st.create_group(&req_id, &state.actor_id, &req, &bots)
                            .and_then(|resp| to_json_val(&resp))
                    }
                    Err(e) => Err(e),
                },
                Err(e) => Err(ApiError::new(
                    "INVALID_REQUEST",
                    format!("CreateGroup 参数错误：{e}"),
                )),
            }
        }
        "SubmitTurn" | "WebSubmitTurn" | "SubmitArtifactTurn" | "SubmitWorkspaceTurn" => {
            let scope;
            let mut source = source;
            let parsed: Result<SubmitTurnReq, _> = if env.op == "SubmitWorkspaceTurn" {
                #[derive(serde::Deserialize)]
                #[serde(deny_unknown_fields, rename_all = "camelCase")]
                struct Approved {
                    config_revision: String,
                    scope: storage::artifacts::Scope,
                    request: SubmitTurnReq,
                }
                let approved = serde_json::from_value::<Approved>(env.body);
                match approved {
                    Ok(a) => match uuid::Uuid::parse_str(&a.config_revision) {
                        Ok(id) => {
                            scope = a.scope;
                            source = MutationSource::Workspace(id, &scope);
                            Ok(a.request)
                        }
                        Err(e) => Err(serde::de::Error::custom(e)),
                    },
                    Err(e) => Err(e),
                }
            } else if env.op == "SubmitArtifactTurn" {
                #[derive(serde::Deserialize)]
                #[serde(deny_unknown_fields, rename_all = "camelCase")]
                struct Approved {
                    config_revision: String,
                    request: SubmitTurnReq,
                }
                serde_json::from_value::<Approved>(env.body).and_then(|a| {
                    let revision = uuid::Uuid::parse_str(&a.config_revision)
                        .map_err(serde::de::Error::custom)?;
                    source = MutationSource::DesktopFiles(revision);
                    Ok(a.request)
                })
            } else {
                serde_json::from_value(env.body)
            };
            match parsed {
                Ok(req) => {
                    let is_wb_web = env.op == "WebSubmitTurn"
                        && storage::readonly_connection(&state.data_dir)
                            .map(|conn| crate::workbench::Coordinator::is_workbench_group(&conn, &req.group_id))
                            .unwrap_or(false);
                    if is_wb_web {
                        state
                            .workbench
                            .handle_web_submit(&state.storage, &state.actor_id, &req_id, &req)
                            .and_then(|resp| to_json_val(&resp))
                    } else {
                        match storage::load_bots(&state.data_dir) {
                            Ok(bots) => {
                                let outcome = {
                                    let mut st = state.storage.lock().expect("storage mutex poisoned");
                                    st.submit_turn_from(
                                        &req_id,
                                        &state.actor_id,
                                        &req,
                                        &bots,
                                        state.config.allow_offline_stub,
                                        source,
                                    )
                                };
                                match outcome {
                                    Ok(out) => {
                                        if !out.queued_dispatch_ids.is_empty() {
                                            let gate = state.gate_for(&out.response.turn_id);
                                            {
                                                let mut g = gate.lock().expect("turn gate poisoned");
                                                g.group_id = Some(req.group_id.clone());
                                            }
                                            for dispatch_id in out.queued_dispatch_ids {
                                                spawn_dispatch_worker(Arc::clone(state), dispatch_id);
                                            }
                                        }
                                        to_json_val(&out.response)
                                    }
                                    Err(e) => Err(e),
                                }
                            }
                            Err(e) => Err(e),
                        }
                    }
                }
                Err(e) => Err(ApiError::new(
                    "INVALID_REQUEST",
                    format!("SubmitTurn 参数错误：{e}"),
                )),
            }
        }
        "StopTurn" | "WebStopTurn" => {
            let parsed: Result<StopTurnReq, _> = serde_json::from_value(env.body);
            match parsed {
                Ok(req) => handle_stop_turn(state, &req_id, &req, source),
                Err(e) => Err(ApiError::new(
                    "INVALID_REQUEST",
                    format!("StopTurn 参数错误：{e}"),
                )),
            }
        }
        "ReadFailureReports" => parse_body::<ReadFailureReportsReq>(env.body).and_then(|req| {
            let reports = state
                .storage
                .lock()
                .expect("storage mutex poisoned")
                .read_failure_reports(&req, state.config.allow_offline_stub)?;
            Ok(json!({"ok": true, "reports": reports}))
        }),
        "ReplaceRun" => parse_body::<ReplaceRunReq>(env.body).and_then(|req| {
            let response = state
                .storage
                .lock()
                .expect("storage mutex poisoned")
                .replace_run(
                    &req_id,
                    &state.actor_id,
                    &req,
                    state.config.allow_offline_stub,
                )?;
            spawn_dispatch_worker(Arc::clone(state), response.dispatch_id.clone());
            to_json_val(&response)
        }),
        "ListGroups" => {
            let parsed: Result<ListGroupsReq, _> = serde_json::from_value(env.body);
            match parsed {
                Ok(_) => storage::open_readonly_group_list(&state.data_dir)
                    .and_then(|resp| to_json_val(&resp)),
                Err(e) => Err(ApiError::new(
                    "INVALID_REQUEST",
                    format!("ListGroups 参数错误：{e}"),
                )),
            }
        }
        "WaitDirty" => parse_body::<storage::history::Watch>(env.body).and_then(|q| {
            let (serial, cv) = &*state.changes;
            let start = *serial.lock().expect("changes poisoned");
            let current = || {
                state
                    .storage
                    .lock()
                    .expect("storage mutex poisoned")
                    .group_revision(&q.group_id)
            };
            let mut revision = current()?;
            if revision == q.revision {
                drop(
                    cv.wait_timeout_while(
                        serial.lock().expect("changes poisoned"),
                        Duration::from_secs(2),
                        |s| *s == start && !state.shutdown.load(Ordering::SeqCst),
                    )
                    .expect("changes poisoned"),
                );
                revision = current()?;
            }
            Ok(json!({"ok":true,"revision":revision,"dirty":revision!=q.revision}))
        }),
        "ReadHistory" => parse_body(env.body)
            .and_then(|q| storage::history::read(&state.data_dir, &q))
            .and_then(|p| to_json_val(&p)),
        "MarkRead" => parse_body(env.body).and_then(|q| {
            state
                .storage
                .lock()
                .expect("storage mutex poisoned")
                .mark_read(&q)
        }),
        "InstallOfflineTeam" if state.config.allow_offline_stub => {
            parse_body::<ListGroupsReq>(env.body).and_then(|_| {
                state
                    .storage
                    .lock()
                    .expect("storage mutex poisoned")
                    .install_offline_team()
            })
        }
        "ReadSnapshot" => {
            let parsed: Result<ReadSnapshotReq, _> = serde_json::from_value(env.body);
            match parsed {
                Ok(req) => storage::open_readonly_snapshot(&state.data_dir, &req)
                    .and_then(|resp| to_json_val(&resp)),
                Err(e) => Err(ApiError::new(
                    "INVALID_REQUEST",
                    format!("ReadSnapshot 参数错误：{e}"),
                )),
            }
        }
        "Shutdown" => {
            let parsed: Result<ShutdownReq, _> = serde_json::from_value(env.body);
            match parsed {
                Ok(_) => {
                    let _gate = SHUTDOWN_GATE.lock().expect("shutdown gate poisoned");
                    if state.active_workers.load(Ordering::SeqCst) > 0
                        || state.workbench.active_count() > 0
                    {
                        Err(ApiError::new(
                            "BUSY",
                            "存在在途执行或停止收口任务，请先等待收口再退场。",
                        ))
                    } else {
                        state.shutdown.store(true, Ordering::SeqCst);
                        state.changes.1.notify_all();
                        let _ = UnixStream::connect(state.sock_dir.join("runtime.sock"));
                        Ok(json!({"ok": true}))
                    }
                }
                Err(e) => Err(ApiError::new(
                    "INVALID_REQUEST",
                    format!("Shutdown 参数错误：{e}"),
                )),
            }
        }
        other => Err(ApiError::new(
            "UNKNOWN_OP",
            format!("未支持的本地操作：{other}"),
        )),
    };

    match result {
        Ok(val) => val,
        Err(err) => serde_json::to_value(ErrorBody::new(err.code, err.message, req_id))
            .unwrap_or(Value::Null),
    }
}

fn workbench_op_name(op: &str) -> Option<&'static str> {
    match op {
        "WorkbenchSnapshot" => Some("snapshot"),
        "WorkbenchCreateBot" => Some("createBot"),
        "WorkbenchUpdateBot" => Some("updateBot"),
        "WorkbenchDeleteBot" => Some("deleteBot"),
        "WorkbenchCreateGroup" => Some("createGroup"),
        "WorkbenchUpdateGroup" => Some("updateGroup"),
        "WorkbenchCreateSession" => Some("createSession"),
        "WorkbenchSend" => Some("send"),
        "WorkbenchStop" => Some("stop"),
        "WorkbenchAddProject" => Some("addProject"),
        "WorkbenchUpdateProject" => Some("updateProject"),
        "WorkbenchRemoveProject" => Some("removeProject"),
        "WorkbenchUpdateSessions" => Some("updateSessions"),
        "WorkbenchCopySession" => Some("copySession"),
        "WorkbenchReadHistory" => Some("readHistory"),
        "WorkbenchImportHistory" => Some("importHistory"),
        "WorkbenchSearchHistory" => Some("searchHistory"),
        _ => None,
    }
}

// Only authenticated desktop attachment bodies may span multiple bounded frames.
fn receive_attachments(
    stream: &mut UnixStream,
    data: &Path,
    env: &mut RequestEnvelopeV2,
) -> ApiResult<Option<Value>> {
    let invalid = || ApiError::new("INVALID_ATTACHMENT", "附件大小、格式或分帧不合法。");
    let local = env.op == "PrepareLocalAttachment";
    let body = env.body.as_object_mut().ok_or_else(invalid)?;
    let size = body.remove("attachmentBytes").and_then(|n| n.as_u64())
        .and_then(|n| usize::try_from(n).ok()).ok_or_else(invalid)?;
    let max = if local { crate::attachments::MAX_ATTACHMENT_TEXT_BYTES } else { MAX_RESPONSE_BYTES };
    if size == 0 || size > max || body.contains_key("attachments")
        || (local && body.keys().any(|k| !matches!(k.as_str(), "name" | "groupId" | "retainedAssetIds"))) {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    while bytes.len() < size {
        let expected = MAX_REQUEST_BYTES.min(size - bytes.len());
        let part = read_frame(stream, expected).map_err(|_| invalid())?;
        if part.len() != expected {
            return Err(invalid());
        }
        bytes.extend_from_slice(&part);
    }
    if local {
        let name = body.get("name").and_then(Value::as_str).ok_or_else(invalid)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?.trim_start_matches('\u{feff}');
        if text.contains('\0') {
            return Err(invalid());
        }
        let scope = match body.get("groupId") {
            Some(value) => {
                let group = value.as_str().ok_or_else(invalid)?;
                let conn = storage::readonly_connection(data)?;
                if !crate::workbench::Coordinator::is_workbench_group(&conn, group) {
                    return Err(invalid());
                }
                format!("group:{group}")
            }
            None => "desktop".to_owned(),
        };
        let file = crate::attachments::prepare_open_text(name.to_owned(), text, false)?;
        let retained: Vec<String> = body.remove("retainedAssetIds")
            .map(serde_json::from_value).transpose().map_err(|_| invalid())?.unwrap_or_default();
        let attachment = crate::attachments::store_prepared(data, &scope, vec![file], &retained)?
            .pop().ok_or_else(invalid)?;
        return Ok(Some(json!({"ok":true,"requestId":env.request_id,"attachment":attachment})));
    }
    let items: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if !items.as_array().is_some_and(|v| (1..=crate::attachments::MAX_ATTACHMENTS).contains(&v.len())) {
        return Err(invalid());
    }
    body.insert("attachments".into(), items);
    Ok(None)
}

fn dispatch_request_v2(
    state: &Arc<DaemonState>,
    env: RequestEnvelopeV2,
    source: MutationSource,
) -> Value {
    let req_id = env.request_id.clone();
    if let Some(result) = review::dispatch(state, &env.op, &env.body) {
        return match result {
            Ok(mut val) => {
                val["ok"] = json!(true);
                val["requestId"] = json!(req_id);
                val
            }
            Err(err) => json!(ErrorBody::new(err.code, err.message, &req_id)),
        };
    }

    if env.op == "ReplaceRun" {
        let result = (|| -> ApiResult<Value> {
            let q = parse_body::<crate::workbench::ledger::ReplaceRequest>(env.body.clone())?;
            q.validate()?;
            let intent = env.intent_id.as_deref().unwrap_or(&req_id);
            let conn = storage::readonly_connection(&state.data_dir)?;
            if crate::workbench::ledger::is_turn(&conn,&q.group_id,&q.turn_id)? {
                let mut body = env.body;
                body["intentId"] = json!(intent);
                return state.workbench.handle(&state.storage,"replaceRun",&body).map_err(|e| {
                    let code = if e.starts_with("POLICY_REVOKED:") {
                        "POLICY_REVOKED"
                    } else if e.starts_with("CIRCUIT_BREAKER_OPEN:") {
                        "CIRCUIT_BREAKER_OPEN"
                    } else if e.starts_with("BUSY:") {
                        "BUSY"
                    } else {
                        "STATE_CONFLICT"
                    };
                    ApiError::new(code,e)
                });
            }
            if q.revised_task.is_some() {
                return Err(ApiError::new("INVALID_REQUEST","该轮执行器不支持替换任务正文"));
            }
            let selected: (String,i64) = conn.query_row("SELECT r.bot_id,COALESCE(r.slot_epoch,1) FROM swarm_turn_runs r JOIN swarm_group_turns t ON t.id=r.turn_id JOIN swarm_groups g ON g.id=t.group_id AND g.status='active' WHERE g.id=?1 AND t.id=?2 AND r.run_id=?3",rusqlite::params![q.group_id,q.turn_id,q.run_id],|r|Ok((r.get(0)?,r.get(1)?)))
                .map_err(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => ApiError::new("NOT_FOUND","运行不存在或不属于当前群组。"),
                    other => other.into(),
                })?;
            if q.expected_slot_epoch.is_some_and(|n| n != selected.1) { return Err(ApiError::new("STATE_CONFLICT","槽代次已变化")); }
            let resp = state.storage.lock().expect("storage mutex poisoned").replace_run(intent,&state.actor_id,
                &ReplaceRunReq {group_id:q.group_id,turn_id:q.turn_id,run_id:q.run_id,bot_id:q.new_bot_id.or(q.bot_id).unwrap_or(selected.0)},state.config.allow_offline_stub)?;
            spawn_dispatch_worker(Arc::clone(state),resp.dispatch_id.clone());
            to_json_val(&resp)
        })();
        return match result {
            Ok(mut val) => { val["ok"] = json!(true); val["requestId"] = json!(req_id); val }
            Err(err) => json!(ErrorBody::new(err.code,err.message,&req_id)),
        };
    }

    let _publish_guard = (env.op == "WorkbenchDelivery").then(|| PUBLISH.lock().expect("publish mutex poisoned"));
    if let Some(res) = state.workbench.handle_v2_op(
        &state.storage,
        &state.actor_id,
        &req_id,
        &env.op,
        env.body.clone(),
        env.intent_id.as_deref(),
    ) {
        return match res {
            Ok(mut val) => {
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("ok".into(), json!(true));
                    obj.insert("requestId".into(), json!(req_id));
                }
                val
            }
            Err(err) => json!(ErrorBody::new(err.code, err.message, &req_id)),
        };
    }

    if let Some(wb_op) = workbench_op_name(&env.op) {
        let mut body = env.body;
        if let Some(intent) = env.intent_id {
            if let Some(obj) = body.as_object_mut() {
                let intent = json!(intent);
                if obj.get("intentId").is_some_and(|inner| *inner != intent) {
                    return json!(ErrorBody::new("INVALID_REQUEST", "intentId 不一致。", &req_id));
                }
                obj.insert("intentId".into(), intent);
            }
        }
        return match state.workbench.handle(&state.storage, wb_op, &body) {
            Ok(mut val) => {
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("ok".into(), json!(true));
                    obj.insert("requestId".into(), json!(req_id));
                }
                val
            }
            Err(err) => {
                let code = if err.contains("ZEROGROKD_REQUIRED") {
                    "ZEROGROKD_REQUIRED"
                } else if err.contains("CIRCUIT_BREAKER_OPEN") {
                    "CIRCUIT_BREAKER_OPEN"
                } else if err.contains("EXECUTION_DISABLED") {
                    "EXECUTION_DISABLED"
                } else if err.contains("BUSY:") {
                    "BUSY"
                } else if err.contains("POLICY_REVOKED") {
                    "POLICY_REVOKED"
                } else {
                    "WORKBENCH_ERROR"
                };
                serde_json::to_value(ErrorBody::new(code, err, req_id)).unwrap_or(Value::Null)
            }
        };
    }

    if env.op == "WaitWorkbenchDirty" {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WatchWb {
            seq: u64,
        }
        return match parse_body::<WatchWb>(env.body) {
            Ok(q) => {
                let (serial, cv) = &*state.changes;
                let mut guard = serial.lock().expect("changes poisoned");
                if *guard == q.seq && !state.shutdown.load(Ordering::SeqCst) {
                    let (next_guard, _) = cv
                        .wait_timeout_while(guard, Duration::from_secs(2), |s| {
                            *s == q.seq && !state.shutdown.load(Ordering::SeqCst)
                        })
                        .expect("changes poisoned");
                    guard = next_guard;
                }
                let cur = *guard;
                json!({"ok":true,"requestId":req_id,"seq":cur,"dirty":cur!=q.seq})
            }
            Err(err) => serde_json::to_value(ErrorBody::new(err.code, err.message, req_id))
                .unwrap_or(Value::Null),
        };
    }

    let request_id = if matches!(env.op.as_str(), "WorkspacePatch" | "StopTurn") {
        env.intent_id.unwrap_or_else(|| req_id.clone())
    } else {
        req_id.clone()
    };
    let v1_env = RequestEnvelope {
        v: PROTOCOL_VERSION,
        request_id,
        op: env.op,
        body: env.body,
    };
    let mut val = dispatch_request(state, v1_env, source);
    if let Some(obj) = val.as_object_mut() {
        obj.insert("requestId".into(), json!(req_id));
    }
    val
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn stop_turn_commits_while_cleanup_scan_is_paused() {
        let dir = env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(crate::new_uuid());
        let mut db = Storage::open(&dir).unwrap();
        db.install_offline_team().unwrap();
        let bots = storage::load_bots(&dir).unwrap();
        let group = db
            .create_group(
                &crate::new_uuid(),
                "owner",
                &CreateGroupReq {
                    name: "Cleanup and Stop".into(),
                    coordinator_bot_id: "lead".into(),
                    member_bot_ids: vec!["notes".into()],
                    workspace_ref: None,
                    default_multi_model_enabled: None,
                },
                &bots,
            )
            .unwrap()
            .group
            .id;
        let turn = db
            .submit_turn(
                &crate::new_uuid(),
                "owner",
                &SubmitTurnReq {
                    group_id: group.clone(),
                    client_message_id: crate::new_uuid(),
                    text: "Stop while cleanup is paused".into(),
                    mentions: Some(vec!["notes".into()]),
                    attachments: None,
                    comparison: None,
                },
                &bots,
                true,
            )
            .unwrap()
            .response
            .turn_id;
        let changes = db.changes();
    let storage = Arc::new(Mutex::new(db));
    let workbench = crate::workbench::Coordinator::spawn(Arc::clone(&storage), None).unwrap();
    let state = Arc::new(DaemonState {
            sock_dir: dir.clone(),
            data_dir: dir.clone(),
            actor_id: "owner".into(),
            boot_id: crate::new_uuid(),
            config: RuntimeConfig::default(),
            v2_secret: None,
            changes,
            storage,
            workbench,
            gates: Mutex::default(),
            active_workers: AtomicUsize::new(0),
            active_conns: AtomicUsize::new(0),
            shutdown: AtomicBool::new(false),
        });
        let request = |op: &str, body| RequestEnvelope {
            v: PROTOCOL_VERSION,
            request_id: crate::new_uuid(),
            op: op.into(),
            body,
        };
        let (paused, wait_paused) = mpsc::channel();
        let (release, wait_release) = mpsc::channel::<()>();
        let (stopped, wait_stopped) = mpsc::channel();
        let (stop, preview) = thread::scope(|scope| {
            let state_ref = &state;
            let pre = scope.spawn(move || {
                storage::settings::BEFORE_CLEANUP_SCAN.with(|hook| {
                    hook.set(Some(Box::new(move || {
                        paused.send(()).unwrap();
                        let _ = wait_release.recv();
                    })))
                });
                dispatch_request(
                    state_ref,
                    request("Settings", json!({"action":"previewCleanup"})),
                    MutationSource::Desktop,
                )
            });
            let ready = wait_paused.recv_timeout(WAIT_SHORT);
            let stop = ready.and_then(|()| {
                scope.spawn(move || {
                    stopped
                        .send(dispatch_request(
                            state_ref,
                            request("StopTurn", json!({"groupId":group,"turnId":turn})),
                            MutationSource::Desktop,
                        ))
                        .unwrap();
                });
                wait_stopped.recv_timeout(WAIT_SHORT)
            });
            drop(release);
            (stop, pre.join().unwrap())
        });
        drop(state);
        fs::remove_dir_all(&dir).unwrap();
        let stop = stop.expect("StopTurn must reply before the cleanup scan is released");
        assert_eq!(stop["status"], "stopped", "{stop}");
        assert_eq!(stop["cancelEpoch"], 1, "{stop}");
        assert_eq!(preview["ok"], true, "{preview}");
        assert_eq!(preview["token"], Value::Null, "{preview}");
    }
}

fn handle_stop_turn(
    state: &Arc<DaemonState>,
    req_id: &str,
    req: &StopTurnReq,
    source: MutationSource,
) -> ApiResult<Value> {
    if let Some(reply) = state.workbench.stop_group(&state.storage, &state.data_dir, req)? { return Ok(reply); }
    // Lock order: TurnGate BEFORE Storage, serializing StopTurn with grant_permit & FINISH for this turn.
    let gate = state.gate_for(&req.turn_id);
    let (outcome, handles_to_stop) = {
        let start = std::time::Instant::now();
        let mut g = loop {
            match gate.try_lock() {
                Ok(g) => break g,
                Err(std::sync::TryLockError::WouldBlock)
                    if start.elapsed() < Duration::from_secs(2) =>
                {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(_) => {
                    return Err(ApiError::new(
                        "STOP_OUTCOME_UNKNOWN",
                        "本轮尚未确认停止，请刷新核对。",
                    ))
                }
            }
        };
        let db_res = {
            let mut st = state.storage.lock().expect("storage mutex poisoned");
            st.request_stop_turn_from(req_id, &state.actor_id, &req.group_id, &req.turn_id, source)
        };
        match db_res {
            Ok(outcome) => {
                let mut handles = Vec::new();
                if outcome.first_stop {
                    g.group_id = Some(req.group_id.clone());
                    g.stopping = true;
                    g.files.stop();
                    g.cancel_epoch = outcome.response.cancel_epoch;
                    g.stop_id = outcome.response.stop_id.clone();
                    handles = g.supervisors.values().cloned().collect();
                }
                (outcome, handles)
            }
            Err(err) => {
                if matches!(err.code, "STORAGE_UNAVAILABLE" | "STORAGE_BUSY")
                    && g.group_id.as_deref() == Some(req.group_id.as_str())
                {
                    g.stopping = true;
                    g.files.stop();
                    for h in g.supervisors.values() {
                        h.send_stop_once();
                    }
                    return Err(ApiError::new(
                        "STOP_OUTCOME_UNKNOWN",
                        "存储写入失败，已阻断新许可并尽力通知已验证运行停止，请按原轮次对账。",
                    ));
                }
                return Err(err);
            }
        }
    };

    if outcome.first_stop && outcome.response.status == "stopping" {
        let st = Arc::clone(state);
        let turn_id = req.turn_id.clone();
        let active_ids = outcome.active_dispatch_ids.clone();
        let wg = WorkerGuard::enter(Arc::clone(state));
        thread::spawn(move || {
            let _wg = wg;
            if matches!(
                st.config.offline_fault,
                Some(OfflineFaultMode::SiblingsHoldBot(_))
            ) {
                let mut bots: Vec<String> = handles_to_stop
                    .iter()
                    .map(|h| format!("{}:{}", h.bot_id, h.dispatch_id))
                    .collect();
                bots.sort();
                let _ = atomic_write_line(
                    &st.fault_dir().join("stop-scope"),
                    &format!("{} {}", turn_id, active_ids.join(",")),
                );
                let _ = atomic_write_line(&st.fault_dir().join("stop-scope-bots"), &bots.join(" "));
                let _ = os_proc::wait_until(
                    || st.fault_dir().join("proceed-stop").exists(),
                    Duration::from_secs(20),
                    "siblings proceed-stop barrier",
                );
            }
            for handle in handles_to_stop {
                handle.send_stop_once();
            }
        });
    }

    if outcome.first_stop && outcome.response.status == "stopped" {
        state.prune_gate(&req.turn_id, false);
    }
    to_json_val(&outcome.response)
}

fn spawn_dispatch_worker(state: Arc<DaemonState>, dispatch_id: String) {
    // A dispatch refused during shutdown stays queued in storage and is resumed by startup reconcile.
    let Some(wg) = WorkerGuard::enter_unless_shutdown(Arc::clone(&state)) else {
        return;
    };
    thread::spawn(move || {
        let _guard = wg;
        execute_dispatch(state, dispatch_id);
    });
}

fn park_at_checkpoint(state: &DaemonState, label: &str) {
    if let Ok(me) = os_proc::own_identity() {
        let _ = atomic_write_line(
            &state.fault_dir().join("checkpoint"),
            &format!("{label} {} {}", me.pid, me.stamp),
        );
    }
    if label.ends_with("-publish") {
        let _ = os_proc::wait_until(
            || state.fault_dir().join("proceed-publish").exists(),
            Duration::from_secs(30),
            "publication test barrier",
        );
    } else {
        thread::sleep(Duration::from_secs(30));
    }
}

fn abort_claimed_dispatch(
    state: &DaemonState,
    claimed: &ClaimedRun,
    gate: Option<&Arc<Mutex<TurnGate>>>,
    handle: Option<&Arc<SupervisorHandle>>,
    child: Option<&mut Child>,
    detail: &str,
) {
    if let Some(g) = gate {
        remove_supervisor_from_gate(g, &claimed.dispatch_id);
    }
    if let Some(h) = handle {
        h.send_stop_once();
        h.close_stdin();
    }
    if let Some(c) = child {
        let _ = os_proc::wait_child_bounded(c, Duration::from_secs(4));
    }
    let mut st = state.storage.lock().expect("storage mutex poisoned");
    let _ = st.mark_stop_outcome_unknown(
        &claimed.group_id,
        &claimed.turn_id,
        &claimed.dispatch_id,
        detail,
    );
}

fn execute_dispatch(state: Arc<DaemonState>, dispatch_id: String) {
    if matches!(
        state.config.offline_fault,
        Some(OfflineFaultMode::QueuedBeforeClaim)
    ) {
        park_at_checkpoint(&state, "queued-before-claim");
        return;
    }

    let claimed = loop {
        let mut st = state.storage.lock().expect("storage mutex poisoned");
        match st.retry_delay(&dispatch_id) {
            Ok(delay) if !delay.is_zero() => {
                drop(st);
                thread::sleep(delay.min(Duration::from_millis(250)));
                continue;
            }
            Err(err) => {
                eprintln!("retry receipt read failed for {dispatch_id}: {err}");
                return;
            }
            Ok(_) => {}
        }
        match st.claim_dispatch(&dispatch_id) {
            Ok(Some(c)) => break c,
            Ok(None) => return,
            Err(err) => {
                eprintln!("claim_dispatch failed for {dispatch_id}: {err}");
                return;
            }
        }
    };

    let real = state
        .storage
        .lock()
        .expect("storage mutex poisoned")
        .is_live(&claimed);
    let real = match real {
        Ok(v) => v,
        Err(_) => {
            abort_claimed_dispatch(
                &state,
                &claimed,
                None,
                None,
                None,
                "missing frozen execution mode",
            );
            return;
        }
    };
    let run_dir = state.data_dir.join("runs").join(&claimed.run_id);
    if fs::create_dir_all(&run_dir).is_err() {
        abort_claimed_dispatch(&state, &claimed, None, None, None, "create run_dir failed");
        return;
    }
    let _ = os_proc::set_mode(&run_dir, 0o700);

    let exe = match env::current_exe() {
        Ok(p) => p,
        Err(_) => {
            abort_claimed_dispatch(
                &state,
                &claimed,
                None,
                None,
                None,
                "resolve current_exe failed",
            );
            return;
        }
    };
    let mut child = match clean_child_command(&exe, &run_dir).and_then(|mut cmd| {
        if real {
            cmd.env(
                "SWARMBOT_SIGNED_CODEX",
                crate::agent::binary().ok_or_else(|| io::Error::other("Codex disabled"))?,
            );
        }
        cmd.arg("internal-supervisor")
            .arg(&run_dir)
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
    }) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("failed to spawn supervisor for {}: {err}", claimed.run_id);
            abort_claimed_dispatch(
                &state,
                &claimed,
                None,
                None,
                None,
                "spawn supervisor failed",
            );
            return;
        }
    };

    let Some(stdin_pipe) = child.stdin.take() else {
        abort_claimed_dispatch(
            &state,
            &claimed,
            None,
            None,
            Some(&mut child),
            "missing stdin pipe",
        );
        return;
    };
    let Some(stdout_pipe) = child.stdout.take() else {
        drop(stdin_pipe);
        abort_claimed_dispatch(
            &state,
            &claimed,
            None,
            None,
            Some(&mut child),
            "missing stdout pipe",
        );
        return;
    };
    let mut stdout_reader = BufReader::new(stdout_pipe);

    if os_proc::wait_until(|| run_dir.join("guard.id").exists(), WAIT_SHORT, "guard.id").is_err() {
        drop(stdin_pipe);
        abort_claimed_dispatch(
            &state,
            &claimed,
            None,
            None,
            Some(&mut child),
            "guard.id timeout",
        );
        return;
    }
    let guard_id =
        match fs::read_to_string(run_dir.join("guard.id")).and_then(|s| ProcIdentity::decode(&s)) {
            Ok(id) => id,
            Err(_) => {
                drop(stdin_pipe);
                abort_claimed_dispatch(
                    &state,
                    &claimed,
                    None,
                    None,
                    Some(&mut child),
                    "invalid guard.id",
                );
                return;
            }
        };
    if guard_id.pid != child.id() as i32
        || os_proc::identity(guard_id.pid) != Some(guard_id.clone())
    {
        drop(stdin_pipe);
        abort_claimed_dispatch(
            &state,
            &claimed,
            None,
            None,
            Some(&mut child),
            "guard identity mismatch",
        );
        return;
    }
    let boot = match os_proc::boot_id() {
        Ok(b) => b,
        Err(_) => {
            drop(stdin_pipe);
            abort_claimed_dispatch(
                &state,
                &claimed,
                None,
                None,
                Some(&mut child),
                "boot_id failed",
            );
            return;
        }
    };

    let registered_record = ProcessIdentityRecord {
        v: PROTOCOL_VERSION,
        owner_boot_id: boot.clone(),
        stage: "registered".into(),
        guard: guard_id.clone(),
        job: None,
        leaf: None,
    };
    {
        let mut st = state.storage.lock().expect("storage mutex poisoned");
        if st
            .register_supervisor(&claimed, &registered_record)
            .is_err()
        {
            drop(stdin_pipe);
            let _ = os_proc::wait_child_bounded(&mut child, Duration::from_secs(4));
            let _ = st.mark_stop_outcome_unknown(
                &claimed.group_id,
                &claimed.turn_id,
                &claimed.dispatch_id,
                "register_supervisor failed",
            );
            return;
        }
    }

    if matches!(
        state.config.offline_fault,
        Some(OfflineFaultMode::BeforePermit)
    ) {
        let _keep_alive = (stdin_pipe, child);
        park_at_checkpoint(&state, "registered-before-permit");
        return;
    }

    let handle = Arc::new(SupervisorHandle {
        dispatch_id: claimed.dispatch_id.clone(),
        bot_id: claimed.bot_id.clone(),
        stdin: Arc::new(Mutex::new(Some(stdin_pipe))),
        stop_sent: Arc::new(AtomicBool::new(false)),
    });

    let gate = state.gate_for(&claimed.turn_id);
    let stopped_before_register = {
        let mut g = gate.lock().expect("turn gate poisoned");
        g.group_id = Some(claimed.group_id.clone());
        if g.stopping || g.cancel_epoch != claimed.admitted_epoch {
            Some(g.stop_id.clone())
        } else {
            g.supervisors
                .insert(claimed.dispatch_id.clone(), Arc::clone(&handle));
            None
        }
    };

    if let Some(stop_id_opt) = stopped_before_register {
        let mut finalized = false;
        if let Some(stop_id) = stop_id_opt {
            handle.send_stop_once();
            finalized = drain_after_stop(
                &state,
                &claimed,
                &gate,
                &handle,
                &mut child,
                &mut stdout_reader,
                &stop_id,
                &boot,
                &registered_record,
            );
        } else {
            abort_claimed_dispatch(
                &state,
                &claimed,
                Some(&gate),
                Some(&handle),
                Some(&mut child),
                "stopped before register without persisted stop_id",
            );
        }
        state.prune_gate(&claimed.turn_id, !finalized);
        return;
    }

    if let Some(OfflineFaultMode::SiblingsHoldBot(ref held_bot)) = state.config.offline_fault {
        if held_bot == &claimed.bot_id {
            let _ = atomic_write_line(
                &state.fault_dir().join("late-registered"),
                &format!("{} {}", claimed.run_id, guard_id.encode()),
            );
            let _ = os_proc::wait_until(
                || state.fault_dir().join("try-late-permit").exists(),
                Duration::from_secs(20),
                "siblings try-late-permit barrier",
            );
        }
    }

    // Per-turn gate arbitration for PERMIT: serialized with StopTurn on this turn.
    let permit_outcome = {
        let g = gate.lock().expect("turn gate poisoned");
        if g.stopping || g.cancel_epoch != claimed.admitted_epoch {
            Err(g.stop_id.clone())
        } else {
            let st = state.storage.lock().expect("storage mutex poisoned");
            let fence_ok = st
                .check_permit_fence(&claimed, &guard_id, &boot, state.config.allow_offline_stub)
                .unwrap_or(false);
            let live_ok = os_proc::identity(guard_id.pid) == Some(guard_id.clone());
            if fence_ok && live_ok {
                let sent = if let Ok(mut pipe_guard) = handle.stdin.lock() {
                    pipe_guard
                        .as_mut()
                        .is_some_and(|p| writeln!(p, "PERMIT").is_ok() && p.flush().is_ok())
                } else {
                    false
                };
                if sent {
                    Ok(())
                } else {
                    Err(None)
                }
            } else {
                Err(g.stop_id.clone())
            }
        }
    };

    if let Err(stop_id_opt) = permit_outcome {
        {
            let mut st = state.storage.lock().expect("storage mutex poisoned");
            let _ = st.record_audit(AuditEntry {
                actor_source: "system",
                actor_user: "runtime",
                request_id: &crate::new_uuid(),
                action: "dispatch.permit",
                target_type: "dispatch",
                target_id: Some(&claimed.dispatch_id),
                outcome: "denied",
                error_code: Some("PERMIT_DENIED_BY_FENCE"),
                summary: json!({"turnId": claimed.turn_id, "runId": claimed.run_id, "botId": claimed.bot_id}),
            });
        }
        if matches!(
            state.config.offline_fault,
            Some(OfflineFaultMode::SiblingsHoldBot(_))
        ) {
            let _ = atomic_write_line(
                &state.fault_dir().join("late-permit-denied"),
                &format!("{} {}", claimed.run_id, claimed.bot_id),
            );
        }
        let mut finalized = false;
        if let Some(stop_id) = stop_id_opt {
            if !matches!(
                state.config.offline_fault,
                Some(OfflineFaultMode::SiblingsHoldBot(_))
            ) {
                handle.send_stop_once();
            }
            finalized = drain_after_stop(
                &state,
                &claimed,
                &gate,
                &handle,
                &mut child,
                &mut stdout_reader,
                &stop_id,
                &boot,
                &registered_record,
            );
        } else {
            abort_claimed_dispatch(
                &state,
                &claimed,
                Some(&gate),
                Some(&handle),
                Some(&mut child),
                "permit denied without stop_id",
            );
        }
        state.prune_gate(&claimed.turn_id, !finalized);
        return;
    }

    let first_line = match read_line_trimmed(&mut stdout_reader) {
        Ok(line) => line,
        Err(_) => {
            abort_claimed_dispatch(
                &state,
                &claimed,
                Some(&gate),
                Some(&handle),
                Some(&mut child),
                "supervisor closed stdout before READY",
            );
            state.prune_gate(&claimed.turn_id, true);
            return;
        }
    };

    if first_line.starts_with("DRAIN ") {
        let finalized = handle_drain_line(
            &state,
            &claimed,
            &gate,
            &handle,
            &mut child,
            &first_line,
            &boot,
            &registered_record,
        );
        state.prune_gate(&claimed.turn_id, !finalized);
        return;
    }

    let (job_id, leaf_id) = match parse_ready_ancestry(&run_dir, &guard_id, &first_line) {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("invalid READY for {}: {err}", claimed.run_id);
            abort_claimed_dispatch(
                &state,
                &claimed,
                Some(&gate),
                Some(&handle),
                Some(&mut child),
                "READY receipt ancestry check failed",
            );
            state.prune_gate(&claimed.turn_id, true);
            return;
        }
    };

    let live_ancestry = os_proc::identity(job_id.pid) == Some(job_id.clone())
        && os_proc::identity(leaf_id.pid) == Some(leaf_id.clone());
    if !live_ancestry {
        // Handle fast StopTurn that drained & exited job/leaf right after supervisor printed READY.
        if let Some(sid) = resolve_stop_id(&state, &gate, &claimed.turn_id) {
            let stop_record = ProcessIdentityRecord {
                v: PROTOCOL_VERSION,
                owner_boot_id: boot.clone(),
                stage: "accepted".into(),
                guard: guard_id.clone(),
                job: Some(job_id),
                leaf: Some(leaf_id),
            };
            handle.send_stop_once();
            let finalized = drain_after_stop(
                &state,
                &claimed,
                &gate,
                &handle,
                &mut child,
                &mut stdout_reader,
                &sid,
                &boot,
                &stop_record,
            );
            state.prune_gate(&claimed.turn_id, !finalized);
        } else {
            abort_claimed_dispatch(
                &state,
                &claimed,
                Some(&gate),
                Some(&handle),
                Some(&mut child),
                "READY processes vanished without stop_id",
            );
            state.prune_gate(&claimed.turn_id, true);
        }
        return;
    }

    if matches!(
        state.config.offline_fault,
        Some(OfflineFaultMode::LostStartAck)
    ) {
        let _keep_alive = (handle, child, stdout_reader);
        park_at_checkpoint(&state, "start-ack-read-not-committed");
        return;
    }

    let accepted_record = ProcessIdentityRecord {
        v: PROTOCOL_VERSION,
        owner_boot_id: boot.clone(),
        stage: "accepted".into(),
        guard: guard_id.clone(),
        job: Some(job_id.clone()),
        leaf: Some(leaf_id.clone()),
    };

    let accept_res = {
        let mut st = state.storage.lock().expect("storage mutex poisoned");
        st.commit_start_accepted(&claimed, &accepted_record)
    };
    match accept_res {
        Ok(true) => {}
        Ok(false) => {
            let stop_id = resolve_stop_id(&state, &gate, &claimed.turn_id);
            handle.send_stop_once();
            let mut finalized = false;
            match stop_id {
                Some(sid) => {
                    finalized = drain_after_stop(
                        &state,
                        &claimed,
                        &gate,
                        &handle,
                        &mut child,
                        &mut stdout_reader,
                        &sid,
                        &boot,
                        &accepted_record,
                    );
                }
                None => abort_claimed_dispatch(
                    &state,
                    &claimed,
                    Some(&gate),
                    Some(&handle),
                    Some(&mut child),
                    "start acceptance fenced without stop_id",
                ),
            }
            state.prune_gate(&claimed.turn_id, !finalized);
            return;
        }
        Err(_) => {
            abort_claimed_dispatch(
                &state,
                &claimed,
                Some(&gate),
                Some(&handle),
                Some(&mut child),
                "storage error during commit_start_accepted",
            );
            state.prune_gate(&claimed.turn_id, true);
            return;
        }
    }

    if matches!(
        state.config.offline_fault,
        Some(OfflineFaultMode::AfterStartAck)
    ) {
        let _keep_alive = (handle, child, stdout_reader);
        park_at_checkpoint(&state, "started-ack-persisted");
        return;
    }

    let mut prepared = None;
    let mut local_error = None;
    let work = if real {
        let build = || -> ApiResult<_> {
            let fence = gate.lock().expect("turn gate poisoned").files.clone();
            let (mut live, mut plan) = {
                let st = state.storage.lock().expect("storage mutex poisoned");
                let live = st.agent_task(&claimed)?;
                let plan = if live.writer {
                    st.artifact_plan(&claimed)?
                } else {
                    None
                };
                if let Some(p) = &plan {
                    p.validate_input(&st, &claimed)?
                }
                (live, plan)
            };
            if let Some(p) = &mut plan {
                p.prepare(&state.data_dir, &claimed.run_id, &fence, &mut live.task)?;
            }
            let member = live.task.phase == "member";
            let payload = json!(live.task).to_string();
            Ok((live, (payload, Duration::ZERO, member, false, plan.map(Ok))))
        };
        match build() {
            Ok((live, work)) => {
                prepared = Some(live);
                Ok(work)
            }
            Err(e) => {
                local_error = Some(e);
                Ok(("null".into(), Duration::ZERO, false, false, None))
            }
        }
    } else {
        let st = state.storage.lock().expect("storage mutex poisoned");
        st.offline_work(&claimed, state.config.allow_offline_stub)
            .and_then(|work| {
                let is_member = matches!(work, offline::Work::Member { .. });
                let inject_failure = is_member
                    && matches!(&state.config.offline_fault, Some(OfflineFaultMode::RecoverableMember(bots)) if bots.contains(&claimed.bot_id))
                    && st.fault_target(&claimed)?;
                let payload = if inject_failure {
                    RECOVERY_STUB_PAYLOAD.to_owned()
                } else {
                    serde_json::to_string(&work).map_err(|e| ApiError::new("STORAGE_UNAVAILABLE", e.to_string()))?
                };
                let window = match work {
                    offline::Work::Planner { .. } => Duration::from_millis(300),
                    offline::Work::Member { .. } => Duration::from_millis(1600),
                    offline::Work::Summary { .. } => Duration::from_millis(400),
                };
                let plan = if is_member {st.artifact_plan(&claimed).transpose()}else{None};
                Ok((payload, window, is_member, inject_failure,plan))
            })
    };
    let (work, progress_window, is_member, inject_failure, mut plan) = match work {
        Ok(work) => work,
        Err(_) => {
            abort_claimed_dispatch(
                &state,
                &claimed,
                Some(&gate),
                Some(&handle),
                Some(&mut child),
                "failed to prepare offline work",
            );
            state.prune_gate(&claimed.turn_id, true);
            return;
        }
    };
    if state.config.offline_hold_until_finish {
        let turn_finish = state
            .fault_dir()
            .join(format!("finish-turn-{}", claimed.turn_id));
        let run_finish = run_dir.join("trigger-finish");
        let g_clone = Arc::clone(&gate);
        let h_clone = Arc::clone(&handle);
        let wg_finish = WorkerGuard::enter(Arc::clone(&state));
        thread::spawn(move || {
            let _wg = wg_finish;
            let _ = os_proc::wait_until(
                || {
                    turn_finish.exists()
                        || run_finish.exists()
                        || g_clone.lock().is_ok_and(|g| g.stopping)
                },
                Duration::from_secs(30),
                "hold-until-finish or stop",
            );
            h_clone.send_finish_if_allowed(&g_clone, &work);
        });
    } else {
        // Leave a bounded observation window for the progress card and per-turn stop.
        let _ = os_proc::wait_until(
            || gate.lock().is_ok_and(|g| g.stopping),
            progress_window,
            "offline progress window",
        );
        handle.send_finish_if_allowed(&gate, &work);
    }

    let final_line = match read_line_trimmed(&mut stdout_reader) {
        Ok(line) => line,
        Err(_) => {
            abort_claimed_dispatch(
                &state,
                &claimed,
                Some(&gate),
                Some(&handle),
                Some(&mut child),
                "supervisor exited without final or drain receipt",
            );
            state.prune_gate(&claimed.turn_id, true);
            return;
        }
    };

    if final_line.starts_with("DRAIN ") {
        let finalized = handle_drain_line(
            &state,
            &claimed,
            &gate,
            &handle,
            &mut child,
            &final_line,
            &boot,
            &accepted_record,
        );
        state.prune_gate(&claimed.turn_id, !finalized);
        return;
    }

    let exited_ok = os_proc::wait_child_bounded(&mut child, Duration::from_secs(4))
        .ok()
        .flatten()
        .is_some_and(|s| s.success());
    if !exited_ok || !matches!(final_line.as_str(), "FINAL completed" | "FINAL failed") {
        abort_claimed_dispatch(
            &state,
            &claimed,
            Some(&gate),
            Some(&handle),
            None,
            "supervisor normal completion failed or malformed final line",
        );
        state.prune_gate(&claimed.turn_id, true);
        return;
    }

    let accepted_json = serde_json::to_string(&accepted_record).unwrap_or_default();
    let drain_verdict =
        storage::validate_cleanup_witness(&state.data_dir, &claimed.run_id, &accepted_json, &boot);
    if drain_verdict.as_deref() != Some("tree_exited") {
        abort_claimed_dispatch(
            &state,
            &claimed,
            Some(&gate),
            Some(&handle),
            None,
            "completed run lacked verified tree_exited cleanup witness",
        );
        state.prune_gate(&claimed.turn_id, true);
        return;
    }

    if matches!(
        state.config.offline_fault,
        Some(OfflineFaultMode::LostFinalReceipt)
    ) {
        remove_supervisor_from_gate(&gate, &claimed.dispatch_id);
        park_at_checkpoint(&state, "terminal-receipt-read-not-committed");
        return;
    }

    let output_path = run_dir.join(if real {
        "agent-output"
    } else {
        "fixture-output"
    });
    let mut output = if final_line == "FINAL completed" {
        storage::read_nofollow_text(
            &output_path,
            if real {
                256 * 1024
            } else {
                offline::MAX_OUTPUT_BYTES
            },
        )
        .filter(|raw| !raw.trim().is_empty())
    } else {
        None
    };
    let recoverable = inject_failure
        && final_line == "FINAL failed"
        && storage::read_nofollow_text(&run_dir.join(RECOVERY_STUB_MARKER), 128)
            .is_some_and(|marker| marker.trim() == RECOVERABLE_REASON);
    let mut live_reason = String::new();
    let (success, summary) = if real {
        let result = (|| -> ApiResult<_> {
            if let Some(e) = local_error {
                return Err(e);
            }
            let Some(answer) = output
                .as_deref()
                .and_then(|s| serde_json::from_str::<crate::agent::Answer>(s).ok())
            else {
                let code = storage::read_nofollow_text(&run_dir.join("agent-error"), 128)
                    .unwrap_or_default();
                let code = match code.trim() {
                    crate::agent::RETRY
                        if is_member
                            && state
                                .storage
                                .lock()
                                .expect("storage mutex poisoned")
                                .fault_target(&claimed)? =>
                    {
                        crate::agent::RETRY
                    }
                    "SUBSCRIPTION_UNVERIFIED" => "SUBSCRIPTION_UNVERIFIED",
                    "TOKEN_BUDGET_EXCEEDED" => "TOKEN_BUDGET_EXCEEDED",
                    "AGENT_TIMEOUT" => "AGENT_TIMEOUT",
                    "AGENT_EOF" => "AGENT_EOF",
                    "AGENT_IO" => "AGENT_IO",
                    "AGENT_INTERRUPTED" => "AGENT_INTERRUPTED",
                    "AGENT_PROTOCOL_ERROR" => "AGENT_PROTOCOL_ERROR",
                    "" => "AGENT_RECEIPT_MISSING",
                    crate::agent::UNAVAILABLE
                        if is_member
                            && state
                                .storage
                                .lock()
                                .expect("storage mutex poisoned")
                                .fault_target(&claimed)? =>
                    {
                        crate::agent::UNAVAILABLE
                    }
                    crate::agent::UNAVAILABLE => "MODEL_NOT_LISTED",
                    "TOOL_DENIED" => "TOOL_DENIED",
                    _ => "AGENT_FAILED",
                };
                return Err(ApiError::new(code, "真实 CLI 未取得合规结果，未写回。"));
            };
            let tokens = answer.tokens;
            let result = prepared
                .as_ref()
                .ok_or_else(|| ApiError::new("AGENT_FAILED", "缺少请求。"))?
                .answer(answer)?;
            if result.edits.is_empty()
                && (plan.is_none() || result.telemetry.get("question").is_some())
            {
                plan = None
            } else if let Some(Ok(p)) = &mut plan {
                if !result.edits.is_empty() {
                    p.stage(
                        &prepared.as_ref().expect("validated task").task.input["files"],
                        result.edits,
                        tokens,
                    )?;
                }
            } else {
                return Err(ApiError::new("GATE_FAILED", "缺少本轮工作区写许可。"));
            }
            output = Some(if is_member {
                result.telemetry.to_string()
            } else {
                result.text.clone()
            });
            Ok(if is_member {
                result.text
            } else {
                "真实 Agent 已返回。".into()
            })
        })();
        match result {
            Ok(summary) => (true, summary),
            Err(e) => {
                live_reason = e.code.to_owned();
                (false, format!("{} · {}", e.code, e.message))
            }
        }
    } else {
        match output.as_deref() {
            Some(raw) if is_member => (true, raw.trim_end().to_owned()),
            Some(_) => (true, "离线处理已完成（未调用模型）。".to_owned()),
            None if recoverable => (
                false,
                "离线成员遇到已确认的可恢复故障，进程树已退出。".to_owned(),
            ),
            None => (false, "离线处理失败，未取得有效输出。".to_owned()),
        }
    };
    // Serialize completion commit with StopTurn on this turn's TurnGate so stop/complete never drop a verified drain proof.
    let now = now_ms();
    let mut receipt = RunReceipt {
        v: PROTOCOL_VERSION,
        execution_id: claimed.execution_id.clone(),
        dispatch_id: claimed.dispatch_id.clone(),
        run_id: claimed.run_id.clone(),
        attempt_epoch: claimed.admitted_epoch,
        status: if success { "completed" } else { "failed" }.into(),
        reason_code: if success {
            "OK"
        } else if real {
            &live_reason
        } else if recoverable {
            RECOVERABLE_REASON
        } else {
            "OFFLINE_OUTPUT_FAILED"
        }
        .into(),
        exit_code: (final_line == "FINAL completed").then_some(0),
        finished_at_ms: now,
        summary: Some(summary),
        output_ref: None,
    };
    let normal_drain = DrainReceipt {
        v: PROTOCOL_VERSION,
        execution_id: claimed.execution_id.clone(),
        run_id: claimed.run_id.clone(),
        attempt_epoch: claimed.admitted_epoch,
        stop_id: None,
        verdict: "tree_exited".into(),
        observed_at_ms: now,
        owner_boot_id: boot.clone(),
    };

    let stopped_finalized = {
        // A stopped writer waiting behind another volume needs no publication slot to drain.
        let _queue = if plan.is_some() && success {
            loop {
                match PUBLISH.try_lock() {
                    Ok(guard) => break Some(guard),
                    Err(std::sync::TryLockError::WouldBlock) => {
                        if gate.lock().expect("turn gate poisoned").stopping {
                            break None;
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(std::sync::TryLockError::Poisoned(_)) => panic!("publish mutex poisoned"),
                }
            }
        } else {
            None
        };
        let mut g = gate.lock().expect("turn gate poisoned");
        g.supervisors.remove(&claimed.dispatch_id);
        let publish = if let Some(plan) = plan.filter(|_| success && !g.stopping) {
            let permitted = plan.and_then(|p| {
                p.permit(
                    &mut state.storage.lock().expect("storage mutex poisoned"),
                    &claimed,
                    &receipt,
                    &normal_drain,
                )?;
                Ok(p)
            });
            match permitted {
                Err(error) => {
                    storage::artifacts::blocked(&mut receipt, error);
                    Ok(())
                }
                Ok(plan) => {
                    // The accepted slot keeps Stop at "stopping" until publication is accounted for.
                    let fence = g.files.clone();
                    drop(g);
                    if state.config.offline_fault == Some(OfflineFaultMode::BeforePublish) {
                        park_at_checkpoint(&state, "before-publish");
                    }
                    let outcome = plan.publish(
                        &state.storage,
                        &state.data_dir,
                        &mut receipt,
                        &claimed,
                        &fence,
                        || {
                            let g = gate.lock().expect("turn gate poisoned");
                            if g.stopping {
                                return Err(ApiError::new(
                                    "WORKSPACE_STOPPED",
                                    "已停止，不再创建隔离槽。",
                                ));
                            }
                            state
                                .storage
                                .lock()
                                .expect("storage mutex poisoned")
                                .admit_stage(&claimed)?;
                            Ok(g)
                        },
                    );
                    if state.config.offline_fault == Some(OfflineFaultMode::AfterPublish) {
                        park_at_checkpoint(&state, "after-publish");
                    }
                    g = gate.lock().expect("turn gate poisoned");
                    outcome
                }
            }
        } else {
            Ok(())
        };
        let mut st = state.storage.lock().expect("storage mutex poisoned");
        let result = if !g.stopping
            && real
            && matches!(
                live_reason.as_str(),
                "AGENT_TIMEOUT"
                    | "AGENT_EOF"
                    | "AGENT_IO"
                    | "AGENT_PROTOCOL_ERROR"
                    | "AGENT_RECEIPT_MISSING"
            ) {
            Err(ApiError::new("OUTCOME_UNKNOWN", live_reason.clone()))
        } else if let Err(e) = publish {
            Err(e)
        } else if g.stopping && g.stop_id.is_none() {
            Err(ApiError::new(
                "OUTCOME_UNKNOWN",
                "停止围栏已关闭但未确认落盘。",
            ))
        } else {
            st.commit_dispatch_result(
                &claimed,
                &receipt,
                &normal_drain,
                output.as_deref(),
                state.config.allow_offline_stub,
            )
        };
        match result {
            Ok(Some(queued)) => {
                for next in queued {
                    spawn_dispatch_worker(Arc::clone(&state), next);
                }
                false
            }
            Ok(None) => {
                // StopTurn won before completion committed; commit the verified tree_exited drain under the active stop_id.
                let stop_id = g
                    .stop_id
                    .clone()
                    .or_else(|| st.current_turn_stop_id(&claimed.turn_id).ok().flatten());
                if let Some(sid) = stop_id {
                    let stop_drain = DrainReceipt {
                        v: PROTOCOL_VERSION,
                        execution_id: claimed.execution_id.clone(),
                        run_id: claimed.run_id.clone(),
                        attempt_epoch: claimed.admitted_epoch,
                        stop_id: Some(sid.clone()),
                        verdict: "tree_exited".into(),
                        observed_at_ms: now,
                        owner_boot_id: boot,
                    };
                    match st.commit_cancel_result(&claimed, &sid, &stop_drain, Some(&receipt)) {
                        Ok(fin) => fin,
                        Err(_) => {
                            let _ = st.mark_stop_outcome_unknown(
                                &claimed.group_id,
                                &claimed.turn_id,
                                &claimed.dispatch_id,
                                "failed committing stop drain after raced completion",
                            );
                            false
                        }
                    }
                } else {
                    let _ = st.mark_stop_outcome_unknown(
                        &claimed.group_id,
                        &claimed.turn_id,
                        &claimed.dispatch_id,
                        "completion fenced without persisted stop_id",
                    );
                    false
                }
            }
            Err(err) => {
                let _ = st.mark_stop_outcome_unknown(
                    &claimed.group_id,
                    &claimed.turn_id,
                    &claimed.dispatch_id,
                    if err.code == "OUTCOME_UNKNOWN" {
                        &err.message
                    } else {
                        "storage error committing completed run"
                    },
                );
                false
            }
        }
    };
    if let Some(output) = output {
        if let Err(err) = fs::remove_file(&output_path) {
            eprintln!(
                "offline result cleanup failed for {} ({} bytes): {err}",
                claimed.run_id,
                output.len()
            );
        }
    }
    state.prune_gate(&claimed.turn_id, !stopped_finalized);
}

#[allow(clippy::too_many_arguments)]
fn handle_drain_line(
    state: &Arc<DaemonState>,
    claimed: &ClaimedRun,
    gate: &Arc<Mutex<TurnGate>>,
    handle: &Arc<SupervisorHandle>,
    child: &mut Child,
    line: &str,
    boot: &str,
    identity_record: &ProcessIdentityRecord,
) -> bool {
    match resolve_stop_id(state, gate, &claimed.turn_id) {
        Some(sid) => finalize_stop_line(
            state,
            claimed,
            gate,
            child,
            line,
            &sid,
            boot,
            identity_record,
        ),
        None => {
            abort_claimed_dispatch(
                state,
                claimed,
                Some(gate),
                Some(handle),
                Some(child),
                "DRAIN received without persisted stop_id",
            );
            false
        }
    }
}

fn resolve_stop_id(
    state: &DaemonState,
    gate: &Arc<Mutex<TurnGate>>,
    turn_id: &str,
) -> Option<String> {
    if let Some(sid) = gate.lock().expect("turn gate poisoned").stop_id.clone() {
        return Some(sid);
    }
    state
        .storage
        .lock()
        .expect("storage mutex poisoned")
        .current_turn_stop_id(turn_id)
        .ok()
        .flatten()
}

#[allow(clippy::too_many_arguments)]
fn drain_after_stop(
    state: &Arc<DaemonState>,
    claimed: &ClaimedRun,
    gate: &Arc<Mutex<TurnGate>>,
    handle: &Arc<SupervisorHandle>,
    child: &mut Child,
    stdout_reader: &mut BufReader<ChildStdout>,
    stop_id: &str,
    boot: &str,
    identity_record: &ProcessIdentityRecord,
) -> bool {
    let mut line = match read_line_trimmed(stdout_reader) {
        Ok(l) => l,
        Err(_) => {
            abort_claimed_dispatch(
                state,
                claimed,
                Some(gate),
                Some(handle),
                Some(child),
                "missing supervisor drain reply",
            );
            return false;
        }
    };
    if line.starts_with("READY ") {
        handle.send_stop_once();
        match read_line_trimmed(stdout_reader) {
            Ok(next) => line = next,
            Err(_) => {
                abort_claimed_dispatch(
                    state,
                    claimed,
                    Some(gate),
                    Some(handle),
                    Some(child),
                    "missing drain reply after READY",
                );
                return false;
            }
        }
    }
    finalize_stop_line(
        state,
        claimed,
        gate,
        child,
        &line,
        stop_id,
        boot,
        identity_record,
    )
}

#[allow(clippy::too_many_arguments)]
fn finalize_stop_line(
    state: &Arc<DaemonState>,
    claimed: &ClaimedRun,
    gate: &Arc<Mutex<TurnGate>>,
    child: &mut Child,
    line: &str,
    stop_id: &str,
    boot: &str,
    identity_record: &ProcessIdentityRecord,
) -> bool {
    remove_supervisor_from_gate(gate, &claimed.dispatch_id);
    let exited_ok = os_proc::wait_child_bounded(child, Duration::from_secs(4))
        .ok()
        .flatten()
        .is_some_and(|s| s.success());
    let ident_json = serde_json::to_string(identity_record).unwrap_or_default();
    let proof =
        storage::validate_cleanup_witness(&state.data_dir, &claimed.run_id, &ident_json, boot);

    let Some(verdict) = proof else {
        let mut st = state.storage.lock().expect("storage mutex poisoned");
        let _ = st.mark_stop_outcome_unknown(
            &claimed.group_id,
            &claimed.turn_id,
            &claimed.dispatch_id,
            "cleanup witness or OS exit verification failed",
        );
        return false;
    };

    if !exited_ok || line != format!("DRAIN {verdict}") {
        let mut st = state.storage.lock().expect("storage mutex poisoned");
        let _ = st.mark_stop_outcome_unknown(
            &claimed.group_id,
            &claimed.turn_id,
            &claimed.dispatch_id,
            "supervisor drain reply conflicted with verified cleanup witness",
        );
        return false;
    }

    let drain = DrainReceipt {
        v: PROTOCOL_VERSION,
        execution_id: claimed.execution_id.clone(),
        run_id: claimed.run_id.clone(),
        attempt_epoch: claimed.admitted_epoch,
        stop_id: Some(stop_id.to_owned()),
        verdict,
        observed_at_ms: now_ms(),
        owner_boot_id: boot.to_owned(),
    };
    let mut st = state.storage.lock().expect("storage mutex poisoned");
    match st.commit_run_cancelled_with_drain(claimed, stop_id, &drain) {
        Ok(finalized) => finalized,
        Err(_) => {
            let _ = st.mark_stop_outcome_unknown(
                &claimed.group_id,
                &claimed.turn_id,
                &claimed.dispatch_id,
                "storage error committing stop drain receipt",
            );
            false
        }
    }
}

fn remove_supervisor_from_gate(gate: &Arc<Mutex<TurnGate>>, dispatch_id: &str) {
    if let Ok(mut g) = gate.lock() {
        g.supervisors.remove(dispatch_id);
    }
}

fn read_line_trimmed(reader: &mut BufReader<ChildStdout>) -> io::Result<String> {
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "supervisor stdout closed",
        ));
    }
    Ok(line.trim().to_owned())
}

fn parse_ready_ancestry(
    run_dir: &Path,
    guard_id: &ProcIdentity,
    line: &str,
) -> io::Result<(ProcIdentity, ProcIdentity)> {
    let words: Vec<_> = line.split_whitespace().collect();
    if words.len() != 5 || words[0] != "READY" {
        return Err(io::Error::other(format!(
            "unexpected supervisor reply: {line}"
        )));
    }
    let job = ProcIdentity::decode(&fs::read_to_string(run_dir.join("job.id"))?)?;
    let leaf = ProcIdentity::decode(&fs::read_to_string(run_dir.join("leaf.id"))?)?;
    let reported_job_pid: i32 = words[1].parse().map_err(io::Error::other)?;
    let reported_leaf_pid: i32 = words[3].parse().map_err(io::Error::other)?;
    if reported_job_pid != job.pid
        || words[2] != job.stamp
        || reported_leaf_pid != leaf.pid
        || words[4] != leaf.stamp
        || job.ppid != guard_id.pid
        || job.pgid != job.pid
        || leaf.ppid != job.pid
        || leaf.pgid != job.pgid
    {
        return Err(io::Error::other(
            "READY receipt does not match verified OS process ancestry",
        ));
    }
    Ok((job, leaf))
}

fn to_json_val<T: serde::Serialize>(val: &T) -> ApiResult<Value> {
    serde_json::to_value(val)
        .map_err(|e| ApiError::new("INTERNAL_ERROR", format!("响应序列化失败：{e}")))
}

pub fn call_uds(data_dir: &Path, op: &str, body: Value) -> ApiResult<Value> {
    let resolved = storage::validate_data_dir(data_dir)?;
    if let Some(secret) = V2_DAEMONS
        .get()
        .and_then(|map| map.lock().ok().and_then(|g| g.get(&resolved).copied()))
    {
        return call_uds_v2(&resolved, &secret, op, body, None);
    }
    let sock_dir = socket_dir_path(&resolved);
    let sock_path = sock_dir.join(
        if matches!(
            op,
            "StopTurn" | "WebStopTurn" | "StopDirect" | "StopSelection" | "CancelBotRun"
        ) && sock_dir.join("stop.sock").try_exists().unwrap_or(true)
        {
            "stop.sock"
        } else {
            "runtime.sock"
        },
    );
    storage::reject_if_symlink(&sock_path)?;
    let mut stream = UnixStream::connect(&sock_path)
        .map_err(|e| ApiError::new("DAEMON_UNAVAILABLE", format!("连接私有执行进程失败：{e}")))?;
    let _ = stream.set_read_timeout(Some(UDS_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(UDS_IO_TIMEOUT));
    let env = RequestEnvelope {
        v: PROTOCOL_VERSION,
        request_id: crate::new_uuid(),
        op: op.to_owned(),
        body,
    };
    let payload = serde_json::to_vec(&env)
        .map_err(|e| ApiError::new("INVALID_REQUEST", format!("请求编码失败：{e}")))?;
    write_frame(&mut stream, &payload, MAX_REQUEST_BYTES)
        .map_err(|e| ApiError::new("DAEMON_UNAVAILABLE", format!("发送请求帧失败：{e}")))?;
    let resp_bytes = read_frame(&mut stream, MAX_RESPONSE_BYTES)
        .map_err(|e| ApiError::new("DAEMON_UNAVAILABLE", format!("读取响应帧失败：{e}")))?;
    serde_json::from_slice(&resp_bytes)
        .map_err(|e| ApiError::new("INVALID_RESPONSE", format!("解析响应失败：{e}")))
}

pub fn call_uds_v2(
    data_dir: &Path,
    secret: &[u8; 32],
    op: &str,
    body: Value,
    intent_id: Option<String>,
) -> ApiResult<Value> {
    call_uds_v2_on_socket(
        data_dir,
        secret,
        matches!(
            op,
            "StopTurn"
                | "WebStopTurn"
                | "WorkbenchStop"
                | "StopDirect"
                | "StopSelection"
                | "CancelBotRun"
        ),
        op,
        body,
        intent_id,
    )
}

pub fn call_uds_v2_on_socket(
    data_dir: &Path,
    secret: &[u8; 32],
    use_stop_sock: bool,
    op: &str,
    body: Value,
    intent_id: Option<String>,
) -> ApiResult<Value> {
    let resolved = storage::validate_data_dir(data_dir)?;
    let role = if use_stop_sock { "stop" } else { "runtime" };
    let sock_dir = socket_dir_path(&resolved);
    let sock_path = sock_dir.join(if use_stop_sock {
        "stop.sock"
    } else {
        "runtime.sock"
    });
    storage::reject_if_symlink(&sock_path)?;
    let mut stream = UnixStream::connect(&sock_path)
        .map_err(|e| ApiError::new("DAEMON_UNAVAILABLE", format!("连接私有执行进程失败：{e}")))?;
    let _ = stream.set_read_timeout(Some(UDS_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(UDS_IO_TIMEOUT));

    let client_nonce = crate::new_uuid();
    let hello = serde_json::to_vec(&HandshakeClient {
        nonce: client_nonce.clone(),
        role: role.to_owned(),
    })
    .map_err(|e| ApiError::new("INVALID_REQUEST", e.to_string()))?;
    write_frame(&mut stream, &hello, 4096)
        .map_err(|e| ApiError::new("DAEMON_UNAVAILABLE", format!("发送 v2 握手失败：{e}")))?;

    let challenge_bytes = read_frame(&mut stream, MAX_RESPONSE_BYTES)
        .map_err(|e| ApiError::new("DENIED", format!("读取 v2 握手挑战失败：{e}")))?;
    if let Ok(err) = serde_json::from_slice::<ErrorBody>(&challenge_bytes) {
        return Err(ApiError::new("DENIED", err.error));
    }
    let challenge: HandshakeServer = serde_json::from_slice(&challenge_bytes)
        .map_err(|e| ApiError::new("DENIED", format!("解析 v2 握手挑战失败：{e}")))?;
    let expected_server_mac = handshake_mac(
        secret,
        "S",
        &client_nonce,
        &challenge.nonce,
        &challenge.boot_id,
        challenge.protocol_version,
        role,
    );
    if !challenge.ok
        || challenge.protocol_version != PROTOCOL_VERSION_V2
        || !constant_time_eq_hex(&challenge.mac, &expected_server_mac)
    {
        return Err(ApiError::new("DENIED", "服务端 v2 HMAC 校验失败"));
    }

    let client_mac = handshake_mac(
        secret,
        "C",
        &client_nonce,
        &challenge.nonce,
        &challenge.boot_id,
        PROTOCOL_VERSION_V2,
        role,
    );
    let verify = serde_json::to_vec(&HandshakeVerify { mac: client_mac })
        .map_err(|e| ApiError::new("INVALID_REQUEST", e.to_string()))?;
    write_frame(&mut stream, &verify, 4096)
        .map_err(|e| ApiError::new("DAEMON_UNAVAILABLE", format!("发送 v2 握手确认失败：{e}")))?;

    let env = RequestEnvelopeV2 {
        v: PROTOCOL_VERSION_V2,
        request_id: crate::new_uuid(),
        op: op.to_owned(),
        body,
        intent_id,
    };
    let payload = serde_json::to_vec(&env)
        .map_err(|e| ApiError::new("INVALID_REQUEST", format!("请求编码失败：{e}")))?;
    write_frame(&mut stream, &payload, MAX_REQUEST_BYTES)
        .map_err(|e| ApiError::new("DAEMON_UNAVAILABLE", format!("发送请求帧失败：{e}")))?;
    let resp_bytes = read_frame(&mut stream, MAX_RESPONSE_BYTES)
        .map_err(|e| ApiError::new("DAEMON_UNAVAILABLE", format!("读取响应帧失败：{e}")))?;
    let reply: Value = serde_json::from_slice(&resp_bytes)
        .map_err(|e| ApiError::new("INVALID_RESPONSE", format!("解析响应失败：{e}")))?;
    let Some(size) = reply["workbenchReplyBytes"].as_u64() else { return Ok(reply); };
    let invalid = || ApiError::new("INVALID_RESPONSE", "工作台响应分帧无效。");
    if reply["requestId"] != env.request_id || size > 64 * 1024 * 1024 ||
        !(env.body["pagedGroups"] == true || (op == "ReadHistory" && env.body["view"] == "workbench"))
    {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    let limit = if matches!(op, "WorkbenchSnapshot" | "ReadHistory") { 31 * 1024 } else { MAX_RESPONSE_BYTES };
    while bytes.len() < size as usize {
        let n = limit.min(size as usize - bytes.len());
        let frame = read_frame(&mut stream, n).map_err(|_| invalid())?;
        if frame.len() != n { return Err(invalid()); }
        bytes.extend_from_slice(&frame);
    }
    let full: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if full["requestId"] != env.request_id { return Err(invalid()); }
    Ok(full)
}

#[cfg(all(test, target_os = "macos"))]
mod isolation {
    use super::*;
    #[test]
    fn worker_isolation() {
        let child = "SWARMBOT_ISOLATION_CHILD";
        if let Some(root) = std::env::var_os(child) {
            let base = PathBuf::from(root);
            let dir = base.join("runs");
            confine_worker(&dir).unwrap();
            atomic_write_line(&dir.join("output"), "ok").unwrap();
            assert_eq!(fs::read_to_string(dir.join("output")).unwrap(), "ok\n");
            for name in ["swarm.db", "home/private", "workspace/readme"] {
                assert_eq!(
                    fs::read(base.join(name)).unwrap_err().kind(),
                    io::ErrorKind::PermissionDenied
                );
            }
            assert_eq!(
                fs::write(base.join("workspace/new"), "blocked")
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::PermissionDenied
            );
            assert_eq!(
                UnixStream::connect(base.join("runtime.sock"))
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::PermissionDenied
            );
            // No listening socket or payload. A refused connection isn't proof of a policy denial.
            assert_eq!(
                std::net::TcpStream::connect("127.0.0.1:1")
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::PermissionDenied
            );
            return;
        }
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(crate::new_uuid());
        for dir in ["runs", "home", "workspace"] {
            fs::create_dir_all(base.join(dir)).unwrap()
        }
        for name in ["swarm.db", "home/private", "workspace/readme"] {
            fs::write(base.join(name), "private").unwrap()
        }
        let _socket = UnixListener::bind(base.join("runtime.sock")).unwrap();
        let status = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "runtime::isolation::worker_isolation",
                "--nocapture",
            ])
            .env_clear()
            .env(child, &base)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(base.join("runs/output").exists());
        assert!(!base.join("workspace/new").exists());
        fs::remove_dir_all(base).unwrap()
    }

    #[test]
    fn socket_dir_for_uses_short_dir_for_long_paths() {
        let short = PathBuf::from("/tmp/sb-short");
        assert_eq!(super::socket_dir_for(&short).unwrap(), short);

        let long_name = format!("swarmbot-long-{}", "a".repeat(110));
        let long_dir = PathBuf::from("/tmp").join(long_name);
        let mapped = super::socket_dir_for(&long_dir).unwrap();
        assert_eq!(super::socket_dir_path(&long_dir), mapped);
        assert_ne!(mapped, long_dir);
        assert!(mapped.join("runtime.sock").as_os_str().as_encoded_bytes().len() <= 96);
        let _listener = super::bind_private_socket(&mapped.join("runtime.sock")).unwrap();
        let _ = fs::remove_dir_all(mapped);
    }
}
