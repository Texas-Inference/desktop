//! The user's terminals (spec 6.16): a PTY per terminal id running the
//! user's login shell in a folder inside a registered project, as the user,
//! outside the agent sandbox and the egress proxy. Separate from the agent
//! in every way: only `terminal_write` from the UI reaches the PTY.
//!
//! Environment: the user's environment as the app received it, minus every
//! name starting with `TI_`, `GOOSE_`, or `OPENAI_` (any case), and minus any
//! variable whose value holds the model token or the API key. `TERM` and
//! `COLORTERM` are set. Output is batched every 16 ms, at most 64 KB per
//! event, and never kept on disk.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portable_pty::{CommandBuilder, PtySize, native_pty_system};

use crate::events::{CoreEvent, EventSink};

pub const MAX_TERMINALS: usize = 8;
pub const BATCH: Duration = Duration::from_millis(16);
pub const MAX_EVENT_BYTES: usize = 64 * 1024;
pub const KILL_AFTER: Duration = Duration::from_secs(2);

const DROPPED_PREFIXES: [&str; 3] = ["TI_", "GOOSE_", "OPENAI_"];

/// The terminal's environment (spec 6.16). `secrets` are the model token
/// and the API key: any variable whose name or value holds one is dropped.
pub fn terminal_env(parent: &[(OsString, OsString)], secrets: &[&str]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (name, value) in parent {
        let (Some(name), Some(value)) = (name.to_str(), value.to_str()) else {
            continue;
        };
        let upper = name.to_ascii_uppercase();
        if DROPPED_PREFIXES.iter().any(|p| upper.starts_with(p)) {
            continue;
        }
        if secrets
            .iter()
            .filter(|s| s.len() >= 8)
            .any(|s| value.contains(s) || name.contains(s))
        {
            continue;
        }
        if upper == "TERM" || upper == "COLORTERM" {
            continue;
        }
        out.push((name.to_string(), value.to_string()));
    }
    out.push(("TERM".into(), "xterm-256color".into()));
    out.push(("COLORTERM".into(), "truecolor".into()));
    out
}

/// The user's login shell and its arguments.
pub fn login_shell(env: &[(String, String)]) -> (String, Vec<String>) {
    if cfg!(windows) {
        let root = env
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("SystemRoot"))
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| r"C:\Windows".into());
        return (
            format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe"),
            vec!["-NoLogo".into()],
        );
    }
    let shell = env
        .iter()
        .find(|(k, _)| k == "SHELL")
        .map(|(_, v)| v.clone())
        .filter(|s| Path::new(s).is_absolute())
        .unwrap_or_else(|| "/bin/sh".into());
    (shell, vec!["-l".into()])
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TerminalError {
    #[error("At most {MAX_TERMINALS} terminals can be open.")]
    TooMany,
    #[error("No such terminal.")]
    Unknown,
    #[error("The terminal could not start: {0}")]
    Spawn(String),
    #[error("{0}")]
    Io(String),
}

struct Term {
    project_id: Option<String>,
    writer: Box<dyn Write + Send>,
    master: Box<dyn portable_pty::MasterPty + Send>,
    child: Arc<Mutex<Box<dyn portable_pty::Child + Send + Sync>>>,
}

