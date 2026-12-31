//! Per-command egress credentials (spec 6.5, 6.8, 6.11).
//!
//! The core mints one credential each time it approves a shell command and
//! sends it to Goose as `_meta.ti.egressProxy`
//! (`http://<id>:<secret>@127.0.0.1:<port>`). Patch 0008 puts it only in that
//! command's environment. The credential names the project, chat, command,
//! and turn. It ends when the command's process tree exits, when the turn
//! ends, or on Stop, and ending it also closes its open tunnels.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::secret::{SecretString, ct_eq, random_token};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialScope {
    pub project_id: String,
    pub chat_id: String,
    pub turn_id: String,
    /// The approved command text, shown in prompts and logged.
    pub command: String,
    /// The shell call it was minted for (`egress_request.toolCallId`).
    pub tool_call_id: Option<String>,
}

/// A freshly minted credential. The secret is only in this value and in the
/// command's environment. The registry keeps a SHA-256 of it.
pub struct MintedCredential {
    pub id: String,
    pub secret: SecretString,
}

impl MintedCredential {
    /// The proxy URL for `_meta.ti.egressProxy`.
    pub fn proxy_url(&self, port: u16) -> SecretString {
        SecretString::new(format!(
            "http://{}:{}@127.0.0.1:{port}",
            self.id,
            self.secret.expose()
        ))
    }
}

struct Entry {
    scope: CredentialScope,
    secret_hash: [u8; 32],
    /// Sends `true` once the credential has ended.
    ended: watch::Sender<bool>,
}

/// A verified credential: its scope and a signal that fires when it ends.
pub struct Verified {
    pub id: String,
    pub scope: CredentialScope,
    pub ended: watch::Receiver<bool>,
}

#[derive(Clone, Default)]
pub struct EgressCredentials {
    inner: Arc<Mutex<HashMap<String, Entry>>>,
}

fn hash(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

impl EgressCredentials {
    pub fn mint(&self, scope: CredentialScope) -> MintedCredential {
        let id = format!("ti{}", random_token(12).expose().replace(['-', '_'], "x"));
        let secret = random_token(32);
        let (ended, _) = watch::channel(false);
        self.lock().insert(
            id.clone(),
            Entry {
                scope,
                secret_hash: hash(secret.expose()),
                ended,
            },
        );
        MintedCredential { id, secret }
    }

    /// Checks `id` and `secret` (from `Proxy-Authorization: Basic`). Ended
    /// or unknown credentials and wrong secrets give `None`.
    pub fn verify(&self, id: &str, secret: &str) -> Option<Verified> {
        let map = self.lock();
        let entry = map.get(id)?;
        if !ct_eq(&entry.secret_hash, &hash(secret)) {
            return None;
        }
        if *entry.ended.borrow() && !ti_break!("egress-skip-credential-expiry") {
            return None;
        }
        Some(Verified {
            id: id.to_string(),
            scope: entry.scope.clone(),
            ended: entry.ended.subscribe(),
        })
    }

    /// The command's process tree exited.
    pub fn command_exited(&self, id: &str) {
        self.end_where(|key, _| key == id);
    }

    /// The turn ended: every credential minted in it ends.
    pub fn end_turn(&self, chat_id: &str, turn_id: &str) {
        self.end_where(|_, scope| scope.chat_id == chat_id && scope.turn_id == turn_id);
    }

    /// Stop: every credential of the chat ends.
    pub fn revoke_chat(&self, chat_id: &str) {
        self.end_where(|_, scope| scope.chat_id == chat_id);
    }

    /// Project removed: every credential of the project ends.
    pub fn revoke_project(&self, project_id: &str) {
        self.end_where(|_, scope| scope.project_id == project_id);
    }

    /// App quit or harness restart: every credential ends.
    pub fn revoke_all(&self) {
        self.end_where(|_, _| true);
    }

    pub fn live_count(&self) -> usize {
        self.lock().len()
    }

    fn end_where(&self, pred: impl Fn(&str, &CredentialScope) -> bool) {
        if ti_break!("egress-skip-credential-expiry") {
            return;
        }
        let mut map = self.lock();
        let ended: Vec<String> = map
            .iter()
            .filter(|(id, entry)| pred(id, &entry.scope))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ended {
            if let Some(entry) = map.remove(&id) {
                let _ = entry.ended.send(true);
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Entry>> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn scope(chat: &str, turn: &str) -> CredentialScope {
        CredentialScope {
            project_id: "p1".into(),
            chat_id: chat.into(),
            turn_id: turn.into(),
            command: "git push".into(),
            tool_call_id: None,
        }
    }

    #[test]
    fn mint_verify_and_end() {
        let creds = EgressCredentials::default();
        let a = creds.mint(scope("c1", "t1"));
        let b = creds.mint(scope("c1", "t2"));
        let c = creds.mint(scope("c2", "t1"));
        assert!(creds.verify(&a.id, a.secret.expose()).is_some());
        assert!(creds.verify(&a.id, b.secret.expose()).is_none());
        assert!(creds.verify("nope", a.secret.expose()).is_none());
        let url = a.proxy_url(4242);
        assert_eq!(
            url.expose(),
            format!("http://{}:{}@127.0.0.1:4242", a.id, a.secret.expose())
        );
        assert!(url::Url::parse(url.expose()).is_ok());

        let live = creds.verify(&b.id, b.secret.expose()).unwrap();
        creds.end_turn("c1", "t2");
        assert!(*live.ended.borrow());
        assert!(creds.verify(&b.id, b.secret.expose()).is_none());
        assert!(creds.verify(&a.id, a.secret.expose()).is_some());

        creds.command_exited(&a.id);
        assert!(creds.verify(&a.id, a.secret.expose()).is_none());
        creds.revoke_chat("c2");
        assert!(creds.verify(&c.id, c.secret.expose()).is_none());
        assert_eq!(creds.live_count(), 0);
    }
}
