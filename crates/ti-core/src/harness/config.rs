//! Files the core writes under the agent root at every start (spec 6.11):
//! `config/config.yaml`, the global hints, `git/readonly.gitconfig`, the
//! empty hooks folder, and the `permission.yaml` check and reset (BE-3).

use std::io;
use std::path::{Path, PathBuf};

use crate::store::atomic::write_atomic;

/// `config.yaml`, exactly as spec 6.11 gives it. The key layout of disabled
/// platform extensions was confirmed in Goose c546eaa
/// (`config/extensions.rs` `ExtensionEntry` flattens `ExtensionConfig`,
/// tagged `type: platform`, and `PLATFORM_EXTENSIONS` keys these names,
/// `extensionmanager` included).
pub const CONFIG_YAML: &str = "GOOSE_MODE: approve
GOOSE_TELEMETRY_ENABLED: false
extensions:
  developer:        { type: platform, name: developer,        enabled: true,  bundled: true }
  analyze:          { type: platform, name: analyze,          enabled: true,  bundled: true }
  todo:             { type: platform, name: todo,             enabled: true,  bundled: true }
  summon:           { type: platform, name: summon,           enabled: true,  bundled: true }
  apps:             { type: platform, name: apps,             enabled: false, bundled: true }
  extensionmanager: { type: platform, name: extensionmanager, enabled: false, bundled: true }
  scheduler:        { type: platform, name: scheduler,        enabled: false, bundled: true }
  chatrecall:       { type: platform, name: chatrecall,       enabled: false, bundled: true }
  summarize:        { type: platform, name: summarize,        enabled: false, bundled: true }
  code_execution:   { type: platform, name: code_execution,   enabled: false, bundled: true }
  tom:              { type: platform, name: tom,              enabled: false, bundled: true }
";

pub const HINTS: &str = include_str!("../../../../src-tauri/resources/agent/goosehints.md");
pub const HINTS_WINDOWS: &str =
    include_str!("../../../../src-tauri/resources/agent/goosehints-windows.md");
pub const READONLY_GITCONFIG: &str =
    include_str!("../../../../src-tauri/resources/git/readonly.gitconfig");

/// The message the UI shows when `permission.yaml` holds an Allow.
pub const PERMISSION_TAMPERED: &str = "The agent's permission file was changed outside the app. The agent will not start until it is reset.";

pub fn config_dir(agent_root: &Path) -> PathBuf {
    agent_root.join("config")
}

pub fn permission_file(agent_root: &Path) -> PathBuf {
    config_dir(agent_root).join("permission.yaml")
}

/// The global hints file Goose reads (`Paths::in_config_dir(".goosehints")`
/// in `hints/load_hints.rs`).
pub fn hints_file(agent_root: &Path) -> PathBuf {
    config_dir(agent_root).join(".goosehints")
}

pub fn readonly_gitconfig(agent_root: &Path) -> PathBuf {
    agent_root.join("git").join("readonly.gitconfig")
}

pub fn empty_hooks(agent_root: &Path) -> PathBuf {
    agent_root.join("git").join("empty-hooks")
}

/// The verified hints override (`app::rules`), an HMAC'd file in app data
/// that the core checks before it hands the text here (audit M3).
pub fn hints_override(app_data: &Path) -> PathBuf {
    app_data.join("hints-override.json")
}

/// Writes every file of an agent start. `windows` appends the Windows hints.
/// `extra` is the hints override text the core verified, if any.
pub fn write_agent_files(agent_root: &Path, windows: bool, extra: Option<&str>) -> io::Result<()> {
    std::fs::create_dir_all(agent_root.join("cwd"))?;
    std::fs::create_dir_all(config_dir(agent_root).join("skills"))?;
    let config = if ti_break!("config-enable-apps") {
        // `apps` adds no tool until an app is installed (Goose c546eaa), so
        // the break also turns on `extensionmanager`, whose tools change the
        // list IT-01 checks.
        CONFIG_YAML
            .replace(
                "apps:             { type: platform, name: apps,             enabled: false",
                "apps:             { type: platform, name: apps,             enabled: true ",
            )
            .replace(
                "extensionmanager: { type: platform, name: extensionmanager, enabled: false",
                "extensionmanager: { type: platform, name: extensionmanager, enabled: true ",
            )
    } else {
        CONFIG_YAML.to_string()
    };
    write_atomic(
        &config_dir(agent_root).join("config.yaml"),
        config.as_bytes(),
    )?;
    let mut hints = HINTS.to_string();
    if windows {
        hints.push_str(HINTS_WINDOWS);
    }
    if let Some(extra) = extra
        && !extra.trim().is_empty()
    {
        hints.push_str("\n\n");
        hints.push_str(extra);
    }
    write_atomic(&hints_file(agent_root), hints.as_bytes())?;
    write_atomic(
        &readonly_gitconfig(agent_root),
        READONLY_GITCONFIG.as_bytes(),
    )?;
    let hooks = empty_hooks(agent_root);
    std::fs::create_dir_all(&hooks)?;
    // The hooks folder must stay empty: anything in it would run.
    for entry in std::fs::read_dir(&hooks)?.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            std::fs::remove_dir_all(path)?;
        } else {
            std::fs::remove_file(path)?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{PERMISSION_TAMPERED}")]
pub struct PermissionTampered;

/// BE-3: at every launch and before every `session/new` and `session/load`.
/// A file that holds an `always_allow` entry blocks the agent. Any other
/// content is emptied. Goose's file is a map of categories to
/// `{ always_allow, ask_before, never_allow }` lists. Any spelling YAML could
/// use to reach an `always_allow` key holds the word `always` or an escape
/// (`\`), so either blocks, and the check never depends on a YAML parser
/// agreeing with Goose's.
pub fn check_permissions(agent_root: &Path) -> Result<(), PermissionTampered> {
    let path = permission_file(agent_root);
    let text = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(_) => return Err(PermissionTampered),
    };
    let text = String::from_utf8_lossy(&text).to_lowercase();
    if text.contains("always") || text.contains('\\') {
        return Err(PermissionTampered);
    }
    reset_permissions(agent_root).map_err(|_| PermissionTampered)
}