/// Every user terminal of the app.
pub struct Terminals {
    events: Arc<dyn EventSink>,
    terms: Arc<Mutex<HashMap<String, Term>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Longest prefix of `bytes` that is complete UTF-8, at most `max` bytes.
fn utf8_cut(bytes: &[u8], max: usize) -> usize {
    let mut end = bytes.len().min(max);
    while end > 0 {
        match std::str::from_utf8(&bytes[..end]) {
            Ok(_) => return end,
            Err(e) if e.error_len().is_none() => end = e.valid_up_to(),
            Err(e) => return e.valid_up_to().max(1).min(end),
        }
    }
    0
}

impl Terminals {
    pub fn new(events: Arc<dyn EventSink>) -> Self {
        Self {
            events,
            terms: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn count(&self) -> usize {
        lock(&self.terms).len()
    }

    /// Starts the login shell in `cwd` (already checked to be inside a
    /// registered project). Returns the terminal id.
    pub fn open(&self, cwd: &Path, env: Vec<(String, String)>) -> Result<String, TerminalError> {
        self.open_inner(None, cwd, env)
    }

    /// Starts the login shell associated with `project_id`.
    pub fn open_for_project(
        &self,
        project_id: &str,
        cwd: &Path,
        env: Vec<(String, String)>,
    ) -> Result<String, TerminalError> {
        self.open_inner(Some(project_id.to_string()), cwd, env)
    }

    fn open_inner(
        &self,
        project_id: Option<String>,
        cwd: &Path,
        env: Vec<(String, String)>,
    ) -> Result<String, TerminalError> {
        if self.count() >= MAX_TERMINALS {
            return Err(TerminalError::TooMany);
        }
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| TerminalError::Spawn(e.to_string()))?;
        let (shell, args) = login_shell(&env);
        let mut cmd = CommandBuilder::new(&shell);
        cmd.args(&args);
        cmd.cwd(cwd);
        cmd.env_clear();
        for (k, v) in &env {
            cmd.env(k, v);
        }
        let child = {
            let _spawn = crate::harness::supervisor::SPAWN_LOCK
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            pair.slave
                .spawn_command(cmd)
                .map_err(|e| TerminalError::Spawn(e.to_string()))?
        };
        drop(pair.slave);
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| TerminalError::Spawn(e.to_string()))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| TerminalError::Spawn(e.to_string()))?;
        let id = format!("term-{}", crate::ulid::new().to_lowercase());
        let child = Arc::new(Mutex::new(child));
        lock(&self.terms).insert(
            id.clone(),
            Term {
                project_id,
                writer,
                master: pair.master,
                child: child.clone(),
            },
        );
        self.pump(id.clone(), reader, child);
        Ok(id)
    }

