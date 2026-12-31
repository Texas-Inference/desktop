//! Egress host grants per project (spec 6.5, 6.9). Deny is never saved.
//! "Allow for this app session" lives in memory. "Always allow this host in
//! this project" is kept per project registry id, through a `GrantStore`
//! (step 5 stores it in `app_data/egress.json` with an HMAC), never in the
//! project folder.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The user's answer to an `egress_request` (`answer_egress`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EgressChoice {
    /// Allow this one connection only. Nothing is recorded.
    Once,
    /// Allow for this app session.
    Session,
    /// Always allow this host in this project.
    Always,
    Deny,
}

/// Known host groups, offered together on the first host of the group.
pub const HOST_GROUPS: [(&str, &[&str]); 3] = [
    (
        "GitHub",
        &[
            "github.com",
            "api.github.com",
            "uploads.github.com",
            "codeload.github.com",
            "objects.githubusercontent.com",
        ],
    ),
    ("npm", &["registry.npmjs.org"]),
    (
        "crates.io",
        &["index.crates.io", "static.crates.io", "crates.io"],
    ),
];

/// The group of an ASCII host, if any.
pub fn group_of(host: &str) -> Option<(&'static str, &'static [&'static str])> {
    HOST_GROUPS
        .iter()
        .copied()
        .find(|(_, hosts)| hosts.contains(&host))
}

/// Persistence for always grants. Implemented by the HMAC store in step 5.
pub trait GrantStore: Send + Sync {
    fn load(&self) -> HashMap<String, BTreeSet<String>>;
    fn save(&self, grants: &HashMap<String, BTreeSet<String>>);
}

#[derive(Default)]
struct Inner {
    session: HashSet<(String, String)>,
    always: HashMap<String, BTreeSet<String>>,
}

#[derive(Clone)]
pub struct EgressGrants {
    inner: Arc<Mutex<Inner>>,
    store: Option<Arc<dyn GrantStore>>,
}

impl Default for EgressGrants {
    fn default() -> Self {
        Self::new(None)
    }
}

impl EgressGrants {
    pub fn new(store: Option<Arc<dyn GrantStore>>) -> Self {
        let always = store.as_ref().map(|s| s.load()).unwrap_or_default();
        Self {
            inner: Arc::new(Mutex::new(Inner {
                session: HashSet::new(),
                always,
            })),
            store,
        }
    }

    pub fn is_granted(&self, project_id: &str, host: &str) -> bool {
        let inner = self.lock();
        if inner
            .session
            .contains(&(project_id.to_string(), host.to_string()))
        {
            return true;
        }
        if ti_break!("egress-global-always") {
            return inner.always.values().any(|hosts| hosts.contains(host));
        }
        inner
            .always
            .get(project_id)
            .is_some_and(|hosts| hosts.contains(host))
    }

    /// Records a choice for `hosts` (one host, or a whole group). Deny is
    /// not recorded.
    pub fn record(&self, project_id: &str, hosts: &[&str], choice: EgressChoice) {
        let mut inner = self.lock();
        match choice {
            EgressChoice::Deny | EgressChoice::Once => {}
            EgressChoice::Session => {
                for host in hosts {
                    inner
                        .session
                        .insert((project_id.to_string(), host.to_string()));
                }
            }
            EgressChoice::Always => {
                let set = inner.always.entry(project_id.to_string()).or_default();
                for host in hosts {
                    set.insert(host.to_string());
                }
                if let Some(store) = &self.store {
                    store.save(&inner.always);
                }
            }
        }
    }

    /// Hosts always allowed in a project (Settings, Network).
    pub fn always_hosts(&self, project_id: &str) -> Vec<String> {
        self.lock()
            .always
            .get(project_id)
            .map(|hosts| hosts.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Hosts allowed for this app session in a project.
    pub fn session_hosts(&self, project_id: &str) -> Vec<String> {
        let mut hosts: Vec<String> = self
            .lock()
            .session
            .iter()
            .filter(|(p, _)| p == project_id)
            .map(|(_, h)| h.clone())
            .collect();
        hosts.sort();
        hosts
    }

    /// Revokes a host in a project, saved and session grants both. True
    /// when something was removed.
    pub fn revoke(&self, project_id: &str, host: &str) -> bool {
        let mut inner = self.lock();
        let session = inner
            .session
            .remove(&(project_id.to_string(), host.to_string()));
        let always = inner
            .always
            .get_mut(project_id)
            .is_some_and(|hosts| hosts.remove(host));
        if always && let Some(store) = &self.store {
            store.save(&inner.always);
        }
        session || always
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn once_records_nothing_and_revoke_removes_both_kinds() {
        let grants = EgressGrants::default();
        grants.record("A", &["once.example"], EgressChoice::Once);
        assert!(!grants.is_granted("A", "once.example"));
        grants.record("A", &["s.example"], EgressChoice::Session);
        grants.record("A", &["a.example"], EgressChoice::Always);
        grants.record("B", &["b.example"], EgressChoice::Always);
        assert_eq!(grants.always_hosts("A"), ["a.example"]);
        assert_eq!(grants.session_hosts("A"), ["s.example"]);
        assert!(grants.revoke("A", "a.example"));
        assert!(grants.revoke("A", "s.example"));
        assert!(!grants.revoke("A", "b.example"));
        assert!(!grants.is_granted("A", "a.example"));
        assert!(!grants.is_granted("A", "s.example"));
        assert!(grants.is_granted("B", "b.example"));
    }

    #[test]
    fn grants_are_per_project_and_deny_is_not_saved() {
        let grants = EgressGrants::default();
        grants.record("A", &["example.com"], EgressChoice::Always);
        grants.record("A", &["session.example"], EgressChoice::Session);
        grants.record("A", &["denied.example"], EgressChoice::Deny);
        assert!(grants.is_granted("A", "example.com"));
        assert!(grants.is_granted("A", "session.example"));
        assert!(!grants.is_granted("A", "denied.example"));
        assert!(!grants.is_granted("B", "example.com"));
        assert!(!grants.is_granted("B", "session.example"));
    }

    #[test]
    fn groups_cover_the_spec_hosts() {
        assert_eq!(group_of("api.github.com").unwrap().0, "GitHub");
        assert_eq!(group_of("registry.npmjs.org").unwrap().0, "npm");
        assert_eq!(group_of("static.crates.io").unwrap().0, "crates.io");
        assert!(group_of("xn--gthub-n2e.com").is_none());
    }

    #[test]
    fn always_grants_go_through_the_store() {
        #[derive(Default)]
        struct Store(Mutex<Vec<HashMap<String, BTreeSet<String>>>>);
        impl GrantStore for Store {
            fn load(&self) -> HashMap<String, BTreeSet<String>> {
                HashMap::from([(
                    "A".to_string(),
                    BTreeSet::from(["saved.example".to_string()]),
                )])
            }
            fn save(&self, grants: &HashMap<String, BTreeSet<String>>) {
                self.0.lock().unwrap().push(grants.clone());
            }
        }
        let store = Arc::new(Store::default());
        let grants = EgressGrants::new(Some(store.clone()));
        assert!(grants.is_granted("A", "saved.example"));
        grants.record("A", &["x.example"], EgressChoice::Session);
        assert!(
            store.0.lock().unwrap().is_empty(),
            "session grants are never saved"
        );
        grants.record("A", &["y.example"], EgressChoice::Always);
        assert_eq!(store.0.lock().unwrap().len(), 1);
    }
}
