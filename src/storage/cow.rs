//! ZeroGrok runs a fixed, non-model writer on private copies. It never sees the user's repository.
use super::*;
use crate::protocol::{read_frame, stage_proof, write_frame};
use std::os::unix::net::{UnixListener, UnixStream};

fn unavailable() -> ApiError {
    ApiError::new(
        "ZEROGROKD_REQUIRED",
        "需要独立的 zerogrokd 和已验证的 CoW 合并回执；未写入真实目录。",
    )
}
fn rpc(socket: &mut UnixStream, op: &str, params: Value) -> ApiResult<Value> {
    let id = new_uuid();
    let request = json!({"id":id,"op":op,"params":params}).to_string();
    write_frame(socket, request.as_bytes(), 1024 * 1024).map_err(|_| unavailable())?;
    reply(socket, &id)
}
fn reply(socket: &mut UnixStream, id: &str) -> ApiResult<Value> {
    let bytes = read_frame(socket, 1024 * 1024).map_err(|_| unavailable())?;
    let mut reply: Value = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
    if reply["ok"] != true || reply["id"] != id {
        return Err(unavailable());
    }
    Ok(reply["result"].take())
}
pub(super) fn connect(dir: &Path) -> ApiResult<UnixStream> {
    let path = dir.join("cow.sock");
    reject_if_symlink(&path)?;
    let mut s = UnixStream::connect(&path).map_err(|_| unavailable())?;
    os_proc::verify_peer_same_uid(&s).map_err(|_| unavailable())?;
    s.set_read_timeout(Some(Duration::from_secs(8)))
        .map_err(|_| unavailable())?;
    s.set_write_timeout(Some(Duration::from_secs(2)))
        .map_err(|_| unavailable())?;
    let info = rpc(&mut s, "daemon.ping", json!({}))?;
    if info["dbPath"] != json!(dir.join("cow.db"))
        || info["sandboxRoot"] != json!(dir.join("sandboxes"))
        || info["buildId"] != "8bdbad348015d45021e998db564041efac8c3f858eb2a6e13a4aa961909466dd"
    {
        return Err(unavailable());
    }
    Ok(s)
}

fn unknown() -> ApiError {
    ApiError::new(
        "COW_OUTCOME_UNKNOWN",
        "隔离槽退出未确认，已暂停该目录写入。",
    )
}
fn inspect(s: &mut UnixStream, id: &str) -> ApiResult<Value> {
    let mut dag = rpc(s, "slot.inspect_dag", json!({"rootRunId":id}))?;
    let Some([run]) = dag["runs"].as_array_mut().map(Vec::as_mut_slice) else {
        return Err(unknown());
    };
    if run["rootRunId"] != id
        || run["slotId"] != format!("slot-{id}")
        || run["epoch"] != 1
        || run["agent"] != "swarm-stage"
        || run["isolationMode"] != "cow"
        || !run["runId"].is_string()
    {
        return Err(unknown());
    }
    Ok(run.take())
}
fn exited(run: &Value) -> bool {
    matches!(
        run["status"].as_str(),
        Some("completed" | "failed" | "cancelled" | "timeout" | "denied")
    ) && run["pid"]
        .as_i64()
        .and_then(|p| i32::try_from(p).ok())
        .is_some_and(|pid| pid > 1 && os_proc::gone(pid))
}
pub(super) fn drain(dir: &Path, id: &str) -> ApiResult<()> {
    let mut s = connect(dir)?;
    let run = inspect(&mut s, id)?;
    if !exited(&run) {
        rpc(
            &mut s,
            "slot.cancel",
            json!({"runId":run["runId"],"cascade":true,"reason":"swarm_stop"}),
        )?;
        let after = inspect(&mut s, id)?;
        if after["runId"] != run["runId"] || !exited(&after) {
            return Err(unknown());
        }
    }
    Ok(())
}

enum SubmitError {
    /// Proven zero bytes of `slot.create_and_run` were written to `cow.sock`.
    NotSent,
    Unknown,
}

fn write_request_frame(socket: &mut UnixStream, payload: &[u8]) -> Result<(), SubmitError> {
    use std::io::Write;
    if payload.is_empty() || payload.len() > 1024 * 1024 {
        return Err(SubmitError::NotSent);
    }
    let len = (payload.len() as u32).to_be_bytes();
    // On SOCK_STREAM, an error or 0 return on the very first write proves 0 bytes entered the socket.
    let first = loop {
        match socket.write(&len) {
            Ok(0) => return Err(SubmitError::NotSent),
            Ok(n) => break n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(SubmitError::NotSent),
        }
    };
    socket
        .write_all(&len[first..])
        .and_then(|_| socket.write_all(payload))
        .and_then(|_| socket.flush())
        .map_err(|_| SubmitError::Unknown)
}

