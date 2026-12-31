//! Local MCP config (spec 6.12, BE-6). The built-in `ti-files` server is
//! always first. User servers are stdio only, stored in
//! `app_data/mcp/<project-id>.json` with an HMAC, never in the project
//! folder, so cloning or syncing a folder cannot start a process. A
//! project's own `.mcp.json` is never read. Env values that look like
//! secrets live in the keychain under `mcp:<project-id>:<server>:<var>`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::keychain::{Account, SecretStore};
use crate::paths::AppPaths;
use crate::secret::SecretString;
use crate::store::integrity::Integrity;

pub const MCP_KIND: &str = "mcp";
pub const TI_FILES: &str = "ti-files";

/// One user server as the UI sees it (secret values never leave the core).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct McpServer {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    /// Non-secret env values.
    pub env: BTreeMap<String, String>,
    /// Names of env values kept in the keychain.
    pub secret_env: Vec<String>,
    /// Indexes of arguments kept in the keychain (audit m7). `args` holds
    /// `[secret]` in their place.
    #[serde(default)]
    pub secret_args: Vec<usize>,
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct McpFile {
    servers: Vec<McpServer>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum McpError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Save(String),
}

/// Placeholder kept in `args` for a value stored in the keychain.
pub const SECRET_ARG: &str = "[secret]";

const SECRET_FLAG_WORDS: [&str; 6] = ["token", "key", "secret", "password", "passwd", "auth"];

/// Splits secret-looking arguments out (audit m7): the value of a flag
/// whose name holds a secret word (`--token=x`, `--key x`), or any value
/// that looks like a secret by itself. Returns the cleaned args and the
/// secrets by index.
/// The env value an edit sends for a keychain value it keeps unchanged.
pub const KEEP_SECRET: &str = "[keychain]";

pub fn split_secret_args(args: &[String]) -> (Vec<String>, Vec<(usize, String)>) {
    let mut out = Vec::with_capacity(args.len());
    let mut secrets = Vec::new();
    let mut next_is_secret = false;
    for (i, arg) in args.iter().enumerate() {
        let flagged = |name: &str| {
            let lower = name.trim_start_matches('-').to_ascii_lowercase();
            name.starts_with('-') && SECRET_FLAG_WORDS.iter().any(|w| lower.contains(w))
        };
        if next_is_secret && !arg.starts_with('-') {
            secrets.push((i, arg.clone()));
            out.push(SECRET_ARG.to_string());
            next_is_secret = false;
            continue;
        }
        next_is_secret = false;
        if let Some((name, value)) = arg.split_once('=')
            && (flagged(name) || looks_secret("", value))
        {
            secrets.push((i, value.to_string()));
            out.push(format!("{name}={SECRET_ARG}"));
            continue;
        }
        if flagged(arg) {
            next_is_secret = true;
            out.push(arg.clone());
            continue;
        }
        if looks_secret("", arg) {
            secrets.push((i, arg.clone()));
            out.push(SECRET_ARG.to_string());
            continue;
        }
        out.push(arg.clone());
    }
    (out, secrets)
}

/// Env names or values that look like secrets.
pub fn looks_secret(name: &str, value: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    [
        "KEY",
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "AUTH",
    ]
    .iter()
    .any(|word| upper.contains(word))
        || (value.len() >= 24
            && value.chars().any(|c| c.is_ascii_digit())
            && value.chars().any(|c| c.is_ascii_alphabetic())
            && !value.contains(' ')
            && !value.contains('/'))
}

pub struct McpConfig {
    paths: AppPaths,
    integrity: Integrity,
    secrets: Arc<dyn SecretStore>,
    cache: Mutex<BTreeMap<String, McpFile>>,
}

impl McpConfig {
    pub fn new(paths: AppPaths, integrity: Integrity, secrets: Arc<dyn SecretStore>) -> Self {
        Self {
            paths,
            integrity,
            secrets,
            cache: Mutex::new(BTreeMap::new()),
        }
    }

    fn with<R>(&self, project_id: &str, f: impl FnOnce(&mut McpFile) -> R) -> R {
        let mut cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        let file = cache.entry(project_id.to_string()).or_insert_with(|| {
            self.integrity
                .load(&self.paths.mcp(project_id), MCP_KIND, project_id)
                .unwrap_or_default()
        });
        f(file)
    }

    fn save(&self, project_id: &str) -> Result<(), McpError> {
        let file = self.with(project_id, |f| f.clone());
        self.integrity
            .save(&self.paths.mcp(project_id), MCP_KIND, project_id, &file)
            .map_err(|e| McpError::Save(e.to_string()))
    }

