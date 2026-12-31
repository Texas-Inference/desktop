//! Projects are folders (spec 6.6). The registry in `projects.json` (with an
//! HMAC) binds a core-made id to the canonical root. All app data (consent,
//! MCP servers, sessions, egress grants) is keyed by that id.

use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::events::ProjectMeta;
use crate::paths::AppPaths;
use crate::store::atomic::write_atomic;
use crate::store::chats::APP_FOLDER;
use crate::store::integrity::Integrity;

pub const PROJECTS_KIND: &str = "projects";
pub const README: &str = "This folder holds Texas Inference chat history for this project, which can include file contents and command output. Obsidian and git ignore it. If this folder syncs with a cloud service, the history syncs with it. Delete it to remove the history.\n";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectEntry {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub created: String,
    pub last_opened: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_mode_default: Option<bool>,
}

impl ProjectEntry {
    pub fn meta(&self) -> ProjectMeta {
        ProjectMeta {
            id: self.id.clone(),
            name: self.name.clone(),
            root: self.path.display().to_string(),
            missing: !self.path.is_dir(),
            // The core always sends it: absent means on (spec 6.8.1).
            auto_mode_default: Some(self.auto_mode_default.unwrap_or(true)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProjectError {
    #[error("{0}")]
    Refused(String),
    #[error("No such project.")]
    Unknown,
    #[error("{0}")]
    Io(String),
}

impl ProjectError {
    pub fn code(&self) -> &'static str {
        match self {
            ProjectError::Refused(_) => "project_refused",
            ProjectError::Unknown => "project_unknown",
            ProjectError::Io(_) => "project_io",
        }
    }
}

fn io_err(err: std::io::Error, path: &Path) -> ProjectError {
    #[cfg(target_os = "macos")]
    if err.raw_os_error() == Some(libc::EPERM) {
        return ProjectError::Io(format!(
            "macOS blocked access to {}. Allow Texas Inference in System Settings, Privacy and Security, Files and Folders.",
            path.display()
        ));
    }
    ProjectError::Io(format!("{}: {err}", path.display()))
}

/// What the refusal checks need to know.
#[derive(Debug, Clone, Default)]
pub struct RootRules {
    pub home: Option<PathBuf>,
    /// App data, logs, the install folder, and harness `PATH` entries.
    pub app_folders: Vec<PathBuf>,
}

fn starts_with_components(path: &Path, prefix: &Path) -> bool {
    let a: Vec<Component> = path.components().collect();
    let b: Vec<Component> = prefix.components().collect();
    a.len() >= b.len() && a.iter().zip(&b).all(|(x, y)| x == y)
}

fn canonical_or_self(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Spec 6.6: folders that may never be a project root. `others` are the
/// canonical roots already registered.
pub fn refused(root: &Path, rules: &RootRules, others: &[PathBuf]) -> Option<String> {
    let root = canonical_or_self(root);
    if root.parent().is_none() || root.components().count() <= 1 {
        return Some("A filesystem root cannot be a project.".into());
    }
    if let Some(home) = rules.home.as_deref().map(canonical_or_self) {
        if root == home {
            return Some(
                "Your home folder cannot be a project. Pick or create a folder inside it.".into(),
            );
        }
        if starts_with_components(&root, &home) {
            let rel: Vec<_> = root
                .strip_prefix(&home)
                .unwrap_or(&root)
                .components()
                .collect();
            if let Some(Component::Normal(first)) = rel.first() {
                let first = first.to_string_lossy();
                if first.starts_with('.') {
                    return Some(format!("Folders inside ~/{first} cannot be a project."));
                }
                if first == "Library" || first == "bin" {
                    return Some(format!("~/{first} cannot be a project."));
                }
            }
        }
        if starts_with_components(&home, &root) {
            return Some("A folder that holds your home folder cannot be a project.".into());
        }
    }
    for system in ["/System", "/Library", "/usr", "/bin", "/sbin", "/etc"] {
        if cfg!(unix) && starts_with_components(&root, Path::new(system)) {
            return Some(format!("{system} is a system location."));
        }
    }
    #[cfg(windows)]
    for var in [
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "APPDATA",
        "LOCALAPPDATA",
    ] {
        if let Some(dir) = std::env::var_os(var).map(PathBuf::from)
            && starts_with_components(&root, &canonical_or_self(&dir))
        {
            return Some(format!("{} is a system location.", dir.display()));
        }
    }
    for folder in &rules.app_folders {
        let folder = canonical_or_self(folder);
        if starts_with_components(&root, &folder) || starts_with_components(&folder, &root) {
            return Some("The app's own folders cannot be a project.".into());
        }
    }
    for other in others {
        if starts_with_components(&root, other) && &root != other {
            return Some(format!(
                "This folder is inside the project at {}.",
                other.display()
            ));
        }
        if starts_with_components(other, &root) && &root != other {
            return Some(format!(
                "This folder holds the project at {}.",
                other.display()
            ));
        }
    }
    let app = root.join(APP_FOLDER);
    if let Ok(meta) = std::fs::symlink_metadata(&app)
        && (meta.file_type().is_symlink() || !meta.is_dir() || is_reparse(&meta))
    {
        return Some("This folder's .texas-inference is a link, so it cannot be a project.".into());
    }
    None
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

/// Creates any missing file of `.texas-inference/` and rewrites
/// `.gitignore` unless it holds exactly `*`. Returns the `id_hint` read
/// from an existing `project.json`.
pub fn ensure_layout(root: &Path, id_hint: &str) -> Result<Option<String>, ProjectError> {
    let app = root.join(APP_FOLDER);
    std::fs::create_dir_all(&app).map_err(|e| io_err(e, &app))?;
    let project_json = app.join("project.json");
    let existing = std::fs::read_to_string(&project_json)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    let hint = existing
        .as_ref()
        .and_then(|v| v.get("id_hint"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    if existing.is_none() {
        let body =
            json!({ "schema": 1, "created": crate::clock::now_rfc3339(), "id_hint": id_hint });
        write_atomic(&project_json, body.to_string().as_bytes())
            .map_err(|e| io_err(e, &project_json))?;
    }
    let gitignore = app.join(".gitignore");
    if !ti_break!("projects-no-gitignore")
        && std::fs::read_to_string(&gitignore).ok().as_deref() != Some("*")
    {
        write_atomic(&gitignore, b"*").map_err(|e| io_err(e, &gitignore))?;
    }
    let readme = app.join("README.txt");
    if !readme.exists() {
        write_atomic(&readme, README.as_bytes()).map_err(|e| io_err(e, &readme))?;
    }
    Ok(hint)
}

/// The one-line git config warning of spec 6.6, if any execution key is set.
pub fn git_warning(root: &Path) -> Option<String> {
    let (key, _) = crate::shellcheck::git_hazard(root, root)?;
    Some(format!(
        "This repository's git config can run programs: `{key}`"
    ))
}

pub struct Registry {
    paths: AppPaths,
    integrity: Integrity,
    rules: RootRules,
    entries: Mutex<Option<Vec<ProjectEntry>>>,
}

fn new_project_id() -> String {
    format!("p{}", crate::ulid::new().to_lowercase())
}

impl Registry {
    pub fn new(paths: AppPaths, integrity: Integrity, rules: RootRules) -> Self {
        Self {
            paths,
            integrity,
            rules,
            entries: Mutex::new(None),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut Vec<ProjectEntry>) -> R) -> R {
        let mut guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let entries = guard.get_or_insert_with(|| {
            self.integrity
                .load(&self.paths.projects(), PROJECTS_KIND, "app")
                .unwrap_or_default()
        });
        f(entries)
    }

    fn save(&self, entries: &[ProjectEntry]) -> Result<(), ProjectError> {
        self.integrity
            .save(&self.paths.projects(), PROJECTS_KIND, "app", &entries)
            .map_err(|e| ProjectError::Io(e.to_string()))
    }

    pub fn list(&self) -> Vec<ProjectEntry> {
        self.with(|e| e.clone())
    }

    pub fn get(&self, id: &str) -> Option<ProjectEntry> {
        self.with(|e| e.iter().find(|p| p.id == id).cloned())
    }

    pub fn roots(&self) -> Vec<PathBuf> {
        self.with(|e| e.iter().map(|p| p.path.clone()).collect())
    }

    /// Create: `parent/name`, then the layout, then the registry entry.
    /// Uses `std::fs::create_dir` so an already-existing folder (such as
    /// `Desktop` or `Documents`) can never be silently registered as a project.
    pub fn create(&self, parent: &Path, name: &str) -> Result<ProjectEntry, ProjectError> {
        if name.is_empty()
            || name.trim() != name
            || name
                .chars()
                .any(|c| "*\"\\/<>:|?#^[]".contains(c) || c.is_control())
            || name.starts_with('.')
        {
            return Err(ProjectError::Refused(
                "Project names cannot start with a dot or use * \" \\ / < > : | ? # ^ [ ]".into(),
            ));
        }
        let others = self.roots();
        let pre_root = if parent.exists() {
            dunce::canonicalize(parent)
                .map_err(|e| io_err(e, parent))?
                .join(name)
        } else {
            parent.join(name)
        };
        if let Some(why) = refused(&pre_root, &self.rules, &others) {
            return Err(ProjectError::Refused(why));
        }
        if !parent.exists() {
            std::fs::create_dir_all(parent).map_err(|e| io_err(e, parent))?;
        }
        let canonical_parent = dunce::canonicalize(parent).map_err(|e| io_err(e, parent))?;
        let root = canonical_parent.join(name);
        if let Some(why) = refused(&root, &self.rules, &others) {
            return Err(ProjectError::Refused(why));
        }
        match std::fs::create_dir(&root) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(ProjectError::Refused(
                    "That folder already exists. Use Open project to open an existing folder."
                        .into(),
                ));
            }
            Err(e) => return Err(io_err(e, &root)),
        }
        self.open(&root)
    }

    /// Open an existing folder (creating missing layout files).
    pub fn open(&self, folder: &Path) -> Result<ProjectEntry, ProjectError> {
        let root = dunce::canonicalize(folder).map_err(|e| io_err(e, folder))?;
        if !root.is_dir() {
            return Err(ProjectError::Refused("Not a folder.".into()));
        }
        if let Some(existing) = self.with(|e| e.iter().find(|p| p.path == root).cloned()) {
            ensure_layout(&root, &existing.id)?;
            return self.touch(&existing.id);
        }
        let others = self.roots();
        if let Some(why) = refused(&root, &self.rules, &others) {
            return Err(ProjectError::Refused(why));
        }
        let fresh = new_project_id();
        // The id_hint is informational: a folder whose hint is registered
        // under another path still gets a new id.
        let _hint = ensure_layout(&root, &fresh)?;
        let now = crate::clock::now_rfc3339();
        let entry = ProjectEntry {
            id: fresh,
            name: root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Project".into()),
            path: root,
            created: now.clone(),
            last_opened: now,
            auto_mode_default: None,
        };
        let entries = self.with(|e| {
            e.push(entry.clone());
            e.clone()
        });
        self.save(&entries)?;
        Ok(entry)
    }

    fn touch(&self, id: &str) -> Result<ProjectEntry, ProjectError> {
        let (entry, entries) = self.with(|e| {
            let found = e.iter_mut().find(|p| p.id == id).map(|p| {
                p.last_opened = crate::clock::now_rfc3339();
                p.clone()
            });
            (found, e.clone())
        });
        let entry = entry.ok_or(ProjectError::Unknown)?;
        self.save(&entries)?;
        Ok(entry)
    }

    /// Locate a moved project: the registry path follows it. The caller
    /// moves the session map roots too.
    pub fn locate(&self, id: &str, folder: &Path) -> Result<ProjectEntry, ProjectError> {
        let root = dunce::canonicalize(folder).map_err(|e| io_err(e, folder))?;
        let others: Vec<PathBuf> = self.with(|e| {
            e.iter()
                .filter(|p| p.id != id)
                .map(|p| p.path.clone())
                .collect()
        });
        if let Some(why) = refused(&root, &self.rules, &others) {
            return Err(ProjectError::Refused(why));
        }
        ensure_layout(&root, id)?;
        let (entry, entries) = self.with(|e| {
            let found = e.iter_mut().find(|p| p.id == id).map(|p| {
                p.path = root.clone();
                p.last_opened = crate::clock::now_rfc3339();
                p.clone()
            });
            (found, e.clone())
        });
        let entry = entry.ok_or(ProjectError::Unknown)?;
        self.save(&entries)?;
        Ok(entry)
    }

    /// Remove from list. Never deletes the folder.
    pub fn remove(&self, id: &str) -> Result<(), ProjectError> {
        let entries = self.with(|e| {
            e.retain(|p| p.id != id);
            e.clone()
        });
        self.save(&entries)
    }

    pub fn set_auto_mode_default(&self, id: &str, on: bool) -> Result<ProjectEntry, ProjectError> {
        let (entry, entries) = self.with(|e| {
            let found = e.iter_mut().find(|p| p.id == id).map(|p| {
                p.auto_mode_default = Some(on);
                p.clone()
            });
            (found, e.clone())
        });
        let entry = entry.ok_or(ProjectError::Unknown)?;
        self.save(&entries)?;
        Ok(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry(dir: &Path) -> Registry {
        let paths = AppPaths::new(dir.join("app-data"), dir.join("logs"));
        let integrity = Integrity::new(
            zeroize::Zeroizing::new(vec![3u8; 32]),
            None,
            paths.integrity_versions(),
        );
        let rules = RootRules {
            home: Some(dir.join("home")),
            app_folders: vec![dir.join("app-data"), dir.join("logs")],
        };
        std::fs::create_dir_all(dir.join("home")).unwrap();
        Registry::new(paths, integrity, rules)
    }

    #[test]
    fn create_writes_the_layout_and_auto_mode_defaults_on() {
        let dir = tempfile::tempdir().unwrap();
        let reg = registry(dir.path());
        let entry = reg
            .create(&dir.path().join("home/Documents"), "acme")
            .unwrap();
        let app = entry.path.join(".texas-inference");
        assert_eq!(
            std::fs::read_to_string(app.join(".gitignore")).unwrap(),
            "*"
        );
        assert!(app.join("project.json").is_file());
        assert!(
            std::fs::read_to_string(app.join("README.txt"))
                .unwrap()
                .contains("Obsidian and git ignore it")
        );
        assert_eq!(entry.meta().auto_mode_default, Some(true));
        // Reopen rewrites a changed .gitignore.
        std::fs::write(app.join(".gitignore"), "*.log\n").unwrap();
        reg.open(&entry.path).unwrap();
        assert_eq!(
            std::fs::read_to_string(app.join(".gitignore")).unwrap(),
            "*"
        );
        std::fs::remove_file(app.join(".gitignore")).unwrap();
        reg.open(&entry.path).unwrap();
        assert_eq!(
            std::fs::read_to_string(app.join(".gitignore")).unwrap(),
            "*"
        );
    }

    #[test]
    fn refused_roots() {
        let dir = tempfile::tempdir().unwrap();
        let reg = registry(dir.path());
        let home = dir.path().join("home");
        for bad in [
            home.clone(),
            home.join(".ssh/x"),
            home.join("Library/y"),
            dir.path().join("app-data/z"),
        ] {
            std::fs::create_dir_all(&bad).unwrap();
            assert!(reg.open(&bad).is_err(), "{} must be refused", bad.display());
        }
        assert!(reg.open(Path::new("/")).is_err());
        let a = reg.create(&home, "a").unwrap();
        std::fs::create_dir_all(a.path.join("inner")).unwrap();
        assert!(reg.open(&a.path.join("inner")).is_err(), "nested project");
        let b = home.join("b");
        std::fs::create_dir_all(b.join("c")).unwrap();
        reg.open(&b.join("c")).unwrap();
        assert!(reg.open(&b).is_err(), "holds a project");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_app_folder_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let reg = registry(dir.path());
        let root = dir.path().join("home/p");
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(dir.path(), root.join(".texas-inference")).unwrap();
        assert!(matches!(reg.open(&root), Err(ProjectError::Refused(_))));
    }

    #[test]
    fn a_copied_folder_gets_a_new_id_and_locate_moves_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let reg = registry(dir.path());
        let home = dir.path().join("home");
        let a = reg.create(&home, "a").unwrap();
        let copy = home.join("copy");
        std::fs::create_dir_all(copy.join(".texas-inference")).unwrap();
        std::fs::copy(
            a.path.join(".texas-inference/project.json"),
            copy.join(".texas-inference/project.json"),
        )
        .unwrap();
        let b = reg.open(&copy).unwrap();
        assert_ne!(a.id, b.id);
        let moved = home.join("moved");
        std::fs::rename(&a.path, &moved).unwrap();
        assert!(reg.get(&a.id).unwrap().meta().missing);
        let located = reg.locate(&a.id, &moved).unwrap();
        assert_eq!(located.path, dunce::canonicalize(&moved).unwrap());
        assert!(!located.meta().missing);
    }

    #[test]
    fn create_refuses_existing_directory() {
        let dir = tempfile::tempdir().unwrap();
        let reg = registry(dir.path());
        let home = dir.path().join("home");
        let desktop = home.join("Desktop");
        std::fs::create_dir_all(&desktop).unwrap();
        std::fs::write(desktop.join("secrets.txt"), "private").unwrap();

        let err = reg.create(&home, "Desktop").unwrap_err();
        assert!(matches!(err, ProjectError::Refused(_)), "got {err:?}");
        assert!(
            !desktop.join(".texas-inference").exists(),
            "refused existing folder must not be modified"
        );
        assert!(
            reg.list().is_empty(),
            "refused existing folder must not be registered"
        );
    }
}