pub(super) fn stage<G>(
    dir: &Path,
    id: &str,
    input: &Value,
    edits: &[live::Edit],
    skip_merge: bool,
    fence: &crate::workspace::RootFence,
    admit: impl FnOnce() -> ApiResult<G>,
    reset_not_sent: impl FnOnce() -> ApiResult<()>,
) -> ApiResult<()> {
    let mut socket = connect(dir)?;
    let cwd = dir.join("runs").join(id).join("seed");
    fs::create_dir(&cwd).map_err(|_| unavailable())?;
    os_proc::set_mode(&cwd, 0o700).map_err(|_| unavailable())?;
    let mut files = Vec::new();
    let mut names = Vec::new();
    for (i, edit) in edits.iter().enumerate() {
        let name = format!("part-{i}");
        let base = input
            .get(&edit.path)
            .ok_or_else(|| ApiError::new("GATE_FAILED", "修改不在冻结文件清单内。"))?;
        if let Some(content) = base.as_str() {
            let file = cwd.join(&name);
            fs::write(&file, content)
                .and_then(|_| os_proc::set_mode(&file, 0o600))
                .map_err(|_| unavailable())?
        }
        files.push(&edit.content);
        names.push(name);
    }
    let exe = env::current_exe().map_err(|_| unavailable())?;
    if fence.is_stopped() {
        return Err(unavailable());
    }
    let slot = format!("slot-{id}");
    let message = new_uuid();
    // A late engine can never obtain edits: the only sender lives inside this TurnGate.
    let path = dir.join(format!("grant-{}", &new_uuid()[..16]));
    let listener = UnixListener::bind(&path).map_err(|_| unavailable())?;
    let key = new_uuid();
    let request=json!({"id":message,"op":"slot.create_and_run","params":{
                "slotId":slot,"rootRunId":id,"botId":"swarm-stage","botName":"SwarmBot CoW","agent":"swarm-stage",
                "permissionMode":"agent","cwd":cwd,"isolation":"cow","seatbeltProfile":"workspace_write",
                "skipMerge":skip_merge,"syncPeerCall":false,"maxEpochs":1,"transportTimeoutMs":5000,"semanticTimeoutMs":5000,
                "contract":{"goalSpec":"stage approved UTF-8 changes","writeScopeGlobs":names,"requireMcpHandoff":false},
                "worker":{"cmd":exe,"args":["internal-stage"],"stdinPrompt":json!({"socket":path,"key":key}).to_string()}
            }}).to_string();
    let fast = Some(Duration::from_millis(350));
    if request.is_empty()
        || request.len() > 1024 * 1024
        || socket
            .set_read_timeout(fast)
            .and_then(|_| socket.set_write_timeout(fast))
            .and_then(|_| listener.set_nonblocking(true))
            .is_err()
    {
        drop(listener);
        let _ = fs::remove_file(&path);
        return Err(unavailable());
    }
    let mut submit = || -> Result<String, SubmitError> {
        write_request_frame(&mut socket, request.as_bytes())?;
        let created = reply(&mut socket, &message).map_err(|_| SubmitError::Unknown)?;
        let rid = created["runId"]
            .as_str()
            .filter(|_| created["slotId"] == slot)
            .ok_or(SubmitError::Unknown)?;
        let end = std::time::Instant::now() + Duration::from_millis(500);
        let mut writer = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        && std::time::Instant::now() < end =>
                {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(_) => return Err(SubmitError::Unknown),
            }
        };
        os_proc::verify_peer_same_uid(&writer).map_err(|_| SubmitError::Unknown)?;
        writer
            .set_read_timeout(fast)
            .and_then(|_| writer.set_write_timeout(fast))
            .map_err(|_| SubmitError::Unknown)?;
        let hello = read_frame(&mut writer, 48).map_err(|_| SubmitError::Unknown)?;
        let (challenge, proof) = hello
            .split_first_chunk::<16>()
            .ok_or(SubmitError::Unknown)?;
        if stage_proof(&key, challenge, rid, &[]) != *proof {
            return Err(SubmitError::Unknown);
        }
        let payload = json!({"runId":rid,"files":files}).to_string();
        let tag = stage_proof(&key, challenge, rid, payload.as_bytes());
        write_frame(&mut writer, payload.as_bytes(), 1024 * 1024)
            .and_then(|_| write_frame(&mut writer, tag.as_bytes(), 32))
            .map_err(|_| SubmitError::Unknown)?;
        Ok(rid.to_owned())
    };
    let admission = admit();
    let created = admission.as_ref().ok().map(|_| submit());
    drop(listener);
    let removed = fs::remove_file(&path);
    if matches!(created, Some(Err(SubmitError::NotSent))) {
        let reset = reset_not_sent();
        drop(admission?);
        reset.map_err(|_| unknown())?;
        return Err(unavailable());
    }
    drop(admission?);
    let start = || -> ApiResult<()> {
        let rid = created.ok_or_else(unknown)?.map_err(|_| unknown())?;
        removed.map_err(|_| unknown())?;
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .map_err(|_| unknown())?;
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        loop {
            if fence.is_stopped() || std::time::Instant::now() >= deadline {
                return Err(unknown());
            }
            let run = inspect(&mut socket, id)?;
            if run["runId"] != rid {
                return Err(unknown());
            }
            if exited(&run) {
                if run["status"] != "completed"
                    || run["mergeStatus"] != if skip_merge { "skipped" } else { "merged" }
                {
                    return Err(unavailable());
                }
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    };
    if start().is_err() {
        drain(dir, id).map_err(|_| unknown())?;
        return Err(unavailable());
    }
    for ((name, expected), edit) in names.iter().zip(files).zip(edits) {
        let path = cwd.join(name);
        let actual = read_nofollow_text(&path, 512 * 1024);
        if skip_merge {
            let before = input[&edit.path].as_str();
            if actual.as_deref() != before
                || (before.is_none() && path.try_exists().map_err(|_| unavailable())?)
            {
                return Err(unavailable());
            }
        } else if actual.as_ref() != Some(expected) {
            return Err(unavailable());
        }
    }
    fs::remove_dir_all(&cwd).map_err(|_| unavailable())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;

    fn fake_cow_dir(name: &str) -> PathBuf {
        let dir = PathBuf::from("/private/tmp").join(format!("swarmbot-cow-unit-{name}-{}", &new_uuid()[..8]));
        fs::create_dir_all(dir.join("runs")).unwrap();
        os_proc::set_mode(&dir, 0o700).unwrap();
        dir
    }

    fn spawn_ping_server(
        dir: &Path,
        read_second_frame: bool,
        close_gate: Option<(mpsc::Receiver<()>, mpsc::Sender<()>)>,
    ) -> std::thread::JoinHandle<()> {
        let sock = dir.join("cow.sock");
        let db = dir.join("cow.db");
        let sb = dir.join("sandboxes");
        let listener = UnixListener::bind(&sock).unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let bytes = read_frame(&mut stream, 1024 * 1024).unwrap();
                let req: Value = serde_json::from_slice(&bytes).unwrap();
                let resp = json!({
                    "id": req["id"],
                    "ok": true,
                    "result": {
                        "dbPath": db,
                        "sandboxRoot": sb,
                        "buildId": "8bdbad348015d45021e998db564041efac8c3f858eb2a6e13a4aa961909466dd"
                    }
                })
                .to_string();
                write_frame(&mut stream, resp.as_bytes(), 1024 * 1024).unwrap();
                if read_second_frame {
                    let _ = read_frame(&mut stream, 1024 * 1024);
                }
                if let Some((wait_close, closed_tx)) = close_gate {
                    let _ = wait_close.recv_timeout(Duration::from_secs(2));
                    drop(stream);
                    let _ = closed_tx.send(());
                } else {
                    drop(stream);
                }
            }
            drop(listener);
            let _ = fs::remove_file(&sock);
        })
    }

    #[test]
    fn stage_resets_not_sent_only_when_zero_bytes_written() {
        let dir = fake_cow_dir("not-sent");
        let id = new_uuid();
        fs::create_dir_all(dir.join("runs").join(&id)).unwrap();
        let (close_tx, close_rx) = mpsc::channel();
        let (closed_tx, closed_rx) = mpsc::channel();
        let server = spawn_ping_server(&dir, false, Some((close_rx, closed_tx)));
        let admit_called = AtomicBool::new(false);
        let reset_called = AtomicBool::new(false);
        let fence = crate::workspace::RootFence::default();
        let edits = vec![live::Edit {
            path: "a.txt".into(),
            content: "after\n".into(),
        }];
        let err = stage(
            &dir,
            &id,
            &json!({"a.txt": "before\n"}),
            &edits,
            false,
            &fence,
            || {
                admit_called.store(true, Ordering::SeqCst);
                // Close peer socket AFTER admit() flipped not_sent=false, before first write.
                close_tx.send(()).unwrap();
                closed_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                Ok(())
            },
            || {
                reset_called.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .unwrap_err();
        server.join().unwrap();
        assert!(admit_called.load(Ordering::SeqCst));
        assert!(reset_called.load(Ordering::SeqCst), "err={err:?}");
        assert_eq!(err.code, "ZEROGROKD_REQUIRED");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage_keeps_not_sent_false_when_request_bytes_were_written() {
        let dir = fake_cow_dir("sent-unknown");
        let id = new_uuid();
        fs::create_dir_all(dir.join("runs").join(&id)).unwrap();
        let server = spawn_ping_server(&dir, true, None);
        let reset_called = AtomicBool::new(false);
        let fence = crate::workspace::RootFence::default();
        let edits = vec![live::Edit {
            path: "a.txt".into(),
            content: "after\n".into(),
        }];
        let err = stage(
            &dir,
            &id,
            &json!({"a.txt": "before\n"}),
            &edits,
            false,
            &fence,
            || Ok(()),
            || {
                reset_called.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .unwrap_err();
        server.join().unwrap();
        assert!(!reset_called.load(Ordering::SeqCst));
        assert_eq!(err.code, "COW_OUTCOME_UNKNOWN");
        let _ = fs::remove_dir_all(&dir);
    }
}
