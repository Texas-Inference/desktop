//! 5-minute single-use pairing codes, 5-failure/15-minute brute-force lockout,
//! and HMAC-SHA256 persisted paired clients for `ti-daemon` (RFC-1 Section 8.3, L6).

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use ti_core::store::integrity::{Integrity, StrictLoadError};

/// Pairing codes expire 5 minutes after issuance.
pub const PAIRING_TTL_MS: u64 = 5 * 60 * 1000;
/// Maximum failed pairing attempts before brute-force lockout triggers.
pub const MAX_FAILED_ATTEMPTS: usize = 5;
/// Sliding window duration for brute-force lockout (15 minutes).
pub const LOCKOUT_WINDOW_MS: u64 = 15 * 60 * 1000;
/// Maximum number of pending pairing codes kept on disk.
pub const MAX_PENDING_CODES: usize = 16;
/// Maximum number of paired clients kept on disk.
pub const MAX_PAIRED_CLIENTS: usize = 64;

const PAIRING_KIND: &str = "daemon-pairing";
const PAIRING_SCOPE: &str = "app";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingError {
    LockedOut { retry_after_ms: u64 },
    InvalidOrExpiredCode,
    InvalidClientName(String),
    Tampered(String),
    Io(String),
}

impl std::fmt::Display for PairingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LockedOut { retry_after_ms } => {
                write!(
                    f,
                    "Pairing locked out after too many failed attempts. Retry in {}s.",
                    retry_after_ms.div_ceil(1000)
                )
            }
            Self::InvalidOrExpiredCode => write!(f, "Invalid or expired pairing code."),
            Self::InvalidClientName(msg) => write!(f, "{msg}"),
            Self::Tampered(msg) => write!(f, "app_data_tampered: {msg}"),
            Self::Io(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for PairingError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPairingCode {
    pub code_sha256: String,
    pub client_hint: String,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedClient {
    pub client_id: String,
    pub client_name: String,
    pub token_sha256: String,
    pub paired_at_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairingFile {
    pending_codes: Vec<PendingPairingCode>,
    clients: Vec<PairedClient>,
    failed_attempts_ms: Vec<u64>,
}

/// Issued single-use pairing code returned to the local operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedPairingCode {
    pub code: String,
    pub expires_at_ms: u64,
}

/// Thread-safe, HMAC-SHA256 integrity-backed pairing and bearer-token store.
pub struct PairingStore {
    path: PathBuf,
    integrity: Integrity,
    lock: Mutex<()>,
}

impl PairingStore {
    pub fn new(path: PathBuf, integrity: Integrity) -> Self {
        Self {
            path,
            integrity,
            lock: Mutex::new(()),
        }
    }

    fn load_locked(&self) -> Result<PairingFile, PairingError> {
        match self
            .integrity
            .load_strict::<PairingFile>(&self.path, PAIRING_KIND, PAIRING_SCOPE)
        {
            Ok(Some(file)) => Ok(file),
            Ok(None) => Ok(PairingFile::default()),
            Err(StrictLoadError::Tampered(msg)) => Err(PairingError::Tampered(msg)),
            Err(StrictLoadError::Io(msg)) => Err(PairingError::Io(msg)),
        }
    }

    fn save_locked(&self, file: &PairingFile) -> Result<(), PairingError> {
        self.integrity
            .save(&self.path, PAIRING_KIND, PAIRING_SCOPE, file)
            .map_err(|e| PairingError::Io(e.to_string()))
    }

    /// Generates a new 5-minute single-use pairing code, persisting only its SHA-256 hash.
    pub fn create_code(
        &self,
        client_hint: &str,
        now_ms: u64,
    ) -> Result<IssuedPairingCode, PairingError> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut file = self.load_locked()?;
        file.pending_codes.retain(|c| c.expires_at_ms > now_ms);
        while file.pending_codes.len() >= MAX_PENDING_CODES {
            file.pending_codes.remove(0);
        }

        let code = random_hex(16)?;
        let expires_at_ms = now_ms.saturating_add(PAIRING_TTL_MS);
        file.pending_codes.push(PendingPairingCode {
            code_sha256: sha256_hex(code.as_bytes()),
            client_hint: sanitize_label(client_hint, "client"),
            created_at_ms: now_ms,
            expires_at_ms,
        });
        self.save_locked(&file)?;
        Ok(IssuedPairingCode {
            code,
            expires_at_ms,
        })
    }

    /// Redeems a single-use pairing code within 5 minutes, returning the paired client
    /// record and its newly minted bearer token (never stored in plaintext on disk).
    /// Enforces brute-force lockout after 5 failed attempts within 15 minutes.
    pub fn approve_code(
        &self,
        raw_code: &str,
        client_name: &str,
        now_ms: u64,
    ) -> Result<(PairedClient, String), PairingError> {
        let clean_name = sanitize_label(client_name, "");
        if clean_name.is_empty() {
            return Err(PairingError::InvalidClientName(
                "Client name must be non-empty.".into(),
            ));
        }

        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut file = self.load_locked()?;

        // Prune attempts older than 15 minutes.
        let cutoff = now_ms.saturating_sub(LOCKOUT_WINDOW_MS);
        file.failed_attempts_ms.retain(|&ts| ts > cutoff);

        if file.failed_attempts_ms.len() >= MAX_FAILED_ATTEMPTS {
            let oldest = file.failed_attempts_ms.first().copied().unwrap_or(now_ms);
            let retry_after_ms = oldest
                .saturating_add(LOCKOUT_WINDOW_MS)
                .saturating_sub(now_ms);
            return Err(PairingError::LockedOut { retry_after_ms });
        }

        // Prune expired pairing codes.
        file.pending_codes.retain(|c| c.expires_at_ms > now_ms);

        let candidate_hash = sha256_hex(raw_code.trim().as_bytes());
        let mut matched_idx = None;
        for (i, pending) in file.pending_codes.iter().enumerate() {
            if constant_time_eq_str(&pending.code_sha256, &candidate_hash) {
                matched_idx = Some(i);
            }
        }

        let Some(idx) = matched_idx else {
            file.failed_attempts_ms.push(now_ms);
            self.save_locked(&file)?;
            return Err(PairingError::InvalidOrExpiredCode);
        };

        // Single-use: consume the pairing code immediately.
        file.pending_codes.remove(idx);

        // Enforce client cap by evicting oldest if needed.
        while file.clients.len() >= MAX_PAIRED_CLIENTS {
            file.clients.remove(0);
        }

        let raw_token = format!("tid_{}", random_hex(32)?);
        let client_id = format!("cli-{}", random_hex(8)?);
        let client = PairedClient {
            client_id,
            client_name: clean_name,
            token_sha256: sha256_hex(raw_token.as_bytes()),
            paired_at_ms: now_ms,
        };
        file.clients.push(client.clone());
        self.save_locked(&file)?;
        Ok((client, raw_token))
    }

    /// Verifies a raw bearer token in constant time against persisted SHA-256 digests.
    /// Returns `Ok(Some(client_id))` on match, `Ok(None)` on mismatch, or `Err(Tampered)`
    /// if the pairing file failed integrity verification.
    pub fn verify_bearer(&self, raw_token: &str) -> Result<Option<String>, PairingError> {
        let token = raw_token.trim();
        if token.is_empty() {
            return Ok(None);
        }
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let file = self.load_locked()?;
        let candidate_hash = sha256_hex(token.as_bytes());
        let mut matched: Option<String> = None;
        for client in &file.clients {
            if constant_time_eq_str(&client.token_sha256, &candidate_hash) {
                matched = Some(client.client_id.clone());
            }
        }
        Ok(matched)
    }

    /// Lists currently paired clients (metadata + token hashes only, never raw tokens).
    pub fn list_clients(&self) -> Result<Vec<PairedClient>, PairingError> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        Ok(self.load_locked()?.clients)
    }

    /// Resets brute-force lockout counters (only for local operator CLI if needed).
    pub fn lockout_remaining_ms(&self, now_ms: u64) -> Result<u64, PairingError> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let file = self.load_locked()?;
        let cutoff = now_ms.saturating_sub(LOCKOUT_WINDOW_MS);
        let active: Vec<u64> = file
            .failed_attempts_ms
            .into_iter()
            .filter(|&ts| ts > cutoff)
            .collect();
        if active.len() >= MAX_FAILED_ATTEMPTS {
            let oldest = active[0];
            Ok(oldest
                .saturating_add(LOCKOUT_WINDOW_MS)
                .saturating_sub(now_ms))
        } else {
            Ok(0)
        }
    }
}

