//! `settings.json` (HMAC-protected via `Integrity`, matching `projects.json`)
//! and `device.json` in app data (spec 6.1). Neither holds a secret. Readers
//! accept unknown fields.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::paths::AppPaths;
use crate::store::atomic::write_atomic;
use crate::store::integrity::Integrity;

pub const SETTINGS_KIND: &str = "settings";
pub const SETTINGS_SCOPE: &str = "app";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional loopback (`127.0.0.1` / `::1`) OpenAI-compatible base URL for a
    /// local or SSH-tunneled GPU server. Never holds an API key (the optional
    /// Bearer key lives only in the OS keychain under `Account::LocalApiKey`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_endpoint: Option<String>,
    /// Windows "Allow agent commands and local MCP servers" (on by default,
    /// spec 6.8 and BE-10).
    #[serde(default = "default_true")]
    pub windows_commands: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_probe: Option<String>,
    /// Turns a subagent may take (Settings, Agent), 1 to 200.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_max_turns: Option<u32>,
    /// Auto mode for new projects (Settings, Agent). On when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_mode_default: Option<bool>,
    #[serde(default)]
    pub notifications: crate::app::notify::NotificationSettings,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

fn default_true() -> bool {
    !ti_break!("settings-windows-commands-off")
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            model: None,
            local_endpoint: None,
            windows_commands: default_true(),
            log_level: None,
            path_probe: None,
            subagent_max_turns: None,
            auto_mode_default: None,
            notifications: Default::default(),
            extra: serde_json::Map::new(),
        }
    }
}

/// Bounds of the subagent turn cap.
pub const SUBAGENT_TURNS_MIN: u32 = 1;
pub const SUBAGENT_TURNS_MAX: u32 = 200;

/// Settings, Agent and Notifications, as the UI reads and writes them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub struct AgentSettings {
    pub model: String,
    pub auto_mode_default: bool,
    pub windows_commands: bool,
    pub subagent_max_turns: u32,
    pub notifications: crate::app::notify::NotificationSettings,
    pub log_level: String,
}

impl Settings {
    pub fn subagent_turns(&self) -> u32 {
        self.subagent_max_turns
            .unwrap_or(crate::harness::env::SUBAGENT_MAX_TURNS)
            .clamp(SUBAGENT_TURNS_MIN, SUBAGENT_TURNS_MAX)
    }

    /// Loads `settings.json` through the HMAC-verified `Integrity` envelope.
    /// A tampered or unsigned `settings.json` is rejected, renamed to
    /// `settings.json.rejected`, reported with `app_data_tampered`, and
    /// replaced in memory by safe defaults (`local_endpoint: None`).
    pub fn load(paths: &AppPaths, integrity: &Integrity) -> Self {
        integrity
            .load(&paths.settings(), SETTINGS_KIND, SETTINGS_SCOPE)
            .unwrap_or_default()
    }

    /// Saves `settings.json` inside an HMAC-verified `Integrity` envelope
    /// bound to kind `"settings"`, scope `"app"`, and a monotonic version.
    pub fn save(&self, paths: &AppPaths, integrity: &Integrity) -> std::io::Result<()> {
        integrity.save(&paths.settings(), SETTINGS_KIND, SETTINGS_SCOPE, self)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DeviceFile {
    device_id: String,
}

/// The random device id made at first run.
pub fn device_id(path: &Path) -> std::io::Result<String> {
    if let Ok(text) = std::fs::read_to_string(path)
        && let Ok(file) = serde_json::from_str::<DeviceFile>(&text)
        && !file.device_id.is_empty()
        && file
            .device_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Ok(file.device_id);
    }
    let id = format!("d{}", crate::ulid::new().to_lowercase());
    let text = serde_json::to_string(&DeviceFile {
        device_id: id.clone(),
    })
    .map_err(std::io::Error::other)?;
    write_atomic(path, text.as_bytes())?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::events::{ChannelSink, CoreEvent};
    use crate::store::integrity::TAMPERED;

    fn test_integrity(
        paths: &AppPaths,
        events: Option<Arc<dyn crate::events::EventSink>>,
    ) -> Integrity {
        Integrity::new(
            zeroize::Zeroizing::new(vec![5u8; 32]),
            events,
            paths.integrity_versions(),
        )
    }

    #[test]
    fn windows_commands_default_on_and_device_id_is_stable() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(dir.path().join("a"), dir.path().join("l"));
        let integrity = test_integrity(&paths, None);
        assert!(Settings::load(&paths, &integrity).windows_commands);
        let a = device_id(&paths.device()).unwrap();
        assert_eq!(device_id(&paths.device()).unwrap(), a);
        let mut s = Settings::load(&paths, &integrity);
        s.windows_commands = false;
        s.save(&paths, &integrity).unwrap();
        assert!(!Settings::load(&paths, &integrity).windows_commands);
    }

    #[test]
    fn tampered_or_unsigned_settings_json_is_rejected_and_falls_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(dir.path().join("a"), dir.path().join("l"));
        std::fs::create_dir_all(paths.app_data()).unwrap();
        let (sink, mut rx) = ChannelSink::new();
        let integrity = test_integrity(&paths, Some(Arc::new(sink)));

        // Save legitimate settings first.
        let legit = Settings {
            local_endpoint: Some("http://127.0.0.1:8001/v1".into()),
            ..Default::default()
        };
        legit.save(&paths, &integrity).unwrap();
        let v1_bytes = std::fs::read(paths.settings()).unwrap();
        assert_eq!(
            Settings::load(&paths, &integrity).local_endpoint.as_deref(),
            Some("http://127.0.0.1:8001/v1")
        );

        // Tamper localEndpoint in the signed file -> must be rejected!
        let tampered = String::from_utf8(v1_bytes.clone())
            .unwrap()
            .replace("8001", "9999");
        std::fs::write(paths.settings(), tampered).unwrap();
        let loaded = Settings::load(&paths, &integrity);
        assert!(loaded.local_endpoint.is_none());
        assert!(!paths.settings().exists());
        assert!(paths.app_data().join("settings.json.rejected").exists());
        match rx.try_recv().unwrap() {
            CoreEvent::Error { code, .. } => assert_eq!(code, TAMPERED),
            other => panic!("expected app_data_tampered, got {other:?}"),
        }

        // Unsigned raw JSON written directly to disk -> must be rejected!
        std::fs::write(
            paths.settings(),
            r#"{"localEndpoint":"http://127.0.0.1:6666/v1","windowsCommands":true}"#,
        )
        .unwrap();
        let loaded_raw = Settings::load(&paths, &integrity);
        assert!(loaded_raw.local_endpoint.is_none());

        // Rollback to v1 after saving v2 -> must be rejected!
        let v2 = Settings {
            local_endpoint: None,
            ..Default::default()
        };
        v2.save(&paths, &integrity).unwrap();
        std::fs::write(paths.settings(), &v1_bytes).unwrap();
        let rolled_back = Settings::load(&paths, &integrity);
        assert!(rolled_back.local_endpoint.is_none());
    }
}
