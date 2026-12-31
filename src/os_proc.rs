use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::ffi::CStr;
use std::fs;
use std::io;
use std::mem;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcIdentity {
    pub pid: i32,
    pub ppid: i32,
    pub pgid: i32,
    pub stamp: String,
}

impl ProcIdentity {
    pub fn encode(&self) -> String {
        format!("{} {} {} {}", self.pid, self.ppid, self.pgid, self.stamp)
    }

    pub fn decode(s: &str) -> io::Result<Self> {
        let parts: Vec<_> = s.split_whitespace().collect();
        if parts.len() != 4 {
            return Err(io::Error::other("invalid process identity encoding"));
        }
        Ok(Self {
            pid: parts[0].parse().map_err(io::Error::other)?,
            ppid: parts[1].parse().map_err(io::Error::other)?,
            pgid: parts[2].parse().map_err(io::Error::other)?,
            stamp: parts[3].to_owned(),
        })
    }
}

pub fn boot_id() -> io::Result<String> {
    let mut data = [0u8; 80];
    let mut length = data.len();
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            data.as_mut_ptr().cast(),
            &mut length,
            ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    CStr::from_bytes_until_nul(&data)
        .map(|s| s.to_string_lossy().into_owned())
        .map_err(io::Error::other)
}

pub fn identity(pid: i32) -> Option<ProcIdentity> {
    if pid <= 1 {
        return None;
    }
    let mut info = unsafe { mem::zeroed::<libc::proc_bsdinfo>() };
    let size = mem::size_of_val(&info) as i32;
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    (n == size && info.pbi_pid == pid as u32).then(|| ProcIdentity {
        pid,
        ppid: info.pbi_ppid as i32,
        pgid: info.pbi_pgid as i32,
        stamp: format!("{}:{}", info.pbi_start_tvsec, info.pbi_start_tvusec),
    })
}

pub fn own_identity() -> io::Result<ProcIdentity> {
    identity(std::process::id() as i32)
        .ok_or_else(|| io::Error::other("cannot resolve own OS process identity"))
}

pub fn gone(target: i32) -> bool {
    if target == 0 || target == 1 || target == -1 {
        return false;
    }
    unsafe {
        libc::kill(target, 0) == -1
            && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
}

pub fn pgid_members(pgid: i32) -> io::Result<BTreeSet<i32>> {
    if pgid <= 1 {
        return Err(io::Error::other("invalid pgid <= 1"));
    }
    // Darwin SDK sys/proc_info.h PROC_PGRP_ONLY = 2.
    let mut entries = [0i32; 128];
    let max = mem::size_of_val(&entries) as i32;
    let size = unsafe { libc::proc_listpids(2, pgid as u32, entries.as_mut_ptr().cast(), max) };
    if size == 0 && gone(-pgid) {
        return Ok(BTreeSet::new());
    }
    if size <= 0 || size >= max || !(size as usize).is_multiple_of(mem::size_of::<i32>()) {
        return Err(io::Error::other("cannot enumerate bounded process group"));
    }
    Ok(entries[..size as usize / mem::size_of::<i32>()]
        .iter()
        .copied()
        .filter(|p| *p > 1)
        .collect())
}

pub fn wait_until(
    mut predicate: impl FnMut() -> bool,
    duration: Duration,
    label: &str,
) -> io::Result<()> {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        if predicate() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(12));
    }
    Err(io::Error::other(format!("timeout: {label}")))
}

pub fn matches_live_identity(expected: &ProcIdentity) -> bool {
    identity(expected.pid).is_some_and(|now| {
        now.stamp == expected.stamp && now.pgid == expected.pgid && now.ppid == expected.ppid
    })
}

/// Checks birth stamp and PGID only (allows ppid=1 reparenting after a PGID leader exits).
pub fn matches_live_stamp_and_pgid(expected: &ProcIdentity) -> bool {
    identity(expected.pid)
        .is_some_and(|now| now.stamp == expected.stamp && now.pgid == expected.pgid)
}

/// Returns true if the specific recorded process identity is provably no longer running
/// (either ESRCH or PID already reused with a different birth stamp).
pub fn identity_gone(expected: &ProcIdentity) -> bool {
    if expected.pid <= 1 {
        return false;
    }
    if gone(expected.pid) || zombie(expected.pid) {
        return true;
    }
    identity(expected.pid).is_some_and(|now| now.stamp != expected.stamp)
}

/// XNU's proc_pidinfo yields no identity for an exited-but-unreaped process, yet kill(pid, 0) still
/// succeeds. A live same-uid process always has an identity, so this pair means a zombie.
fn zombie(pid: i32) -> bool {
    pid > 1 && unsafe { libc::kill(pid, 0) } == 0 && identity(pid).is_none()
}