pub fn constant_time_eq_str(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    bool::from(ab.ct_eq(bb))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn random_hex(num_bytes: usize) -> Result<String, PairingError> {
    let mut buf = vec![0u8; num_bytes];
    getrandom::fill(&mut buf).map_err(|e| PairingError::Io(e.to_string()))?;
    let mut out = String::with_capacity(num_bytes * 2);
    for b in buf {
        out.push_str(&format!("{b:02x}"));
    }
    Ok(out)
}

fn sanitize_label(raw: &str, fallback: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect::<String>()
        .trim()
        .to_string();
    if clean.is_empty() {
        fallback.to_string()
    } else {
        clean
    }
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_pairing(dir: &std::path::Path) -> PairingStore {
        let key = zeroize::Zeroizing::new(vec![9u8; 32]);
        let integrity = Integrity::new(key, None, dir.join("integrity.json"));
        PairingStore::new(dir.join("pairing.json"), integrity)
    }

    #[test]
    fn single_use_5_minute_pairing_and_constant_time_bearer() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_pairing(dir.path());
        let t0 = 1_700_000_000_000;

        let issued = store.create_code("iphone", t0).unwrap();
        assert_eq!(issued.expires_at_ms, t0 + PAIRING_TTL_MS);

        // Valid within 5 minutes -> succeeds and issues bearer token.
        let (client, token) = store
            .approve_code(&issued.code, "Mobile Client", t0 + PAIRING_TTL_MS - 1)
            .unwrap();
        assert!(token.starts_with("tid_"));
        assert_eq!(
            store.verify_bearer(&token).unwrap().as_deref(),
            Some(client.client_id.as_str())
        );
        assert_eq!(store.verify_bearer("tid_wrong").unwrap(), None);

        // Single-use: replaying the same code MUST fail.
        assert_eq!(
            store
                .approve_code(&issued.code, "Replay", t0 + PAIRING_TTL_MS - 1)
                .unwrap_err(),
            PairingError::InvalidOrExpiredCode
        );

        // Expired code (at t0 + 5 minutes) MUST fail.
        let expired = store.create_code("laptop", t0).unwrap();
        assert_eq!(
            store
                .approve_code(&expired.code, "Laptop", t0 + PAIRING_TTL_MS)
                .unwrap_err(),
            PairingError::InvalidOrExpiredCode
        );
    }

    #[test]
    fn brute_force_lockout_triggers_after_5_failures_for_15_minutes() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_pairing(dir.path());
        let t0 = 1_700_000_000_000;

        let valid = store.create_code("cli", t0).unwrap();
        for i in 0..MAX_FAILED_ATTEMPTS {
            let err = store
                .approve_code("bad-code", "attacker", t0 + (i as u64) * 1000)
                .unwrap_err();
            assert_eq!(err, PairingError::InvalidOrExpiredCode);
        }

        // 6th attempt even with a VALID code MUST be locked out!
        let locked = store
            .approve_code(&valid.code, "legit", t0 + 10_000)
            .unwrap_err();
        assert!(matches!(locked, PairingError::LockedOut { .. }));

        // After 15-minute window expires, a fresh code succeeds.
        let after_lockout = t0 + LOCKOUT_WINDOW_MS + 10_000;
        let fresh = store.create_code("cli", after_lockout).unwrap();
        let (_client, token) = store
            .approve_code(&fresh.code, "legit", after_lockout + 1000)
            .unwrap();
        assert!(store.verify_bearer(&token).unwrap().is_some());
    }
}
