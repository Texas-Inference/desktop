//! Snapshots before agent writes (spec 9.2, 6.10): when the core allows a
//! `write` or `edit` of an existing text file up to 2 MB that does not match
//! a secret pattern, it saves the current content to
//! `snapshots/<ulid>.before` before answering Goose. The name is a fresh
//! ULID, never the model's tool call id, and the `tool_result` event records
//! which snapshot belongs to which call.

use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// Largest file that gets a snapshot.
pub const SNAPSHOT_CAP: u64 = 2 * 1024 * 1024;

/// File names whose content is never stored (spec 6.10).
pub fn is_secret_name(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_lowercase()) else {
        return false;
    };
    name.starts_with(".env")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.starts_with("id_")
        || name.ends_with(".p12")
        || name.starts_with("credentials")
}

/// One snapshot taken for a write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub id: String,
    /// The absolute file it belongs to.
    pub path: PathBuf,
}

pub fn snapshots_dir(chat_dir: &Path) -> PathBuf {
    chat_dir.join("snapshots")
}

/// Takes a snapshot of `target` when it is an existing text file within the
/// limits. `None` when no snapshot applies (new file, too large, binary, or
/// a secret name).
pub fn take(
    root: &Path,
    chat_dir: &Path,
    target: &Path,
    tool_call_id: &str,
) -> io::Result<Option<Snapshot>> {
    if !crate::store::chats::no_links(root, &snapshots_dir(chat_dir)) {
        return Err(io::Error::other("a link sits on the snapshots path"));
    }
    let Ok(meta) = std::fs::symlink_metadata(target) else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() > SNAPSHOT_CAP || is_secret_name(target) {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(
        &mut crate::store::chats::open_nofollow_read(target)?,
        &mut bytes,
    )?;
    if std::str::from_utf8(&bytes).is_err() {
        return Ok(None);
    }
    let id = if ti_break!("snapshots-by-name") {
        // Named by the file name: a later write of the same file overwrites
        // the earlier snapshot.
        target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| tool_call_id.to_string())
    } else {
        crate::ulid::new()
    };
    let dir = snapshots_dir(chat_dir);
    std::fs::create_dir_all(&dir)?;
    ti_pathguard::write_nofollow(
        &dunce::canonicalize(&dir)?.join(format!("{id}.before")),
        &bytes,
    )?;
    Ok(Some(Snapshot {
        id,
        path: target.to_path_buf(),
    }))
}

/// The content of a snapshot.
pub fn read(root: &Path, chat_dir: &Path, id: &str) -> io::Result<Vec<u8>> {
    let valid = crate::ulid::is_valid(id)
        || (ti_break!("snapshots-by-name") && !id.contains(['/', '\\']) && id != "..");
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "bad snapshot id",
        ));
    }
    let path = snapshots_dir(chat_dir).join(format!("{id}.before"));
    if !crate::store::chats::no_links(root, &path) {
        return Err(io::Error::other("a link sits on the snapshot path"));
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(
            crate::store::chats::open_nofollow_read(&path)?,
            SNAPSHOT_CAP + 1,
        ),
        &mut bytes,
    )?;
    Ok(bytes)
}

/// SHA-256 of a file's content, hex.
pub fn hash_file(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(
        Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_by_ulid_and_skips_secrets_new_and_binary_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let dir = &root;
        let chat = root.join("chat");
        let file = root.join("plan.md");
        std::fs::write(&file, "v1").unwrap();
        let snap = take(&root, &chat, &file, "call_1").unwrap().unwrap();
        assert!(crate::ulid::is_valid(&snap.id));
        assert_ne!(snap.id, "call_1");
        assert_eq!(read(&root, &chat, &snap.id).unwrap(), b"v1");
        assert!(
            take(&root, &chat, &dir.join("new.md"), "c")
                .unwrap()
                .is_none()
        );
        let env = dir.join(".env.local");
        std::fs::write(&env, "SECRET=1").unwrap();
        assert!(take(&root, &chat, &env, "c").unwrap().is_none());
        let bin = dir.join("x.bin");
        std::fs::write(&bin, [0xff, 0xfe, 0x00]).unwrap();
        assert!(take(&root, &chat, &bin, "c").unwrap().is_none());
        assert!(read(&root, &chat, "../plan").is_err());
    }
}

#[cfg(all(test, unix))]
mod link_tests {
    use super::*;

    /// Audit M2: a link in the snapshots path is never followed.
    #[test]
    fn links_in_the_snapshot_path_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let outside = root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let chat = root.join("chat");
        std::fs::create_dir_all(&chat).unwrap();
        std::os::unix::fs::symlink(&outside, chat.join("snapshots")).unwrap();
        let file = root.join("plan.md");
        std::fs::write(&file, "v1").unwrap();
        assert!(take(&root, &chat, &file, "c").is_err());
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        let id = crate::ulid::new();
        std::fs::write(outside.join(format!("{id}.before")), "secret").unwrap();
        assert!(read(&root, &chat, &id).is_err());
    }
}
