//! Updater configuration (spec 6.14). The public key is made offline by the
//! founder (`docs/key-custody.md`), never by this code. Until a real key is
//! committed in `src-tauri/updater/public-key.txt`, the configuration is
//! `NotConfigured`, the shell does not register the updater plugin, and
//! every install is refused.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Spec 6.14's endpoint.
pub const ENDPOINT: &str =
    "https://github.com/Texas-Inference/desktop-releases/releases/latest/download/latest.json";

/// The word the placeholder file carries. A key file holding it is refused.
pub const PLACEHOLDER_MARK: &str = "TI-UPDATER-PUBLIC-KEY-PLACEHOLDER";

/// A configured updater: the endpoint and the key in the form the Tauri
/// updater takes (base64 of the minisign public key file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdaterConfig {
    pub endpoint: String,
    pub pubkey: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotConfigured {
    #[error("no public key is configured")]
    Missing,
    #[error("the public key file still holds the placeholder")]
    Placeholder,
    #[error("the public key is not a minisign public key")]
    Malformed,
    #[error("the endpoint is not an https URL")]
    Endpoint,
}

/// True for the 42 bytes of a minisign Ed25519 public key ("Ed", a key id,
/// and the key).
fn is_minisign_key(bytes: &[u8]) -> bool {
    bytes.len() == 42 && &bytes[..2] == b"Ed"
}

/// The key line of a minisign public key file, decoded.
fn key_line_ok(text: &str) -> bool {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let Some(comment) = lines.next() else {
        return false;
    };
    if !comment.starts_with("untrusted comment:") {
        return false;
    }
    lines
        .next()
        .and_then(|k| STANDARD.decode(k).ok())
        .is_some_and(|b| is_minisign_key(&b))
}

impl UpdaterConfig {
    /// Reads the key file text: `#` lines are comments. The rest is either
    /// the base64 blob `tauri signer generate` writes to its `.pub` file,
    /// or the two-line minisign public key itself.
    pub fn parse(endpoint: &str, key_file: &str) -> Result<Self, NotConfigured> {
        if !endpoint.starts_with("https://") {
            return Err(NotConfigured::Endpoint);
        }
        if key_file.contains(PLACEHOLDER_MARK) && !ti_break!("updater-accept-placeholder") {
            return Err(NotConfigured::Placeholder);
        }
        let body: Vec<&str> = key_file
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        if body.is_empty() {
            return Err(NotConfigured::Missing);
        }
        if ti_break!("updater-accept-placeholder") {
            return Ok(Self {
                endpoint: endpoint.to_string(),
                pubkey: body.join(""),
            });
        }
        let pubkey = if body.len() == 1 {
            let blob = body[0];
            let decoded = STANDARD
                .decode(blob)
                .map_err(|_| NotConfigured::Malformed)?;
            let text = String::from_utf8(decoded).map_err(|_| NotConfigured::Malformed)?;
            if !key_line_ok(&text) {
                return Err(NotConfigured::Malformed);
            }
            blob.to_string()
        } else {
            let text = body.join("\n");
            if !key_line_ok(&text) {
                return Err(NotConfigured::Malformed);
            }
            STANDARD.encode(format!("{text}\n"))
        };
        Ok(Self {
            endpoint: endpoint.to_string(),
            pubkey,
        })
    }
}

/// What "Check for updates" shows (spec 6.14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "status",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[ts(export, export_to = "../../../ui/src/core/types.gen.ts")]
pub enum UpdateCheck {
    /// No public key yet: "Updates not configured".
    NotConfigured,
    /// A valid, signed response that names a newer version.
    Available { version: String },
    /// A valid response with no newer version.
    Latest,
    /// Anything else: 404, a network error, a bad signature.
    Failed { reason: String },
}

impl UpdateCheck {
    pub fn message(&self) -> String {
        match self {
            UpdateCheck::NotConfigured => "Updates not configured".into(),
            UpdateCheck::Available { version } => format!("Update available: {version}"),
            UpdateCheck::Latest => "You have the latest version".into(),
            UpdateCheck::Failed { reason } => format!("Could not check for updates: {reason}"),
        }
    }
}

