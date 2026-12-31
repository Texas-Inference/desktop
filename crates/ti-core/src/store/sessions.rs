//! Chat id to Goose session id (spec 6.10, BE-5): `app_data/sessions/<project-id>.json`
//! with an HMAC. The core never reads a Goose session id from the project
//! folder. Before `session/load` the entry's `root` must equal the project's
//! canonical root.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::paths::AppPaths;
use crate::store::integrity::Integrity;

pub const SESSIONS_KIND: &str = "sessions";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionEntry {
    pub goose_session_id: String,
    pub root: PathBuf,
    pub created: String,
}

type Map = BTreeMap<String, SessionEntry>;

pub struct Sessions {
    paths: AppPaths,
    integrity: Integrity,
    cache: Mutex<BTreeMap<String, Map>>,
}

impl Sessions {
    pub fn new(paths: AppPaths, integrity: Integrity) -> Self {
        Self {
            paths,
            integrity,
            cache: Mutex::new(BTreeMap::new()),
        }
    }

    fn with<R>(&self, project_id: &str, f: impl FnOnce(&mut Map) -> R) -> R {
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        let map = cache.entry(project_id.to_string()).or_insert_with(|| {
            self.integrity
                .load(&self.paths.sessions(project_id), SESSIONS_KIND, project_id)
                .unwrap_or_default()
        });
        f(map)
    }

    fn save(&self, project_id: &str, map: &Map) -> std::io::Result<()> {
        self.integrity.save(
            &self.paths.sessions(project_id),
            SESSIONS_KIND,
            project_id,
            map,
        )
    }

    /// The entry of a chat, if this device made it.
    pub fn get(&self, project_id: &str, chat_id: &str) -> Option<SessionEntry> {
        self.with(project_id, |map| map.get(chat_id).cloned())
    }

    /// The Goose session id for `session/load`, only when the entry's root
    /// is the project's root.
    pub fn loadable(&self, project_id: &str, chat_id: &str, root: &Path) -> Option<String> {
        self.get(project_id, chat_id)
            .filter(|entry| entry.root == root)
            .map(|entry| entry.goose_session_id)
    }

    pub fn set(
        &self,
        project_id: &str,
        chat_id: &str,
        goose_session_id: &str,
        root: &Path,
    ) -> std::io::Result<()> {
        let map = self.with(project_id, |map| {
            map.insert(
                chat_id.to_string(),
                SessionEntry {
                    goose_session_id: goose_session_id.to_string(),
                    root: root.to_path_buf(),
                    created: crate::clock::now_rfc3339(),
                },
            );
            map.clone()
        });
        self.save(project_id, &map)
    }

    pub fn remove(&self, project_id: &str, chat_id: &str) -> std::io::Result<()> {
        let map = self.with(project_id, |map| {
            map.remove(chat_id);
            map.clone()
        });
        self.save(project_id, &map)
    }

    /// Locate: every entry's `root` follows the project to its new path.
    pub fn move_root(&self, project_id: &str, new_root: &Path) -> std::io::Result<()> {
        if ti_break!("projects-locate-keep-roots") {
            return Ok(());
        }
        let map = self.with(project_id, |map| {
            for entry in map.values_mut() {
                entry.root = new_root.to_path_buf();
            }
            map.clone()
        });
        self.save(project_id, &map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sessions(dir: &Path) -> Sessions {
        let paths = AppPaths::new(dir.join("app-data"), dir.join("logs"));
        let integrity = Integrity::new(
            zeroize::Zeroizing::new(vec![7u8; 32]),
            None,
            paths.integrity_versions(),
        );
        Sessions::new(paths, integrity)
    }

    #[test]
    fn root_must_match_and_locate_moves_it() {
        let dir = tempfile::tempdir().unwrap();
        let s = sessions(dir.path());
        s.set("p", "c", "goose-1", Path::new("/a")).unwrap();
        assert_eq!(
            s.loadable("p", "c", Path::new("/a")).as_deref(),
            Some("goose-1")
        );
        assert_eq!(s.loadable("p", "c", Path::new("/b")), None);
        s.move_root("p", Path::new("/b")).unwrap();
        let fresh = sessions(dir.path());
        assert_eq!(
            fresh.loadable("p", "c", Path::new("/b")).as_deref(),
            Some("goose-1")
        );
        assert_eq!(fresh.loadable("p", "other", Path::new("/b")), None);
    }

    #[test]
    fn a_tampered_map_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let s = sessions(dir.path());
        s.set("p", "c", "goose-1", Path::new("/a")).unwrap();
        let path = dir.path().join("app-data/sessions/p.json");
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("goose-1", "goose-2");
        std::fs::write(&path, text).unwrap();
        assert_eq!(sessions(dir.path()).get("p", "c"), None);
    }
}
