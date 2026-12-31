//! Chats inside the project (spec 6.10, BE-12):
//!
//! ```text
//! <project>/.texas-inference/chats/<chat-id>/
//!   chat.json                  { schema: 1, id, created, created_device }
//!   events.<device-id>.jsonl   one stored event per line, one file per device
//!   snapshots/<ulid>.before
//! ```
//!
//! Each device appends only to its own event file. Loading reads every
//! `events.*.jsonl` (sync conflict copies included), skips and counts any
//! line that is not a complete event, merges by `(ts, device, seq)`, and
//! drops duplicates by `(device, seq)`. A failed append stays in memory,
//! is retried, and goes to `app_data/unsaved/` at quit. The turn is never
//! blocked by a store failure.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::paths::AppPaths;
use crate::store::atomic::write_atomic;

/// The project's app folder.
pub const APP_FOLDER: &str = ".texas-inference";
/// Schema of `chat.json` this build writes and understands.
pub const CHAT_SCHEMA: u64 = 1;
/// How long a failed append keeps being retried before only quit saves it.
pub const RETRY_FOR: Duration = Duration::from_secs(600);
/// Retry interval for failed appends.
pub const RETRY_EVERY: Duration = Duration::from_secs(5);
/// Longest event line read or written (audit m5).
pub const LINE_CAP: usize = 1024 * 1024;
/// Largest `chat.json` read.
pub const CHAT_JSON_CAP: u64 = 64 * 1024;

/// True when no level from `root` down to `path` is a link or reparse
/// point (audit M2): `.texas-inference`, `chats`, the chat folder, and the
/// file itself. Missing levels are fine (they are created, not followed).
pub fn no_links(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let mut current = root.to_path_buf();
    for part in rel.components() {
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() || is_reparse(&meta) => return false,
            Ok(_) => {}
            Err(_) => return true,
        }
    }
    true
}

#[cfg(windows)]
fn is_reparse(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn is_reparse(_meta: &std::fs::Metadata) -> bool {
    false
}

/// The device a file name names: `events.<device>.jsonl`, or a sync
/// conflict copy such as `events.<device> (1).jsonl` or
/// `events.<device>-MacBook.jsonl`.
fn file_device_matches(file_name: &str, device: &str) -> bool {
    let Some(stem) = file_name
        .strip_prefix("events.")
        .and_then(|s| s.strip_suffix(".jsonl"))
    else {
        return false;
    };
    match stem.strip_prefix(device) {
        Some(rest) => rest.is_empty() || rest.starts_with(' ') || rest.starts_with('-'),
        None => false,
    }
}

/// Reads a small file without following a link at any level.
fn read_capped(root: &Path, path: &Path, cap: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    if !no_links(root, path) {
        return None;
    }
    let file = open_nofollow_read(path).ok()?;
    let mut bytes = Vec::new();
    file.take(cap + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= cap).then_some(bytes)
}

pub fn open_nofollow_read(path: &Path) -> io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    Ok(file)
}

/// `chat.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatFile {
    pub schema: u64,
    pub id: String,
    pub created: String,
    pub created_device: String,
    /// Unknown fields are kept and never dropped by this build.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One stored line (spec 9.3): `type`, `ts`, `device`, `seq`, `chatId`, and
/// the payload fields.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredEvent {
    pub kind: String,
    pub ts: String,
    pub device: String,
    pub seq: u64,
    pub chat_id: String,
    pub body: Map<String, Value>,
}

impl StoredEvent {
    pub fn to_line(&self) -> String {
        let mut map = Map::new();
        map.insert("type".into(), json!(self.kind));
        map.insert("ts".into(), json!(self.ts));
        map.insert("device".into(), json!(self.device));
        map.insert("seq".into(), json!(self.seq));
        map.insert("chatId".into(), json!(self.chat_id));
        for (k, v) in &self.body {
            if !matches!(k.as_str(), "type" | "ts" | "device" | "seq" | "chatId") {
                map.insert(k.clone(), v.clone());
            }
        }
        Value::Object(map).to_string()
    }

