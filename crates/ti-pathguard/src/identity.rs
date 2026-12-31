//! File identity, link count, execute bit, and the case-sensitivity probe.

use std::io;
use std::path::Path;

/// Device and inode on Unix, volume serial and file index on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId {
    pub volume: u64,
    pub index: u64,
}

/// What `contain` needs to know about an existing file, without following a
/// final symlink.
#[derive(Debug, Clone, Copy)]
pub struct FileFacts {
    pub id: FileId,
    pub links: u64,
    pub is_file: bool,
    pub is_dir: bool,
    pub owner_exec: bool,
}

#[cfg(unix)]
pub fn facts(path: &Path) -> io::Result<FileFacts> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path)?;
    Ok(FileFacts {
        id: FileId {
            volume: meta.dev(),
            index: meta.ino(),
        },
        links: meta.nlink(),
        is_file: meta.file_type().is_file(),
        is_dir: meta.file_type().is_dir(),
        owner_exec: meta.file_type().is_file() && meta.mode() & 0o111 != 0,
    })
}

#[cfg(windows)]
pub fn facts(path: &Path) -> io::Result<FileFacts> {
    let meta = std::fs::symlink_metadata(path)?;
    let info = windows::by_handle(path)?;
    Ok(FileFacts {
        id: info.0,
        links: info.1,
        is_file: meta.file_type().is_file(),
        is_dir: meta.file_type().is_dir(),
        owner_exec: false,
    })
}

/// True when names on this folder compare case-insensitively.
pub fn case_insensitive(root: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        if let Ok(c_path) = std::ffi::CString::new(root.as_os_str().as_bytes()) {
            // SAFETY: a valid NUL-terminated path and a known name constant.
            let value = unsafe { libc::pathconf(c_path.as_ptr(), libc::_PC_CASE_SENSITIVE) };
            if value >= 0 {
                return value == 0;
            }
        }
        // The probe failed: compare without case, which is the stricter way
        // for every rule that matters (zones match more, never less).
        true
    }
    #[cfg(windows)]
    {
        windows::case_insensitive(root).unwrap_or(true)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        probe_by_flipping(root).unwrap_or(false)
    }
}

/// Generic probe: the root's last component with its case flipped names the
/// same file only on a case-insensitive volume.
pub fn probe_by_flipping(root: &Path) -> Option<bool> {
    let name = root.file_name()?.to_str()?;
    let flipped: String = name
        .chars()
        .map(|c| {
            if c.is_lowercase() {
                c.to_uppercase().next().unwrap_or(c)
            } else {
                c.to_lowercase().next().unwrap_or(c)
            }
        })
        .collect();
    if flipped == name {
        return None;
    }
    let other = root.with_file_name(flipped);
    match (facts(root), facts(&other)) {
        (Ok(a), Ok(b)) => Some(a.id == b.id),
        (Ok(_), Err(_)) => Some(false),
        _ => None,
    }
}

/// `CompareStringOrdinal(a, b, TRUE) == CSTR_EQUAL`.
#[cfg(windows)]
pub fn ordinal_ignore_case_equal(a: &str, b: &str) -> bool {
    use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
    let a: Vec<u16> = a.encode_utf16().collect();
    let b: Vec<u16> = b.encode_utf16().collect();
    // SAFETY: two buffers with their exact lengths.
    unsafe {
        CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1)
            == CSTR_EQUAL
    }
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;

    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_CASE_SENSITIVE_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileCaseSensitiveInfo,
        GetFileInformationByHandle, GetFileInformationByHandleEx, OPEN_EXISTING,
    };

    use super::FileId;

    fn open(path: &Path) -> io::Result<OwnedHandle> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: a NUL-terminated wide path; valid handle is owned by `OwnedHandle`.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `CreateFileW` returned a newly opened valid non-null handle.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    pub fn by_handle(path: &Path) -> io::Result<(FileId, u64)> {
        let handle = open(path)?;
        // SAFETY: zeroed plain data filled by the call.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a live handle and a valid out pointer.
        if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        Ok((
            FileId {
                volume: u64::from(info.dwVolumeSerialNumber),
                index,
            },
            u64::from(info.nNumberOfLinks),
        ))
    }

    /// Win32 names are case-insensitive unless the folder has the per-folder
    /// case-sensitive flag (`FileCaseSensitiveInfo`).
    pub fn case_insensitive(root: &Path) -> io::Result<bool> {
        let handle = open(root)?;
        // SAFETY: zeroed plain data filled by the call.
        let mut info: FILE_CASE_SENSITIVE_INFO = unsafe { std::mem::zeroed() };
        // SAFETY: a live handle, the matching class, and the buffer size.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle.as_raw_handle(),
                FileCaseSensitiveInfo,
                (&mut info as *mut FILE_CASE_SENSITIVE_INFO).cast(),
                std::mem::size_of::<FILE_CASE_SENSITIVE_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Ok(true);
        }
        const FILE_CS_FLAG_CASE_SENSITIVE_DIR: u32 = 0x1;
        Ok(info.Flags & FILE_CS_FLAG_CASE_SENSITIVE_DIR == 0)
    }
}