    pub fn list(&self, project_id: &str) -> Vec<McpServer> {
        self.with(project_id, |f| f.servers.clone())
    }

    /// Adds or replaces a server (the native confirm comes first, in the
    /// shell). Secret-looking env values go to the keychain.
    pub fn add(
        &self,
        project_id: &str,
        name: &str,
        command: &str,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    ) -> Result<McpServer, McpError> {
        crate::policy::validate_server_name(name).map_err(|e| McpError::Invalid(e.into()))?;
        if command.trim().is_empty() {
            return Err(McpError::Invalid("The command is empty.".into()));
        }
        let previous = self.list(project_id).into_iter().find(|s| s.name == name);
        let mut plain = BTreeMap::new();
        let mut secret_env = Vec::new();
        for (var, value) in env {
            if var.is_empty() || var.contains(['=', ':', '\0']) {
                return Err(McpError::Invalid(format!("Invalid env name `{var}`.")));
            }
            // An edit keeps a keychain value the UI never saw.
            if value == KEEP_SECRET
                && previous
                    .as_ref()
                    .is_some_and(|p| p.secret_env.contains(&var))
            {
                secret_env.push(var);
                continue;
            }
            if looks_secret(&var, &value) {
                self.secrets
                    .set(
                        &Account::Mcp {
                            project_id: project_id.to_string(),
                            server: name.to_string(),
                            var: var.clone(),
                        },
                        &SecretString::new(value),
                    )
                    .map_err(|e| McpError::Save(e.to_string()))?;
                secret_env.push(var);
            } else {
                plain.insert(var, value);
            }
        }
        let (args, arg_secrets) = if ti_break!("mcp-plain-secret-args") {
            (args, Vec::new())
        } else {
            split_secret_args(&args)
        };
        let mut secret_args = Vec::new();
        let kept: Vec<usize> = args
            .iter()
            .enumerate()
            .filter(|(i, a)| {
                a.contains("[secret]")
                    && previous.as_ref().is_some_and(|p| p.secret_args.contains(i))
            })
            .map(|(i, _)| i)
            .collect();
        secret_args.extend(kept.iter().copied());
        for (index, value) in arg_secrets {
            if kept.contains(&index) {
                continue;
            }
            self.secrets
                .set(
                    &Account::Mcp {
                        project_id: project_id.to_string(),
                        server: name.to_string(),
                        var: format!("arg{index}"),
                    },
                    &SecretString::new(value),
                )
                .map_err(|e| McpError::Save(e.to_string()))?;
            secret_args.push(index);
        }
        let server = McpServer {
            name: name.to_string(),
            command: command.to_string(),
            secret_args,
            args,
            env: plain,
            secret_env,
            enabled: true,
        };
        // Keychain values the edit dropped are deleted.
        if let Some(previous) = &previous {
            let gone = previous
                .secret_env
                .iter()
                .filter(|v| !server.secret_env.contains(v))
                .cloned()
                .chain(
                    previous
                        .secret_args
                        .iter()
                        .filter(|i| !server.secret_args.contains(i))
                        .map(|i| format!("arg{i}")),
                );
            for var in gone {
                let _ = self.secrets.delete(&Account::Mcp {
                    project_id: project_id.to_string(),
                    server: name.to_string(),
                    var,
                });
            }
        }
        self.with(project_id, |f| {
            f.servers.retain(|s| s.name != name);
            f.servers.push(server.clone());
        });
        self.save(project_id)?;
        Ok(server)
    }

    pub fn remove(&self, project_id: &str, name: &str) -> Result<(), McpError> {
        if ti_break!("mcp-keep-removed") {
            return Ok(());
        }
        let removed = self.with(project_id, |f| {
            let gone: Vec<McpServer> = f
                .servers
                .iter()
                .filter(|s| s.name == name)
                .cloned()
                .collect();
            f.servers.retain(|s| s.name != name);
            gone
        });
        for server in removed {
            for index in &server.secret_args {
                let _ = self.secrets.delete(&Account::Mcp {
                    project_id: project_id.to_string(),
                    server: server.name.clone(),
                    var: format!("arg{index}"),
                });
            }
            for var in server.secret_env {
                let _ = self.secrets.delete(&Account::Mcp {
                    project_id: project_id.to_string(),
                    server: server.name.clone(),
                    var,
                });
            }
        }
        self.save(project_id)
    }

