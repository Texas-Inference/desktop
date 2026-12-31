//! `write_nofollow` (spec 6.7, BE-2): a write that a symlink, junction, or
//! hard link swapped in after the decision can only make fail, never
//! redirect. Patch 0007 vendors the same algorithm into Goose.

use std::io;
use std::path::{Component, Path};

/// Writes `contents` to the absolute, canonical `target`.
///
/// Unix: walks every component from `/` with `openat(O_NOFOLLOW |
/// O_DIRECTORY)`, creating missing folders with `mkdirat`, refuses an
/// existing target that is not a regular file or has more than one link,
/// writes a temp file in the held folder with `O_CREAT | O_EXCL |
/// O_NOFOLLOW`, `fsync`s it, and `renameat`s it over the target.
///
/// Windows: opens every component with `FILE_FLAG_OPEN_REPARSE_POINT` and
/// without `FILE_SHARE_DELETE` (so none can be renamed while held), refuses
/// any reparse point other than a cloud placeholder, checks the final path
/// of the parent handle, refuses a target with more than one link, and
/// renames a temp file over it with `FileRenameInfoEx`.
pub fn write_nofollow(target: &Path, contents: &[u8]) -> io::Result<()> {
    if !target.is_absolute() {
        return Err(refused("target is not absolute"));
    }
    if target
        .components()
        .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return Err(refused("target is not canonical"));
    }
    if ti_break!("pathguard-follow-symlinks") {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        return std::fs::write(target, contents);
    }
    imp::write(target, contents)
}

fn refused(why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("write refused: {why}"),
    )
}

