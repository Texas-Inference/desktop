//! The macOS sandbox profile (spec 6.11, BE-9), rendered per launch from
//! `src-tauri/resources/sandbox/ti-agent.sb.tmpl` with `{HOME}`,
//! `{APP_DATA}`, `{AGENT_ROOT}`, and `{LOGS}` replaced by canonical paths.

use std::path::{Path, PathBuf};

/// The template, compiled in so the profile cannot be swapped on disk.
pub const TEMPLATE: &str = include_str!("../../../../src-tauri/resources/sandbox/ti-agent.sb.tmpl");

/// `sandbox-exec`, by absolute path.
pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// The folders the profile names.
#[derive(Debug, Clone)]
pub struct ProfilePaths {
    pub home: PathBuf,
    pub app_data: PathBuf,
    pub agent_root: PathBuf,
    pub logs: PathBuf,
}

/// Escapes a path for an SBPL string literal.
pub fn escape(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

fn canonical(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Renders the profile. Paths are canonicalized when they exist (so
/// `/var` becomes `/private/var` on macOS, which is what the kernel checks).
pub fn render(paths: &ProfilePaths) -> String {
    let mut profile = TEMPLATE
        .replace("{HOME}", &escape(&canonical(&paths.home)))
        .replace("{APP_DATA}", &escape(&canonical(&paths.app_data)))
        .replace("{AGENT_ROOT}", &escape(&canonical(&paths.agent_root)))
        .replace("{LOGS}", &escape(&canonical(&paths.logs)));
    if ti_break!("sandbox-no-exec-deny") {
        profile = profile
            .lines()
            .filter(|line| !line.starts_with("(deny process-exec"))
            .collect::<Vec<_>>()
            .join("\n");
    }
    profile
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths() -> ProfilePaths {
        ProfilePaths {
            home: PathBuf::from("/Users/jos\u{e9} \"q\"\\x"),
            app_data: PathBuf::from(
                "/Users/t/Library/Application Support/ai.texasinference.desktop",
            ),
            agent_root: PathBuf::from(
                "/Users/t/Library/Application Support/ai.texasinference.desktop/agent",
            ),
            logs: PathBuf::from("/Users/t/Library/Logs/ai.texasinference.desktop"),
        }
    }

    #[test]
    fn profile_has_every_rule() {
        let profile = render(&paths());
        let home = r#"/Users/jos\u{e9} \"q\"\\x"#.replace("\\u{e9}", "\u{e9}");
        let app = "/Users/t/Library/Application Support/ai.texasinference.desktop";
        let logs = "/Users/t/Library/Logs/ai.texasinference.desktop";
        let expected = [
            "(version 1)".to_string(),
            "(allow default)".into(),
            "(deny network-outbound)".into(),
            "(deny network-bind)".into(),
            "(allow network-bind (local ip \"localhost:*\"))".into(),
            "(allow network-outbound (remote ip \"localhost:*\"))".into(),
            "(allow network-outbound (remote unix-socket))".into(),
            "(deny network-outbound (remote unix-socket (path-literal \"/private/var/run/mDNSResponder\")))".into(),
            "(deny network-outbound (remote unix-socket (path-literal \"/private/var/run/docker.sock\")))".into(),
            format!("(deny network-outbound (remote unix-socket (subpath \"{home}/.docker\")))"),
            format!("(deny network-outbound (remote unix-socket (subpath \"{home}/.orbstack\")))"),
            format!("(deny network-outbound (remote unix-socket (subpath \"{home}/.colima\")))"),
            format!("(deny network-outbound (remote unix-socket (subpath \"{home}/.rd\")))"),
            "(deny process-exec (literal \"/bin/launchctl\") (literal \"/usr/bin/open\") (literal \"/usr/bin/osascript\") (literal \"/usr/bin/osacompile\") (literal \"/usr/bin/automator\") (literal \"/usr/bin/shortcuts\"))".into(),
            "(deny mach-lookup (global-name \"com.apple.coreservices.launchservicesd\") (global-name \"com.apple.lsd.open\") (global-name \"com.apple.lsd.modifydb\") (global-name \"com.apple.coreservices.appleevents\"))".into(),
            format!("(deny file-write* (subpath \"{home}/Library/LaunchAgents\") (subpath \"/Library/LaunchAgents\") (subpath \"/Library/LaunchDaemons\") (subpath \"{app}\") (subpath \"{logs}\") (subpath \"{home}/.ssh\") (literal \"{home}/.zshrc\") (literal \"{home}/.zprofile\") (literal \"{home}/.zshenv\") (literal \"{home}/.bashrc\") (literal \"{home}/.bash_profile\") (literal \"{home}/.profile\"))"),
            format!("(allow file-write* (subpath \"{app}/agent\"))"),
            format!("(deny file-write* (subpath \"{app}/agent/config\"))"),
            format!("(deny file-write* (subpath \"{app}/agent/git\"))"),
        ];
        let lines: Vec<&str> = profile.lines().collect();
        for rule in &expected {
            assert!(
                lines.contains(&rule.as_str()),
                "missing rule: {rule}\n{profile}"
            );
        }
        assert_eq!(lines.len(), expected.len());
        assert!(!profile.contains('{') || !profile.contains("{HOME}"));
        for placeholder in ["{HOME}", "{APP_DATA}", "{AGENT_ROOT}", "{LOGS}"] {
            assert!(!profile.contains(placeholder));
        }
        // The deny of the agent's config comes after the allow of the
        // agent root, so it wins.
        let allow = lines
            .iter()
            .position(|l| l.starts_with("(allow file-write*"))
            .unwrap();
        let deny = lines
            .iter()
            .position(|l| l.ends_with("/agent/config\"))"))
            .unwrap();
        assert!(deny > allow);
    }

    #[test]
    fn escape_quotes_and_backslashes() {
        assert_eq!(escape(Path::new(r#"/a"b\c"#)), r#"/a\"b\\c"#);
    }
}
