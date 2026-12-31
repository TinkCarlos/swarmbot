use super::{error, new_uuid, Result, MAX_FILE_BYTES};
use serde::{Deserialize, Serialize};
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Identity(u64, u64);

impl Identity {
    pub(super) fn of(f: &File) -> io::Result<Self> {
        let m = f.metadata()?;
        Ok(Self(m.dev(), m.ino()))
    }

    pub(super) fn same_volume(self, other: Self) -> bool {
        self.0 == other.0
    }

    pub(super) fn tag(self) -> String {
        format!("{}:{}", self.0, self.1)
    }
}

pub(super) fn name(s: &str) -> CString {
    CString::new(s).expect("validated component or internal name")
}

fn check(result: libc::c_int) -> io::Result<()> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn open_at(dir: libc::c_int, path: &CStr, flags: libc::c_int) -> io::Result<File> {
    // Every call passes a single path component, except the initial '/' anchor.
    let fd = unsafe {
        libc::openat(
            dir,
            path.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            0o600,
        )
    };
    check(fd)?;
    Ok(unsafe { File::from_raw_fd(fd) })
}

pub(super) fn open_dir(path: &Path) -> io::Result<File> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY;
    let mut dir = open_at(libc::AT_FDCWD, c"/", flags)?;
    for part in path.iter().skip(1) {
        let part = CString::new(part.as_bytes())?;
        dir = open_at(dir.as_raw_fd(), &part, flags)?;
    }
    Ok(dir)
}

pub(super) fn at_dir(dir: &File, path: &CStr) -> io::Result<File> {
    open_at(dir.as_raw_fd(), path, libc::O_RDONLY | libc::O_DIRECTORY)
}

pub(super) fn stat_at(dir: &File, name: &CStr) -> io::Result<libc::stat> {
    let mut stat = MaybeUninit::<libc::stat>::uninit();
    check(unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    })?;
    Ok(unsafe { stat.assume_init() })
}

/// Snapshot at most `limit` directory names without following links or sharing the input FD's offset.
pub(super) fn names(dir: &File, limit: usize) -> io::Result<(Vec<CString>, bool)> {
    let fd = at_dir(dir, c".")?;
    let stream = unsafe { libc::fdopendir(fd.as_raw_fd()) };
    if stream.is_null() {
        return Err(io::Error::last_os_error());
    }
    use std::os::fd::IntoRawFd;
    let _ = fd.into_raw_fd();
    struct Stream(*mut libc::DIR);
    impl Drop for Stream {
        fn drop(&mut self) {
            unsafe {
                libc::closedir(self.0);
            }
        }
    }
    let stream = Stream(stream);
    let mut names = Vec::new();
    loop {
        #[cfg(target_os = "macos")]
        let errno = unsafe { libc::__error() };
        #[cfg(not(target_os = "macos"))]
        let errno = unsafe { libc::__errno_location() };
        unsafe {
            *errno = 0;
        }
        let entry = unsafe { libc::readdir(stream.0) };
        if entry.is_null() {
            let code = unsafe { *errno };
            return if code == 0 {
                Ok((names, true))
            } else {
                Err(io::Error::from_raw_os_error(code))
            };
        }
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        if name == c"." || name == c".." {
            continue;
        }
        if names.len() == limit {
            return Ok((names, false));
        }
        names.push(name.to_owned());
    }
}

pub(super) fn stamp(m: &std::fs::Metadata) -> [u64; 9] {
    [
        m.dev(),
        m.ino(),
        u64::from(m.mode()),
        m.nlink(),
        m.len(),
        m.mtime() as u64,
        m.mtime_nsec() as u64,
        m.ctime() as u64,
        m.ctime_nsec() as u64,
    ]
}

pub(super) fn exact_leaf(file: &File, name: &CStr) -> io::Result<bool> {
    #[cfg(target_os = "macos")]
    {
        let mut path = [0; libc::PATH_MAX as usize];
        check(unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) })?;
        let path = unsafe { CStr::from_ptr(path.as_ptr()) };
        Ok(path.to_bytes().rsplit(|b| *b == b'/').next() == Some(name.to_bytes()))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (file, name);
        Ok(true)
    }
}