fn temp_name(name: &std::ffi::OsStr) -> std::ffi::OsString {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut temp = std::ffi::OsString::from(".");
    temp.push(name);
    temp.push(format!(
        ".ti-{}-{nanos}-{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    temp
}

#[cfg(unix)]
mod imp {
    use std::io::{self, Write};
    use std::os::fd::OwnedFd;
    use std::path::{Component, Path};

    use rustix::fs::{AtFlags, FileType, Mode, OFlags};
    use rustix::io::Errno;

    use super::{refused, temp_name};

    fn open_dir(parent: &OwnedFd, name: &std::ffi::OsStr) -> Result<OwnedFd, Errno> {
        rustix::fs::openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
    }

    fn to_io(err: Errno) -> io::Error {
        if err == Errno::LOOP || err == Errno::NOTDIR {
            return refused("a component of the path is a symlink or not a folder");
        }
        io::Error::from_raw_os_error(err.raw_os_error())
    }

    pub fn write(target: &Path, contents: &[u8]) -> io::Result<()> {
        let name = target
            .file_name()
            .ok_or_else(|| refused("target has no file name"))?;
        let parent = target
            .parent()
            .ok_or_else(|| refused("target has no parent"))?;
        let mut dir: OwnedFd = rustix::fs::open(
            "/",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(to_io)?;
        for component in parent.components() {
            let Component::Normal(part) = component else {
                continue;
            };
            dir = match open_dir(&dir, part) {
                Ok(next) => next,
                Err(Errno::NOENT) => {
                    match rustix::fs::mkdirat(&dir, part, Mode::from_raw_mode(0o755)) {
                        Ok(()) | Err(Errno::EXIST) => {}
                        Err(err) => return Err(to_io(err)),
                    }
                    open_dir(&dir, part).map_err(to_io)?
                }
                Err(err) => return Err(to_io(err)),
            };
        }
        let mode = match rustix::fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => {
                if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
                    return Err(refused("target exists and is not a regular file"));
                }
                if stat.st_nlink > 1 {
                    return Err(refused("target has more than one hard link"));
                }
                // `st_mode` is u16 on macOS and u32 on Linux.
                #[allow(clippy::unnecessary_cast)]
                let mode = stat.st_mode as u32;
                mode & 0o777
            }
            Err(Errno::NOENT) => 0o644,
            Err(err) => return Err(to_io(err)),
        };
        let temp = temp_name(name);
        // On macOS XNU, combining O_NOFOLLOW with O_NOFOLLOW_ANY returns EINVAL;
        // O_NOFOLLOW_ANY (0x2000_0000) alone already refuses symlinks in every
        // component including the final name.
        #[cfg(target_os = "macos")]
        let nofollow = OFlags::from_bits_retain(0x2000_0000);
        #[cfg(not(target_os = "macos"))]
        let nofollow = OFlags::NOFOLLOW;
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | nofollow | OFlags::CLOEXEC;
        let fd = rustix::fs::openat(&dir, &temp, flags, Mode::from_raw_mode(mode as _))
            .map_err(to_io)?;
        let mut file = std::fs::File::from(fd);
        let written = file.write_all(contents).and_then(|()| file.sync_all());
        drop(file);
        if let Err(err) = written {
            let _ = rustix::fs::unlinkat(&dir, &temp, AtFlags::empty());
            return Err(err);
        }
        if let Err(err) = rustix::fs::renameat(&dir, &temp, &dir, name) {
            let _ = rustix::fs::unlinkat(&dir, &temp, AtFlags::empty());
            return Err(to_io(err));
        }
        let _ = rustix::fs::fsync(&dir);
        Ok(())
    }
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::{Component, Path, PathBuf};

    use windows_sys::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW, DELETE,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE,
        FILE_LIST_DIRECTORY, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FileAttributeTagInfo,
        FileRenameInfoEx, FlushFileBuffers, GetFileInformationByHandle,
        GetFileInformationByHandleEx, GetFinalPathNameByHandleW, OPEN_EXISTING,
        SetFileInformationByHandle, WriteFile,
    };

    use super::{refused, temp_name};

    const FILE_RENAME_FLAG_REPLACE_IF_EXISTS: u32 = 0x1;
    const FILE_RENAME_FLAG_POSIX_SEMANTICS: u32 = 0x2;
    const IO_REPARSE_TAG_CLOUD: u32 = 0x9000_001A;
    const IO_REPARSE_TAG_CLOUD_MASK: u32 = 0x0000_F000;

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    fn open(
        path: &Path,
        access: u32,
        share: u32,
        disposition: u32,
        flags: u32,
    ) -> io::Result<OwnedHandle> {
        let name = wide(path);
        // SAFETY: a NUL-terminated wide path; valid handle is owned by `OwnedHandle`.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                access,
                share,
                std::ptr::null(),
                disposition,
                flags,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `CreateFileW` returned a newly opened valid non-null handle.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    fn is_cloud_placeholder(tag: u32) -> bool {
        tag & !IO_REPARSE_TAG_CLOUD_MASK == IO_REPARSE_TAG_CLOUD
    }

    /// Refuses a reparse point other than a cloud placeholder.
    fn check_not_link(handle: &OwnedHandle, want_dir: bool) -> io::Result<()> {
        // SAFETY: zeroed plain data filled by the call.
        let mut info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
        // SAFETY: a live handle, the matching class, and the buffer size.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle.as_raw_handle(),
                FileAttributeTagInfo,
                (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
                std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            && !is_cloud_placeholder(info.ReparseTag)
        {
            return Err(refused("a component of the path is a symlink or junction"));
        }
        let is_dir = info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        if want_dir != is_dir {
            return Err(refused("a component of the path has the wrong type"));
        }
        Ok(())
    }

    fn final_path(handle: &OwnedHandle) -> io::Result<PathBuf> {
        let mut buffer = vec![0u16; 1024];
        loop {
            // SAFETY: a live handle and a buffer of the given length.
            let len = unsafe {
                GetFinalPathNameByHandleW(
                    handle.as_raw_handle(),
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    FILE_NAME_NORMALIZED,
                )
            } as usize;
            if len == 0 {
                return Err(io::Error::last_os_error());
            }
            if len < buffer.len() {
                buffer.truncate(len);
                let text = std::ffi::OsString::from_wide(&buffer);
                return Ok(PathBuf::from(dunce::simplified(Path::new(&text))));
            }
            buffer.resize(len + 1, 0);
        }
    }

    fn same_path(a: &Path, b: &Path) -> bool {
        let fold = |p: &Path| caseless::default_case_fold_str(&p.to_string_lossy());
        fold(a) == fold(b)
    }

    pub fn write(target: &Path, contents: &[u8]) -> io::Result<()> {
        let parent = target
            .parent()
            .ok_or_else(|| refused("target has no parent"))?;
        let name = target
            .file_name()
            .ok_or_else(|| refused("target has no file name"))?;
        let dir_access = FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES;
        let dir_share = FILE_SHARE_READ | FILE_SHARE_WRITE;
        let dir_flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
        // Every component stays open without FILE_SHARE_DELETE until the
        // rename is done, so none can be renamed or replaced meanwhile.
        let mut held: Vec<OwnedHandle> = Vec::new();
        let mut path = PathBuf::new();
        for component in parent.components() {
            path.push(component.as_os_str());
            if matches!(component, Component::Prefix(_)) {
                continue;
            }
            let handle = match open(&path, dir_access, dir_share, OPEN_EXISTING, dir_flags) {
                Ok(handle) => handle,
                Err(err)
                    if err.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32)
                        || err.raw_os_error() == Some(ERROR_PATH_NOT_FOUND as i32) =>
                {
                    let name = wide(&path);
                    // SAFETY: a NUL-terminated wide path, default security.
                    if unsafe { CreateDirectoryW(name.as_ptr(), std::ptr::null()) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    open(&path, dir_access, dir_share, OPEN_EXISTING, dir_flags)?
                }
                Err(err) => return Err(err),
            };
            check_not_link(&handle, true)?;
            held.push(handle);
        }
        let parent_handle = held
            .last()
            .ok_or_else(|| refused("target has no parent folder"))?;
        if !same_path(&final_path(parent_handle)?, parent) {
            return Err(refused("the parent folder resolves somewhere else"));
        }
        match open(
            target,
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
        ) {
            Ok(existing) => {
                check_not_link(&existing, false)?;
                // SAFETY: zeroed plain data filled by the call.
                let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
                // SAFETY: a live handle and a valid out pointer.
                if unsafe { GetFileInformationByHandle(existing.as_raw_handle(), &mut info) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                if info.nNumberOfLinks > 1 {
                    return Err(refused("target has more than one hard link"));
                }
            }
            Err(err) if err.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => {}
            Err(err) => return Err(err),
        }
        let temp_path = parent.join(temp_name(name));
        let temp = open(
            &temp_path,
            FILE_GENERIC_WRITE | DELETE,
            0,
            CREATE_NEW,
            FILE_FLAG_OPEN_REPARSE_POINT,
        )?;
        let result = (|| {
            let mut offset = 0;
            while offset < contents.len() {
                let chunk = &contents[offset..contents.len().min(offset + (1 << 30))];
                let mut written = 0u32;
                // SAFETY: a live handle and a buffer of the given length.
                if unsafe {
                    WriteFile(
                        temp.as_raw_handle(),
                        chunk.as_ptr(),
                        chunk.len() as u32,
                        &mut written,
                        std::ptr::null_mut(),
                    )
                } == 0
                {
                    return Err(io::Error::last_os_error());
                }
                offset += written as usize;
            }
            // SAFETY: a live handle.
            if unsafe { FlushFileBuffers(temp.as_raw_handle()) } == 0 {
                return Err(io::Error::last_os_error());
            }
            rename_over(&temp, target)
        })();
        if result.is_err() {
            drop(temp);
            let _ = std::fs::remove_file(&temp_path);
        }
        drop(held);
        result
    }

    fn rename_over(temp: &OwnedHandle, target: &Path) -> io::Result<()> {
        let name: Vec<u16> = target.as_os_str().encode_wide().collect();
        let header = std::mem::size_of::<FILE_RENAME_INFO>();
        let size = header + name.len() * 2;
        let mut buffer = vec![0u8; size];
        // SAFETY: the buffer is large enough for the header and the name,
        // and FILE_RENAME_INFO is plain data.
        unsafe {
            let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
            (*info).Anonymous.Flags =
                FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS;
            (*info).RootDirectory = std::ptr::null_mut();
            (*info).FileNameLength = (name.len() * 2) as u32;
            let dest = std::ptr::addr_of_mut!((*info).FileName).cast::<u16>();
            std::ptr::copy_nonoverlapping(name.as_ptr(), dest, name.len());
        }
        // SAFETY: a live handle opened with DELETE and a filled buffer.
        let ok = unsafe {
            SetFileInformationByHandle(
                temp.as_raw_handle(),
                FileRenameInfoEx,
                buffer.as_ptr().cast(),
                size as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
