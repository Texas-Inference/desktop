//! The app's `Core` (crate `ti-core`), started at launch outside smoke mode,
//! and the sink that sends every `CoreEvent` to the UI on `core://event`.

use std::path::PathBuf;
use std::sync::Arc;

use tauri::{AppHandle, Emitter};
use ti_core::app::{CommandError, Core, CoreOptions};
use ti_core::events::{CoreEvent, EventSink};
use ti_core::keychain::KeyringStore;
use ti_core::paths::AppPaths;
use tokio::sync::RwLock;

use crate::notify::Notifications;

/// The core log (audit minor 3), installed once at launch.
pub static CORE_LOG: std::sync::OnceLock<ti_core::corelog::CoreLogHandle> =
    std::sync::OnceLock::new();

/// Installs the redacting, rotating core log as the global subscriber.
pub fn install_core_log() {
    let Some(paths) = AppPaths::platform_default() else {
        return;
    };
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let handle = ti_core::corelog::CoreLogHandle(Arc::new(ti_core::corelog::CoreLog::new(
        paths.logs().join("core.log"),
        ti_core::corelog::CORE_LOG_CAP,
        home,
    )));
    if tracing::subscriber::set_global_default(handle.clone()).is_ok() {
        let _ = CORE_LOG.set(handle);
    }
}

/// The event channel the UI listens on (spec 7).
pub const EVENT_CHANNEL: &str = "core://event";

/// Sends core events to the webview, and OS notifications for the ones
/// that need the user while the window is not focused.
pub struct TauriSink {
    app: AppHandle,
    notifications: Notifications,
}

impl TauriSink {
    pub fn new(app: AppHandle) -> Self {
        Self {
            app,
            notifications: Notifications::default(),
        }
    }
}

impl EventSink for TauriSink {
    fn emit(&self, event: CoreEvent) {
        self.notifications.on_event(&self.app, &event);
        if let Err(err) = self.app.emit(EVENT_CHANNEL, &event) {
            eprintln!("core://event emit failed: {err}");
        }
    }
}

/// The running core, replaced when the API key changes (the transport holds
/// the key).
#[derive(Default, Clone)]
pub struct CoreState(pub Arc<RwLock<Option<Core>>>);

impl CoreState {
    pub async fn get(&self) -> Result<Core, CommandError> {
        self.0
            .read()
            .await
            .clone()
            .ok_or_else(|| CommandError::new("core_not_ready", "The app is still starting."))
    }
}

/// The sidecar `ti-agent` next to the app executable.
pub fn sidecar(name: &str) -> PathBuf {
    let dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
        .unwrap_or_default();
    if cfg!(windows) {
        dir.join(format!("{name}.exe"))
    } else {
        dir.join(name)
    }
}

/// Starts a core with the OS keychain and this OS's app folders.
pub async fn start(app: AppHandle) -> Result<Core, CommandError> {
    let paths = AppPaths::platform_default()
        .ok_or_else(|| CommandError::new("app_data", "The app data folder could not be found."))?;
    let mut options = CoreOptions::new(paths, sidecar("ti-agent"), Arc::new(KeyringStore::new()));
    // The daily and weekly reports build at the first start of a day.
    options.auto_reports = true;
    let core = Core::start(options, Arc::new(TauriSink::new(app))).await?;
    if let Some(log) = CORE_LOG.get() {
        log.0.set_secrets(&core.log_secrets());
    }
    Ok(core)
}

/// (Re)starts the core into the state.
pub async fn restart(app: AppHandle, state: &CoreState) -> Result<(), CommandError> {
    let old = state.0.write().await.take();
    if let Some(old) = old {
        old.quit();
    }
    let core = start(app).await?;
    *state.0.write().await = Some(core);
    Ok(())
}
