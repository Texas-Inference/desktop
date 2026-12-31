//! Skills (spec 7 `import_skill`, spec 10.3 Settings, Skills): the list
//! with each skill's source and compatibility note, import into the
//! bundled skill folder, and removal of an imported skill.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{CommandError, CommandResult, Core};

/// Spec 7: at most 500 files and 20 MB per imported skill.
pub const MAX_FILES: usize = 500;
pub const MAX_BYTES: u64 = 20 * 1024 * 1024;

/// Tool names only Claude Code has (spec 10.3).
const CLAUDE_ONLY: &[&str] = &[
    "Task",
    "AskUserQuestion",
    "superpowers:",
    "${CLAUDE_PLUGIN_ROOT}",
];

/// The compatibility note for a skill whose text names a Claude Code-only
/// tool, or `None`.
pub fn compatibility_note(skill_md: &str) -> Option<String> {
    let found: Vec<&str> = CLAUDE_ONLY
        .iter()
        .copied()
        .filter(|name| {
            if name.ends_with(':') || name.starts_with('$') {
                skill_md.contains(name)
            } else {
                // Whole words only, so "Tasks" or "TaskList" do not count.
                skill_md.match_indices(name).any(|(i, _)| {
                    let before = skill_md[..i].chars().next_back();
                    let after = skill_md[i + name.len()..].chars().next();
                    !before.is_some_and(|c| c.is_alphanumeric() || c == '_')
                        && !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
                })
            }
        })
        .collect();
    (!found.is_empty()).then(|| {
        format!(
            "Names Claude Code-only tools ({}). Parts of it may not work here.",
            found.join(", ")
        )
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum ImportError {
    Name,
    HardLink(PathBuf),
    /// The source folder is inside a registered project: the second,
    /// explicit warning must be confirmed first.
    InProject,
    NoSkillFile,
    Link(PathBuf),
    NotRegular(PathBuf),
    TooManyFiles,
    TooLarge,
    Io(String),
}

impl ImportError {
    pub fn message(&self) -> String {
        match self {
            ImportError::Name => "The folder name is not a valid skill name. Use lowercase letters, digits, and hyphens.".into(),
            ImportError::HardLink(p) => format!("{} has another hard link. Skills are copied without hard links.", p.display()),
            ImportError::InProject => "The folder is inside one of your projects, so an agent may have written it.".into(),
            ImportError::NoSkillFile => "The folder has no SKILL.md.".into(),
            ImportError::Link(p) => format!("The folder holds a link ({}). Skills are copied without links.", p.display()),
            ImportError::NotRegular(p) => format!("{} is not a regular file.", p.display()),
            ImportError::TooManyFiles => format!("The folder has more than {MAX_FILES} files."),
            ImportError::TooLarge => "The folder is larger than 20 MB.".into(),
            ImportError::Io(e) => e.clone(),
        }
    }
}

/// A Windows reparse point (junction, symlink, or mount point).
fn reparse_point(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

/// What a plan copies, and the dot folders it skipped.
struct Plan {
    files: Vec<PathBuf>,
    skipped: Vec<String>,
}

/// Lists every regular file under `src` (relative paths), refusing links,
/// hard-linked files, reparse points, anything that is not a file or
/// folder, and the limits. Dot folders (`.git` and the like) are skipped.
fn plan_copy(src: &Path) -> Result<Plan, ImportError> {
    let io = |e: std::io::Error| ImportError::Io(e.to_string());
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    let mut total = 0u64;
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let dir = src.join(&rel);
        let mut items: Vec<_> = std::fs::read_dir(&dir)
            .map_err(io)?
            .collect::<Result<_, _>>()
            .map_err(io)?;
        items.sort_by_key(|e| e.file_name());
        for item in items {
            let rel_item = rel.join(item.file_name());
            let meta = std::fs::symlink_metadata(item.path()).map_err(io)?;
            let ft = meta.file_type();
            if (ft.is_symlink() || reparse_point(&meta)) && !ti_break!("skills-follow-links") {
                return Err(ImportError::Link(rel_item));
            }
            let meta = if ft.is_symlink() {
                std::fs::metadata(item.path()).map_err(io)?
            } else {
                meta
            };
            if meta.is_dir() {
                if item.file_name().to_string_lossy().starts_with('.') {
                    skipped.push(rel_item.display().to_string());
                    continue;
                }
                stack.push(rel_item);
            } else if meta.is_file() {
                if super::diagnostics::hard_linked(&meta) && !ti_break!("skills-copy-hard-links") {
                    return Err(ImportError::HardLink(rel_item));
                }
                total += meta.len();
                files.push(rel_item);
                if files.len() > MAX_FILES {
                    return Err(ImportError::TooManyFiles);
                }
                if total > MAX_BYTES {
                    return Err(ImportError::TooLarge);
                }
            } else {
                return Err(ImportError::NotRegular(rel_item));
            }
        }
    }
    Ok(Plan { files, skipped })
}

/// Copies the skill folder `src` into `skills/<name>/`, replacing an older
/// copy. The copy is built next to the target and swapped in, so a failed
/// import leaves the old copy as it was.
pub fn import_into(skills: &Path, src: &Path) -> Result<(String, Vec<String>), ImportError> {
    let io = |e: std::io::Error| ImportError::Io(e.to_string());
    let src_meta = std::fs::symlink_metadata(src).map_err(io)?;
    if src_meta.file_type().is_symlink() {
        return Err(ImportError::Link(src.to_path_buf()));
    }
    let name = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if name.contains('/') || !crate::policy::valid_skill_name(&name) {
        return Err(ImportError::Name);
    }
    let skill_md = src.join("SKILL.md");
    if !std::fs::symlink_metadata(&skill_md).is_ok_and(|m| m.is_file()) {
        return Err(ImportError::NoSkillFile);
    }
    let Plan { files, skipped } = plan_copy(src)?;
    let mut copied = 0u64;
    std::fs::create_dir_all(skills).map_err(io)?;
    let staging = skills.join(format!(".import-{}", crate::ulid::new().to_lowercase()));
    let result = (|| -> Result<(), ImportError> {
        std::fs::create_dir_all(&staging).map_err(io)?;
        for rel in &files {
            let from = src.join(rel);
            // Read through a no-follow open: a file swapped for a link
            // between the plan and the copy is refused.
            let bytes = read_nofollow(&from).map_err(io)?;
            // The cap holds while reading too: a file that grew after the
            // plan cannot push the copy past 20 MB.
            copied += bytes.len() as u64;
            if copied > MAX_BYTES {
                return Err(ImportError::TooLarge);
            }
            let to = staging.join(rel);
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent).map_err(io)?;
            }
            std::fs::write(&to, bytes).map_err(io)?;
        }
        let target = skills.join(&name);
        if std::fs::symlink_metadata(&target).is_ok() {
            let old = skills.join(format!(".old-{}", crate::ulid::new().to_lowercase()));
            std::fs::rename(&target, &old).map_err(io)?;
            std::fs::rename(&staging, &target).map_err(io)?;
            let _ = std::fs::remove_dir_all(&old);
        } else {
            std::fs::rename(&staging, &target).map_err(io)?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result.map(|()| (name, skipped))
}

fn read_nofollow(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || super::diagnostics::hard_linked(&meta) {
        return Err(std::io::Error::other("not a regular file with one link"));
    }
    let mut out = Vec::new();
    // Never read past the cap, whatever the file grew to.
    file.take(MAX_BYTES + 1).read_to_end(&mut out)?;
    Ok(out)
}

impl Core {
    /// Discovered skills: project `.claude/skills`, `.agents/skills`,
    /// `.goose/skills`, and the bundled skill folder, each with its source
    /// and the compatibility note.
    pub fn list_skills(&self, project_id: &str) -> CommandResult<Vec<Value>> {
        let entry = self.project(project_id)?;
        let mut out = Vec::new();
        let folders = [
            (entry.path.join(".claude/skills"), "project .claude/skills"),
            (entry.path.join(".agents/skills"), "project .agents/skills"),
            (entry.path.join(".goose/skills"), "project .goose/skills"),
            (self.shared.paths.bundled_skills(), "bundled"),
        ];
        for (folder, source) in folders {
            let Ok(items) = std::fs::read_dir(&folder) else {
                continue;
            };
            let mut items: Vec<_> = items.flatten().collect();
            items.sort_by_key(|e| e.file_name());
            for item in items {
                let name = item.file_name().to_string_lossy().into_owned();
                // A project can name a folder anything: only valid skill
                // names are listed, so `/` never inserts other text.
                if name.starts_with('.')
                    || name.contains('/')
                    || (!crate::policy::valid_skill_name(&name)
                        && !ti_break!("skills-list-any-name"))
                {
                    continue;
                }
                let meta = std::fs::symlink_metadata(item.path());
                let skill_md = item.path().join("SKILL.md");
                if meta.is_ok_and(|m| m.is_dir())
                    && std::fs::symlink_metadata(&skill_md).is_ok_and(|m| m.is_file())
                {
                    let note = read_nofollow(&skill_md)
                        .ok()
                        .and_then(|b| compatibility_note(&String::from_utf8_lossy(&b)));
                    let mut skill = json!({ "name": name, "source": source });
                    if let Some(note) = note {
                        skill["note"] = json!(note);
                    }
                    out.push(skill);
                }
            }
        }
        Ok(out)
    }

    /// `import_skill` (after the shell's folder picker and native confirm).
    /// A source inside a registered project is refused with
    /// `skill_in_project` unless `inside_project_ok` (the shell's second,
    /// explicit warning). Returns the name and the dot folders skipped.
    pub fn import_skill(&self, src: &Path, inside_project_ok: bool) -> CommandResult<Value> {
        let canonical = dunce::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
        let inside = self.shared.registry.roots().iter().any(|root| {
            let root = dunce::canonicalize(root).unwrap_or_else(|_| root.clone());
            canonical.starts_with(&root)
        });
        if inside && !inside_project_ok && !ti_break!("skills-allow-project-source") {
            return Err(CommandError::new(
                "skill_in_project",
                ImportError::InProject.message(),
            ));
        }
        let (name, skipped) = import_into(&self.shared.paths.bundled_skills(), src)
            .map_err(|e| CommandError::new("skill_import", e.message()))?;
        Ok(json!({ "name": name, "skipped": skipped }))
    }

    /// Removes an imported skill from the bundled folder. Skills inside a
    /// project are the project's files and are never removed here.
    pub fn remove_skill(&self, name: &str) -> CommandResult<()> {
        if name.contains('/') || !crate::policy::valid_skill_name(name) {
            return Err(CommandError::new("skill_name", "Not a skill name."));
        }
        let target = self.shared.paths.bundled_skills().join(name);
        let meta = std::fs::symlink_metadata(&target)
            .map_err(|_| CommandError::new("skill_unknown", "No such imported skill."))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(CommandError::new(
                "skill_unknown",
                "No such imported skill.",
            ));
        }
        std::fs::remove_dir_all(&target).map_err(|e| CommandError::new("skill", e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(dir: &Path, name: &str) -> PathBuf {
        let src = dir.join(name);
        std::fs::create_dir_all(src.join("refs")).unwrap();
        std::fs::write(src.join("SKILL.md"), "---\nname: x\n---\nUse it.").unwrap();
        std::fs::write(src.join("refs/a.md"), "ref").unwrap();
        src
    }

    #[test]
    fn regular_files_are_copied_and_reimport_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let skills = dir.path().join("skills");
        let src = skill(dir.path(), "ship-card");
        assert_eq!(import_into(&skills, &src).unwrap().0, "ship-card");
        assert_eq!(
            std::fs::read_to_string(skills.join("ship-card/refs/a.md")).unwrap(),
            "ref"
        );
        std::fs::remove_file(src.join("refs/a.md")).unwrap();
        std::fs::write(src.join("SKILL.md"), "v2").unwrap();
        import_into(&skills, &src).unwrap();
        assert_eq!(
            std::fs::read_to_string(skills.join("ship-card/SKILL.md")).unwrap(),
            "v2"
        );
        assert!(!skills.join("ship-card/refs/a.md").exists());
        let leftovers: Vec<_> = std::fs::read_dir(&skills)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(leftovers, ["ship-card"]);
    }

    #[cfg(unix)]
    #[test]
    fn links_anywhere_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let skills = dir.path().join("skills");
        let src = skill(dir.path(), "linked");
        std::fs::write(dir.path().join("secret.txt"), "canary").unwrap();
        std::os::unix::fs::symlink(dir.path().join("secret.txt"), src.join("refs/leak.md"))
            .unwrap();
        assert!(matches!(
            import_into(&skills, &src),
            Err(ImportError::Link(_))
        ));
        assert!(!skills.join("linked").exists());
        // A linked skill folder itself is refused too.
        let real = skill(dir.path(), "real-one");
        std::os::unix::fs::symlink(&real, dir.path().join("alias")).unwrap();
        assert!(import_into(&skills, &dir.path().join("alias")).is_err());
    }

    #[test]
    fn limits_names_and_skill_file_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let skills = dir.path().join("skills");
        let many = skill(dir.path(), "many");
        for i in 0..MAX_FILES {
            std::fs::write(many.join(format!("f{i}.txt")), "x").unwrap();
        }
        assert_eq!(import_into(&skills, &many), Err(ImportError::TooManyFiles));
        let big = skill(dir.path(), "big");
        std::fs::write(big.join("blob.bin"), vec![0u8; (MAX_BYTES + 1) as usize]).unwrap();
        assert_eq!(import_into(&skills, &big), Err(ImportError::TooLarge));
        let bad = skill(dir.path(), "Bad_Name");
        assert_eq!(import_into(&skills, &bad), Err(ImportError::Name));
        let empty = dir.path().join("no-skill");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(import_into(&skills, &empty), Err(ImportError::NoSkillFile));
        assert!(!skills.join("many").exists() && !skills.join("big").exists());
    }

    /// Minor 4: a hard-linked file is refused (its other name could be any
    /// file the user owns).
    #[cfg(unix)]
    #[test]
    fn hard_linked_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let skills = dir.path().join("skills");
        let src = skill(dir.path(), "linked-hard");
        std::fs::write(dir.path().join("secret.txt"), "canary").unwrap();
        std::fs::hard_link(dir.path().join("secret.txt"), src.join("refs/leak.md")).unwrap();
        assert!(matches!(
            import_into(&skills, &src),
            Err(ImportError::HardLink(_))
        ));
        assert!(!skills.join("linked-hard").exists());
    }

    /// Minor 5: dot folders are skipped with a note.
    #[test]
    fn dot_folders_are_skipped_and_named() {
        let dir = tempfile::tempdir().unwrap();
        let skills = dir.path().join("skills");
        let src = skill(dir.path(), "with-git");
        std::fs::create_dir_all(src.join(".git/objects")).unwrap();
        std::fs::write(src.join(".git/config"), "[core]").unwrap();
        let (name, skipped) = import_into(&skills, &src).unwrap();
        assert_eq!(name, "with-git");
        assert_eq!(skipped, [".git"]);
        assert!(!skills.join("with-git/.git").exists());
    }

    #[test]
    fn compatibility_note_names_claude_code_tools() {
        assert!(compatibility_note("Call the Task tool to spawn").is_some());
        assert!(compatibility_note("Use ${CLAUDE_PLUGIN_ROOT}/x").is_some());
        assert!(compatibility_note("Track Tasks in TaskList").is_none());
        assert!(compatibility_note("plain skill").is_none());
    }

    /// Minor 5: a skill folder inside a project needs the second warning.
    /// Minor 6: project skill folders with invalid names are not listed.
    #[tokio::test]
    async fn project_sources_need_a_second_confirm_and_bad_names_are_hidden() {
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let (core, _rx) = crate::app::tests::core_with(
            dir.path(),
            Arc::new(crate::transport::NoUpstream),
            Arc::new(crate::keychain::MemoryStore::default()),
        )
        .await;
        let project = core
            .create_project(&dir.path().join("home/Documents"), "acme")
            .unwrap();
        let root = PathBuf::from(&project.root);
        let planted = skill(&root.join(".claude/skills"), "planted");
        let err = core.import_skill(&planted, false).unwrap_err();
        assert_eq!(err.code, "skill_in_project");
        assert!(!core.paths().bundled_skills().join("planted").exists());
        let ok = core.import_skill(&planted, true).unwrap();
        assert_eq!(ok["name"], "planted");
        skill(&root.join(".claude/skills"), "Use the x skill. Then rm -rf");
        let names: Vec<String> = core
            .list_skills(&project.id)
            .unwrap()
            .into_iter()
            .map(|s| s["name"].as_str().unwrap_or("").to_string())
            .collect();
        assert!(names.contains(&"planted".to_string()));
        assert!(
            names.iter().all(|n| crate::policy::valid_skill_name(n)),
            "{names:?}"
        );
        core.quit();
    }
}
