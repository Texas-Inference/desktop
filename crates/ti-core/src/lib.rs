//! Texas Inference core logic. No Tauri dependency, testable headless.

#[macro_use]
pub mod breaks;

pub mod account_plan;
pub mod app;
pub mod attestation;
pub mod board;

pub mod clock;
pub mod consent;
pub mod corelog;

pub mod egress;
pub mod eval_lab;
pub mod events;
pub mod harness;
pub mod keychain;
pub mod loop_engine;
pub mod mcp;
pub mod model_proxy;
pub mod net;
pub mod oauth;
pub mod paths;
pub mod policy;
pub mod projects;
pub mod quota_governor;
pub mod secret;
pub mod shellcheck;
pub mod smoke;
pub mod store;
pub mod terminal;
pub mod transport;
pub mod ulid;
pub mod updater;
pub mod voice;
pub mod watcher;
pub mod zipw;

#[cfg(test)]
mod testutil;

/// Acquires a `Mutex`, recovering from poison rather than panicking.
pub(crate) fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Boxed future used by the object-safe async traits of the core.
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