pub(super) fn private(dir: &File) -> Result<()> {
    let meta = dir.metadata()?;
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o777 != 0o700 {
        return Err(error(
            "UNSAFE_DATA_DIR",
            "应用数据目录必须由当前用户拥有且权限为 0700",
        ));
    }
    Ok(())
}

pub(super) fn make_dir(dir: &File, name: &CStr, existing_ok: bool) -> Result<File> {
    match check(unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o700) }) {
        Ok(()) => dir.sync_all()?,
        Err(e) if existing_ok && e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    let child = at_dir(dir, name)?;
    private(&child)?;
    Ok(child)
}

pub(super) fn apfs(dir: &File) -> io::Result<bool> {
    #[cfg(target_os = "macos")]
    {
        let mut data = MaybeUninit::<libc::statfs>::uninit();
        check(unsafe { libc::fstatfs(dir.as_raw_fd(), data.as_mut_ptr()) })?;
        let data = unsafe { data.assume_init() };
        Ok(unsafe { CStr::from_ptr(data.f_fstypename.as_ptr()) } == c"apfs")
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (dir, MaybeUninit::<u8>::uninit());
        Ok(false)
    }
}

pub(super) fn clone_file(file: &File, dest: &File, dest_name: &CStr) -> Result<()> {
    #[cfg(target_os = "macos")]
    let cloned = check(unsafe {
        libc::fclonefileat(file.as_raw_fd(), dest.as_raw_fd(), dest_name.as_ptr(), 0)
    });
    #[cfg(not(target_os = "macos"))]
    let cloned = {
        let _ = (file, dest, dest_name);
        Err(io::Error::from(io::ErrorKind::Unsupported))
    };
    cloned.map_err(|e| {
        error(
            "COW_UNAVAILABLE",
            format!("APFS clonefile 失败，不复制降级：{e}"),
        )
    })
}

pub(super) fn lock(dir: &File) -> Result<()> {
    let start = std::time::Instant::now();
    loop {
        match check(unsafe { libc::flock(dir.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }) {
            Ok(()) => return Ok(()),
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock
                    && start.elapsed() < std::time::Duration::from_millis(200) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(4))
            }
            Err(e) => return Err(e.into()),
        }
    }
}

#[derive(Debug)]
pub(super) struct Snapshot {
    pub(super) file: File,
    pub(super) bytes: Vec<u8>,
    pub(super) id: Identity,
    pub(super) stamp: [u64; 9],
    mode: u32,
}

pub(super) fn open_regular(
    dir: &File,
    name: &CStr,
    max_bytes: usize,
) -> Result<Option<(File, std::fs::Metadata)>> {
    let observed = match stat_at(dir, name) {
        Ok(stat) => stat,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if observed.st_mode & libc::S_IFMT != libc::S_IFREG
        || observed.st_nlink != 1
        || dir.metadata()?.dev() != observed.st_dev as u64
    {
        return Err(error(
            "UNSAFE_PATH",
            format!("拒绝符号链接、特殊文件或硬链接：{name:?}"),
        ));
    }
    let file = open_at(dir.as_raw_fd(), name, libc::O_RDONLY)
        .map_err(|e| error("UNSAFE_PATH", format!("拒绝打开文件 {name:?}：{e}")))?;
    let before = file.metadata()?;
    if !before.is_file()
        || before.nlink() != 1
        || before.mode() & 0o6000 != 0
        || before.ino() != observed.st_ino
        || before.dev() != observed.st_dev as u64
    {
        return Err(error(
            "UNSAFE_PATH",
            format!("拒绝非普通、特权、硬链接或被交换的文件：{name:?}"),
        ));
    }
    if before.len() > max_bytes as u64 {
        return Err(error("FILE_LIMIT", format!("文件超过上限：{name:?}")));
    }
    Ok(Some((file, before)))
}

pub(super) fn verify_read(
    dir: &File,
    name: &CStr,
    file: &File,
    before: &std::fs::Metadata,
) -> Result<()> {
    let observed = stat_at(dir, name)?;
    if stamp(before) != stamp(&file.metadata()?)
        || before.ino() != observed.st_ino
        || before.dev() != observed.st_dev as u64
    {
        return Err(error(
            "WORKSPACE_CHANGED",
            format!("读取期间文件变化：{name:?}"),
        ));
    }
    Ok(())
}

pub(super) fn read(dir: &File, name: &CStr, max_bytes: usize) -> Result<Option<Snapshot>> {
    let Some((mut file, before)) = open_regular(dir, name, max_bytes)? else {
        return Ok(None);
    };
    let mut bytes = Vec::with_capacity(before.len() as usize);
    (&mut file)
        .take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != before.len() {
        return Err(error("WORKSPACE_CHANGED", "读取期间文件长度变化"));
    }
    verify_read(dir, name, &file, &before)?;
    let id = Identity(before.dev(), before.ino());
    Ok(Some(Snapshot {
        file,
        bytes,
        id,
        stamp: stamp(&before),
        mode: before.mode(),
    }))
}

pub(super) fn same(a: Option<&Snapshot>, b: Option<&Snapshot>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.id == b.id && a.mode == b.mode && a.bytes == b.bytes,
        _ => false,
    }
}