    /// Parses one line. `None` for anything that is not a complete event.
    pub fn parse(line: &str) -> Option<Self> {
        let Value::Object(mut map) = serde_json::from_str::<Value>(line).ok()? else {
            return None;
        };
        let text = |map: &mut Map<String, Value>, key: &str| match map.remove(key) {
            Some(Value::String(s)) if !s.is_empty() => Some(s),
            _ => None,
        };
        let kind = text(&mut map, "type")?;
        let ts = text(&mut map, "ts")?;
        let device = text(&mut map, "device")?;
        let chat_id = text(&mut map, "chatId")?;
        let seq = map.remove("seq")?.as_u64()?;
        Some(Self {
            kind,
            ts,
            device,
            seq,
            chat_id,
            body: map,
        })
    }
}

/// A chat's history as read from every device's file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Loaded {
    pub events: Vec<StoredEvent>,
    /// Lines that could not be read (shown as "N lines of history could not
    /// be read").
    pub unreadable: u32,
}

/// The chat folder.
pub fn chat_dir(app_data: &Path, root: &Path, chat_id: &str) -> PathBuf {
    if ti_break!("store-events-in-app-data") {
        return app_data.join("chat-store").join(chat_id);
    }
    chats_dir(root).join(chat_id)
}

/// `<root>/.texas-inference/chats`.
pub fn chats_dir(root: &Path) -> PathBuf {
    if ti_break!("store-chats-at-root") {
        return root.join("chats");
    }
    root.join(APP_FOLDER).join("chats")
}

fn device_file(dir: &Path, device: &str) -> PathBuf {
    dir.join(format!("events.{device}.jsonl"))
}

/// True for `events.<anything>.jsonl` (conflict copies included).
fn is_event_file(name: &str) -> bool {
    name.starts_with("events.") && name.ends_with(".jsonl") && name.len() > "events..jsonl".len()
}

/// Lists chat ids with their `chat.json`, newest first. Folders that are not
/// ULIDs, links, or hold no readable `chat.json` are skipped.
pub fn list(root: &Path) -> Vec<ChatFile> {
    if !no_links(root, &chats_dir(root)) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(chats_dir(root)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !crate::ulid::is_valid(&name) {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_dir() {
            continue;
        }
        let Some(bytes) = read_capped(root, &entry.path().join("chat.json"), CHAT_JSON_CAP) else {
            continue;
        };
        if let Ok(file) = serde_json::from_slice::<ChatFile>(&bytes)
            && file.id == name
        {
            out.push(file);
        }
    }
    out.sort_by(|a, b| b.id.cmp(&a.id));
    out
}

/// Reads one chat's `chat.json`.
pub fn read_chat_file(app_data: &Path, root: &Path, chat_id: &str) -> Option<ChatFile> {
    if !crate::ulid::is_valid(chat_id) {
        return None;
    }
    let bytes = read_capped(
        root,
        &chat_dir(app_data, root, chat_id).join("chat.json"),
        CHAT_JSON_CAP,
    )?;
    serde_json::from_slice(&bytes).ok()
}

/// Reads and merges every device's events of one chat.
pub fn load(app_data: &Path, root: &Path, chat_id: &str, device: &str) -> Loaded {
    let dir = chat_dir(app_data, root, chat_id);
    if !crate::ulid::is_valid(chat_id) || !no_links(root, &dir) {
        return Loaded::default();
    }
    let mut files: Vec<PathBuf> = match std::fs::read_dir(&dir) {
        Ok(entries) => entries
            .flatten()
            .filter(|e| is_event_file(&e.file_name().to_string_lossy()))
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.path())
            .collect(),
        Err(_) => Vec::new(),
    };
    if ti_break!("store-this-device-only") {
        files.retain(|p| *p == device_file(&dir, device));
    }
    files.sort();
    let mut loaded = Loaded::default();
    let mut seen = HashSet::new();
    for file in files {
        let file_name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let Ok(handle) = open_nofollow_read(&file) else {
            continue;
        };
        let mut bytes = Vec::new();
        if std::io::Read::read_to_end(
            &mut std::io::Read::take(handle, 256 * 1024 * 1024),
            &mut bytes,
        )
        .is_err()
        {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for line in text.split('\n') {
            if line.trim().is_empty() {
                continue;
            }
            if line.len() > LINE_CAP {
                loaded.unreadable += 1;
                continue;
            }
            match StoredEvent::parse(line.trim_end_matches('\r')) {
                // A line must name the device its file names (audit B2), so
                // one device's file cannot speak for another.
                Some(event)
                    if event.chat_id == chat_id
                        && (file_device_matches(&file_name, &event.device)
                            || ti_break!("store-trust-line-device")) =>
                {
                    if seen.insert((event.device.clone(), event.seq)) {
                        loaded.events.push(event);
                    }
                }
                _ => loaded.unreadable += 1,
            }
        }
    }
    loaded.events.sort_by(|a, b| {
        (a.ts.as_str(), a.device.as_str(), a.seq).cmp(&(b.ts.as_str(), b.device.as_str(), b.seq))
    });
    loaded
}

/// Opens a file for appending, with the Windows share mode of spec 6.10.
fn open_append(path: &Path) -> io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE
        options.share_mode(0x1 | 0x2);
    }
    options.open(path)
}

