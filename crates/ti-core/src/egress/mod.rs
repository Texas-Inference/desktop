//! Egress: the core's own HTTPS client and the CONNECT proxy for approved
//! shell commands (spec 6.5, BE-8).

pub mod client;
pub mod credential;
pub mod grants;
pub mod host;
pub mod log;
pub mod peer;
pub mod proxy;

pub use client::EgressClient;
pub use credential::{CredentialScope, EgressCredentials, MintedCredential};
pub use grants::{EgressChoice, EgressGrants, GrantStore};
pub use log::EgressLog;
pub use peer::{AgentPid, PeerLookup, SystemPeerLookup};
pub use proxy::{EgressAsk, EgressPrompter, EgressProxy, EgressProxyOptions, UiEgressPrompter};