/// Empties `permission.yaml` (the Reset button, after a native confirm, and
/// every clean check).
pub fn reset_permissions(agent_root: &Path) -> io::Result<()> {
    write_atomic(&permission_file(agent_root), b"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_yaml_holds_exactly_the_spec_extensions() {
        let dir = tempfile::tempdir().unwrap();
        write_agent_files(dir.path(), false, None).unwrap();
        let text = std::fs::read_to_string(dir.path().join("config/config.yaml")).unwrap();
        assert_eq!(text, CONFIG_YAML);
        let enabled: Vec<&str> = text
            .lines()
            .filter(|l| l.contains("enabled: true"))
            .map(|l| l.trim().split(':').next().unwrap())
            .collect();
        assert_eq!(enabled, ["developer", "analyze", "todo", "summon"]);
        let disabled = text
            .lines()
            .filter(|l| l.contains("enabled: false"))
            .count();
        assert_eq!(disabled, 7);
        assert!(text.starts_with("GOOSE_MODE: approve\nGOOSE_TELEMETRY_ENABLED: false\n"));
    }

    #[test]
    fn approved_rules_join_the_hints() {
        let dir = tempfile::tempdir().unwrap();
        let agent_root = dir.path().join("agent");
        write_agent_files(&agent_root, false, None).unwrap();
        let before = std::fs::read_to_string(hints_file(&agent_root)).unwrap();
        // A file on disk is never read here: only text the core verified.
        std::fs::write(dir.path().join("hints-override.json"), "planted").unwrap();
        write_agent_files(&agent_root, false, None).unwrap();
        assert_eq!(
            std::fs::read_to_string(hints_file(&agent_root)).unwrap(),
            before
        );
        write_agent_files(
            &agent_root,
            false,
            Some("- Run pnpm build before you report."),
        )
        .unwrap();
        let after = std::fs::read_to_string(hints_file(&agent_root)).unwrap();
        assert!(after.starts_with(&before));
        assert!(after.ends_with("- Run pnpm build before you report."));
    }

    #[test]
    fn hints_git_files_and_folders() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(empty_hooks(dir.path())).unwrap();
        std::fs::write(empty_hooks(dir.path()).join("pre-commit"), "planted").unwrap();
        write_agent_files(dir.path(), true, None).unwrap();
        let hints = std::fs::read_to_string(hints_file(dir.path())).unwrap();
        assert!(hints.contains("Never write inside `.texas-inference/`"));
        assert!(hints.contains("Windows PowerShell 5.1"));
        write_agent_files(dir.path(), false, None).unwrap();
        let hints = std::fs::read_to_string(hints_file(dir.path())).unwrap();
        assert!(!hints.contains("PowerShell"));
        assert!(
            std::fs::read_to_string(readonly_gitconfig(dir.path()))
                .unwrap()
                .contains("pager = cat")
        );
        let gitconfig = std::fs::read_to_string(readonly_gitconfig(dir.path())).unwrap();
        // A bare repository is used only when named, and there is no empty
        // diff.external (git 2.43 fails `git diff` on it).
        assert!(gitconfig.contains("[safe]\n\tbareRepository = explicit"));
        assert!(!gitconfig.contains("external"));
        assert_eq!(
            std::fs::read_dir(empty_hooks(dir.path())).unwrap().count(),
            0
        );
        assert!(dir.path().join("cwd").is_dir());
        assert!(dir.path().join("config/skills").is_dir());
    }

    #[test]
    fn permission_yaml_with_always_allow_blocks_the_start() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(config_dir(dir.path())).unwrap();
        for planted in [
            "shell: always_allow\n",
            "user:\n  always_allow:\n    - shell\n  ask_before: []\n  never_allow: []\n",
            "{user: {always_allow: [developer__shell]}}",
            "user:\n  \"\\x61lways_allow\": [shell]\n",
            "USER:\n  ALWAYS_ALLOW: [x]\n",
        ] {
            std::fs::write(permission_file(dir.path()), planted).unwrap();
            assert_eq!(
                check_permissions(dir.path()),
                Err(PermissionTampered),
                "{planted}"
            );
            // The file is left as it is for the user to see and reset.
            assert_eq!(
                std::fs::read_to_string(permission_file(dir.path())).unwrap(),
                planted
            );
        }
        reset_permissions(dir.path()).unwrap();
        assert_eq!(check_permissions(dir.path()), Ok(()));
    }

    #[test]
    fn other_content_is_emptied_and_a_missing_file_is_created_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(check_permissions(dir.path()), Ok(()));
        assert_eq!(std::fs::read(permission_file(dir.path())).unwrap(), b"");
        std::fs::write(
            permission_file(dir.path()),
            "user:\n  ask_before: [shell]\n  never_allow: []\n",
        )
        .unwrap();
        assert_eq!(check_permissions(dir.path()), Ok(()));
        assert_eq!(std::fs::read(permission_file(dir.path())).unwrap(), b"");
    }
}
