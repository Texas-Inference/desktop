//! OS keychain access (spec 6.2). The API key exists only here and in core
//! memory. There is no fallback store: if the keychain is unavailable, the
//! key is not saved anywhere.

use std::error::Error as StdError;

use serde::Serialize;
use ts_rs::TS;

use crate::BoxFuture;
use crate::secret::SecretString;

/// Keychain service name for every entry.
pub const SERVICE: &str = "ai.texasinference.desktop";

/// What the UI shows when macOS refuses access to an existing item.
pub const MACOS_DENIED_MESSAGE: &str = "macOS denied access to the saved API key. This happens after an update to an unsigned test build. Enter your key again.";

/// Keychain accounts the core uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Account {
    ApiKey,
    /// Optional Bearer API key for a user-configured loopback (`127.0.0.1` / `::1`) model server.
    LocalApiKey,
    IntegrityKey,
    /// SHA-256 digest of `app_data/integrity.json` (high-water mark anchor).
    IntegrityAnchor,
    /// A secret env value of a user MCP server.
    Mcp {
        project_id: String,
        server: String,
        var: String,
    },
    #[cfg(test)]
    Test(String),
}

impl Account {
    pub fn name(&self) -> Result<String, KeychainError> {
        match self {
            Account::ApiKey => Ok("api-key".into()),
            Account::LocalApiKey => Ok("local-api-key".into()),
            Account::IntegrityKey => Ok("integrity-key".into()),
            Account::IntegrityAnchor => Ok("integrity-anchor".into()),
            Account::Mcp {
                project_id,
                server,
                var,
            } => {
                for part in [project_id, server, var] {
                    if part.is_empty() || part.contains(':') || part.chars().any(char::is_control) {
                        return Err(KeychainError::Other("invalid MCP secret name".into()));
                    }
                }
                Ok(format!("mcp:{project_id}:{server}:{var}"))
            }
            #[cfg(test)]
            Account::Test(name) => Ok(name.clone()),
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum KeychainError {
    #[error("No saved value.")]
    NotFound,
    #[error("{MACOS_DENIED_MESSAGE}")]
    AccessDenied,
    #[error("The system keychain is not available, so nothing was saved: {0}")]
    Unavailable(String),
    #[error("Keychain error: {0}")]
    Other(String),
}

impl KeychainError {
    /// Stable code for `error { code }` events.
    pub fn code(&self) -> &'static str {
        match self {
            KeychainError::NotFound => "keychain_not_found",
            KeychainError::AccessDenied => "keychain_access_denied",
            KeychainError::Unavailable(_) => "keychain_unavailable",
            KeychainError::Other(_) => "keychain_error",
        }
    }
}

/// Secret storage. Calls may block on an OS prompt, so async callers run
/// them on a blocking thread.
pub trait SecretStore: Send + Sync {
    fn get(&self, account: &Account) -> Result<SecretString, KeychainError>;
    fn set(&self, account: &Account, value: &SecretString) -> Result<(), KeychainError>;
    fn delete(&self, account: &Account) -> Result<(), KeychainError>;
}

/// The OS keychain through `keyring` 3: the macOS login keychain, Windows
/// Credential Manager, or Linux kernel keyutils (CI only).
pub struct KeyringStore {
    service: String,
}

impl KeyringStore {
    pub fn new() -> Self {
        Self {
            service: SERVICE.to_string(),
        }
    }

    #[cfg(test)]
    fn with_service(service: &str) -> Self {
        Self {
            service: service.to_string(),
        }
    }

    fn entry(&self, account: &Account) -> Result<keyring::Entry, KeychainError> {
        keyring::Entry::new(&self.service, &account.name()?).map_err(map_keyring_error)
    }
}

impl Default for KeyringStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretStore for KeyringStore {
    fn get(&self, account: &Account) -> Result<SecretString, KeychainError> {
        let value = self
            .entry(account)?
            .get_password()
            .map_err(map_keyring_error)?;
        Ok(SecretString::new(value))
    }

    fn set(&self, account: &Account, value: &SecretString) -> Result<(), KeychainError> {
        self.entry(account)?
            .set_password(value.expose())
            .map_err(map_keyring_error)
    }

    fn delete(&self, account: &Account) -> Result<(), KeychainError> {
        match self.entry(account)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(map_keyring_error(err)),
        }
    }
}

/// macOS `errSecAuthFailed` and `errSecInteractionNotAllowed`, which
/// `keyring` reports as a platform failure carrying the OSStatus.
const MACOS_DENIAL_CODES: [&str; 2] = ["-25293", "-25308"];

fn is_macos_denial(err: &(dyn StdError + Send + Sync)) -> bool {
    let text = format!("{err:?} {err}");
    MACOS_DENIAL_CODES.iter().any(|code| text.contains(code))
}

pub fn map_keyring_error(err: keyring::Error) -> KeychainError {
    match err {
        keyring::Error::NoEntry => KeychainError::NotFound,
        keyring::Error::NoStorageAccess(inner) | keyring::Error::PlatformFailure(inner) => {
            if is_macos_denial(inner.as_ref()) {
                KeychainError::AccessDenied
            } else {
                KeychainError::Unavailable(inner.to_string())
            }
        }
        other => KeychainError::Other(other.to_string()),
    }
}

/// What `set_api_key` returns to the UI. It never holds the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct SetApiKey {
    pub set: bool,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum KeyCheckError {
    #[error("The API key was rejected.")]
    Rejected,
    #[error("Could not reach Texas Inference to check the key: {0}")]
    Unreachable(String),
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SetApiKeyError {
    #[error("Enter an API key.")]
    Empty,
    #[error(transparent)]
    Check(#[from] KeyCheckError),
    #[error(transparent)]
    Keychain(#[from] KeychainError),
}

/// Checks a candidate key, in production with `GET /v1/models`.
pub trait KeyValidator: Send + Sync {
    fn validate<'a>(&'a self, key: &'a SecretString) -> BoxFuture<'a, Result<(), KeyCheckError>>;
}

/// First run (spec 6.2): validate the key, store it only on success, and
/// return only `{ set: true }`.
pub async fn set_api_key(
    store: &dyn SecretStore,
    validator: &dyn KeyValidator,
    key: SecretString,
) -> Result<SetApiKey, SetApiKeyError> {
    let trimmed = key.expose().trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(SetApiKeyError::Empty);
    }
    let key = SecretString::new(trimmed.to_string());
    validator.validate(&key).await?;
    store.set(&Account::ApiKey, &key)?;
    Ok(SetApiKey { set: true })
}

/// The 32-byte HMAC key for app data files (spec 6.1), made once.
pub fn integrity_key(
    store: &dyn SecretStore,
) -> Result<zeroize::Zeroizing<Vec<u8>>, KeychainError> {
    use base64::Engine;
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    match store.get(&Account::IntegrityKey) {
        Ok(value) => {
            let bytes = engine
                .decode(value.expose())
                .map_err(|_| KeychainError::Other("integrity key is not valid".into()))?;
            if bytes.len() != 32 {
                return Err(KeychainError::Other(
                    "integrity key has the wrong length".into(),
                ));
            }
            Ok(zeroize::Zeroizing::new(bytes))
        }
        Err(KeychainError::NotFound) => {
            let token = crate::secret::random_token(32);
            store.set(&Account::IntegrityKey, &token)?;
            let bytes = engine
                .decode(token.expose())
                .expect("random_token is base64url");
            Ok(zeroize::Zeroizing::new(bytes))
        }
        Err(err) => Err(err),
    }
}

/// In-memory store for unit tests only. Never compiled into the app.
#[cfg(test)]
#[derive(Default)]
pub struct MemoryStore {
    values: std::sync::Mutex<std::collections::HashMap<String, String>>,
    pub fail_with: std::sync::Mutex<Option<KeychainError>>,
}

#[cfg(test)]
impl SecretStore for MemoryStore {
    fn get(&self, account: &Account) -> Result<SecretString, KeychainError> {
        if let Some(err) = self.fail_with.lock().unwrap().clone() {
            return Err(err);
        }
        self.values
            .lock()
            .unwrap()
            .get(&account.name()?)
            .map(|v| SecretString::new(v.clone()))
            .ok_or(KeychainError::NotFound)
    }
    fn set(&self, account: &Account, value: &SecretString) -> Result<(), KeychainError> {
        if let Some(err) = self.fail_with.lock().unwrap().clone() {
            return Err(err);
        }
        self.values
            .lock()
            .unwrap()
            .insert(account.name()?, value.expose().to_string());
        Ok(())
    }
    fn delete(&self, account: &Account) -> Result<(), KeychainError> {
        self.values.lock().unwrap().remove(&account.name()?);
        Ok(())
    }
}

#[cfg(test)]
impl Clone for KeychainError {
    fn clone(&self) -> Self {
        match self {
            KeychainError::NotFound => KeychainError::NotFound,
            KeychainError::AccessDenied => KeychainError::AccessDenied,
            KeychainError::Unavailable(s) => KeychainError::Unavailable(s.clone()),
            KeychainError::Other(s) => KeychainError::Other(s.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A throwaway value built at run time, never a real key.
    fn canary() -> String {
        format!("ti-test-{}", crate::secret::random_token(12).expose())
    }

    #[test]
    fn secret_debug_and_display_redacted() {
        let raw = canary();
        let secret = SecretString::new(raw.clone());
        #[derive(Debug)]
        #[allow(dead_code)]
        struct Holder {
            key: SecretString,
        }
        let holder = Holder { key: secret };
        let debug = format!("{holder:?} {:?}", holder.key);
        let display = format!("{}", holder.key);
        assert!(!debug.contains(&raw), "Debug leaked the key: {debug}");
        assert!(!display.contains(&raw));
        assert!(debug.contains("[redacted]"));
        assert_eq!(display, "[redacted]");
    }

    /// UT-08 on the native store. Runs on macOS and Windows always, and on
    /// Linux when `TI_NATIVE_KEYCHAIN=1` (set in CI, where kernel keyutils
    /// is the store). Every keychain call has a 30 s limit, so a keychain
    /// prompt on CI fails the test instead of hanging it.
    #[test]
    fn native_round_trip() {
        if cfg!(target_os = "linux") && std::env::var("TI_NATIVE_KEYCHAIN").as_deref() != Ok("1") {
            eprintln!("native_round_trip: skipped on Linux without TI_NATIVE_KEYCHAIN=1");
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = (|| -> Result<(), String> {
                let store = KeyringStore::with_service("ai.texasinference.desktop.test");
                let account =
                    Account::Test(format!("ut08-{}", crate::secret::random_token(8).expose()));
                let value = SecretString::new(canary());
                store
                    .set(&account, &value)
                    .map_err(|e| format!("set: {e}"))?;
                let back = store.get(&account).map_err(|e| format!("get: {e}"))?;
                if back.expose() != value.expose() {
                    return Err("round trip changed the value".into());
                }
                store.delete(&account).map_err(|e| format!("delete: {e}"))?;
                match store.get(&account) {
                    Err(KeychainError::NotFound) => Ok(()),
                    other => Err(format!("after delete: {other:?}")),
                }
            })();
            let _ = tx.send(result);
        });
        match rx.recv_timeout(std::time::Duration::from_secs(30)) {
            Ok(Ok(())) => {}
            Ok(Err(err)) => panic!("native keychain: {err}"),
            Err(_) => panic!("native keychain did not answer within 30 s"),
        }
    }

    #[test]
    fn account_names() {
        assert_eq!(Account::ApiKey.name().unwrap(), "api-key");
        assert_eq!(Account::IntegrityKey.name().unwrap(), "integrity-key");
        let mcp = Account::Mcp {
            project_id: "01JD".into(),
            server: "echo".into(),
            var: "TOKEN".into(),
        };
        assert_eq!(mcp.name().unwrap(), "mcp:01JD:echo:TOKEN");
        let bad = Account::Mcp {
            project_id: "a:b".into(),
            server: "echo".into(),
            var: "T".into(),
        };
        assert!(bad.name().is_err());
    }

    #[derive(Debug)]
    struct FakeOsError(&'static str);
    impl std::fmt::Display for FakeOsError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.0)
        }
    }
    impl StdError for FakeOsError {}

    #[test]
    fn access_denied_maps_to_the_macos_message() {
        for code in ["-25293", "-25308"] {
            let text: &'static str = Box::leak(format!("OSStatus {code}").into_boxed_str());
            let err =
                map_keyring_error(keyring::Error::PlatformFailure(Box::new(FakeOsError(text))));
            assert_eq!(err, KeychainError::AccessDenied);
            assert_eq!(err.to_string(), MACOS_DENIED_MESSAGE);
            assert_eq!(err.code(), "keychain_access_denied");
        }
        let err = map_keyring_error(keyring::Error::NoStorageAccess(Box::new(FakeOsError(
            "locked",
        ))));
        assert_eq!(err.code(), "keychain_unavailable");
        assert_eq!(
            map_keyring_error(keyring::Error::NoEntry),
            KeychainError::NotFound
        );
    }

    struct Validator(Result<(), KeyCheckError>, std::sync::Mutex<Vec<String>>);
    impl KeyValidator for Validator {
        fn validate<'a>(
            &'a self,
            key: &'a SecretString,
        ) -> BoxFuture<'a, Result<(), KeyCheckError>> {
            self.1.lock().unwrap().push(key.expose().to_string());
            let result = self.0.clone();
            Box::pin(async move { result })
        }
    }
    impl Clone for KeyCheckError {
        fn clone(&self) -> Self {
            match self {
                KeyCheckError::Rejected => KeyCheckError::Rejected,
                KeyCheckError::Unreachable(s) => KeyCheckError::Unreachable(s.clone()),
            }
        }
    }

    #[tokio::test]
    async fn set_api_key_stores_only_after_validation() {
        let store = MemoryStore::default();
        let validator = Validator(Ok(()), Default::default());
        let raw = canary();
        let result = set_api_key(&store, &validator, SecretString::new(format!("  {raw}\n")))
            .await
            .unwrap();
        assert_eq!(result, SetApiKey { set: true });
        let json = serde_json::to_string(&result).unwrap();
        assert_eq!(json, r#"{"set":true}"#);
        assert_eq!(store.get(&Account::ApiKey).unwrap().expose(), raw);
        assert_eq!(validator.1.lock().unwrap().as_slice(), [raw]);
    }

    #[tokio::test]
    async fn rejected_key_is_not_stored() {
        let store = MemoryStore::default();
        let validator = Validator(Err(KeyCheckError::Rejected), Default::default());
        let err = set_api_key(&store, &validator, SecretString::new(canary()))
            .await
            .unwrap_err();
        assert_eq!(err, SetApiKeyError::Check(KeyCheckError::Rejected));
        assert_eq!(
            store.get(&Account::ApiKey).unwrap_err(),
            KeychainError::NotFound
        );
        let empty = set_api_key(&store, &validator, SecretString::new("  ")).await;
        assert_eq!(empty.unwrap_err(), SetApiKeyError::Empty);
    }

    #[tokio::test]
    async fn unavailable_keychain_saves_nothing() {
        let store = MemoryStore::default();
        *store.fail_with.lock().unwrap() = Some(KeychainError::Unavailable("no keychain".into()));
        let validator = Validator(Ok(()), Default::default());
        let err = set_api_key(&store, &validator, SecretString::new(canary()))
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            SetApiKeyError::Keychain(KeychainError::Unavailable(_))
        ));
    }

    #[test]
    fn integrity_key_is_made_once() {
        let store = MemoryStore::default();
        let first = integrity_key(&store).unwrap();
        let second = integrity_key(&store).unwrap();
        assert_eq!(first.len(), 32);
        assert_eq!(*first, *second);
    }
}