/// Install is refused without a configured key, whatever the caller says.
pub fn may_install(
    config: &Result<UpdaterConfig, NotConfigured>,
) -> Result<&UpdaterConfig, String> {
    config
        .as_ref()
        .map_err(|e| format!("Updates are not configured: {e}."))
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UpdateManifestError {
    #[error("invalid current version '{0}'")]
    InvalidCurrentVersion(String),
    #[error("invalid update version '{0}'")]
    InvalidCandidateVersion(String),
    #[error("update version '{candidate}' is not newer than current version '{current}'")]
    DowngradeOrSame { current: String, candidate: String },
    #[error("update download URL must be a valid https URL without whitespace: '{0}'")]
    InsecureUrl(String),
}

/// Parses a release SemVer version using the same leading-`v` normalization as
/// `tauri-plugin-updater`, refusing empty strings or surrounding whitespace.
pub fn parse_release_version(raw: &str) -> Result<semver::Version, String> {
    if raw.is_empty() || raw.chars().any(char::is_whitespace) {
        return Err(format!("invalid version '{raw}'"));
    }
    let normalized = raw.strip_prefix('v').unwrap_or(raw);
    semver::Version::parse(normalized).map_err(|e| e.to_string())
}

/// Enforces strict SemVer upgrade order (`candidate > current`), rejecting
/// older versions, equal versions, build-metadata-only changes (SemVer 2.0.0
/// §10), prereleases below release, and malformed strings.
pub fn ensure_upgrade(
    current: &str,
    candidate: &str,
) -> Result<semver::Version, UpdateManifestError> {
    let current_ver = parse_release_version(current)
        .map_err(|_| UpdateManifestError::InvalidCurrentVersion(current.to_string()))?;
    let candidate_ver = parse_release_version(candidate)
        .map_err(|_| UpdateManifestError::InvalidCandidateVersion(candidate.to_string()))?;
    // `semver::Version::Ord` compares `.build` metadata, which violates
    // SemVer 2.0.0 §10 precedence rules. Compare with build metadata cleared.
    let mut current_prec = current_ver.clone();
    current_prec.build = semver::BuildMetadata::EMPTY;
    let mut candidate_prec = candidate_ver.clone();
    candidate_prec.build = semver::BuildMetadata::EMPTY;
    if candidate_prec <= current_prec {
        return Err(UpdateManifestError::DowngradeOrSame {
            current: current_ver.to_string(),
            candidate: candidate_ver.to_string(),
        });
    }
    Ok(candidate_ver)
}

/// Validates both strict SemVer upgrade order and HTTPS transport for a release entry.
pub fn validate_release_entry(
    current: &str,
    candidate: &str,
    download_url: &str,
) -> Result<semver::Version, UpdateManifestError> {
    let version = ensure_upgrade(current, candidate)?;
    if !download_url.starts_with("https://")
        || download_url.len() <= "https://".len()
        || download_url.chars().any(char::is_whitespace)
    {
        return Err(UpdateManifestError::InsecureUrl(download_url.to_string()));
    }
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A syntactically valid minisign public key made for this test only
    /// (random bytes, not a key anyone holds).
    fn test_key_text() -> String {
        let mut bytes = b"Ed".to_vec();
        bytes.extend((0u8..40).map(|i| i.wrapping_mul(37)));
        format!(
            "untrusted comment: minisign public key: 0001020304050607\n{}\n",
            STANDARD.encode(bytes)
        )
    }

    /// The placeholder the key file held before the founder's key landed.
    const PLACEHOLDER_FILE: &str =
        "# TI-UPDATER-PUBLIC-KEY-PLACEHOLDER\n#\n# No key has been made yet.\n";

    #[test]
    fn the_committed_key_is_configured() {
        let committed = include_str!("../../../src-tauri/updater/public-key.txt");
        let config = UpdaterConfig::parse(ENDPOINT, committed);
        assert!(config.is_ok(), "{config:?}");
        assert!(may_install(&config).is_ok());
    }

    #[test]
    fn placeholder_empty_and_malformed_keys_are_not_configured() {
        let placeholder = PLACEHOLDER_FILE;
        assert_eq!(
            UpdaterConfig::parse(ENDPOINT, placeholder),
            Err(NotConfigured::Placeholder)
        );
        assert_eq!(
            UpdaterConfig::parse(ENDPOINT, "# comment only\n\n"),
            Err(NotConfigured::Missing)
        );
        assert_eq!(
            UpdaterConfig::parse(ENDPOINT, "not-base64!"),
            Err(NotConfigured::Malformed)
        );
        assert_eq!(
            UpdaterConfig::parse(ENDPOINT, &STANDARD.encode("untrusted comment: x\nAAAA\n")),
            Err(NotConfigured::Malformed)
        );
        assert_eq!(
            UpdaterConfig::parse("http://example.com/latest.json", &test_key_text()),
            Err(NotConfigured::Endpoint)
        );
    }

    #[test]
    fn install_is_refused_without_a_key() {
        let placeholder = PLACEHOLDER_FILE;
        let config = UpdaterConfig::parse(ENDPOINT, placeholder);
        assert!(may_install(&config).is_err());
    }

    #[test]
    fn a_minisign_key_in_either_form_is_configured() {
        let text = test_key_text();
        let raw = UpdaterConfig::parse(ENDPOINT, &text).unwrap();
        let blob = UpdaterConfig::parse(ENDPOINT, &STANDARD.encode(&text)).unwrap();
        assert_eq!(raw.pubkey, blob.pubkey);
        assert!(may_install(&Ok(raw)).is_ok());
    }

    #[test]
    fn status_texts_follow_spec_6_14() {
        assert_eq!(
            UpdateCheck::NotConfigured.message(),
            "Updates not configured"
        );
        assert_eq!(UpdateCheck::Latest.message(), "You have the latest version");
        assert_eq!(
            UpdateCheck::Available {
                version: "0.2.0".into()
            }
            .message(),
            "Update available: 0.2.0"
        );
        assert_eq!(
            UpdateCheck::Failed {
                reason: "404".into()
            }
            .message(),
            "Could not check for updates: 404"
        );
    }

    #[test]
    fn upgrade_validator_rejects_downgrades_equal_prerelease_and_malformed() {
        assert_eq!(
            ensure_upgrade("0.1.5", "0.1.4"),
            Err(UpdateManifestError::DowngradeOrSame {
                current: "0.1.5".into(),
                candidate: "0.1.4".into(),
            })
        );
        assert_eq!(
            ensure_upgrade("0.1.5", "v0.1.4"),
            Err(UpdateManifestError::DowngradeOrSame {
                current: "0.1.5".into(),
                candidate: "0.1.4".into(),
            })
        );
        assert_eq!(
            ensure_upgrade("0.1.5", "0.1.5"),
            Err(UpdateManifestError::DowngradeOrSame {
                current: "0.1.5".into(),
                candidate: "0.1.5".into(),
            })
        );
        assert_eq!(
            ensure_upgrade("0.1.5", "0.1.5-rc.1"),
            Err(UpdateManifestError::DowngradeOrSame {
                current: "0.1.5".into(),
                candidate: "0.1.5-rc.1".into(),
            })
        );
        assert!(matches!(
            ensure_upgrade("0.1.5", "latest"),
            Err(UpdateManifestError::InvalidCandidateVersion(_))
        ));
        assert!(matches!(
            ensure_upgrade("0.1.5", "1.2"),
            Err(UpdateManifestError::InvalidCandidateVersion(_))
        ));
        assert!(matches!(
            ensure_upgrade("0.1.5", ""),
            Err(UpdateManifestError::InvalidCandidateVersion(_))
        ));
        assert!(matches!(
            ensure_upgrade("bad", "0.2.0"),
            Err(UpdateManifestError::InvalidCurrentVersion(_))
        ));
    }

    #[test]
    fn upgrade_validator_accepts_newer_semver_and_requires_https_url() {
        assert_eq!(
            ensure_upgrade("0.1.5", "0.1.6").unwrap().to_string(),
            "0.1.6"
        );
        assert_eq!(
            ensure_upgrade("0.1.5-rc.1", "0.1.5").unwrap().to_string(),
            "0.1.5"
        );
        assert_eq!(
            validate_release_entry(
                "0.1.5",
                "0.2.0",
                "https://github.com/Texas-Inference/desktop-releases/releases/download/v0.2.0/TexasInference_0.2.0_universal.app.tar.gz",
            )
            .unwrap()
            .to_string(),
            "0.2.0"
        );
        assert!(matches!(
            validate_release_entry(
                "0.1.5",
                "0.2.0",
                "http://github.com/Texas-Inference/desktop-releases/releases/download/v0.2.0/app.tar.gz",
            ),
            Err(UpdateManifestError::InsecureUrl(_))
        ));
        assert!(matches!(
            validate_release_entry("0.1.5", "0.2.0", "https://example.com/bad url"),
            Err(UpdateManifestError::InsecureUrl(_))
        ));
    }

    #[test]
    fn upgrade_validator_ignores_build_metadata_and_rejects_u64_overflow() {
        assert_eq!(
            ensure_upgrade("0.1.5", "0.1.5+build.9"),
            Err(UpdateManifestError::DowngradeOrSame {
                current: "0.1.5".into(),
                candidate: "0.1.5+build.9".into(),
            })
        );
        assert_eq!(
            ensure_upgrade("0.1.5+build.1", "0.1.5+build.9"),
            Err(UpdateManifestError::DowngradeOrSame {
                current: "0.1.5+build.1".into(),
                candidate: "0.1.5+build.9".into(),
            })
        );
        assert_eq!(
            ensure_upgrade("0.1.5+build.9", "0.1.6+build.1")
                .unwrap()
                .to_string(),
            "0.1.6+build.1"
        );
        assert!(matches!(
            ensure_upgrade("0.1.5", "9999999999999999999999999999.0.0"),
            Err(UpdateManifestError::InvalidCandidateVersion(_))
        ));
    }
}