fn append_lines(path: &Path, lines: &[String]) -> io::Result<()> {
    let mut buf = String::new();
    for line in lines {
        buf.push_str(line);
        buf.push('\n');
    }
    let mut last = None;
    for delay in std::iter::once(Duration::ZERO).chain(crate::store::atomic::RENAME_RETRIES) {
        if !cfg!(windows) && !delay.is_zero() {
            break;
        }
        std::thread::sleep(delay);
        match open_append(path).and_then(|mut f| f.write_all(buf.as_bytes())) {
            Ok(()) => return Ok(()),
            Err(err) => last = Some(err),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("append failed")))
}

struct Pending {
    project_id: String,
    path: PathBuf,
    lines: Vec<String>,
    since: Instant,
    last_try: Instant,
}

/// A write that could not be saved (the banner of spec 6.10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveFailure {
    pub chat_id: String,
    pub path: PathBuf,
    pub error: String,
}

/// The event store of this device.
pub struct ChatStore {
    paths: AppPaths,
    device: String,
    seqs: Mutex<HashMap<PathBuf, u64>>,
    pending: Mutex<HashMap<String, Pending>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl ChatStore {
    pub fn new(paths: AppPaths, device: String) -> Self {
        Self {
            paths,
            device,
            seqs: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
        }
    }

    pub fn device(&self) -> &str {
        &self.device
    }

    pub fn app_data(&self) -> &Path {
        self.paths.app_data()
    }

    /// Creates the chat folder and `chat.json`. Returns the chat file.
    pub fn create(&self, root: &Path) -> io::Result<ChatFile> {
        let id = crate::ulid::new();
        let dir = chat_dir(self.paths.app_data(), root, &id);
        if !no_links(root, &dir) {
            return Err(io::Error::other("a link sits on the chats folder"));
        }
        std::fs::create_dir_all(&dir)?;
        let file = ChatFile {
            schema: CHAT_SCHEMA,
            id,
            created: crate::clock::now_rfc3339(),
            created_device: self.device.clone(),
            extra: BTreeMap::new(),
        };
        write_atomic(
            &dir.join("chat.json"),
            serde_json::to_string_pretty(&file)
                .map_err(io::Error::other)?
                .as_bytes(),
        )?;
        Ok(file)
    }

    fn next_seq(&self, file: &Path) -> u64 {
        let mut seqs = lock(&self.seqs);
        let next = match seqs.get(file) {
            Some(last) => last + 1,
            None => {
                let max = std::fs::read_to_string(file)
                    .ok()
                    .map(|text| {
                        text.lines()
                            .filter_map(StoredEvent::parse)
                            .filter(|e| e.device == self.device)
                            .map(|e| e.seq)
                            .max()
                            .unwrap_or(0)
                    })
                    .unwrap_or(0);
                max + 1
            }
        };
        seqs.insert(file.to_path_buf(), next);
        next
    }

    /// Appends one event. A failure keeps the line in memory and returns
    /// the failure for the banner. Never blocks the turn.
    pub fn append(
        &self,
        project_id: &str,
        root: &Path,
        chat_id: &str,
        kind: &str,
        body: Map<String, Value>,
    ) -> Result<(), SaveFailure> {
        let dir = chat_dir(self.paths.app_data(), root, chat_id);
        let path = device_file(&dir, &self.device);
        if !no_links(root, &path) && !ti_break!("store-follow-links") {
            return Err(SaveFailure {
                chat_id: chat_id.to_string(),
                path,
                error: "a link sits on the chat's history path".into(),
            });
        }
        let event = StoredEvent {
            kind: kind.to_string(),
            ts: crate::clock::now_rfc3339(),
            device: self.device.clone(),
            seq: self.next_seq(&path),
            chat_id: chat_id.to_string(),
            body,
        };
        let mut line = event.to_line();
        if line.len() > LINE_CAP {
            // Never a line a reader would skip: keep the kind and a note.
            line = StoredEvent {
                body: serde_json::Map::from_iter([("oversize".to_string(), json!(line.len()))]),
                ..event
            }
            .to_line();
        }
        let mut pending = lock(&self.pending);
        if let Some(queued) = pending.get_mut(chat_id) {
            queued.lines.push(line);
            drop(pending);
            return self.retry_chat(chat_id);
        }
        match append_lines(&path, std::slice::from_ref(&line)) {
            Ok(()) => Ok(()),
            Err(err) => {
                let now = Instant::now();
                pending.insert(
                    chat_id.to_string(),
                    Pending {
                        project_id: project_id.to_string(),
                        path: path.clone(),
                        lines: vec![line],
                        since: now,
                        last_try: now,
                    },
                );
                Err(SaveFailure {
                    chat_id: chat_id.to_string(),
                    path,
                    error: err.to_string(),
                })
            }
        }
    }

    fn retry_chat(&self, chat_id: &str) -> Result<(), SaveFailure> {
        let mut pending = lock(&self.pending);
        let Some(queued) = pending.get_mut(chat_id) else {
            return Ok(());
        };
        queued.last_try = Instant::now();
        match append_lines(&queued.path, &queued.lines) {
            Ok(()) => {
                pending.remove(chat_id);
                Ok(())
            }
            Err(err) => Err(SaveFailure {
                chat_id: chat_id.to_string(),
                path: queued.path.clone(),
                error: err.to_string(),
            }),
        }
    }

    /// Retries every queued chat (every 5 s for 10 minutes). Returns the
    /// chats that saved and the ones still failing.
    pub fn retry_pending(&self, force: bool) -> (Vec<String>, Vec<SaveFailure>) {
        let now = Instant::now();
        let due: Vec<String> = lock(&self.pending)
            .iter()
            .filter(|(_, p)| {
                force
                    || (now.duration_since(p.since) < RETRY_FOR
                        && now.duration_since(p.last_try) >= RETRY_EVERY)
            })
            .map(|(id, _)| id.clone())
            .collect();
        let mut saved = Vec::new();
        let mut failed = Vec::new();
        for chat in due {
            match self.retry_chat(&chat) {
                Ok(()) => saved.push(chat),
                Err(f) => failed.push(f),
            }
        }
        (saved, failed)
    }

    pub fn has_pending(&self, chat_id: &str) -> bool {
        lock(&self.pending).contains_key(chat_id)
    }

    /// Quit: whatever is still queued goes to
    /// `app_data/unsaved/<project-id>/<chat-id>.jsonl`.
    pub fn save_unsaved(&self) -> io::Result<()> {
        let pending: Vec<(String, Pending)> = lock(&self.pending).drain().collect();
        for (chat_id, queued) in pending {
            let path = self.paths.unsaved(&queued.project_id, &chat_id);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            append_lines(&path, &queued.lines)?;
        }
        Ok(())
    }

    /// Project open: appends `unsaved/<project-id>/*.jsonl` to the chats
    /// they belong to, when the project is writable again.
    pub fn flush_unsaved(&self, project_id: &str, root: &Path) -> usize {
        let dir = self.paths.app_data().join("unsaved").join(project_id);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return 0;
        };
        let mut flushed = 0;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(chat_id) = name.strip_suffix(".jsonl") else {
                continue;
            };
            if !crate::ulid::is_valid(chat_id) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            let lines: Vec<String> = text
                .lines()
                .filter(|l| StoredEvent::parse(l).is_some_and(|e| e.chat_id == chat_id))
                .map(str::to_string)
                .collect();
            let target = device_file(
                &chat_dir(self.paths.app_data(), root, chat_id),
                &self.device,
            );
            if target.parent().is_some_and(Path::is_dir)
                && append_lines(&target, &lines).is_ok()
                && std::fs::remove_file(entry.path()).is_ok()
            {
                lock(&self.seqs).remove(&target);
                flushed += 1;
            }
        }
        flushed
    }
}

#[cfg(test)]
#[path = "chats_tests.rs"]
mod tests;
