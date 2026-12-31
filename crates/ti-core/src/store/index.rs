//! The chat index in app data (spec 6.8.1): per project, each chat's title
//! set by the user or Goose and its auto mode switch. It lives in
//! `app_data/chats/<project-id>.json` with an HMAC, never in the project
//! folder, so a shared or synced project cannot turn auto mode on for
//! someone else.

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::paths::AppPaths;
use crate::store::integrity::Integrity;

pub const INDEX_KIND: &str = "chat-index";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The user renamed the chat, so Goose's titles are ignored.
    #[serde(default)]
    pub user_title: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_mode: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated: Option<String>,
    /// The chat was made on this device (audit m6: the Imported badge
    /// trusts this, not what `chat.json` claims).
    #[serde(default)]
    pub created_here: bool,
}

type Map = BTreeMap<String, IndexEntry>;

pub struct ChatIndex {
    paths: AppPaths,
    integrity: Integrity,
    cache: Mutex<BTreeMap<String, Map>>,
    /// Projects whose index failed its HMAC check (audit m4).
    tampered: Mutex<std::collections::BTreeSet<String>>,
}

impl ChatIndex {
    pub fn new(paths: AppPaths, integrity: Integrity) -> Self {
        Self {
            paths,
            integrity,
            cache: Mutex::new(BTreeMap::new()),
            tampered: Mutex::new(Default::default()),
        }
    }

    fn file(&self, project_id: &str) -> std::path::PathBuf {
        self.paths
            .app_data()
            .join("chats")
            .join(format!("{project_id}.json"))
    }

    pub fn get(&self, project_id: &str, chat_id: &str) -> IndexEntry {
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        let map = cache.entry(project_id.to_string()).or_insert_with(|| {
            let file = self.file(project_id);
            let existed = file.exists();
            match self.integrity.load(&file, INDEX_KIND, project_id) {
                Some(map) => map,
                None => {
                    if existed && !ti_break!("index-tamper-resets") {
                        self.tampered
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .insert(project_id.to_string());
                    }
                    Map::default()
                }
            }
        });
        map.get(chat_id).cloned().unwrap_or_default()
    }

    /// The index of this project failed its check: safe defaults apply
    /// (auto mode off) until a new entry is written.
    pub fn is_tampered(&self, project_id: &str) -> bool {
        self.tampered
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains(project_id)
    }

    pub fn update(
        &self,
        project_id: &str,
        chat_id: &str,
        f: impl FnOnce(&mut IndexEntry),
    ) -> std::io::Result<IndexEntry> {
        let _ = self.get(project_id, chat_id);
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        let map = cache.entry(project_id.to_string()).or_default();
        let entry = map.entry(chat_id.to_string()).or_default();
        f(entry);
        entry.updated = Some(crate::clock::now_rfc3339());
        let result = entry.clone();
        self.integrity
            .save(&self.file(project_id), INDEX_KIND, project_id, &*map)?;
        Ok(result)
    }

    pub fn remove(&self, project_id: &str, chat_id: &str) -> std::io::Result<()> {
        let _ = self.get(project_id, chat_id);
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        let map = cache.entry(project_id.to_string()).or_default();
        map.remove(chat_id);
        self.integrity
            .save(&self.file(project_id), INDEX_KIND, project_id, &*map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(dir: &std::path::Path) -> ChatIndex {
        let paths = AppPaths::new(dir.join("app-data"), dir.join("logs"));
        let integrity = Integrity::new(
            zeroize::Zeroizing::new(vec![4u8; 32]),
            None,
            paths.integrity_versions(),
        );
        ChatIndex::new(paths, integrity)
    }

    /// Audit m4: a tampered index is reported and never silently reset.
    #[test]
    fn a_tampered_index_is_flagged() {
        let dir = tempfile::tempdir().unwrap();
        let i = index(dir.path());
        i.update("p", "c", |e| e.auto_mode = Some(false)).unwrap();
        let file = dir.path().join("app-data/chats/p.json");
        let text = std::fs::read_to_string(&file)
            .unwrap()
            .replace("false", "true ");
        std::fs::write(&file, text).unwrap();
        let fresh = index(dir.path());
        assert_eq!(fresh.get("p", "c").auto_mode, None);
        assert!(fresh.is_tampered("p"));
    }
}
