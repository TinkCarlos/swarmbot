use crate::storage::{ApiError, ApiResult};
use serde::{de::DeserializeOwned, Serialize};
use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::path::{Component, Path};

const DIR: &str = "personal";
const MAX_BYTES: u64 = 16 * 1024 * 1024;

pub(super) fn name(value: &OsStr) -> io::Result<CString> {
    CString::new(value.as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

pub(super) fn open_at(
    dir: &File,
    name: &CString,
    flags: i32,
    mode: libc::mode_t,
) -> io::Result<File> {
    // The file descriptor anchors lookup; no symlink is followed at the opened component.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            libc::c_uint::from(mode),
        )
    };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

pub(super) fn open_dir(path: &Path) -> io::Result<File> {
    if !path.is_absolute() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let mut dir = File::open("/")?;
    for part in path.components() {
        match part {
            Component::RootDir => {}
            Component::Normal(part) => {
                dir = open_at(&dir, &name(part)?, libc::O_RDONLY | libc::O_DIRECTORY, 0)?;
            }
            _ => return Err(io::Error::from(io::ErrorKind::InvalidInput)),
        }
    }
    Ok(dir)
}

fn storage(err: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        "STORAGE_UNAVAILABLE",
        format!("个人工作台存储操作失败：{err}"),
    )
}

pub(super) struct Vault(File);

impl Vault {
    pub(super) fn open(dir: &Path) -> ApiResult<Self> {
        Self::open_inner(dir, true)?.ok_or_else(|| storage("存储目录不可用"))
    }

    pub(super) fn open_existing(dir: &Path) -> ApiResult<Option<Self>> {
        Self::open_inner(dir, false)
    }

    fn open_inner(dir: &Path, create: bool) -> ApiResult<Option<Self>> {
        let base = open_dir(dir).map_err(storage)?;
        let part = name(OsStr::new(DIR)).map_err(storage)?;
        let open = || open_at(&base, &part, libc::O_RDONLY | libc::O_DIRECTORY, 0);
        let file = match open() {
            Ok(found) => found,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if !create {
                    return Ok(None);
                }
                if unsafe { libc::mkdirat(base.as_raw_fd(), part.as_ptr(), 0o700) } != 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() != io::ErrorKind::AlreadyExists {
                        return Err(storage(err));
                    }
                }
                base.sync_all().map_err(storage)?;
                open().map_err(storage)?
            }
            Err(err) => return Err(storage(err)),
        };
        let meta = file.metadata().map_err(storage)?;
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o7777 != 0o700 {
            return Err(storage("个人目录必须由当前用户所有且权限为 0700"));
        }
        Ok(Some(Self(file)))
    }

    pub(super) fn load<T: Default + DeserializeOwned>(&self, key: &str) -> ApiResult<T> {
        let file = match open_at(
            &self.0,
            &name(OsStr::new(key)).map_err(storage)?,
            libc::O_RDONLY | libc::O_NONBLOCK,
            0,
        ) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
            Err(err) => return Err(storage(err)),
        };
        let meta = file.metadata().map_err(storage)?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o7777 != 0o600
            || meta.len() > MAX_BYTES
        {
            return Err(storage(
                "个人数据必须是当前用户所有的 0600 普通文件，不接受链接或超限文件",
            ));
        }
        let mut data = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut data)
            .map_err(storage)?;
        if data.len() as u64 > MAX_BYTES {
            return Err(storage("个人数据超出存储上限"));
        }
        serde_json::from_slice(&data).map_err(storage)
    }

    pub(super) fn save(&self, key: &str, value: &impl Serialize) -> ApiResult<()> {
        let data = serde_json::to_vec(value).map_err(storage)?;
        if data.len() as u64 > MAX_BYTES {
            return Err(storage("已达个人存储上限（16 MiB），本次更改未写入"));
        }
        let target = name(OsStr::new(key)).map_err(storage)?;
        let temp = name(OsStr::new(&format!(".{}.tmp", crate::new_uuid()))).map_err(storage)?;
        let mut file = open_at(
            &self.0,
            &temp,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            0o600,
        )
        .map_err(storage)?;
        let fd = self.0.as_raw_fd();
        let write = file
            .write_all(&data)
            .and_then(|_| file.sync_all())
            .and_then(|_| {
                if unsafe { libc::renameat(fd, temp.as_ptr(), fd, target.as_ptr()) } == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            });
        if let Err(err) = write {
            unsafe { libc::unlinkat(fd, temp.as_ptr(), 0) };
            return Err(storage(err));
        }
        self.0.sync_all().map_err(|err| {
            ApiError::new(
                "STORAGE_UNAVAILABLE",
                format!("文件已替换，但目录同步失败；请先重新读取确认：{err}"),
            )
        })
    }
}
