//! `export_diagnostics` (spec 7): a zip for support with versions, logs,
//! the agent config, settings, the MCP list, harness status, the last
//! sandbox self-test result, and the egress log. It holds no chat content,
//! no prompts, no keys, and no tokens: every text passes `redact`, and no
//! project file or chat file is ever read.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{CommandError, CommandResult, Core, lock};
use crate::keychain::Account;
use crate::model_proxy::Scrubber;
use crate::secret::SecretString;
use crate::zipw::ZipWriter;

/// The pinned Goose source (spec 8), for the versions entry.
const GOOSE_LOCK: &str = include_str!("../../../../harness/goose.lock");
/// The tail of each log that goes into the zip.
const LOG_TAIL: usize = 2 * 1024 * 1024;
const MARK: &str = "[redacted]";

/// The Goose commit and the patch list from `goose.lock`.
pub fn goose_pin() -> (String, Vec<String>) {
    let mut commit = String::new();
    let mut patches = Vec::new();
    let mut in_patches = false;
    for line in GOOSE_LOCK.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("commit = ") {
            commit = rest.trim_matches('"').to_string();
        } else if line.starts_with("patches = [") {
            in_patches = true;
        } else if in_patches {
            if line.starts_with(']') {
                in_patches = false;
            } else if let Some(name) = line.trim_end_matches(',').strip_prefix('"') {
                patches.push(name.trim_end_matches('"').to_string());
            }
        }
    }
    (commit, patches)
}

/// Removes secrets from text: every form of each known secret (raw, hex,
/// JSON escapes, base64), then the shapes a key or token takes in logs
/// (`Bearer x`, `Authorization: x`, `sk-x`, and `key=x`, `token=x`,
/// `secret=x`, `password=x`, and their JSON forms).
pub struct Redactor {
    known: Scrubber,
    /// The user's home folder, shown as `~`.
    home: Option<String>,
}

/// Token prefixes of well-known credentials (minor 2).
const TOKEN_PREFIXES: &[(&str, usize)] = &[
    ("sk-", 12),
    ("sk_", 12),
    ("xoxb-", 10),
    ("xoxp-", 10),
    ("xoxa-", 10),
    ("ghp_", 12),
    ("gho_", 12),
    ("ghs_", 12),
    ("github_pat_", 16),
    ("akia", 16),
    ("tik_", 12),
];

const SECRET_NAMES: &[&str] = &[
    "authorization",
    "api_key",
    "apikey",
    "api-key",
    "access_token",
    "token",
    "secret",
    "password",
    "passwd",
    "key",
];

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | '+' | '/' | '=')
}

impl Redactor {
    pub fn new(secrets: &[SecretString]) -> Self {
        Self::with_home(secrets, None)
    }

    pub fn with_home(secrets: &[SecretString], home: Option<&Path>) -> Self {
        let home = home
            .map(|h| h.display().to_string())
            .filter(|h| h.len() > 1);
        Self {
            known: Scrubber::from_secrets(secrets),
            home,
        }
    }

    pub fn redact(&self, text: &str) -> String {
        if ti_break!("diagnostics-skip-redact") {
            return text.to_string();
        }
        let known = self.known.scrub(text.as_bytes(), usize::MAX);
        let mut text = String::from_utf8_lossy(&known).into_owned();
        if let Some(home) = &self.home {
            text = text.replace(home.as_str(), "~");
        }
        text.lines().map(redact_line).collect::<Vec<_>>().join("\n")
    }
}