fn verify_surviving_pgid_subset(
    child: &mut Child,
    reaped: &mut bool,
    job: &ProcIdentity,
    leaf: &ProcIdentity,
) -> io::Result<bool> {
    if job.pid <= 1 || leaf.pid <= 1 || job.pgid != job.pid || leaf.pgid != job.pgid {
        return Err(io::Error::other("invalid recorded PGID ancestry"));
    }
    // Reap direct child first so an already-exited zombie job is not misread as live on macOS XNU.
    if !*reaped && child.try_wait()?.is_some() {
        *reaped = true;
    }
    let members = pgid_members(job.pgid)?;
    if members.is_empty() && identity_gone(job) && identity_gone(leaf) && gone(-job.pgid) {
        return Ok(false);
    }
    let mut any_live = false;
    for pid in &members {
        let expected = if *pid == job.pid {
            job
        } else if *pid == leaf.pid {
            leaf
        } else {
            return Err(io::Error::other(format!(
                "unverified member PID {pid} in PGID {}",
                job.pgid
            )));
        };
        match identity(*pid) {
            Some(live) => {
                if live.stamp != expected.stamp || live.pgid != expected.pgid {
                    return Err(io::Error::other(format!(
                        "PID reuse or PGID drift detected for PID {pid}"
                    )));
                }
                any_live = true;
            }
            None => {
                // On macOS XNU, proc_pidinfo returns 0 for a zombie direct child; reap and recheck.
                if *pid == job.pid && !*reaped && child.try_wait()?.is_some() {
                    *reaped = true;
                    continue;
                }
                if gone(*pid) || zombie(*pid) {
                    continue;
                }
                return Err(io::Error::other(format!(
                    "cannot verify live process identity for PID {pid}"
                )));
            }
        }
    }
    Ok(any_live)
}

fn send_pgid_signal(
    child: &mut Child,
    reaped: &mut bool,
    job: &ProcIdentity,
    leaf: &ProcIdentity,
    sig: i32,
) -> io::Result<()> {
    if !verify_surviving_pgid_subset(child, reaped, job, leaf)? {
        return Ok(());
    }
    if unsafe { libc::kill(-job.pgid, sig) } != 0 {
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::ESRCH) => return Ok(()),
            // On macOS XNU, kill(-pgid, sig) returns EPERM when the only remaining member is an unreaped zombie leader.
            Some(libc::EPERM) => {
                if !*reaped && child.try_wait()?.is_some() {
                    *reaped = true;
                }
                let remaining = pgid_members(job.pgid)?;
                if remaining.is_empty() && identity_gone(job) && identity_gone(leaf) {
                    return Ok(());
                }
                // If only verified leaf remains after leader exited (possibly reparented to PID 1), signal leaf directly.
                if remaining == BTreeSet::from([leaf.pid]) {
                    if matches_live_stamp_and_pgid(leaf) {
                        if unsafe { libc::kill(leaf.pid, sig) } != 0 {
                            let leaf_err = io::Error::last_os_error();
                            if leaf_err.raw_os_error() != Some(libc::ESRCH) {
                                return Err(leaf_err);
                            }
                        }
                        return Ok(());
                    }
                    if identity_gone(leaf) {
                        return Ok(());
                    }
                }
                return Err(err);
            }
            _ => return Err(err),
        }
    }
    Ok(())
}

pub fn drain_verified_tree(
    child: &mut Child,
    job: &ProcIdentity,
    leaf: &ProcIdentity,
) -> io::Result<()> {
    let mut reaped = false;
    send_pgid_signal(child, &mut reaped, job, leaf, libc::SIGTERM)?;
    // Give SIGTERM a brief grace period while reaping child if it exits cooperatively.
    let _ = wait_until(
        || {
            if !reaped && child.try_wait().ok().flatten().is_some() {
                reaped = true;
            }
            identity_gone(job) && identity_gone(leaf) && gone(-job.pgid)
        },
        Duration::from_millis(180),
        "sigterm grace",
    );
    send_pgid_signal(child, &mut reaped, job, leaf, libc::SIGKILL)?;
    if !reaped {
        let _ = child.wait()?;
    }
    confirm_gone(job, leaf)
}

pub fn wait_child_bounded(
    child: &mut Child,
    timeout: Duration,
) -> io::Result<Option<std::process::ExitStatus>> {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        thread::sleep(Duration::from_millis(12));
    }
    let _ = child.kill();
    Ok(Some(child.wait()?))
}

pub fn confirm_gone(job: &ProcIdentity, leaf: &ProcIdentity) -> io::Result<()> {
    if job.pid <= 1 || leaf.pid <= 1 || job.pgid != job.pid || leaf.pgid != job.pgid {
        return Err(io::Error::other("invalid PID/PGID in confirm_gone"));
    }
    wait_until(
        || identity_gone(job)
            && identity_gone(leaf)
            && pgid_members(job.pgid).is_ok_and(|m| m.iter().all(|p| zombie(*p))),
        Duration::from_secs(4),
        "PID and PGID exit",
    )?;
    if pgid_members(job.pgid)?.iter().any(|p| !zombie(*p)) {
        return Err(io::Error::other("surviving members remain in PGID"));
    }
    Ok(())
}

pub fn set_cloexec(fd: RawFd) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn verify_peer_same_uid(stream: &UnixStream) -> io::Result<()> {
    let mut euid: libc::uid_t = u32::MAX;
    let mut egid: libc::gid_t = u32::MAX;
    if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut euid, &mut egid) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let own_uid = unsafe { libc::geteuid() };
    if euid != own_uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "peer UID does not match owner UID",
        ));
    }
    Ok(())
}

pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

pub fn real_passwd_home_dir() -> Option<PathBuf> {
    let uid = unsafe { libc::geteuid() };
    let pw = unsafe { libc::getpwuid(uid) };
    if pw.is_null() {
        return None;
    }
    let dir = unsafe { (*pw).pw_dir };
    if dir.is_null() {
        return None;
    }
    let s = unsafe { CStr::from_ptr(dir) }.to_str().ok()?;
    if s.is_empty() {
        None
    } else {
        Some(PathBuf::from(s))
    }
}

pub fn ignore_sigterm() {
    unsafe {
        libc::signal(libc::SIGTERM, libc::SIG_IGN);
    }
}
