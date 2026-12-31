//! The project watcher (spec 6.13): `notify` with a 300 ms debouncer on each
//! open project. It ignores `.texas-inference/`, `.git/`, `.obsidian/`,
//! `node_modules/`, and everything the project's `.gitignore` files ignore.
//! When one window holds more than 500 changes it reports one entry per
//! top-level folder. The core attributes changes to the running chat when
//! exactly one chat of the project runs (shell commands produce no tool
//! event), which bumps that chat's write counter (spec 6.9).

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use notify_debouncer_full::notify::{EventKind, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};

use crate::events::{ChangeKind, ChangedPath};

pub const DEBOUNCE: Duration = Duration::from_millis(300);
pub const COALESCE_ABOVE: usize = 500;
const IGNORED_FOLDERS: [&str; 4] = [".texas-inference", ".git", ".obsidian", "node_modules"];

/// Receives the changes of one project: the paths the tree shows, `rescan`
/// when the OS lost events, and `raw` when anything outside
/// `.texas-inference/` changed, ignored and gitignored paths included
/// (grant voiding, audit M5).
pub type ChangeHandler = Arc<dyn Fn(&str, Vec<ChangedPath>, bool, bool) + Send + Sync>;

/// True when a raw change is outside the app's own folder.
pub fn raw_change(root: &Path, abs: &Path) -> bool {
    match abs.strip_prefix(root) {
        Ok(rel) => {
            !rel.as_os_str().is_empty()
                && !rel.components().next().is_some_and(|c| {
                    c.as_os_str()
                        .to_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case(".texas-inference"))
                })
        }
        Err(_) => false,
    }
}

/// The `.gitignore` rules of a project (root and nested files).
pub fn gitignore_of(root: &Path) -> Gitignore {
    let mut builder = GitignoreBuilder::new(root);
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .max_depth(Some(6))
        .filter_entry(|e| {
            !e.file_name()
                .to_str()
                .is_some_and(|n| IGNORED_FOLDERS.contains(&n))
        })
        .build();
    for entry in walker.flatten() {
        if entry.file_name() == ".gitignore" && entry.file_type().is_some_and(|t| t.is_file()) {
            let _ = builder.add(entry.path());
        }
    }
    builder.build().unwrap_or_else(|_| Gitignore::empty())
}

/// True when a project-relative path is one the watcher skips.
pub fn ignored(rel: &Path, is_dir: bool, rules: &Gitignore) -> bool {
    if rel.components().any(|c| match c {
        Component::Normal(name) => name
            .to_str()
            .is_some_and(|n| IGNORED_FOLDERS.iter().any(|f| f.eq_ignore_ascii_case(n))),
        _ => false,
    }) {
        return true;
    }
    rules.matched_path_or_any_parents(rel, is_dir).is_ignore()
}