/// Pattern redaction for one line.
fn redact_line(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    // `Authorization: anything` hides the rest of the line.
    if let Some(at) = lower.find("authorization:") {
        return format!("{}{} {MARK}", &line[..at], &line[at..at + 14]);
    }
    let line = redact_userinfo(line);
    let line = line.as_str();
    let lower = line.to_ascii_lowercase();
    let mut out = String::with_capacity(line.len());
    let chars: Vec<char> = line.chars().collect();
    let lower_chars: Vec<char> = lower.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        // `--password X`, `--token X`, `--api-key X`
        if starts_with_at(&lower_chars, i, "--")
            && let Some(flag) = [
                "--password",
                "--passwd",
                "--token",
                "--api-key",
                "--secret",
                "--key",
            ]
            .iter()
            .find(|f| starts_with_at(&lower_chars, i, f))
        {
            let after = i + flag.len();
            if after < chars.len() && chars[after] == ' ' {
                let start = after + 1;
                let end = token_end(&chars, start);
                if end > start {
                    out.push_str(&line_slice(&chars, i, start));
                    out.push_str(MARK);
                    i = end;
                    continue;
                }
            }
        }
        // Well-known credential prefixes.
        if word_start(&chars, i)
            && let Some((_, min)) = TOKEN_PREFIXES
                .iter()
                .find(|(p, _)| starts_with_at(&lower_chars, i, p))
        {
            let end = token_end(&chars, i);
            if end - i >= *min {
                out.push_str(MARK);
                i = end;
                continue;
            }
        }
        // `Bearer <token>`
        if starts_with_at(&lower_chars, i, "bearer ") && word_start(&chars, i) {
            out.push_str(&line_slice(&chars, i, i + 7));
            let end = token_end(&chars, i + 7);
            if end > i + 7 {
                out.push_str(MARK);
                i = end;
                continue;
            }
            i += 7;
            continue;
        }
        // `name=value`, `name: value`, `"name": "value"`
        if (i == 0 || !chars[i - 1].is_ascii_alphanumeric())
            && let Some(name) = SECRET_NAMES
                .iter()
                .find(|n| starts_with_at(&lower_chars, i, n))
        {
            let mut j = i + name.len();
            // A longer word (for example `keyboard`) is not a secret name,
            // but `api_key_value` style suffixes still are names.
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            let word_ok = j == i + name.len()
                || lower_chars[i + name.len()..j]
                    .iter()
                    .collect::<String>()
                    .ends_with(name);
            let mut k = j;
            if word_ok {
                if k < chars.len() && chars[k] == '"' {
                    k += 1;
                }
                while k < chars.len() && chars[k] == ' ' {
                    k += 1;
                }
                if k < chars.len() && (chars[k] == '=' || chars[k] == ':' || chars[k] == '(') {
                    k += 1;
                    while k < chars.len() && chars[k] == ' ' {
                        k += 1;
                    }
                    let quoted = k < chars.len() && chars[k] == '"';
                    let value_start = if quoted { k + 1 } else { k };
                    let value_end = if quoted {
                        let mut e = value_start;
                        while e < chars.len() && chars[e] != '"' {
                            e += if chars[e] == '\\' { 2 } else { 1 };
                        }
                        e.min(chars.len())
                    } else {
                        token_end(&chars, value_start)
                    };
                    // Booleans, numbers, and nulls carry no secret.
                    let value: String = line_slice(&chars, value_start, value_end);
                    let harmless = value.is_empty()
                        || matches!(value.as_str(), "true" | "false" | "null")
                        || value.chars().all(|c| c.is_ascii_digit());
                    if !harmless {
                        out.push_str(&line_slice(&chars, i, value_start));
                        out.push_str(MARK);
                        i = value_end;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// `scheme://user:secret@host` keeps the scheme and host only. This covers
/// the egress proxy credential in `HTTPS_PROXY` style values.
fn redact_userinfo(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c.is_whitespace() || c == '/' || c == '"' || c == '\'')
            .unwrap_or(tail.len());
        let authority = &tail[..end];
        if let Some(at_sign) = authority.rfind('@') {
            out.push_str(MARK);
            out.push_str(&authority[at_sign..]);
        } else {
            out.push_str(authority);
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn starts_with_at(chars: &[char], i: usize, needle: &str) -> bool {
    let n: Vec<char> = needle.chars().collect();
    chars.len() >= i + n.len() && chars[i..i + n.len()] == n[..]
}

fn word_start(chars: &[char], i: usize) -> bool {
    i == 0 || !(chars[i - 1].is_ascii_alphanumeric() || chars[i - 1] == '_')
}

fn token_end(chars: &[char], mut i: usize) -> usize {
    while i < chars.len() && is_token_char(chars[i]) {
        i += 1;
    }
    i
}

fn line_slice(chars: &[char], a: usize, b: usize) -> String {
    chars[a.min(chars.len())..b.min(chars.len())]
        .iter()
        .collect()
}

fn os_version() -> String {
    if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .map(|s| format!("Linux {}", s.trim()))
            .unwrap_or_else(|_| "Linux".into())
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("/usr/bin/sw_vers")
            .arg("-productVersion")
            .output()
            .ok()
            .map(|o| format!("macOS {}", String::from_utf8_lossy(&o.stdout).trim()))
            .unwrap_or_else(|| "macOS".into())
    } else {
        std::env::consts::OS.to_string()
    }
}

/// The log files the app writes, the only names the export includes
/// (minor 1): the agent's log and the core's log, each with its rotation.
pub const LOG_FILES: &[&str] = &["ti-agent.log", "ti-agent.log.1", "core.log", "core.log.1"];

/// True for a file with more than one hard link (its other name could be
/// anywhere, minor 1 and 4).
pub fn hard_linked(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink() > 1
    }
    #[cfg(windows)]
    {
        let _ = meta;
        false
    }
}

/// The last `LOG_TAIL` bytes of a regular file (never a link or a file
/// with another hard link).
fn read_tail(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || (hard_linked(&meta) && !ti_break!("diagnostics-any-log")) {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let start = bytes.len().saturating_sub(LOG_TAIL);
    Some(String::from_utf8_lossy(&bytes[start..]).into_owned())
}

impl Core {
    /// Every secret the core can name: the API key, the integrity key, the
    /// model token, and each keychain-held MCP value of every project.
    pub(crate) fn known_secrets(&self) -> Vec<SecretString> {
        let s = &self.shared;
        let mut out: Vec<SecretString> =
            [Account::ApiKey, Account::LocalApiKey, Account::IntegrityKey]
                .iter()
                .filter_map(|a| s.secrets.get(a).ok())
                .collect();
        out.extend(s.model_proxy.current_token());
        for project in s.registry.list() {
            for server in s.mcp.list(&project.id) {
                // Plain env values too: a URL with a token in it is plain.
                out.extend(
                    server
                        .env
                        .values()
                        .filter(|v| v.len() >= 8)
                        .map(|v| SecretString::new(v.clone())),
                );
                let vars = server
                    .secret_env
                    .iter()
                    .cloned()
                    .chain(server.secret_args.iter().map(|i| format!("arg{i}")));
                for var in vars {
                    if let Ok(v) = s.secrets.get(&Account::Mcp {
                        project_id: project.id.clone(),
                        server: server.name.clone(),
                        var,
                    }) {
                        out.push(v);
                    }
                }
            }
        }
        out.retain(|v| !v.expose().is_empty());
        out
    }

    /// Builds the zip in memory: `(entry name, bytes)` pairs.
    pub fn diagnostics_entries(&self) -> Vec<(String, Vec<u8>)> {
        let s = &self.shared;
        let redactor = Redactor::new(&self.known_secrets());
        let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
        let mut put = |name: &str, text: String| {
            entries.push((name.to_string(), redactor.redact(&text).into_bytes()));
        };
        let (commit, patches) = goose_pin();
        put(
            "versions.json",
            pretty(&json!({
                "app": s.version,
                "gooseCommit": commit,
                "patches": patches,
                "os": os_version(),
                "arch": std::env::consts::ARCH,
            })),
        );
        // Core and harness logs, the tail of each: only the names the app
        // writes, never a link or a hard-linked file.
        let names: Vec<String> = if ti_break!("diagnostics-any-log") {
            std::fs::read_dir(s.paths.logs())
                .map(|items| {
                    items
                        .flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default()
        } else {
            LOG_FILES.iter().map(|n| n.to_string()).collect()
        };
        for name in names {
            if let Some(text) = read_tail(&s.paths.logs().join(&name)) {
                put(&format!("logs/{name}"), text);
            }
        }
        let config = s.paths.agent_root().join("config").join("config.yaml");
        if let Some(text) = read_tail(&config) {
            put("config.yaml", text);
        }
        if let Some(text) = read_tail(&s.paths.settings()) {
            put("settings.json", text);
        }
        // The MCP list with every env value and secret argument redacted.
        let mcp: Vec<Value> = s
            .registry
            .list()
            .into_iter()
            .map(|p| {
                let servers: Vec<Value> = s
                    .mcp
                    .list(&p.id)
                    .into_iter()
                    .map(|m| {
                        let env: serde_json::Map<String, Value> = m
                            .env
                            .keys()
                            .chain(m.secret_env.iter())
                            .map(|k| (k.clone(), json!(MARK)))
                            .collect();
                        let args: Vec<String> = m
                            .args
                            .iter()
                            .enumerate()
                            .map(|(i, a)| {
                                if m.secret_args.contains(&i) || crate::mcp::looks_secret("", a) {
                                    MARK.to_string()
                                } else {
                                    a.clone()
                                }
                            })
                            .collect();
                        json!({
                            "name": m.name,
                            "command": m.command,
                            "args": args,
                            "env": env,
                            "enabled": m.enabled,
                        })
                    })
                    .collect();
                json!({ "project": p.id, "servers": servers })
            })
            .collect();
        put("mcp.json", pretty(&json!(mcp)));
        let history = lock(&s.harness_history).clone();
        put(
            "harness.json",
            pretty(&json!({
                "state": *lock(&s.harness_state),
                "restarts": history.restarts,
                "lastDetail": history.last_detail,
            })),
        );
        put(
            "selftest.json",
            pretty(&json!({
                "sandbox": s.os == crate::paths::Os::MacOs,
                "lastFailure": history.last_failure,
            })),
        );
        if let Some(text) = read_tail(&s.paths.egress_log()) {
            put("egress-log.jsonl", text);
        }
        entries
    }

    /// `export_diagnostics`: writes `texas-inference-diagnostics.zip` (or
    /// the given file name) and returns its path. The shell picks the path
    /// with a native save dialog and reveals the file afterwards.
    pub fn export_diagnostics(&self, dest: &Path) -> CommandResult<PathBuf> {
        let io = |e: std::io::Error| CommandError::new("diagnostics", e.to_string());
        let dest = if dest.is_dir() {
            dest.join("texas-inference-diagnostics.zip")
        } else {
            dest.to_path_buf()
        };
        let mut zip = ZipWriter::new(Vec::new());
        for (name, bytes) in self.diagnostics_entries() {
            zip.add(&name, &bytes).map_err(io)?;
        }
        let bytes = zip.finish().map_err(io)?;
        crate::store::atomic::write_atomic(&dest, &bytes).map_err(io)?;
        Ok(dest)
    }
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goose_pin_reads_commit_and_patches() {
        let (commit, patches) = goose_pin();
        assert_eq!(commit.len(), 40);
        assert!(patches.iter().any(|p| p.starts_with("0000-")));
    }

    #[test]
    fn redact_hides_known_secrets_and_secret_shapes() {
        let key = SecretString::new("tik_live_9f8e7d6c5b4a3210");
        let r = Redactor::new(std::slice::from_ref(&key));
        let text = "\
start key tik_live_9f8e7d6c5b4a3210 here
Authorization: Bearer abc.def.ghi
curl -H 'x' Bearer eyJhbGciOiJIUzI1NiJ9.payload
openai sk-proj-ABCDEFGHIJKLMNOP1234
api_key=hunter2hunter2 token: \"tok-123456\" password=pw
{\"secret\": \"s3cr3t value\", \"keyboard\": \"qwerty\", \"enabled\": true, \"count\": 4}";
        let out = r.redact(text);
        for leaked in [
            "tik_live_9f8e7d6c5b4a3210",
            "abc.def.ghi",
            "eyJhbGciOiJIUzI1NiJ9",
            "sk-proj-ABCDEFGHIJKLMNOP1234",
            "hunter2hunter2",
            "tok-123456",
            "=pw",
            "s3cr3t",
        ] {
            assert!(!out.contains(leaked), "{leaked} leaked:\n{out}");
        }
        assert!(out.contains("qwerty"), "{out}");
        assert!(out.contains("\"enabled\": true"), "{out}");
        assert!(out.contains("\"count\": 4"), "{out}");
    }

    /// IT-04 shape: a planted API key, model token, MCP secret, bearer
    /// header, and `sk-` key in the logs, settings, and egress log are
    /// absent from every entry, and no chat content is included.
    #[tokio::test]
    async fn an_export_holds_no_key_token_or_chat_content() {
        use crate::keychain::{MemoryStore, SecretStore};
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MemoryStore::default());
        let api_key = "tik_live_CANARY_KEY_0123456789abcdef";
        store
            .set(&Account::ApiKey, &SecretString::new(api_key.to_string()))
            .unwrap();
        let (core, _rx) =
            crate::app::tests::core_with(dir.path(), Arc::new(crate::transport::NoUpstream), store)
                .await;
        let token = core.model_proxy().rotate_token();
        let project = core
            .create_project(&dir.path().join("home/Documents"), "acme")
            .unwrap();
        let mcp_secret = "ghp_CANARYMCPSECRET0123456789abcdefghij";
        core.mcp_add(
            &project.id,
            "gh",
            "/usr/bin/gh-mcp",
            vec!["--token".into(), "CANARY_ARG_SECRET_42".into()],
            [("GITHUB_TOKEN".to_string(), mcp_secret.to_string())].into(),
        )
        .unwrap();
        let chat = core.create_chat(&project.id).unwrap();
        let chat_file = std::path::PathBuf::from(&project.root)
            .join(".texas-inference/chats")
            .join(&chat.id)
            .join(format!("events.{}.jsonl", core.device()));
        std::fs::write(
            &chat_file,
            "{\"type\":\"user_message\",\"text\":\"CANARY CHAT TEXT\"}\n",
        )
        .unwrap();
        let logs = core.paths().logs().to_path_buf();
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(
            logs.join("ti-agent.log"),
            format!(
                "start\nkey {api_key}\ntoken {}\nmcp {mcp_secret}\nAuthorization: Bearer CANARY_BEARER_99\nupstream sk-CANARYOPENAIKEY12345\nargs CANARY_ARG_SECRET_42\n",
                token.expose()
            ),
        )
        .unwrap();
        let mut settings: Value = serde_json::from_str(
            &std::fs::read_to_string(core.paths().settings()).unwrap_or_else(|_| "{}".into()),
        )
        .unwrap();
        settings["apiKey"] = json!(api_key);
        std::fs::write(core.paths().settings(), settings.to_string()).unwrap();
        std::fs::write(
            core.paths().egress_log(),
            format!(
                "{{\"host\":\"example.com\",\"note\":\"{}\"}}\n",
                token.expose()
            ),
        )
        .unwrap();
        let out = core.export_diagnostics(dir.path()).unwrap();
        assert_eq!(out.file_name().unwrap(), "texas-inference-diagnostics.zip");
        let entries = crate::zipw::read_stored(&std::fs::read(&out).unwrap()).unwrap();
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        for expected in [
            "versions.json",
            "logs/ti-agent.log",
            "settings.json",
            "mcp.json",
            "harness.json",
            "selftest.json",
            "egress-log.jsonl",
        ] {
            assert!(
                names.contains(&expected),
                "{expected} missing from {names:?}"
            );
        }
        assert!(
            names
                .iter()
                .all(|n| !n.contains("chats") && !n.contains("events."))
        );
        for (name, bytes) in &entries {
            let text = String::from_utf8_lossy(bytes);
            for canary in [
                api_key,
                token.expose(),
                mcp_secret,
                "CANARY_BEARER_99",
                "sk-CANARYOPENAIKEY12345",
                "CANARY_ARG_SECRET_42",
                "CANARY CHAT TEXT",
            ] {
                assert!(!text.contains(canary), "{canary} found in {name}");
            }
        }
        let log = &entries
            .iter()
            .find(|(n, _)| n == "logs/ti-agent.log")
            .unwrap()
            .1;
        assert!(String::from_utf8_lossy(log).contains("[redacted]"));
        core.quit();
    }

    /// Minor 1: only the app's own log names, and never a hard link.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_export_takes_only_the_apps_logs_and_no_hard_links() {
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let (core, _rx) = crate::app::tests::core_with(
            dir.path(),
            Arc::new(crate::transport::NoUpstream),
            Arc::new(crate::keychain::MemoryStore::default()),
        )
        .await;
        let logs = core.paths().logs().to_path_buf();
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join("core.log"), "core line").unwrap();
        std::fs::write(dir.path().join("private.txt"), "HARDLINK CANARY").unwrap();
        std::fs::hard_link(dir.path().join("private.txt"), logs.join("ti-agent.log")).unwrap();
        std::fs::write(logs.join("notes.txt"), "STRAY CANARY").unwrap();
        let entries = core.diagnostics_entries();
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"logs/core.log"));
        assert!(
            !names.contains(&"logs/ti-agent.log"),
            "a hard link was exported"
        );
        assert!(
            !names.contains(&"logs/notes.txt"),
            "a stray file was exported"
        );
        for (_, bytes) in &entries {
            let text = String::from_utf8_lossy(bytes);
            assert!(!text.contains("CANARY"));
        }
        core.quit();
    }

    /// Minor 2: the redaction patterns the audit listed, and the home path.
    #[test]
    fn redaction_covers_the_audit_patterns_and_the_home_path() {
        let r = Redactor::with_home(&[], Some(Path::new("/Users/alex")));
        let text = "\
proxy http://ti:cred-77aa@127.0.0.1:9000 and https://user:pw@example.com/x
run --password hunter22 and --token abcdef123
cfg password=pw2 Token(\"tok-quoted-123\")
slack xoxb-1234567890-abcdefghij xoxp-1234567890-abcdefghij
gh ghp_abcdefghijklmnopqrstuvwxyz0123 github_pat_11ABCDEFG0123456789_abc
aws AKIAABCDEFGHIJKLMNOP
openai sk-ABCDEFGHIJKLMNOPQRST
auth Bearer eyJzzz.yyy
home /Users/alex/Projects/acme/notes.md";
        let out = r.redact(text);
        for leaked in [
            "cred-77aa",
            "user:pw",
            "hunter22",
            "abcdef123",
            "=pw2",
            "tok-quoted-123",
            "xoxb-1234",
            "xoxp-1234",
            "ghp_abcdef",
            "github_pat_11",
            "AKIAABCD",
            "sk-ABCDEF",
            "eyJzzz",
            "/Users/alex",
        ] {
            assert!(!out.contains(leaked), "{leaked} leaked:\n{out}");
        }
        assert!(out.contains("@127.0.0.1:9000"));
        assert!(out.contains("~/Projects/acme/notes.md"));
    }
}
