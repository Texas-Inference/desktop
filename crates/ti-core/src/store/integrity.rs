//! HMAC envelope for app data files (spec 6.1): `projects.json`,
//! `sessions/*.json`, `consent/*.json`, `mcp/*.json`, and `egress.json`
//! each carry an HMAC-SHA256 over their content, keyed by the keychain
//! `integrity-key`. A file whose HMAC does not verify is ignored, renamed to
//! `<name>.rejected`, and reported with `error { code: "app_data_tampered" }`.
//!
//! The MAC covers the file kind, its scope (the project registry id, or
//! `app`), and a version, besides the body. So a file copied to another
//! project or used as another kind fails, and a rolled-back copy fails
//! because its version is below the high-water mark kept in
//! `app_data/integrity.json` (itself under the MAC).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

use crate::events::{CoreEvent, EventSink};
use crate::keychain::{Account, KeychainError, SecretStore};
use crate::secret::SecretString;

pub const TAMPERED: &str = "app_data_tampered";
const VERSIONS_KIND: &str = "integrity-versions";
const VERSIONS_SCOPE: &str = "app";

/// Failure mode returned by [`Integrity::load_strict`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StrictLoadError {
    /// The file failed HMAC verification, high-water mark check, anchor check,
    /// deletion-rollback check, or JSON envelope/body parsing. If present on
    /// disk it was renamed to `<name>.rejected`, and `CoreEvent::Error` with
    /// code `app_data_tampered` was emitted.
    Tampered(String),
    /// An I/O error other than `NotFound` prevented reading the file.
    Io(String),
}

