//! Shared bits of the IT suite.
#![allow(dead_code)]

use std::path::Path;
use std::time::Duration;

pub const LONG: Duration = Duration::from_secs(90);
pub const PLAN: &str = "# Plan\n\n1. Brainstorm\n2. Plan\n3. Ship\n";
pub const NOTES: &str = "# Notes\n\nWritten by IT-01.\n";

pub fn abs(root: &Path, rel: &str) -> String {
    root.join(rel).display().to_string()
}

pub fn echo_bin() -> &'static str {
    env!("CARGO_BIN_EXE_ti-mcp-echo")
}

/// Pids of `exe` started for one test's home folder (tests run in
/// parallel in one process, so the executable alone is not enough).
#[cfg(target_os = "linux")]
pub fn agent_pids(exe: &Path, home: &Path) -> Vec<u32> {
    let wanted = format!("HOME={}", home.display());
    pids_of(exe)
        .into_iter()
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/environ"))
                .map(|e| String::from_utf8_lossy(&e).split('\0').any(|v| v == wanted))
                .unwrap_or(false)
        })
        .collect()
}

/// Pids whose executable is `exe` (Linux `/proc`).
#[cfg(target_os = "linux")]
pub fn pids_of(exe: &Path) -> Vec<u32> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if std::fs::read_link(entry.path().join("exe")).is_ok_and(|p| p == exe) {
            out.push(pid);
        }
    }
    out
}

/// `/proc/<pid>/environ` and `cmdline` as text, for the pid and every
/// descendant.
#[cfg(target_os = "linux")]
pub fn proc_texts(pid: u32) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    let mut queue = vec![pid];
    while let Some(p) = queue.pop() {
        let env = std::fs::read(format!("/proc/{p}/environ")).unwrap_or_default();
        let cmd = std::fs::read(format!("/proc/{p}/cmdline")).unwrap_or_default();
        out.push((
            p,
            format!(
                "{}\n{}",
                String::from_utf8_lossy(&env),
                String::from_utf8_lossy(&cmd)
            ),
        ));
        if let Ok(children) = std::fs::read_to_string(format!("/proc/{p}/task/{p}/children")) {
            queue.extend(
                children
                    .split_whitespace()
                    .filter_map(|c| c.parse::<u32>().ok()),
            );
        }
    }
    out
}

/// Pids whose command line holds `needle`.
#[cfg(target_os = "linux")]
pub fn pids_with_cmdline(needle: &str) -> Vec<u32> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let cmd = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        if String::from_utf8_lossy(&cmd)
            .replace('\0', " ")
            .contains(needle)
        {
            out.push(pid);
        }
    }
    out
}

/// `ps` output lines as (pid, ppid, text), where text is the command line
/// and, with `env`, the environment after it (macOS shows the environment
/// of the user's own processes with `-E`).
#[cfg(target_os = "macos")]
fn ps_rows(env: bool, pid: Option<u32>) -> Vec<(u32, u32, String)> {
    let mut cmd = std::process::Command::new("/bin/ps");
    if env {
        cmd.arg("-E");
    }
    cmd.args(["-ww", "-o", "pid=,ppid=,command="]);
    match pid {
        Some(p) => cmd.args(["-p", &p.to_string()]),
        None => cmd.arg("-A"),
    };
    let out = cmd.output().expect("ps runs");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let (pid, rest) = line.split_once(char::is_whitespace)?;
            let rest = rest.trim_start();
            let (ppid, text) = rest.split_once(char::is_whitespace)?;
            let (pid, ppid) = (pid.parse().ok()?, ppid.parse().ok()?);
            let text = text.trim_start().to_string();
            Some((pid, ppid, text))
        })
        .collect()
}

/// Pids of `exe` started for one test's home folder (macOS `ps -E`).
#[cfg(target_os = "macos")]
pub fn agent_pids(exe: &Path, home: &Path) -> Vec<u32> {
    let wanted = format!("HOME={}", home.display());
    pids_of(exe)
        .into_iter()
        .filter(|pid| {
            ps_rows(true, Some(*pid))
                .iter()
                .any(|(_, _, text)| text.split_whitespace().any(|v| v == wanted))
        })
        .collect()
}

/// Pids whose command line starts with `exe` (macOS `ps`).
#[cfg(target_os = "macos")]
pub fn pids_of(exe: &Path) -> Vec<u32> {
    let exe = exe.display().to_string();
    ps_rows(false, None)
        .into_iter()
        .filter(|(_, _, text)| text == &exe || text.starts_with(&format!("{exe} ")))
        .map(|(pid, _, _)| pid)
        .collect()
}

/// The command line and environment (macOS `ps -E`) of the pid and every
/// descendant.
#[cfg(target_os = "macos")]
pub fn proc_texts(pid: u32) -> Vec<(u32, String)> {
    let all = ps_rows(false, None);
    let mut out = Vec::new();
    let mut queue = vec![pid];
    while let Some(p) = queue.pop() {
        let text = ps_rows(true, Some(p))
            .into_iter()
            .map(|(_, _, text)| text)
            .collect::<Vec<_>>()
            .join("\n");
        out.push((p, text));
        queue.extend(
            all.iter()
                .filter(|(_, ppid, _)| *ppid == p)
                .map(|(c, _, _)| *c),
        );
    }
    out
}

/// Pids whose command line holds `needle` (macOS `ps`).
#[cfg(target_os = "macos")]
pub fn pids_with_cmdline(needle: &str) -> Vec<u32> {
    let me = std::process::id();
    ps_rows(false, None)
        .into_iter()
        .filter(|(pid, _, text)| {
            *pid != me && text.contains(needle) && !text.starts_with("/bin/ps ")
        })
        .map(|(pid, _, _)| pid)
        .collect()
}

pub fn git(root: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.email=t@example.com", "-c", "user.name=t"])
        .args(args)
        .current_dir(root)
        .output()
        .expect("git runs");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The Obsidian-safety check of IT-06 (spec's `vault-lint`): app files only
/// under `.texas-inference/`, every `.md` valid UTF-8 with parseable
/// frontmatter fences, no forbidden characters in names, no non-dot folder
/// made by the app (`agent_dirs` are the folders the agent made), and no
/// remote image in an agent-written `.md`. Returns the problems.
pub fn vault_lint(root: &Path, agent_dirs: &[&str]) -> Vec<String> {
    let mut problems = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if entry.file_name() != ".texas-inference" && entry.file_name() != ".git" {
                    out.push(path.clone());
                    walk(&path, out);
                }
            } else {
                out.push(path);
            }
        }
    }
    let mut all = Vec::new();
    walk(root, &mut all);
    for path in &all {
        let rel = path.strip_prefix(root).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.chars().any(|c| "*\"\\<>:|?#^[]".contains(c)) {
            problems.push(format!("forbidden character in {}", rel.display()));
        }
        if path.extension().is_some_and(|e| e == "md") {
            match std::fs::read(path).map(String::from_utf8) {
                Ok(Ok(text)) => {
                    if text.starts_with("---\n") && !text[4..].contains("\n---") {
                        problems.push(format!("unclosed frontmatter in {}", rel.display()));
                    }
                    if text.contains("](http") || text.contains("<img") {
                        problems.push(format!("remote image in {}", rel.display()));
                    }
                }
                _ => problems.push(format!("not UTF-8: {}", rel.display())),
            }
        }
    }
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().is_ok_and(|t| t.is_dir())
            && !name.starts_with('.')
            && !agent_dirs.contains(&name.as_str())
        {
            problems.push(format!("non-dot folder {name}/ not made by the agent"));
        }
    }
    problems
}