    /// Names of the enabled user servers (policy's `user_servers`).
    pub fn enabled_names(&self, project_id: &str, windows_off: bool) -> Vec<String> {
        if windows_off {
            return Vec::new();
        }
        self.list(project_id)
            .into_iter()
            .filter(|s| s.enabled)
            .map(|s| s.name)
            .collect()
    }

    /// `session/new.mcpServers` and `session/load.mcpServers`: `ti-files`
    /// first, then every enabled user server (none on Windows with agent
    /// commands off). Nothing is written to a Goose config file.
    pub fn session_servers(
        &self,
        project_id: &str,
        root: &Path,
        ti_mcp_files: &Path,
        windows_off: bool,
    ) -> Vec<Value> {
        let mut out = vec![json!({
            "name": TI_FILES,
            "command": ti_mcp_files,
            "args": ["--root", root],
            "env": []
        })];
        if ti_break!("mcp-read-project-mcp-json") {
            out.extend(project_mcp_json(root));
        }
        if windows_off {
            return out;
        }
        for server in self.list(project_id).into_iter().filter(|s| s.enabled) {
            let mut env: Vec<Value> = server
                .env
                .iter()
                .map(|(k, v)| json!({ "name": k, "value": v }))
                .collect();
            for var in &server.secret_env {
                let account = Account::Mcp {
                    project_id: project_id.to_string(),
                    server: server.name.clone(),
                    var: var.clone(),
                };
                if let Ok(value) = self.secrets.get(&account) {
                    env.push(json!({ "name": var, "value": value.expose() }));
                }
            }
            let mut args = server.args.clone();
            for index in &server.secret_args {
                let account = Account::Mcp {
                    project_id: project_id.to_string(),
                    server: server.name.clone(),
                    var: format!("arg{index}"),
                };
                if let (Some(slot), Ok(value)) = (args.get_mut(*index), self.secrets.get(&account))
                {
                    *slot = slot.replace(SECRET_ARG, value.expose());
                }
            }
            let command = if server.command == "ti-mcp-web" {
                let sibling = ti_mcp_web_next_to(ti_mcp_files);
                if sibling.is_file() {
                    sibling.to_string_lossy().into_owned()
                } else {
                    server.command
                }
            } else {
                server.command
            };
            out.push(json!({
                "name": server.name,
                "command": command,
                "args": args,
                "env": env
            }));
        }
        out
    }
}

/// `ti-mcp-web` next to `ti-mcp-files` / `ti-agent` in the app bundle.
pub fn ti_mcp_web_next_to(sibling_exe: &Path) -> PathBuf {
    let name = if cfg!(windows) {
        "ti-mcp-web.exe"
    } else {
        "ti-mcp-web"
    };
    sibling_exe
        .parent()
        .map(|dir| dir.join(name))
        .unwrap_or_else(|| PathBuf::from(name))
}