pub(super) fn unlink(dir: &File, name: &CStr) -> io::Result<()> {
    check(unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) })
}

/// Best-effort removal of a private draft directory after a failed build.
pub(super) fn discard_dir(parent: &File, leaf: &CStr, dir: &File) {
    if let Ok((names, _)) = names(dir, 256) {
        for n in names {
            let _ = unlink(dir, &n);
        }
    }
    let _ = check(unsafe { libc::unlinkat(parent.as_raw_fd(), leaf.as_ptr(), libc::AT_REMOVEDIR) });
}

pub(super) fn create(dir: &File, name: &CStr, bytes: &[u8]) -> io::Result<()> {
    let mut file = open_at(
        dir.as_raw_fd(),
        name,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
    )?;
    file.write_all(bytes)?;
    file.sync_all()
}

pub(super) fn overwrite_clone(dir: &File, name: &CStr, bytes: &[u8]) -> io::Result<()> {
    let mut file = open_at(dir.as_raw_fd(), name, libc::O_WRONLY)?;
    file.set_len(0)?;
    file.write_all(bytes)?;
    file.sync_all()
}

pub(super) fn private_clone(dir: &File, name: &CStr) -> Result<Snapshot> {
    let file =
        read(dir, name, MAX_FILE_BYTES)?.ok_or_else(|| error("ARTIFACT_GONE", "CoW 快照不存在"))?;
    check(unsafe { libc::fchmod(file.file.as_raw_fd(), 0o600) })?;
    file.file.sync_all()?;
    Ok(file)
}

pub(super) fn atomic_file(dir: &File, dest: &CStr, bytes: &[u8]) -> Result<()> {
    let tmp = name(&format!(".tmp-{}", new_uuid()));
    create(dir, &tmp, bytes)?;
    check(unsafe {
        libc::renameat(
            dir.as_raw_fd(),
            tmp.as_ptr(),
            dir.as_raw_fd(),
            dest.as_ptr(),
        )
    })?;
    dir.sync_all()?;
    Ok(())
}

pub(super) enum Rename {
    Exclusive,
    Exchange,
}

pub(super) fn rename(src: &File, from: &CStr, dst: &File, to: &CStr, mode: Rename) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let flags = match mode {
            Rename::Exclusive => libc::RENAME_EXCL,
            Rename::Exchange => libc::RENAME_SWAP,
        };
        check(unsafe {
            libc::renameatx_np(
                src.as_raw_fd(),
                from.as_ptr(),
                dst.as_raw_fd(),
                to.as_ptr(),
                flags,
            )
        })?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (src, from, dst, to, mode);
        Err(error("COW_UNAVAILABLE", "非 macOS 系统不提供工作区写回"))
    }
}
