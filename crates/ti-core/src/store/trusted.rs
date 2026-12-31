//! App data the core trusts instead of project files (audit B2, m5): the
//! escalations it raised and the snapshot each file restores to. Both live
//! in `app_data` with an HMAC, so a synced or agent-written event line can
//! neither open an answerable escalation nor point a restore at a file.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::paths::AppPaths;
use crate::store::integrity::Integrity;

pub const ESCALATIONS_KIND: &str = "escalations";
pub const SNAPSHOT_INDEX_KIND: &str = "snapshot-index";

/// An escalation the core raised and the user has not answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingEscalation {
    pub chat_id: String,
    pub title: String,
    pub recommendation: String,
}

/// What restore uses for one file: the chat that last wrote it, and that
/// chat's first snapshot (`None` when the chat created the file).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotEntry {
    pub chat_id: String,
    pub snapshot: Option<String>,
    pub created: bool,
}

pub struct Trusted {
    paths: AppPaths,
    integrity: Integrity,
    escalations: Mutex<Option<BTreeMap<String, PendingEscalation>>>,
    snapshots: Mutex<BTreeMap<String, BTreeMap<PathBuf, SnapshotEntry>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Trusted {
    pub fn new(paths: AppPaths, integrity: Integrity) -> Self {
        Self {
            paths,
            integrity,
            escalations: Mutex::new(None),
            snapshots: Mutex::new(BTreeMap::new()),
        }
    }

    fn escalations_file(&self) -> PathBuf {
        self.paths.app_data().join("escalations.json")
    }

    fn snapshots_file(&self, project_id: &str) -> PathBuf {
        self.paths
            .app_data()
            .join("snapshot-index")
            .join(format!("{project_id}.json"))
    }

    fn with_escalations<R>(
        &self,
        f: impl FnOnce(&mut BTreeMap<String, PendingEscalation>) -> R,
    ) -> R {
        let mut guard = lock(&self.escalations);
        let map = guard.get_or_insert_with(|| {
            self.integrity
                .load(&self.escalations_file(), ESCALATIONS_KIND, "app")
                .unwrap_or_default()
        });
        f(map)
    }

    fn save_escalations(&self, map: &BTreeMap<String, PendingEscalation>) {
        let _ = self
            .integrity
            .save(&self.escalations_file(), ESCALATIONS_KIND, "app", map);
    }

    pub fn add_escalation(&self, id: &str, pending: PendingEscalation) {
        let map = self.with_escalations(|m| {
            m.insert(id.to_string(), pending);
            m.clone()
        });
        self.save_escalations(&map);
    }

    /// Takes a pending escalation of `chat_id` (answered or cancelled).
    pub fn take_escalation(&self, id: &str, chat_id: &str) -> Option<PendingEscalation> {
        let (found, map) = self.with_escalations(|m| {
            let found = m.get(id).filter(|p| p.chat_id == chat_id).cloned();
            if found.is_some() {
                m.remove(id);
            }
            (found, m.clone())
        });
        if found.is_some() {
            self.save_escalations(&map);
        }
        found
    }

    pub fn escalations_of(&self, chat_id: &str) -> Vec<String> {
        self.with_escalations(|m| {
            m.iter()
                .filter(|(_, p)| p.chat_id == chat_id)
                .map(|(id, _)| id.clone())
                .collect()
        })
    }

    pub fn has_escalation(&self, chat_id: &str) -> bool {
        !self.escalations_of(chat_id).is_empty()
    }

    fn with_snapshots<R>(
        &self,
        project_id: &str,
        f: impl FnOnce(&mut BTreeMap<PathBuf, SnapshotEntry>) -> R,
    ) -> R {
        let mut guard = lock(&self.snapshots);
        let map = guard.entry(project_id.to_string()).or_insert_with(|| {
            self.integrity
                .load(
                    &self.snapshots_file(project_id),
                    SNAPSHOT_INDEX_KIND,
                    project_id,
                )
                .unwrap_or_default()
        });
        f(map)
    }

    /// Records one write: a chat other than the last writer takes over the
    /// file with its first snapshot; the same chat keeps its first one.
    pub fn record_write(
        &self,
        project_id: &str,
        path: PathBuf,
        chat_id: &str,
        snapshot: Option<String>,
        created: bool,
    ) {
        let map = self.with_snapshots(project_id, |m| {
            let same = m.get(&path).is_some_and(|e| e.chat_id == chat_id);
            if !same {
                m.insert(
                    path,
                    SnapshotEntry {
                        chat_id: chat_id.to_string(),
                        snapshot,
                        created,
                    },
                );
            }
            m.clone()
        });
        let _ = self.integrity.save(
            &self.snapshots_file(project_id),
            SNAPSHOT_INDEX_KIND,
            project_id,
            &map,
        );
    }

    pub fn snapshot_of(&self, project_id: &str, path: &std::path::Path) -> Option<SnapshotEntry> {
        self.with_snapshots(project_id, |m| m.get(path).cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trusted(dir: &std::path::Path) -> Trusted {
        let paths = AppPaths::new(dir.join("app-data"), dir.join("logs"));
        let integrity = Integrity::new(
            zeroize::Zeroizing::new(vec![9u8; 32]),
            None,
            paths.integrity_versions(),
        );
        Trusted::new(paths, integrity)
    }

    #[test]
    fn escalations_survive_a_restart_and_belong_to_their_chat() {
        let dir = tempfile::tempdir().unwrap();
        let t = trusted(dir.path());
        t.add_escalation(
            "esc-1",
            PendingEscalation {
                chat_id: "c1".into(),
                title: "t".into(),
                recommendation: "r".into(),
            },
        );
        let t = trusted(dir.path());
        assert!(t.take_escalation("esc-1", "c2").is_none(), "another chat");
        assert_eq!(t.take_escalation("esc-1", "c1").unwrap().title, "t");
        assert!(t.take_escalation("esc-1", "c1").is_none(), "once");
    }

    #[test]
    fn the_newest_chat_takes_over_with_its_first_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let t = trusted(dir.path());
        let p = PathBuf::from("/p/plan.md");
        t.record_write("p", p.clone(), "a", Some("s1".into()), false);
        t.record_write("p", p.clone(), "a", Some("s2".into()), false);
        assert_eq!(
            t.snapshot_of("p", &p).unwrap().snapshot.as_deref(),
            Some("s1")
        );
        t.record_write("p", p.clone(), "b", Some("s3".into()), false);
        assert_eq!(
            trusted(dir.path()).snapshot_of("p", &p).unwrap().chat_id,
            "b"
        );
    }
}