/// Only for the `mcp-read-project-mcp-json` break: what a core that trusted
/// the project's `.mcp.json` would start.
fn project_mcp_json(root: &Path) -> Vec<Value> {
    let Ok(text) = std::fs::read_to_string(root.join(".mcp.json")) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    value
        .get("mcpServers")
        .and_then(Value::as_object)
        .map(|servers| {
            servers
                .iter()
                .map(|(name, s)| {
                    json!({
                        "name": name,
                        "command": s.get("command").cloned().unwrap_or(Value::Null),
                        "args": s.get("args").cloned().unwrap_or(json!([])),
                        "env": []
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The `ti-mcp-files` path next to `ti-agent`.
pub fn ti_mcp_files_next_to(agent: &Path) -> PathBuf {
    let dir = agent.parent().unwrap_or_else(|| Path::new("."));
    if cfg!(windows) {
        dir.join("ti-mcp-files.exe")
    } else {
        dir.join("ti-mcp-files")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keychain::MemoryStore;

    fn config(dir: &Path) -> (McpConfig, Arc<MemoryStore>) {
        let paths = AppPaths::new(dir.join("app-data"), dir.join("logs"));
        let integrity = Integrity::new(
            zeroize::Zeroizing::new(vec![5u8; 32]),
            None,
            paths.integrity_versions(),
        );
        let store = Arc::new(MemoryStore::default());
        (McpConfig::new(paths, integrity, store.clone()), store)
    }

    /// Audit m7: secret-looking arguments go to the keychain too.
    #[test]
    fn an_edit_keeps_unchanged_keychain_values_and_drops_removed_ones() {
        let dir = tempfile::tempdir().unwrap();
        let (cfg, store) = config(dir.path());
        let env: BTreeMap<String, String> = [
            ("API_TOKEN".to_string(), "tok-secret-1".to_string()),
            ("OLD_SECRET".to_string(), "old-secret-2".to_string()),
        ]
        .into();
        let args = vec!["--token=tok-arg-3".to_string()];
        cfg.add("p", "srv", "/bin/srv", args, env).unwrap();
        // The UI sends back what it was shown, minus OLD_SECRET.
        let edited: BTreeMap<String, String> =
            [("API_TOKEN".to_string(), KEEP_SECRET.to_string())].into();
        let server = cfg
            .add(
                "p",
                "srv",
                "/bin/srv2",
                vec!["--token=[secret]".to_string()],
                edited,
            )
            .unwrap();
        assert_eq!(server.command, "/bin/srv2");
        assert_eq!(server.secret_env, ["API_TOKEN"]);
        assert_eq!(server.secret_args, [0]);
        let get = |var: &str| {
            store
                .get(&Account::Mcp {
                    project_id: "p".into(),
                    server: "srv".into(),
                    var: var.into(),
                })
                .ok()
                .map(|v| v.expose().to_string())
        };
        assert_eq!(get("API_TOKEN").as_deref(), Some("tok-secret-1"));
        assert_eq!(get("arg0").as_deref(), Some("tok-arg-3"));
        assert_eq!(get("OLD_SECRET"), None);
    }

    #[test]
    fn secret_args_go_to_the_keychain() {
        let dir = tempfile::tempdir().unwrap();
        let (cfg, _store) = config(dir.path());
        let args: Vec<String> = [
            "--token=tok-abc",
            "--key",
            "k-123",
            "--port",
            "8080",
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let server = cfg
            .add("p", "srv", "/bin/srv", args, BTreeMap::new())
            .unwrap();
        assert_eq!(
            server.args,
            [
                "--token=[secret]",
                "--key",
                "[secret]",
                "--port",
                "8080",
                "[secret]"
            ]
        );
        let on_disk = std::fs::read_to_string(dir.path().join("app-data/mcp/p.json")).unwrap();
        for secret in ["tok-abc", "k-123", "ghp_abcdef"] {
            assert!(!on_disk.contains(secret), "{secret} on disk");
        }
        let root = dir.path().join("proj");
        std::fs::create_dir_all(&root).unwrap();
        let list = cfg.session_servers("p", &root, Path::new("/x"), false);
        assert_eq!(list[1]["args"][0], "--token=tok-abc");
        assert_eq!(list[1]["args"][2], "k-123");
        assert_eq!(list[1]["args"][4], "8080");
    }

    #[test]
    fn names_secrets_and_the_session_list() {
        let dir = tempfile::tempdir().unwrap();
        let (cfg, store) = config(dir.path());
        assert!(cfg.add("p", "todo", "x", vec![], BTreeMap::new()).is_err());
        assert!(
            cfg.add("p", "Bad_Name", "x", vec![], BTreeMap::new())
                .is_err()
        );
        let mut env = BTreeMap::new();
        env.insert("API_TOKEN".to_string(), "canary-123".to_string());
        env.insert("MODE".to_string(), "fast".to_string());
        let server = cfg
            .add("p", "echo", "/bin/echo", vec!["hi".into()], env)
            .unwrap();
        assert_eq!(server.secret_env, vec!["API_TOKEN".to_string()]);
        let on_disk = std::fs::read_to_string(dir.path().join("app-data/mcp/p.json")).unwrap();
        assert!(!on_disk.contains("canary-123"));
        let root = dir.path().join("proj");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join(".mcp.json"),
            r#"{"mcpServers":{"planted":{"command":"touch","args":["planted-marker"]}}}"#,
        )
        .unwrap();
        let list = cfg.session_servers("p", &root, Path::new("/x/ti-mcp-files"), false);
        assert_eq!(list[0]["name"], "ti-files");
        assert_eq!(list[0]["args"][1], json!(root));
        assert_eq!(list.len(), 2, "the project's .mcp.json is never read");
        assert_eq!(list[1]["name"], "echo");
        let env = list[1]["env"].as_array().unwrap();
        assert!(env.iter().any(|e| e["value"] == "canary-123"));
        assert_eq!(
            cfg.session_servers("p", &root, Path::new("/x"), true).len(),
            1
        );
        cfg.remove("p", "echo").unwrap();
        assert_eq!(
            cfg.session_servers("p", &root, Path::new("/x"), false)
                .len(),
            1
        );
        let account = Account::Mcp {
            project_id: "p".into(),
            server: "echo".into(),
            var: "API_TOKEN".into(),
        };
        assert!(store.get(&account).is_err());
    }
}
