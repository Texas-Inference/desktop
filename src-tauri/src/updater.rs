//! The updater (spec 6.14). The endpoint comes from `tauri.conf.json`
//! (`plugins.updater.endpoints`) and the public key from
//! `updater/public-key.txt`, both read at build time. That file holds a
//! placeholder until the founder adds the real key made offline
//! (`updater/README.md`). Without a real key the plugin is never
//! registered, "Check for updates" says "Updates not configured", and an
//! install is refused.

use tauri::{AppHandle, Runtime};
use tauri_plugin_updater::UpdaterExt;
use ti_core::app::{CommandError, CommandResult, Core};
use ti_core::updater::{NotConfigured, UpdateCheck, UpdaterConfig, may_install};

/// The public key file (a placeholder until the founder adds the key).
pub const KEY_FILE: &str = include_str!("../updater/public-key.txt");
const CONF: &str = include_str!("../tauri.conf.json");

/// The first endpoint in `tauri.conf.json`.
pub fn endpoint() -> String {
    serde_json::from_str::<serde_json::Value>(CONF)
        .ok()
        .and_then(|c| {
            c.pointer("/plugins/updater/endpoints/0")
                .and_then(|e| e.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default()
}

pub fn config() -> Result<UpdaterConfig, NotConfigured> {
    UpdaterConfig::parse(&endpoint(), KEY_FILE)
}

/// The plugin, only when a real key is configured.
pub fn plugin<R: Runtime>() -> Option<tauri::plugin::TauriPlugin<R, tauri_plugin_updater::Config>> {
    config().ok().map(|c| {
        tauri_plugin_updater::Builder::new()
            .pubkey(c.pubkey)
            .build()
    })
}

fn updater<R: Runtime>(
    app: &AppHandle<R>,
    config: &UpdaterConfig,
) -> Result<tauri_plugin_updater::Updater, String> {
    let url = tauri::Url::parse(&config.endpoint).map_err(|e| e.to_string())?;
    app.updater_builder()
        .pubkey(config.pubkey.clone())
        .endpoints(vec![url])
        .map_err(|e| e.to_string())?
        .build()
        .map_err(|e| e.to_string())
}

/// An update whose package was downloaded and whose signature verified
/// (audit minors 7 and 8). Install uses exactly these bytes.
struct Verified {
    update: tauri_plugin_updater::Update,
    bytes: Vec<u8>,
}

static VERIFIED: std::sync::Mutex<Option<Verified>> = std::sync::Mutex::new(None);

/// The version of the verified update, if one is ready.
pub fn verified_version() -> Option<String> {
    VERIFIED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .map(|v| v.update.version.clone())
}

/// What install may do: refused without a key, refused until an update was
/// downloaded and verified, else the version it installs.
pub fn install_plan(
    config: &Result<UpdaterConfig, NotConfigured>,
    verified: Option<String>,
) -> Result<String, String> {
    may_install(config)?;
    verified.ok_or_else(|| "Check for updates first. Only a verified update installs.".to_string())
}

/// Verifies that the currently staged verified update matches the exact version
/// confirmed by the user, eliminating the confirm-to-install TOCTOU race.
pub fn verify_expected_version(
    verified: Option<&str>,
    expected_version: &str,
) -> Result<(), String> {
    let actual = verified
        .ok_or_else(|| "Check for updates first. Only a verified update installs.".to_string())?;
    if actual != expected_version {
        return Err(format!(
            "The verified update changed from {expected_version} to {actual}. Check for updates and confirm again."
        ));
    }
    Ok(())
}

/// Validates an announced update's SemVer precedence and HTTPS transport.
pub fn validate_update_entry(
    current_version: &str,
    version: &str,
    download_url: &str,
) -> Result<(), String> {
    ti_core::updater::validate_release_entry(current_version, version, download_url)
        .map(|_| ())
        .map_err(|e| format!("invalid update entry: {e}"))
}

/// "Check for updates": the package is downloaded and its signature
/// verified before anything says "Update available". Only a valid answer
/// with no newer version is "latest".
pub async fn check<R: Runtime>(app: &AppHandle<R>) -> UpdateCheck {
    let Ok(config) = config() else {
        return UpdateCheck::NotConfigured;
    };
    let updater = match updater(app, &config) {
        Ok(u) => u,
        Err(reason) => return UpdateCheck::Failed { reason },
    };
    match updater.check().await {
        Ok(Some(update)) => {
            if let Err(reason) = validate_update_entry(
                &update.current_version,
                &update.version,
                update.download_url.as_str(),
            ) {
                return UpdateCheck::Failed { reason };
            }
            match update.download(|_, _| {}, || {}).await {
                Ok(bytes) => {
                    let version = update.version.clone();
                    *VERIFIED.lock().unwrap_or_else(|p| p.into_inner()) =
                        Some(Verified { update, bytes });
                    UpdateCheck::Available { version }
                }
                Err(e) => UpdateCheck::Failed {
                    reason: format!("the update did not verify: {e}"),
                },
            }
        }
        Ok(None) => UpdateCheck::Latest,
        Err(e) => UpdateCheck::Failed {
            reason: e.to_string(),
        },
    }
}

/// Install: refused without a key, a verified update, or a match against the
/// exact `expected_version` approved in the native confirm dialog. The verified
/// bytes are already on disk in memory, so a failure before this point
/// leaves the app running. Only then does the core cancel running turns
/// and stop the agent, MCP servers, and terminals, and the installer runs.
pub async fn install<R: Runtime>(
    app: &AppHandle<R>,
    core: Option<Core>,
    expected_version: &str,
) -> CommandResult<()> {
    install_plan(&config(), verified_version())
        .map_err(|m| CommandError::new("update_not_ready", m))?;
    let verified = {
        let mut guard = VERIFIED.lock().unwrap_or_else(|p| p.into_inner());
        verify_expected_version(
            guard.as_ref().map(|v| v.update.version.as_str()),
            expected_version,
        )
        .map_err(|m| CommandError::new("update_version_changed", m))?;
        guard
            .take()
            .ok_or_else(|| CommandError::new("update_not_ready", "Check for updates first."))?
    };
    if let Some(core) = core {
        core.prepare_for_update(std::time::Duration::from_secs(10))
            .await;
    }
    verified
        .update
        .install(&verified.bytes)
        .map_err(|e| CommandError::new("update", e.to_string()))?;
    app.restart();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_endpoint_is_spec_6_14s() {
        assert_eq!(endpoint(), ti_core::updater::ENDPOINT);
    }

    /// The founder's key (6 Dec) is committed: the app is configured and
    /// registers the updater plugin.
    #[test]
    fn the_committed_key_is_configured() {
        assert!(config().is_ok(), "{:?}", config());
        assert!(plugin::<tauri::Wry>().is_some());
        assert!(may_install(&config()).is_ok());
    }

    /// Audit minors 7 and 8: install needs a key and a downloaded,
    /// verified update, and names its version.
    #[test]
    fn install_needs_a_key_and_a_verified_update() {
        let placeholder = "# TI-UPDATER-PUBLIC-KEY-PLACEHOLDER\n";
        let unconfigured = UpdaterConfig::parse(ti_core::updater::ENDPOINT, placeholder);
        assert_eq!(unconfigured, Err(NotConfigured::Placeholder));
        assert!(
            install_plan(&unconfigured, Some("0.2.0".into())).is_err(),
            "no key"
        );
        let key = {
            use base64::Engine;
            let mut bytes = b"Ed".to_vec();
            bytes.extend([7u8; 40]);
            format!(
                "untrusted comment: minisign public key: 01\n{}\n",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            )
        };
        let configured = UpdaterConfig::parse(ti_core::updater::ENDPOINT, &key);
        assert!(configured.is_ok());
        assert!(
            install_plan(&configured, None).is_err(),
            "nothing verified yet"
        );
        assert_eq!(
            install_plan(&configured, Some("0.2.0".into())).unwrap(),
            "0.2.0"
        );
        assert_eq!(verified_version(), None);
    }

    #[test]
    fn verify_expected_version_refuses_toctou_swap_and_missing_update() {
        assert!(verify_expected_version(Some("0.2.0"), "0.2.0").is_ok());
        let swapped = verify_expected_version(Some("0.2.1"), "0.2.0").unwrap_err();
        assert!(swapped.contains("0.2.0"), "{swapped}");
        assert!(swapped.contains("0.2.1"), "{swapped}");
        assert!(verify_expected_version(None, "0.2.0").is_err());
    }

    #[test]
    fn committed_tauri_conf_enforces_signed_non_downgrade_https_updates() {
        let root: serde_json::Value = serde_json::from_str(CONF).expect("valid tauri.conf.json");
        let updater_json = root
            .pointer("/plugins/updater")
            .expect("plugins.updater must exist")
            .clone();
        assert_ne!(
            updater_json
                .get("allowDowngrades")
                .and_then(|v| v.as_bool()),
            Some(true),
            "allowDowngrades must remain disabled"
        );
        assert_eq!(
            updater_json
                .get("requireSignedVersion")
                .and_then(|v| v.as_bool()),
            Some(true),
            "requireSignedVersion must be enabled"
        );

        let cfg = config().expect("committed updater config must be valid");
        assert!(
            cfg.endpoint
                .starts_with("https://github.com/Texas-Inference/desktop-releases/"),
            "unexpected endpoint: {}",
            cfg.endpoint
        );

        let mut parsed_input = updater_json;
        parsed_input.as_object_mut().unwrap().insert(
            "pubkey".into(),
            serde_json::Value::String(cfg.pubkey.clone()),
        );
        let plugin_cfg: tauri_plugin_updater::Config =
            serde_json::from_value(parsed_input).expect("tauri-plugin-updater config must parse");
        assert!(!plugin_cfg.allow_downgrades);
        assert!(plugin_cfg.require_signed_version);

        assert!(!KEY_FILE.contains(ti_core::updater::PLACEHOLDER_MARK));
        let decoded =
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, KEY_FILE.trim())
                .expect("committed key file must be valid base64");
        let key_text = String::from_utf8(decoded).expect("key file must decode to utf8");
        assert!(
            key_text.contains("6893E966CAF2B2E4"),
            "expected Texas Inference key ID 6893E966CAF2B2E4 in {key_text}"
        );
    }

    #[test]
    fn validate_update_entry_rejects_non_https_and_build_only_upgrade() {
        assert!(
            validate_update_entry(
                "0.1.5",
                "0.2.0",
                "https://github.com/Texas-Inference/desktop-releases/releases/download/v0.2.0/app.tar.gz",
            )
            .is_ok()
        );
        assert!(
            validate_update_entry(
                "0.1.5",
                "0.2.0",
                "http://github.com/Texas-Inference/desktop-releases/releases/download/v0.2.0/app.tar.gz",
            )
            .is_err()
        );
        assert!(
            validate_update_entry(
                "0.1.5",
                "0.1.5+build.9",
                "https://github.com/Texas-Inference/desktop-releases/releases/download/v0.1.5/app.tar.gz",
            )
            .is_err()
        );
    }
}