impl std::fmt::Display for StrictLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tampered(msg) => write!(f, "{msg}"),
            Self::Io(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for StrictLoadError {}

/// The on-disk shape: the body as JSON text and the HMAC over the kind,
/// scope, version, and exactly those bytes.
#[derive(Serialize, Deserialize)]
struct Envelope {
    hmac: String,
    kind: String,
    scope: String,
    version: u64,
    body: String,
}

#[derive(Default)]
struct Versions {
    loaded: bool,
    /// True when `integrity.json` existed on disk (or was saved in this process).
    present: bool,
    /// The versions file failed its own check: every bound file is refused.
    poisoned: bool,
    /// Verified SHA-256 hex digest of the last committed `integrity.json`.
    current_digest: Option<String>,
    marks: BTreeMap<String, u64>,
}

/// Reads and writes HMAC-protected JSON files.
#[derive(Clone)]
pub struct Integrity {
    key: Arc<zeroize::Zeroizing<Vec<u8>>>,
    events: Option<Arc<dyn EventSink>>,
    versions_path: PathBuf,
    anchor: Option<Arc<dyn SecretStore>>,
    versions: Arc<Mutex<Versions>>,
    /// Serializes disk + keychain writes so concurrent `save` calls cannot
    /// interleave `integrity.json` with `Account::IntegrityAnchor`.
    write_lock: Arc<Mutex<()>>,
}

fn mark_key(kind: &str, scope: &str) -> String {
    format!("{kind}/{scope}")
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Validates a 1-slot (`"<64-hex>"`) or 2-slot (`"<64-hex>|<64-hex>"`)
/// keychain anchor and compares `disk_digest` in constant time without
/// short-circuiting.
fn anchor_matches(disk_digest: &str, stored_anchor: &str) -> bool {
    if !is_hex64(disk_digest) {
        return false;
    }
    let slots: Vec<&str> = stored_anchor.split('|').collect();
    if !(slots.len() == 1 || slots.len() == 2) {
        return false;
    }
    if !slots.iter().all(|slot| is_hex64(slot)) {
        return false;
    }
    let mut matched = 0u8;
    for slot in slots {
        matched |= u8::from(crate::secret::ct_eq(
            disk_digest.as_bytes(),
            slot.as_bytes(),
        ));
    }
    matched == 1
}

impl Integrity {
    /// `versions_path` is `AppPaths::integrity_versions()`.
    pub fn new(
        key: zeroize::Zeroizing<Vec<u8>>,
        events: Option<Arc<dyn EventSink>>,
        versions_path: PathBuf,
    ) -> Self {
        Self {
            key: Arc::new(key),
            events,
            versions_path,
            anchor: None,
            versions: Arc::new(Mutex::new(Versions::default())),
            write_lock: Arc::new(Mutex::new(())),
        }
    }

    /// Anchors `integrity.json`'s digest in the OS keychain so deleting or
    /// rolling back `integrity.json` alongside a bound file fails closed.
    pub fn with_anchor(mut self, store: Arc<dyn SecretStore>) -> Self {
        self.anchor = Some(store);
        self
    }

    fn mac(&self, kind: &str, scope: &str, version: u64, body: &[u8]) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).expect("HMAC takes any key length");
        if ti_break!("integrity-skip-binding") {
            mac.update(body);
            return mac;
        }
        mac.update(b"ti-integrity-v1\0");
        mac.update(kind.as_bytes());
        mac.update(b"\0");
        mac.update(scope.as_bytes());
        mac.update(b"\0");
        mac.update(version.to_string().as_bytes());
        mac.update(b"\0");
        mac.update(body);
        mac
    }

    fn encode_envelope<T: Serialize>(
        &self,
        kind: &str,
        scope: &str,
        version: u64,
        value: &T,
    ) -> std::io::Result<Vec<u8>> {
        let body = serde_json::to_string(value).map_err(std::io::Error::other)?;
        let hmac = hex(&self
            .mac(kind, scope, version, body.as_bytes())
            .finalize()
            .into_bytes());
        let envelope = Envelope {
            hmac,
            kind: kind.to_string(),
            scope: scope.to_string(),
            version,
            body,
        };
        serde_json::to_vec(&envelope).map_err(std::io::Error::other)
    }

    fn write_envelope<T: Serialize>(
        &self,
        path: &Path,
        kind: &str,
        scope: &str,
        version: u64,
        value: &T,
    ) -> std::io::Result<()> {
        let text = self.encode_envelope(kind, scope, version, value)?;
        super::atomic::write_atomic(path, &text)
    }

    fn read_envelope<T: DeserializeOwned>(
        &self,
        text: &[u8],
        kind: &str,
        scope: &str,
    ) -> Option<(u64, T)> {
        let envelope: Envelope = serde_json::from_slice(text).ok()?;
        if !ti_break!("consent-skip-hmac") {
            let expected = unhex(&envelope.hmac)?;
            self.mac(kind, scope, envelope.version, envelope.body.as_bytes())
                .verify_slice(&expected)
                .ok()?;
        }
        Some((envelope.version, serde_json::from_str(&envelope.body).ok()?))
    }

    fn with_versions<R>(&self, f: impl FnOnce(&mut Versions) -> R) -> R {
        let mut versions = self.versions.lock().unwrap_or_else(|p| p.into_inner());
        if !versions.loaded {
            versions.loaded = true;
            let skip_anchor = ti_break!("integrity-skip-anchor");
            let expected_digest = if skip_anchor {
                None
            } else {
                match self
                    .anchor
                    .as_ref()
                    .map(|s| s.get(&Account::IntegrityAnchor))
                {
                    Some(Ok(secret)) => Some(secret.expose().to_string()),
                    Some(Err(KeychainError::NotFound)) | None => None,
                    Some(Err(_)) => {
                        versions.poisoned = true;
                        None
                    }
                }
            };
            match std::fs::read(&self.versions_path) {
                Ok(text) => {
                    versions.present = true;
                    let disk_digest = sha256_hex(&text);
                    let anchor_ok = expected_digest
                        .as_deref()
                        .is_none_or(|exp| anchor_matches(&disk_digest, exp));
                    if !anchor_ok {
                        versions.poisoned = true;
                        self.reject(&self.versions_path);
                    } else {
                        match self.read_envelope::<BTreeMap<String, u64>>(
                            &text,
                            VERSIONS_KIND,
                            VERSIONS_SCOPE,
                        ) {
                            Some((_, marks)) => {
                                versions.marks = marks;
                                versions.current_digest = Some(disk_digest.clone());
                                // Narrow a two-slot transition anchor back to the
                                // matched digest after recovering from a crash.
                                if let (Some(store), Some(exp)) =
                                    (&self.anchor, expected_digest.as_deref())
                                    && exp.contains('|')
                                {
                                    let _ = store.set(
                                        &Account::IntegrityAnchor,
                                        &SecretString::from(disk_digest),
                                    );
                                }
                            }
                            None => {
                                versions.poisoned = true;
                                self.reject(&self.versions_path);
                            }
                        }
                    }
                }
                Err(_) => {
                    versions.present = false;
                    if expected_digest.is_some() {
                        versions.poisoned = true;
                    }
                }
            }
        }
        f(&mut versions)
    }

    fn rollback_file(path: &Path, prev_bytes: Option<&[u8]>) {
        match prev_bytes {
            Some(old) => {
                let _ = super::atomic::write_atomic(path, old);
            }
            None => {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    fn persist_versions_locked(
        &self,
        candidate_marks: &BTreeMap<String, u64>,
        prev_digest: Option<&str>,
    ) -> std::io::Result<String> {
        let next_text = self.encode_envelope(VERSIONS_KIND, VERSIONS_SCOPE, 0, candidate_marks)?;
        let next_digest = sha256_hex(&next_text);
        if let Some(prev) = prev_digest {
            if let Some(store) = &self.anchor {
                let transition = SecretString::from(format!("{next_digest}|{prev}"));
                store
                    .set(&Account::IntegrityAnchor, &transition)
                    .map_err(|e| std::io::Error::other(e.to_string()))?;
            }
            if let Err(err) = super::atomic::write_atomic(&self.versions_path, &next_text) {
                if let Some(store) = &self.anchor {
                    let _ = store.set(
                        &Account::IntegrityAnchor,
                        &SecretString::from(prev.to_string()),
                    );
                }
                return Err(err);
            }
            if let Some(store) = &self.anchor {
                let _ = store.set(
                    &Account::IntegrityAnchor,
                    &SecretString::from(next_digest.clone()),
                );
            }
        } else {
            super::atomic::write_atomic(&self.versions_path, &next_text)?;
            if let Some(store) = &self.anchor
                && let Err(err) = store.set(
                    &Account::IntegrityAnchor,
                    &SecretString::from(next_digest.clone()),
                )
            {
                let _ = std::fs::remove_file(&self.versions_path);
                return Err(std::io::Error::other(err.to_string()));
            }
        }
        Ok(next_digest)
    }

    /// Writes `value` atomically with its HMAC and the next version.
    pub fn save<T: Serialize>(
        &self,
        path: &Path,
        kind: &str,
        scope: &str,
        value: &T,
    ) -> std::io::Result<()> {
        let _guard = self.write_lock.lock().unwrap_or_else(|p| p.into_inner());
        let key = mark_key(kind, scope);
        let (poisoned, present, prev_digest, version, mut candidate_marks) =
            self.with_versions(|v| {
                let next_ver = v.marks.get(&key).copied().unwrap_or(0) + 1;
                (
                    v.poisoned,
                    v.present,
                    v.current_digest.clone(),
                    next_ver,
                    v.marks.clone(),
                )
            });
        if poisoned {
            return Err(std::io::Error::other("integrity store is poisoned"));
        }
        if present && !self.versions_path.exists() {
            self.with_versions(|v| v.poisoned = true);
            return Err(std::io::Error::other("integrity versions file missing"));
        }
        candidate_marks.insert(key, version);
        let prev_file_bytes = std::fs::read(path).ok();
        let next_versions_text =
            self.encode_envelope(VERSIONS_KIND, VERSIONS_SCOPE, 0, &candidate_marks)?;
        let next_digest = sha256_hex(&next_versions_text);

        if let Some(prev) = prev_digest.as_deref() {
            // Branch A: existing store — write-ahead two-slot keychain anchor.
            if let Some(store) = &self.anchor {
                let transition = SecretString::from(format!("{next_digest}|{prev}"));
                store
                    .set(&Account::IntegrityAnchor, &transition)
                    .map_err(|e| std::io::Error::other(e.to_string()))?;
            }
            if let Err(err) = self.write_envelope(path, kind, scope, version, value) {
                if let Some(store) = &self.anchor {
                    let _ = store.set(
                        &Account::IntegrityAnchor,
                        &SecretString::from(prev.to_string()),
                    );
                }
                return Err(err);
            }
            if let Err(err) = super::atomic::write_atomic(&self.versions_path, &next_versions_text)
            {
                Self::rollback_file(path, prev_file_bytes.as_deref());
                if let Some(store) = &self.anchor {
                    let _ = store.set(
                        &Account::IntegrityAnchor,
                        &SecretString::from(prev.to_string()),
                    );
                }
                return Err(err);
            }
            if let Some(store) = &self.anchor {
                let _ = store.set(
                    &Account::IntegrityAnchor,
                    &SecretString::from(next_digest.clone()),
                );
            }
        } else {
            // Branch B: fresh install — write data and integrity.json before
            // anchoring so a crash before keychain set never poisons the store.
            self.write_envelope(path, kind, scope, version, value)?;
            if let Err(err) = super::atomic::write_atomic(&self.versions_path, &next_versions_text)
            {
                Self::rollback_file(path, prev_file_bytes.as_deref());
                return Err(err);
            }
            if let Some(store) = &self.anchor
                && let Err(err) = store.set(
                    &Account::IntegrityAnchor,
                    &SecretString::from(next_digest.clone()),
                )
            {
                let _ = std::fs::remove_file(&self.versions_path);
                Self::rollback_file(path, prev_file_bytes.as_deref());
                return Err(std::io::Error::other(err.to_string()));
            }
        }

        self.with_versions(|v| {
            v.marks = candidate_marks;
            v.present = true;
            v.current_digest = Some(next_digest);
        });
        Ok(())
    }

    /// Reads a file. A missing file is `None`. A file that does not parse,
    /// whose HMAC does not verify for this kind and scope, or whose version
    /// is below the high-water mark is renamed to `<name>.rejected`,
    /// reported, and read as `None`.
    pub fn load<T: DeserializeOwned>(&self, path: &Path, kind: &str, scope: &str) -> Option<T> {
        self.load_strict(path, kind, scope).ok().flatten()
    }

    /// Strict variant of [`Self::load`] that distinguishes a legitimately
    /// absent file (`Ok(None)`) from a tampered, rolled-back, poisoned, or
    /// externally deleted file (`Err(StrictLoadError::Tampered)`).
    pub fn load_strict<T: DeserializeOwned>(
        &self,
        path: &Path,
        kind: &str,
        scope: &str,
    ) -> Result<Option<T>, StrictLoadError> {
        let _guard = self.write_lock.lock().unwrap_or_else(|p| p.into_inner());
        let key = mark_key(kind, scope);
        let text = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let (poisoned, had_prior_write) = self
                    .with_versions(|v| (v.poisoned, v.marks.get(&key).copied().unwrap_or(0) > 0));
                if poisoned || had_prior_write {
                    let msg = format!(
                        "{} is missing or its integrity store is poisoned.",
                        path.display()
                    );
                    if let Some(events) = &self.events {
                        events.emit(CoreEvent::error(TAMPERED, &msg));
                    }
                    return Err(StrictLoadError::Tampered(msg));
                }
                return Ok(None);
            }
            Err(err) => return Err(StrictLoadError::Io(err.to_string())),
        };
        let verified = self
            .read_envelope::<T>(&text, kind, scope)
            .filter(|(version, _)| {
                ti_break!("integrity-skip-binding")
                    || self.with_versions(|v| {
                        let missing_versions = !v.present && !ti_break!("integrity-skip-anchor");
                        !v.poisoned
                            && !missing_versions
                            && *version >= v.marks.get(&key).copied().unwrap_or(0)
                    })
            });
        match verified {
            Some((version, value)) => {
                // A crash between the file write and the mark write leaves
                // the file one version ahead: promote it under `write_lock`.
                let promotion = self.with_versions(|v| {
                    if version > v.marks.get(&key).copied().unwrap_or(0) {
                        let mut candidate = v.marks.clone();
                        candidate.insert(key, version);
                        Some((candidate, v.current_digest.clone()))
                    } else {
                        None
                    }
                });
                if let Some((candidate, prev_digest)) = promotion
                    && let Ok(next_digest) =
                        self.persist_versions_locked(&candidate, prev_digest.as_deref())
                {
                    self.with_versions(|v| {
                        v.marks = candidate;
                        v.present = true;
                        v.current_digest = Some(next_digest);
                    });
                }
                Ok(Some(value))
            }
            None => {
                self.reject(path);
                Err(StrictLoadError::Tampered(format!(
                    "{} failed its integrity check.",
                    path.display()
                )))
            }
        }
    }

    fn reject(&self, path: &Path) {
        let mut rejected = path.as_os_str().to_os_string();
        rejected.push(".rejected");
        let rejected = PathBuf::from(rejected);
        let _ = std::fs::rename(path, &rejected);
        tracing::warn!(path = %path.display(), "app data file failed its integrity check");
        if let Some(events) = &self.events {
            events.emit(CoreEvent::error(
                TAMPERED,
                &format!(
                    "{} was changed outside the app and is ignored. It was renamed to {}.",
                    path.display(),
                    rejected.display()
                ),
            ));
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn key() -> zeroize::Zeroizing<Vec<u8>> {
        zeroize::Zeroizing::new(vec![7u8; 32])
    }

    fn integrity(dir: &Path, events: Option<Arc<dyn EventSink>>) -> Integrity {
        Integrity::new(key(), events, dir.join("integrity.json"))
    }

    #[test]
    fn round_trip_and_tamper_detection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("consent/p.json");
        let (sink, mut rx) = crate::events::ChannelSink::new();
        let integrity = integrity(dir.path(), Some(Arc::new(sink)));
        integrity
            .save(&path, "consent", "p", &vec!["a".to_string()])
            .unwrap();
        assert_eq!(
            integrity.load::<Vec<String>>(&path, "consent", "p"),
            Some(vec!["a".to_string()])
        );
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("[\\\"a\\\"]", "[\\\"b\\\"]");
        std::fs::write(&path, text).unwrap();
        assert_eq!(integrity.load::<Vec<String>>(&path, "consent", "p"), None);
        assert!(!path.exists());
        assert!(dir.path().join("consent/p.json.rejected").exists());
        match rx.try_recv().unwrap() {
            CoreEvent::Error { code, .. } => assert_eq!(code, TAMPERED),
            other => panic!("{other:?}"),
        }
        integrity
            .save(&path, "consent", "p", &vec!["a".to_string()])
            .unwrap();
        let other = Integrity::new(
            zeroize::Zeroizing::new(vec![8u8; 32]),
            None,
            dir.path().join("other.json"),
        );
        assert_eq!(other.load::<Vec<String>>(&path, "consent", "p"), None);
    }

    #[test]
    fn cross_file_copy_kind_swap_and_rollback_are_tampered() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("consent/proj-a.json");
        let b = dir.path().join("consent/proj-b.json");
        let store = integrity(dir.path(), None);
        store
            .save(&a, "consent", "proj-a", &vec!["notes__search".to_string()])
            .unwrap();
        // Copied to another project.
        std::fs::copy(&a, &b).unwrap();
        assert_eq!(store.load::<Vec<String>>(&b, "consent", "proj-b"), None);
        // Read as another kind.
        assert_eq!(store.load::<Vec<String>>(&a, "egress", "proj-a"), None);
        // Rolled back: save v1, keep a copy, save v2, restore v1.
        store
            .save(&a, "consent", "proj-a", &vec!["one".to_string()])
            .unwrap();
        let old = std::fs::read(&a).unwrap();
        store
            .save(&a, "consent", "proj-a", &vec!["two".to_string()])
            .unwrap();
        std::fs::write(&a, &old).unwrap();
        assert_eq!(store.load::<Vec<String>>(&a, "consent", "proj-a"), None);
        // The mark survives a restart.
        store
            .save(&a, "consent", "proj-a", &vec!["three".to_string()])
            .unwrap();
        let three = std::fs::read(&a).unwrap();
        store
            .save(&a, "consent", "proj-a", &vec!["four".to_string()])
            .unwrap();
        std::fs::write(&a, &three).unwrap();
        let restarted = integrity(dir.path(), None);
        assert_eq!(restarted.load::<Vec<String>>(&a, "consent", "proj-a"), None);
        // A tampered versions file refuses every bound file.
        store
            .save(&a, "consent", "proj-a", &vec!["five".to_string()])
            .unwrap();
        std::fs::write(dir.path().join("integrity.json"), b"{}").unwrap();
        let fresh = integrity(dir.path(), None);
        assert_eq!(fresh.load::<Vec<String>>(&a, "consent", "proj-a"), None);
    }

    #[test]
    fn sequential_saves_and_restarts_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("egress.json");
        let store = integrity(dir.path(), None);
        for n in 0..3u32 {
            store.save(&a, "egress", "app", &n).unwrap();
            assert_eq!(store.load::<u32>(&a, "egress", "app"), Some(n));
        }
        assert_eq!(
            integrity(dir.path(), None).load::<u32>(&a, "egress", "app"),
            Some(2)
        );
    }

    #[test]
    fn missing_versions_and_keychain_anchor_stop_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("consent/proj-a.json");
        let versions_path = dir.path().join("integrity.json");
        let anchor = Arc::new(crate::keychain::MemoryStore::default());

        let store = Integrity::new(key(), None, versions_path.clone()).with_anchor(anchor.clone());
        store
            .save(&path, "consent", "proj-a", &vec!["v1".to_string()])
            .unwrap();
        let snap_data = std::fs::read(&path).unwrap();
        let snap_versions = std::fs::read(&versions_path).unwrap();

        store
            .save(&path, "consent", "proj-a", &vec!["v2".to_string()])
            .unwrap();

        // Deleting integrity.json while a bound file exists must fail closed.
        std::fs::remove_file(&versions_path).unwrap();
        let after_delete =
            Integrity::new(key(), None, versions_path.clone()).with_anchor(anchor.clone());
        assert_eq!(
            after_delete.load::<Vec<String>>(&path, "consent", "proj-a"),
            None
        );

        // Rolling back both integrity.json and consent/proj-a.json together must
        // fail closed because the keychain anchor holds the v2 digest.
        std::fs::write(&path, &snap_data).unwrap();
        std::fs::write(&versions_path, &snap_versions).unwrap();
        let after_rollback = Integrity::new(key(), None, versions_path.clone()).with_anchor(anchor);
        assert_eq!(
            after_rollback.load::<Vec<String>>(&path, "consent", "proj-a"),
            None
        );
    }

    struct FaultyStore {
        inner: crate::keychain::MemoryStore,
        fail_set: std::sync::atomic::AtomicBool,
    }

    impl FaultyStore {
        fn new() -> Self {
            Self {
                inner: crate::keychain::MemoryStore::default(),
                fail_set: std::sync::atomic::AtomicBool::new(false),
            }
        }

        fn set_fail(&self, fail: bool) {
            self.fail_set
                .store(fail, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl SecretStore for FaultyStore {
        fn get(&self, account: &Account) -> Result<SecretString, KeychainError> {
            self.inner.get(account)
        }

        fn set(&self, account: &Account, value: &SecretString) -> Result<(), KeychainError> {
            if self.fail_set.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(KeychainError::AccessDenied);
            }
            self.inner.set(account, value)
        }

        fn delete(&self, account: &Account) -> Result<(), KeychainError> {
            self.inner.delete(account)
        }
    }

    #[test]
    fn anchor_matches_rejects_malformed_slots() {
        let good = "a".repeat(64);
        let other = "b".repeat(64);
        assert!(anchor_matches(&good, &good));
        assert!(anchor_matches(&good, &format!("{good}|{other}")));
        assert!(anchor_matches(&good, &format!("{other}|{good}")));
        // Malformed anchors must always return false.
        for bad in [
            "",
            "|",
            &format!("{good}|"),
            &format!("|{good}"),
            &format!("{good}|garbage"),
            &format!("{good}|{other}|{other}"),
            &"A".repeat(64),
            &"a".repeat(63),
        ] {
            assert!(
                !anchor_matches(&good, bad),
                "malformed anchor {bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn crash_windows_and_locked_keychain_preserve_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("consent/proj-a.json");
        let versions_path = dir.path().join("integrity.json");
        let anchor = Arc::new(FaultyStore::new());

        // 1. Locked keychain on fresh install leaves neither file nor mark.
        anchor.set_fail(true);
        let store = Integrity::new(key(), None, versions_path.clone()).with_anchor(anchor.clone());
        assert!(store.save(&path, "consent", "proj-a", &1u32).is_err());
        assert!(!path.exists());
        assert!(!versions_path.exists());

        // 2. Normal v1 save succeeds; verify fresh-install crash before 5c
        // (data + integrity.json on disk, keychain anchor absent) recovers cleanly.
        anchor.set_fail(false);
        store.save(&path, "consent", "proj-a", &1u32).unwrap();
        let v1_data = std::fs::read(&path).unwrap();
        let v1_versions = std::fs::read(&versions_path).unwrap();
        let v1_digest = sha256_hex(&v1_versions);
        let empty_anchor = Arc::new(FaultyStore::new());
        let fresh_crash =
            Integrity::new(key(), None, versions_path.clone()).with_anchor(empty_anchor);
        assert_eq!(fresh_crash.load::<u32>(&path, "consent", "proj-a"), Some(1));

        // 3. Locked keychain on existing store leaves v1 intact on disk and in memory.
        anchor.set_fail(true);
        assert!(store.save(&path, "consent", "proj-a", &2u32).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), v1_data);
        assert_eq!(std::fs::read(&versions_path).unwrap(), v1_versions);
        assert_eq!(store.load::<u32>(&path, "consent", "proj-a"), Some(1));

        // 4. Commit v2, capture digests, and test crash windows 4a, 4b, and 4c.
        anchor.set_fail(false);
        store.save(&path, "consent", "proj-a", &2u32).unwrap();
        let v2_data = std::fs::read(&path).unwrap();
        let v2_versions = std::fs::read(&versions_path).unwrap();
        let v2_digest = sha256_hex(&v2_versions);
        let transition = format!("{v2_digest}|{v1_digest}");

        // Crash after 4a (keychain has v2|v1, disk still has v1 data + v1 versions).
        std::fs::write(&path, &v1_data).unwrap();
        std::fs::write(&versions_path, &v1_versions).unwrap();
        anchor
            .set(
                &Account::IntegrityAnchor,
                &SecretString::from(transition.clone()),
            )
            .unwrap();
        let rec_4a = Integrity::new(key(), None, versions_path.clone()).with_anchor(anchor.clone());
        assert_eq!(rec_4a.load::<u32>(&path, "consent", "proj-a"), Some(1));
        // Anchor narrowed to v1_digest on load.
        assert_eq!(
            anchor.get(&Account::IntegrityAnchor).unwrap().expose(),
            v1_digest
        );

        // Crash after 4b (keychain has v2|v1, disk has v2 data + v1 versions).
        std::fs::write(&path, &v2_data).unwrap();
        std::fs::write(&versions_path, &v1_versions).unwrap();
        anchor
            .set(
                &Account::IntegrityAnchor,
                &SecretString::from(transition.clone()),
            )
            .unwrap();
        let rec_4b = Integrity::new(key(), None, versions_path.clone()).with_anchor(anchor.clone());
        assert_eq!(rec_4b.load::<u32>(&path, "consent", "proj-a"), Some(2));

        // Crash after 4c (keychain has v2|v1, disk has v2 data + v2 versions).
        std::fs::write(&path, &v2_data).unwrap();
        std::fs::write(&versions_path, &v2_versions).unwrap();
        anchor
            .set(&Account::IntegrityAnchor, &SecretString::from(transition))
            .unwrap();
        let rec_4c = Integrity::new(key(), None, versions_path.clone()).with_anchor(anchor.clone());
        assert_eq!(rec_4c.load::<u32>(&path, "consent", "proj-a"), Some(2));
        assert_eq!(
            anchor.get(&Account::IntegrityAnchor).unwrap().expose(),
            v2_digest
        );

        // Rollback to v1 after 4d commit (anchor narrowed to v2_digest) must reject.
        std::fs::write(&path, &v1_data).unwrap();
        std::fs::write(&versions_path, &v1_versions).unwrap();
        let after_rollback =
            Integrity::new(key(), None, versions_path.clone()).with_anchor(anchor.clone());
        assert_eq!(after_rollback.load::<u32>(&path, "consent", "proj-a"), None);

        // Mid-process deletion of integrity.json must fail closed on save.
        std::fs::write(&path, &v2_data).unwrap();
        std::fs::write(&versions_path, &v2_versions).unwrap();
        let mid_del = Integrity::new(key(), None, versions_path.clone()).with_anchor(anchor);
        assert_eq!(mid_del.load::<u32>(&path, "consent", "proj-a"), Some(2));
        std::fs::remove_file(&versions_path).unwrap();
        assert!(mid_del.save(&path, "consent", "proj-a", &3u32).is_err());
    }

    #[test]
    fn concurrent_load_and_save_never_false_reject() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("consent/proj-a.json");
        let versions_path = dir.path().join("integrity.json");
        let anchor = Arc::new(crate::keychain::MemoryStore::default());
        let store = Arc::new(Integrity::new(key(), None, versions_path).with_anchor(anchor));
        store.save(&path, "consent", "proj-a", &0u32).unwrap();

        let s_writer = store.clone();
        let p_writer = path.clone();
        let writer = std::thread::spawn(move || {
            for i in 1..=25u32 {
                s_writer.save(&p_writer, "consent", "proj-a", &i).unwrap();
            }
        });
        for _ in 0..40 {
            let loaded = store.load::<u32>(&path, "consent", "proj-a");
            assert!(loaded.is_some(), "concurrent load falsely rejected file");
        }
        writer.join().unwrap();
        assert_eq!(store.load::<u32>(&path, "consent", "proj-a"), Some(25));
    }

    #[test]
    fn prop_stateful_integrity_machine() {
        let seed: u64 = std::env::var("TI_PROPTEST_SEED")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0x5449_0008_2026_1206);
        let steps: usize = std::env::var("TI_PROPTEST_CASES")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(256);
        let mut state = seed;
        let mut next = || {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        };

        let dir = tempfile::tempdir().unwrap();
        let versions_path = dir.path().join("integrity.json");
        let anchor = Arc::new(FaultyStore::new());
        let mut store =
            Integrity::new(key(), None, versions_path.clone()).with_anchor(anchor.clone());
        let paths = [
            (dir.path().join("a.json"), "consent", "proj-a"),
            (dir.path().join("b.json"), "egress", "app"),
        ];
        let mut model: [Option<u64>; 2] = [None, None];
        let mut counter = 1u64;

        for step in 0..steps {
            let op = (next() % 5) as usize;
            let idx = (next() % 2) as usize;
            let (path, kind, scope) = &paths[idx];
            match op {
                0 | 1 => {
                    // Normal save.
                    anchor.set_fail(false);
                    let val = counter;
                    counter += 1;
                    store.save(path, kind, scope, &val).unwrap();
                    model[idx] = Some(val);
                    assert_eq!(
                        store.load::<u64>(path, kind, scope),
                        model[idx],
                        "Suite 8 save/load mismatch (seed={seed:#x}, step={step})"
                    );
                }
                2 => {
                    // Locked keychain save must fail without altering model or readable value.
                    anchor.set_fail(true);
                    let val = counter;
                    counter += 1;
                    assert!(store.save(path, kind, scope, &val).is_err());
                    anchor.set_fail(false);
                    assert_eq!(
                        store.load::<u64>(path, kind, scope),
                        model[idx],
                        "Suite 8 locked-keychain corrupted state (seed={seed:#x}, step={step})"
                    );
                }
                3 => {
                    // Restart and verify both files match the model.
                    store = Integrity::new(key(), None, versions_path.clone())
                        .with_anchor(anchor.clone());
                    for i in 0..2 {
                        let (p, k, s) = &paths[i];
                        assert_eq!(
                            store.load::<u64>(p, k, s),
                            model[i],
                            "Suite 8 restart mismatch (seed={seed:#x}, step={step}, idx={i})"
                        );
                    }
                }
                _ => {
                    // Load check.
                    assert_eq!(
                        store.load::<u64>(path, kind, scope),
                        model[idx],
                        "Suite 8 load mismatch (seed={seed:#x}, step={step})"
                    );
                }
            }
        }
    }
}
