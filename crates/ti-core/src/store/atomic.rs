//! Atomic file writes (spec 6.10): a temp file in the same folder, `fsync`,
//! then rename. On Windows the rename retries on sharing violations.

use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

/// Backoff for Windows renames that hit `ERROR_ACCESS_DENIED` or
/// `ERROR_SHARING_VIOLATION`.
pub const RENAME_RETRIES: [Duration; 5] = [
    Duration::from_millis(50),
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(800),
];

/// Writes `bytes` to `path` atomically, creating the parent folder.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_inner(path, bytes, false)
}

/// Writes `bytes` to `path` atomically with `0o600` permissions on Unix.
pub fn write_atomic_0600(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_inner(path, bytes, true)
}

fn write_atomic_inner(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut temp = tempfile_in(dir, private)?;
    temp.1.write_all(bytes)?;
    temp.1.sync_all()?;
    drop(temp.1);
    let result = rename_with_retry(&temp.0, path);
    if result.is_err() {
        let _ = std::fs::remove_file(&temp.0);
    } else {
        #[cfg(unix)]
        if let Ok(parent_dir) = std::fs::File::open(dir) {
            let _ = parent_dir.sync_all();
        }
    }
    result
}

fn tempfile_in(dir: &Path, private: bool) -> io::Result<(std::path::PathBuf, std::fs::File)> {
    for attempt in 0..16u32 {
        let name = format!(
            ".ti-{}-{}-{attempt}.tmp",
            std::process::id(),
            crate::secret::random_token(6).expose()
        );
        let path = dir.join(name);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = private;
        match opts.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free temp name",
    ))
}

fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    let mut last = std::fs::rename(from, to);
    if cfg!(windows) {
        for delay in RENAME_RETRIES {
            match &last {
                Err(err) if retryable(err) => {
                    std::thread::sleep(delay);
                    last = std::fs::rename(from, to);
                }
                _ => break,
            }
        }
    }
    last
}

fn retryable(err: &io::Error) -> bool {
    // ERROR_ACCESS_DENIED (5) and ERROR_SHARING_VIOLATION (32).
    matches!(err.raw_os_error(), Some(5) | Some(32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_replaces_without_leaving_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/x.json");
        write_atomic(&path, b"one").unwrap();
        write_atomic(&path, b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("x.json")]);
    }
}