/// Filters raw changes and coalesces large windows (pure, so tests feed it).
pub fn summarize(
    root: &Path,
    rules: &Gitignore,
    changes: impl IntoIterator<Item = (PathBuf, ChangeKind)>,
) -> Vec<ChangedPath> {
    let mut seen: BTreeMap<String, ChangeKind> = BTreeMap::new();
    for (abs, kind) in changes {
        let Ok(rel) = abs.strip_prefix(root) else {
            continue;
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let is_dir = abs.is_dir();
        if ignored(rel, is_dir, rules) {
            continue;
        }
        let mut text = rel.to_string_lossy().replace('\\', "/");
        if is_dir {
            text.push('/');
        }
        let kind = if kind != ChangeKind::Deleted && !abs.exists() {
            ChangeKind::Deleted
        } else {
            kind
        };
        seen.insert(text, kind);
    }
    if seen.len() > COALESCE_ABOVE {
        let mut folders: BTreeMap<String, ChangeKind> = BTreeMap::new();
        for path in seen.keys() {
            let top = match path.split_once('/') {
                Some((first, _)) => format!("{first}/"),
                None => path.clone(),
            };
            folders.insert(top, ChangeKind::Modified);
        }
        return folders
            .into_iter()
            .map(|(path, kind)| ChangedPath { path, kind })
            .collect();
    }
    seen.into_iter()
        .map(|(path, kind)| ChangedPath { path, kind })
        .collect()
}

fn kind_of(kind: &EventKind) -> Option<ChangeKind> {
    match kind {
        EventKind::Create(_) => Some(ChangeKind::Added),
        EventKind::Remove(_) => Some(ChangeKind::Deleted),
        EventKind::Modify(_) | EventKind::Any | EventKind::Other => Some(ChangeKind::Modified),
        EventKind::Access(_) => None,
    }
}

/// A running watcher of one project. Dropping it stops the watch.
pub struct ProjectWatcher {
    _debouncer: Debouncer<notify_debouncer_full::notify::RecommendedWatcher, RecommendedCache>,
}

/// Starts watching `root` for the project `project_id`.
pub fn watch(
    project_id: &str,
    root: &Path,
    handler: ChangeHandler,
) -> notify_debouncer_full::notify::Result<ProjectWatcher> {
    let root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let project = project_id.to_string();
    let rules_root = root.clone();
    let mut rules = gitignore_of(&root);
    let mut debouncer = new_debouncer(DEBOUNCE, None, move |result: DebounceEventResult| {
        let Ok(events) = result else {
            handler(&project, Vec::new(), true, true);
            return;
        };
        let mut rescan = false;
        let mut raw_any = false;
        let mut raw = Vec::new();
        for event in events {
            rescan |= event.event.need_rescan();
            let Some(kind) = kind_of(&event.event.kind) else {
                continue;
            };
            for path in &event.event.paths {
                raw_any |= raw_change(&rules_root, path);
                if path.file_name().is_some_and(|n| n == ".gitignore") {
                    rules = gitignore_of(&rules_root);
                }
                raw.push((path.clone(), kind));
            }
        }
        let changes = summarize(&rules_root, &rules, raw);
        if !changes.is_empty() || rescan || raw_any {
            handler(&project, changes, rescan, raw_any || rescan);
        }
    })?;
    debouncer.watch(&root, RecursiveMode::Recursive)?;
    Ok(ProjectWatcher {
        _debouncer: debouncer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn raw_changes_count_ignored_paths_but_not_the_app_folder() {
        let root = Path::new("/p");
        assert!(raw_change(root, Path::new("/p/node_modules/x.js")));
        assert!(raw_change(root, Path::new("/p/dist/app.js")));
        assert!(!raw_change(root, Path::new("/p/.texas-inference/chats/x")));
        assert!(!raw_change(root, Path::new("/elsewhere/x")));
    }

    #[test]
    fn ignored_folders_gitignore_and_coalescing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join(".gitignore"), "dist/\n*.log\n").unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/.gitignore"), "tmp.txt\n").unwrap();
        let rules = gitignore_of(root);
        let changes = vec![
            (root.join("docs/plan.md"), ChangeKind::Added),
            (root.join(".texas-inference/chats/x"), ChangeKind::Added),
            (root.join(".git/index"), ChangeKind::Modified),
            (root.join(".obsidian/app.json"), ChangeKind::Modified),
            (root.join("node_modules/a/b.js"), ChangeKind::Added),
            (root.join("dist/app.js"), ChangeKind::Added),
            (root.join("debug.log"), ChangeKind::Added),
            (root.join("sub/tmp.txt"), ChangeKind::Added),
        ];
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/plan.md"), "x").unwrap();
        let out = summarize(root, &rules, changes);
        assert_eq!(
            out,
            vec![ChangedPath {
                path: "docs/plan.md".into(),
                kind: ChangeKind::Added
            }]
        );
        let many: Vec<_> = (0..600)
            .map(|i| (root.join(format!("build/f{i}.txt")), ChangeKind::Modified))
            .chain(std::iter::once((
                root.join("README.md"),
                ChangeKind::Modified,
            )))
            .collect();
        let out = summarize(root, &rules, many);
        let paths: Vec<_> = out.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, vec!["README.md", "build/"]);
    }

    #[test]
    fn a_real_change_arrives_after_the_debounce() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        type Seen = Arc<Mutex<Vec<(String, Vec<ChangedPath>)>>>;
        let seen: Seen = Arc::default();
        let sink = seen.clone();
        let _watcher = watch(
            "p1",
            &root,
            Arc::new(move |project, changes, _, _| {
                sink.lock().unwrap().push((project.to_string(), changes));
            }),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(root.join("made-by-a-command.txt"), "x").unwrap();
        std::fs::create_dir_all(root.join(".texas-inference")).unwrap();
        std::fs::write(root.join(".texas-inference/events.jsonl"), "x").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let found = seen.lock().unwrap().iter().any(|(p, changes)| {
                p == "p1" && changes.iter().any(|c| c.path == "made-by-a-command.txt")
            });
            if found {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "no change event");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .all(|(_, c)| c.iter().all(|c| !c.path.starts_with(".texas-inference")))
        );
    }
}
