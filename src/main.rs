use serde_json::Value;
use std::env;
use std::path::PathBuf;
use std::process;
use swarmbot::os_proc;
use swarmbot::protocol::ReadSnapshotReq;
use swarmbot::runtime::{self, OfflineFaultMode, RuntimeConfig, V2Config};
use swarmbot::storage;

fn take_arg(args: &[String], flag: &str) -> Result<Option<String>, String> {
    for i in 0..args.len() {
        if args[i] == flag {
            let val = args
                .get(i + 1)
                .ok_or_else(|| format!("missing value for {flag}"))?;
            return Ok(Some(val.clone()));
        }
    }
    Ok(None)
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        return Err("usage: swarmbot <daemon|client|snapshot|reconcile|internal-*> ...".into());
    }
    match args[1].as_str() {
        "daemon" => {
            let data_dir = PathBuf::from(
                take_arg(&args[2..], "--data-dir")?
                    .ok_or_else(|| "daemon requires --data-dir <abs-path>".to_owned())?,
            );
            let allow_offline_stub = has_flag(&args[2..], "--allow-offline-stub");
            let offline_hold_until_finish = has_flag(&args[2..], "--offline-hold-until-finish");
            let offline_fault = match take_arg(&args[2..], "--offline-fault")? {
                Some(raw) => Some(OfflineFaultMode::parse(&raw)?),
                None => None,
            };
            if let Some(path) = take_arg(&args[2..], "--codex-bin")? {
                if offline_fault.is_some() || offline_hold_until_finish {
                    return Err("真实执行不接受离线故障开关。".into());
                }
                let depth = take_arg(&args[2..], "--peer-depth")?
                    .unwrap_or_else(|| "3".into())
                    .parse()
                    .map_err(|_| "Peer 深度必须为 1–5")?;
                swarmbot::agent::enable(path.into(), depth)?;
            }
            let v2_fd = take_arg(&args[2..], "--v2-handshake-fd")?;
            let parent_pid = match take_arg(&args[2..], "--parent-pid")? {
                Some(raw) => Some(
                    raw.parse::<i32>()
                        .ok()
                        .filter(|&n| n > 1)
                        .ok_or_else(|| "invalid --parent-pid".to_owned())?,
                ),
                None => None,
            };
            let wb_node = take_arg(&args[2..], "--node")?.map(PathBuf::from);
            let wb_worker = take_arg(&args[2..], "--worker")?.map(PathBuf::from);
            let rt_cfg = RuntimeConfig {
                allow_offline_stub,
                offline_hold_until_finish,
                offline_fault,
                parent_pid,
            };
            if let Some(fd_str) = v2_fd {
                let fd: i32 = fd_str
                    .parse()
                    .ok()
                    .filter(|&n| n >= 3)
                    .ok_or_else(|| "invalid --v2-handshake-fd".to_owned())?;
                let mut secret = [0u8; 32];
                let mut read_total = 0usize;
                while read_total < 32 {
                    let n = unsafe {
                        libc::read(
                            fd,
                            secret[read_total..].as_mut_ptr().cast(),
                            32 - read_total,
                        )
                    };
                    if n < 0 {
                        let err = std::io::Error::last_os_error();
                        if err.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        unsafe { libc::close(fd) };
                        return Err(format!("读取 v2 握手密钥失败：{err}"));
                    }
                    if n == 0 {
                        break;
                    }
                    read_total += n as usize;
                }
                unsafe { libc::close(fd) };
                if read_total != 32 {
                    return Err("v2 握手密钥长度不足 32 字节".into());
                }
                runtime::run_daemon_v2(
                    &data_dir,
                    rt_cfg,
                    V2Config {
                        handshake_secret: secret,
                        node: wb_node,
                        worker: wb_worker,
                    },
                )
                .map_err(|e| e.to_string())
            } else {
                runtime::run_daemon(&data_dir, rt_cfg).map_err(|e| e.to_string())
            }
        }
        "reconcile" => {
            let data_dir = PathBuf::from(
                take_arg(&args[2..], "--data-dir")?
                    .ok_or_else(|| "reconcile requires --data-dir <abs-path>".to_owned())?,
            );
            let allow_offline_stub = has_flag(&args[2..], "--allow-offline-stub");
            runtime::run_reconcile_once(&data_dir, allow_offline_stub)
                .map_err(|e| e.to_string())?;
            Ok(())
        }
        "client" => {
            let data_dir = PathBuf::from(
                take_arg(&args[2..], "--data-dir")?
                    .ok_or_else(|| "client requires --data-dir <abs-path>".to_owned())?,
            );
            let op = take_arg(&args[2..], "--op")?
                .ok_or_else(|| "client requires --op <op>".to_owned())?;
            let body_raw = take_arg(&args[2..], "--body")?.unwrap_or_else(|| "{}".into());
            let body: Value =
                serde_json::from_str(&body_raw).map_err(|e| format!("invalid --body JSON: {e}"))?;
            let resp = runtime::call_uds(&data_dir, &op, body).map_err(|e| e.to_string())?;
            println!(
                "{}",
                serde_json::to_string(&resp).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        "snapshot" => {
            let data_dir = PathBuf::from(
                take_arg(&args[2..], "--data-dir")?
                    .ok_or_else(|| "snapshot requires --data-dir <abs-path>".to_owned())?,
            );
            let group_id = take_arg(&args[2..], "--group-id")?
                .ok_or_else(|| "snapshot requires --group-id <id>".to_owned())?;
            let turn_id = take_arg(&args[2..], "--turn-id")?;
            let resp = storage::open_readonly_snapshot(
                &data_dir,
                &ReadSnapshotReq {
                    group_id,
                    turn_id,
                    watch_seqs: None,
                    limit: None,
                },
            )
            .map_err(|e| e.to_string())?;
            println!(
                "{}",
                serde_json::to_string(&resp).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        "internal-supervisor" => {
            let dir = PathBuf::from(
                args.get(2)
                    .ok_or_else(|| "internal-supervisor requires <run-dir>".to_owned())?,
            );
            runtime::run_internal_supervisor(&dir).map_err(|e| e.to_string())
        }
        "internal-stage" => {
            use std::io::{Read, Write};
            use std::os::unix::fs::OpenOptionsExt;
            if env::var("ZEROGROK_CHILD_RUN").as_deref() != Ok("1") {
                return Err("missing private slot".into());
            }
            let cwd = env::current_dir().map_err(|e| e.to_string())?;
            swarmbot::storage::validate_data_dir(&cwd).map_err(|e| e.to_string())?;
            // No file payload in the slot contract. A live host must grant this specific start.
            let permit: serde_json::Value = serde_json::from_reader(std::io::stdin().take(4096))
                .map_err(|_| "missing permit")?;
            let socket = std::path::Path::new(permit["socket"].as_str().ok_or("invalid socket")?);
            let root = socket.parent().ok_or("missing data directory")?;
            if !socket.is_absolute() || cwd.parent() != Some(root.join("sandboxes").as_path()) {
                return Err("not a private sandbox".into());
            }
            let mut host =
                std::os::unix::net::UnixStream::connect(socket).map_err(|_| "slot closed")?;
            swarmbot::os_proc::verify_peer_same_uid(&host).map_err(|_| "invalid host")?;
            host.set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .map_err(|_| "slot timeout")?;
            use swarmbot::protocol::{read_frame, stage_proof, write_frame};
            let key = permit["key"]
                .as_str()
                .filter(|s| s.len() == 36)
                .ok_or("invalid key")?;
            let run = cwd
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| s.starts_with("run-"))
                .ok_or("wrong slot")?;
            let nonce = uuid::Uuid::new_v4();
            let challenge = nonce.as_bytes();
            let proof = stage_proof(key, challenge, run, &[]);
            let hello = [challenge.as_slice(), proof.as_bytes()].concat();
            write_frame(&mut host, &hello, 48).map_err(|_| "slot closed")?;
            let payload = read_frame(&mut host, 1024 * 1024).map_err(|_| "slot not admitted")?;
            let tag = read_frame(&mut host, 32).map_err(|_| "missing grant proof")?;
            if stage_proof(key, challenge, run, &payload) != *tag.as_slice() {
                return Err("invalid grant proof".into());
            }
            let mut grant: serde_json::Value =
                serde_json::from_slice(&payload).map_err(|_| "invalid grant")?;
            let id = grant["runId"].as_str().ok_or("missing run")?;
            if id != run {
                return Err("wrong slot".into());
            }
            let contents: Vec<String> =
                serde_json::from_value(grant["files"].take()).map_err(|_| "invalid edits")?;
            if contents.len() > 32 {
                return Err("too many files".into());
            }
            for (i, bytes) in contents.iter().enumerate() {
                let mut f = std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .mode(0o600)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(format!("part-{i}"))
                    .map_err(|e| e.to_string())?;
                use std::os::unix::fs::MetadataExt;
                let meta = f.metadata().map_err(|e| e.to_string())?;
                if !meta.is_file() || meta.nlink() != 1 {
                    return Err("unsafe stage target".into());
                }
                f.set_len(0)
                    .and_then(|_| f.write_all(bytes.as_bytes()))
                    .and_then(|_| f.sync_all())
                    .map_err(|e| e.to_string())?;
            }
            println!("staged");
            Ok(())
        }
        "internal-agent" => {
            let dir = args.get(2).ok_or("missing run directory")?;
            let binary = args.get(3).ok_or("missing Codex binary")?;
            swarmbot::agent::worker(dir.as_ref(), binary.as_ref()).map_err(|e| e.to_string())
        }
        "internal-stub-worker" => {
            let dir = PathBuf::from(
                args.get(2)
                    .ok_or_else(|| "internal-stub-worker requires <run-dir>".to_owned())?,
            );
            runtime::run_internal_stub_worker(&dir).map_err(|e| e.to_string())
        }
        "internal-stub-leaf" => {
            let dir = PathBuf::from(
                args.get(2)
                    .ok_or_else(|| "internal-stub-leaf requires <run-dir>".to_owned())?,
            );
            runtime::run_internal_stub_leaf(&dir).map_err(|e| e.to_string())
        }
        "internal-identity" => {
            let pid: i32 = args
                .get(2)
                .ok_or_else(|| "internal-identity requires <pid>".to_owned())?
                .parse()
                .map_err(|e| format!("invalid pid: {e}"))?;
            let id = os_proc::identity(pid).ok_or_else(|| "no such process".to_owned())?;
            println!("{}", id.encode());
            Ok(())
        }
        "tools" => {
            use swarmbot::tool_update as tools;
            let out = match args.get(2).map(String::as_str) {
                Some("check") => {
                    serde_json::json!({"ok": true, "tools": tools::report(&tools::scan_with_updates())})
                }
                Some("upgrade") => {
                    let id = args.get(3).ok_or("missing tool id")?;
                    let before = tools::scan_with_updates();
                    let message = match before.iter().find(|i| i.tool.id() == id && i.can_upgrade()) {
                        Some(item) => tools::upgrade(item),
                        None => "没有可确认的升级目标，请重新检测。",
                    };
                    let after = tools::scan_with_updates();
                    let done = after
                        .iter()
                        .find(|i| i.tool.id() == id)
                        .is_some_and(|i| i.current.is_some() && i.current == i.latest);
                    serde_json::json!({"ok": true, "done": done, "message": message, "tools": tools::report(&after)})
                }
                _ => return Err("usage: swarmbot tools <check|upgrade <id>>".into()),
            };
            println!("{out}");
            Ok(())
        }
        other => Err(format!("unknown subcommand: {other}")),
    }
}

fn main() {
    if let Err(err) = run() {
        eprintln!("swarmbot: {err}");
        process::exit(1);
    }
}
