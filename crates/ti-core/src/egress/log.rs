//! `egress-log.jsonl` (spec 6.1, 6.5): host, port, source, decision, and
//! bytes per connection. Never content.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EgressSource {
    /// An approved shell command.
    Command {
        project_id: String,
        chat_id: String,
        command: String,
    },
    /// The `ti-agent` process itself. Always denied. Any entry fails the
    /// egress tests.
    HarnessSelf,
    /// No valid credential and not the harness.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EgressLogEntry {
    pub time_ms: u64,
    pub host: String,
    pub port: u16,
    pub source: EgressSource,
    /// `allowed` or `denied`.
    pub decision: String,
    /// Why, as a stable code.
    pub reason: String,
    pub bytes_up: u64,
    pub bytes_down: u64,
}

impl EgressLogEntry {
    pub fn new(host: &str, port: u16, source: EgressSource, decision: &str, reason: &str) -> Self {
        Self {
            time_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            host: host.to_string(),
            port,
            source,
            decision: decision.to_string(),
            reason: reason.to_string(),
            bytes_up: 0,
            bytes_down: 0,
        }
    }
}

/// At most this many entries without a valid credential (source `unknown`)
/// are written per window. The rest are counted and summed up in one entry
/// when the next window opens, so a local process cannot fill the disk.
pub const UNAUTH_LOG_LIMIT: u32 = 50;
pub const UNAUTH_LOG_WINDOW: Duration = Duration::from_secs(60);

struct UnauthWindow {
    start: Option<Instant>,
    written: u32,
    suppressed: u64,
}

struct OpenLog {
    file: std::fs::File,
    #[cfg(unix)]
    id: (u64, u64),
}

fn open_append(path: &Path) -> std::io::Result<OpenLog> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    #[cfg(unix)]
    let id = {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        (meta.dev(), meta.ino())
    };
    Ok(OpenLog {
        file,
        #[cfg(unix)]
        id,
    })
}

fn needs_reopen(path: &Path, open: Option<&OpenLog>) -> bool {
    let Some(open) = open else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match std::fs::metadata(path) {
            Ok(meta) => (meta.dev(), meta.ino()) != open.id,
            Err(_) => true,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = open;
        // On Windows `std::fs::metadata` falls back to `FindFirstFileW` and
        // succeeds on `STATUS_DELETE_PENDING` files; `File::open` fails on
        // both missing and delete-pending paths.
        std::fs::File::open(path).is_err()
    }
}

#[derive(Clone)]
pub struct EgressLog {
    path: PathBuf,
    open: Arc<Mutex<Option<OpenLog>>>,
    unauth: Arc<Mutex<UnauthWindow>>,
}

impl EgressLog {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            open: Arc::new(Mutex::new(None)),
            unauth: Arc::new(Mutex::new(UnauthWindow {
                start: None,
                written: 0,
                suppressed: 0,
            })),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends one line. A failed write is logged and dropped, so logging
    /// never blocks a decision.
    pub fn append(&self, entry: &EgressLogEntry) {
        let mut line = match serde_json::to_vec(entry) {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::warn!(error = %err, "egress log serialize failed");
                return;
            }
        };
        line.push(b'\n');

        let mut guard = self.open.lock().unwrap_or_else(|p| p.into_inner());
        if needs_reopen(&self.path, guard.as_ref()) {
            *guard = None;
        }
        let result = (|| -> std::io::Result<()> {
            if guard.is_none() {
                *guard = Some(open_append(&self.path)?);
            }
            if guard.as_mut().unwrap().file.write_all(&line).is_err() {
                *guard = None;
                let mut reopened = open_append(&self.path)?;
                reopened.file.write_all(&line)?;
                *guard = Some(reopened);
            }
            Ok(())
        })();
        if let Err(err) = result {
            tracing::warn!(error = %err, "egress log write failed");
        }
    }

    /// Appends an entry for a connection without a valid credential, within
    /// the rate limit.
    pub fn append_unauthenticated(&self, entry: &EgressLogEntry) {
        self.append_unauthenticated_at(entry, Instant::now());
    }

    fn append_unauthenticated_at(&self, entry: &EgressLogEntry, now: Instant) {
        let mut summary = None;
        let write = {
            let mut window = self.unauth.lock().unwrap_or_else(|p| p.into_inner());
            let expired = window
                .start
                .is_none_or(|start| now.duration_since(start) >= UNAUTH_LOG_WINDOW);
            if expired {
                if window.suppressed > 0 {
                    summary = Some(window.suppressed);
                }
                window.start = Some(now);
                window.written = 0;
                window.suppressed = 0;
            }
            if window.written < UNAUTH_LOG_LIMIT {
                window.written += 1;
                true
            } else {
                window.suppressed += 1;
                false
            }
        };
        if let Some(count) = summary {
            self.append(&EgressLogEntry::new(
                "",
                0,
                EgressSource::Unknown,
                "denied",
                &format!("suppressed_{count}_unauthenticated"),
            ));
        }
        if write {
            self.append(entry);
        }
    }

    /// Every entry, skipping lines that do not parse.
    pub fn read_all(&self) -> Vec<EgressLogEntry> {
        std::fs::read_to_string(&self.path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unauthenticated_entries_are_capped_and_summed_up() {
        let dir = tempfile::tempdir().unwrap();
        let log = EgressLog::new(dir.path().join("egress-log.jsonl"));
        let entry = EgressLogEntry::new(
            "x",
            443,
            EgressSource::Unknown,
            "denied",
            "no_valid_credential",
        );
        let t0 = Instant::now();
        for _ in 0..(UNAUTH_LOG_LIMIT + 30) {
            log.append_unauthenticated_at(&entry, t0);
        }
        assert_eq!(log.read_all().len(), UNAUTH_LOG_LIMIT as usize);
        // Credentialed and harness_self entries are never capped.
        log.append(&EgressLogEntry::new(
            "x",
            443,
            EgressSource::HarnessSelf,
            "denied",
            "harness_self",
        ));
        assert_eq!(log.read_all().len(), UNAUTH_LOG_LIMIT as usize + 1);
        log.append_unauthenticated_at(&entry, t0 + UNAUTH_LOG_WINDOW);
        let all = log.read_all();
        assert_eq!(all[all.len() - 2].reason, "suppressed_30_unauthenticated");
        assert_eq!(all.last().unwrap().reason, "no_valid_credential");
    }

    #[test]
    fn reopens_log_after_external_unlink_or_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("egress-log.jsonl");
        let log = EgressLog::new(&path);
        log.append(&EgressLogEntry::new(
            "before.example",
            443,
            EgressSource::HarnessSelf,
            "denied",
            "before",
        ));
        assert_eq!(log.read_all().len(), 1);
        // Simulate external log rotation / rename.
        let rotated = dir.path().join("egress-log.jsonl.1");
        std::fs::rename(&path, &rotated).unwrap();
        log.append(&EgressLogEntry::new(
            "after.example",
            443,
            EgressSource::HarnessSelf,
            "denied",
            "after_rotate",
        ));
        let all = log.read_all();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].host, "after.example");
        assert_eq!(all[0].reason, "after_rotate");
        // Simulate external unlink.
        std::fs::remove_file(&path).unwrap();
        log.append(&EgressLogEntry::new(
            "after-unlink.example",
            443,
            EgressSource::HarnessSelf,
            "denied",
            "after_unlink",
        ));
        let all = log.read_all();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].host, "after-unlink.example");
    }
}