    fn pump(
        &self,
        id: String,
        mut reader: Box<dyn Read + Send>,
        child: Arc<Mutex<Box<dyn portable_pty::Child + Send + Sync>>>,
    ) {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        let events = self.events.clone();
        let terms = self.terms.clone();
        std::thread::spawn(move || {
            let mut pending: Vec<u8> = Vec::new();
            let mut open = true;
            while open || !pending.is_empty() {
                match rx.recv_timeout(BATCH) {
                    Ok(bytes) => {
                        pending.extend_from_slice(&bytes);
                        // Gather what arrives within the batch window.
                        while let Ok(more) = rx.try_recv() {
                            pending.extend_from_slice(&more);
                        }
                        std::thread::sleep(BATCH);
                        while let Ok(more) = rx.try_recv() {
                            pending.extend_from_slice(&more);
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => open = false,
                }
                while !pending.is_empty() {
                    let mut cut = utf8_cut(&pending, MAX_EVENT_BYTES);
                    if cut == 0 {
                        if open {
                            break;
                        }
                        cut = pending.len();
                    }
                    let data = String::from_utf8_lossy(&pending[..cut]).into_owned();
                    pending.drain(..cut);
                    events.emit(CoreEvent::TerminalOutput {
                        terminal_id: id.clone(),
                        data,
                    });
                }
            }
            // The PTY closed: wait for the shell and report its exit.
            let mut code = None;
            for _ in 0..200 {
                if let Ok(Some(status)) = lock(&child).try_wait() {
                    code = Some(status.exit_code() as i32);
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            lock(&terms).remove(&id);
            events.emit(CoreEvent::TerminalExited {
                terminal_id: id,
                code,
            });
        });
    }

    /// Keystrokes from the UI (the only way into the PTY).
    pub fn write(&self, id: &str, data: &str) -> Result<(), TerminalError> {
        let mut terms = lock(&self.terms);
        let term = terms.get_mut(id).ok_or(TerminalError::Unknown)?;
        term.writer
            .write_all(data.as_bytes())
            .and_then(|_| term.writer.flush())
            .map_err(|e| TerminalError::Io(e.to_string()))
    }

    pub fn resize(&self, id: &str, cols: u16, rows: u16) -> Result<(), TerminalError> {
        let terms = lock(&self.terms);
        let term = terms.get(id).ok_or(TerminalError::Unknown)?;
        term.master
            .resize(PtySize {
                rows: rows.clamp(1, 1000),
                cols: cols.clamp(1, 1000),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| TerminalError::Io(e.to_string()))
    }

    /// Ends the shell: SIGHUP to its process group, then SIGKILL after 2 s
    /// (the job's processes on Windows).
    pub fn close(&self, id: &str) -> Result<(), TerminalError> {
        let term = lock(&self.terms).remove(id).ok_or(TerminalError::Unknown)?;
        let child = term.child.clone();
        drop(term);
        hang_up(&child);
        Ok(())
    }

    /// Project removed: closes every terminal opened for `project_id`.
    pub fn close_project(&self, project_id: &str) {
        let ids: Vec<String> = lock(&self.terms)
            .iter()
            .filter(|(_, term)| term.project_id.as_deref() == Some(project_id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            let _ = self.close(&id);
        }
    }

    /// App quit: every terminal ends.
    pub fn close_all(&self) {
        let ids: Vec<String> = lock(&self.terms).keys().cloned().collect();
        for id in ids {
            let _ = self.close(&id);
        }
    }
}

fn hang_up(child: &Arc<Mutex<Box<dyn portable_pty::Child + Send + Sync>>>) {
    #[cfg(unix)]
    {
        let pid = lock(child).process_id();
        if let Some(pid) = pid.filter(|p| *p > 1 && *p <= i32::MAX as u32) {
            // The PTY child is a session leader, so its group id is its pid.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGHUP);
            }
            let child = child.clone();
            std::thread::spawn(move || {
                std::thread::sleep(KILL_AFTER);
                if !matches!(lock(&child).try_wait(), Ok(Some(_))) {
                    unsafe {
                        libc::kill(-(pid as i32), libc::SIGKILL);
                    }
                }
            });
        }
    }
    #[cfg(windows)]
    {
        let _ = lock(child).kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect()
    }

    #[test]
    fn env_drops_each_prefix_in_any_case_and_the_secrets() {
        let token = "tok_0123456789abcdef";
        let key = "sk-live-abcdef0123456789";
        let parent = os(&[
            ("HOME", "/Users/u"),
            ("PATH", "/usr/bin:/bin"),
            ("TI_BOOTSTRAP_HANDLE", "3"),
            ("ti_test_upstream", "x"),
            ("GOOSE_MODE", "approve"),
            ("goose_provider", "openai"),
            ("OPENAI_API_KEY", key),
            ("Openai_Base_Url", "http://127.0.0.1:1"),
            ("SNEAKY", &format!("Bearer {token}")),
            ("ALSO", key),
            (token, "name holds the token"),
            ("TERM", "dumb"),
            ("LANG", "en_US.UTF-8"),
        ]);
        let env = terminal_env(&parent, &[token, key]);
        let names: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["HOME", "PATH", "LANG", "TERM", "COLORTERM"]);
        assert!(
            env.iter()
                .all(|(k, v)| !v.contains(token) && !v.contains(key) && !k.contains(token))
        );
        assert!(env.contains(&("TERM".into(), "xterm-256color".into())));
        assert!(env.contains(&("COLORTERM".into(), "truecolor".into())));
    }

    #[test]
    fn utf8_cut_never_splits_a_character() {
        let text = "ab\u{e9}";
        let bytes = text.as_bytes();
        assert_eq!(utf8_cut(bytes, 3), 2);
        assert_eq!(utf8_cut(bytes, 4), 4);
        assert_eq!(utf8_cut(&bytes[..3], 10), 2);
    }

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<CoreEvent>>>);
    impl EventSink for Capture {
        fn emit(&self, event: CoreEvent) {
            lock(&self.0).push(event);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_real_pty_runs_the_shell_in_the_folder_and_reports_exit() {
        let dir = tempfile::tempdir().unwrap();
        let capture = Capture::default();
        let terms = Terminals::new(Arc::new(capture.clone()));
        let env = terminal_env(
            &os(&[
                ("SHELL", "/bin/sh"),
                ("PATH", "/usr/bin:/bin"),
                ("GOOSE_MODE", "x"),
            ]),
            &[],
        );
        let id = terms.open(dir.path(), env).unwrap();
        terms.resize(&id, 100, 30).unwrap();
        terms
            .write(&id, "pwd; echo \"goose=${GOOSE_MODE:-unset}\"; exit 3\n")
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut exited = None;
        while std::time::Instant::now() < deadline && exited.is_none() {
            exited = lock(&capture.0).iter().find_map(|e| match e {
                CoreEvent::TerminalExited { terminal_id, code } if terminal_id == &id => {
                    Some(*code)
                }
                _ => None,
            });
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(exited, Some(Some(3)));
        let output: String = lock(&capture.0)
            .iter()
            .filter_map(|e| match e {
                CoreEvent::TerminalOutput { data, .. } => Some(data.clone()),
                _ => None,
            })
            .collect();
        let canonical = dunce::canonicalize(dir.path()).unwrap();
        assert!(
            output.contains(&canonical.display().to_string()),
            "{output}"
        );
        assert!(output.contains("goose=unset"), "{output}");
        assert_eq!(terms.write(&id, "x"), Err(TerminalError::Unknown));
    }

    /// Audit M3: a folder with shell metacharacters is only the working
    /// directory of the PTY, never part of a command line.
    #[cfg(unix)]
    #[test]
    fn a_hostile_folder_name_is_only_the_working_directory() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("x&touch pwned;y'z`w");
        std::fs::create_dir_all(&folder).unwrap();
        let capture = Capture::default();
        let terms = Terminals::new(Arc::new(capture.clone()));
        let env = terminal_env(&os(&[("SHELL", "/bin/sh"), ("PATH", "/usr/bin:/bin")]), &[]);
        let id = terms.open(&folder, env).unwrap();
        terms.write(&id, "pwd; exit\n").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline
            && !lock(&capture.0)
                .iter()
                .any(|e| matches!(e, CoreEvent::TerminalExited { .. }))
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let output: String = lock(&capture.0)
            .iter()
            .filter_map(|e| match e {
                CoreEvent::TerminalOutput { data, .. } => Some(data.clone()),
                _ => None,
            })
            .collect();
        assert!(output.contains("x&touch pwned;y'z`w"), "{output}");
        assert!(!dir.path().join("pwned").exists());
        assert!(!folder.join("pwned").exists());
    }

    #[cfg(unix)]
    #[test]
    fn at_most_eight_and_close_ends_the_shell() {
        let dir = tempfile::tempdir().unwrap();
        let capture = Capture::default();
        let terms = Terminals::new(Arc::new(capture.clone()));
        let env = terminal_env(&os(&[("SHELL", "/bin/sh"), ("PATH", "/usr/bin:/bin")]), &[]);
        let ids: Vec<String> = (0..MAX_TERMINALS)
            .map(|_| terms.open(dir.path(), env.clone()).unwrap())
            .collect();
        assert_eq!(
            terms.open(dir.path(), env.clone()),
            Err(TerminalError::TooMany)
        );
        terms.close_all();
        assert_eq!(terms.count(), 0);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let exited = lock(&capture.0)
                .iter()
                .filter(|e| matches!(e, CoreEvent::TerminalExited { .. }))
                .count();
            if exited == ids.len() || std::time::Instant::now() > deadline {
                assert_eq!(exited, ids.len());
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
