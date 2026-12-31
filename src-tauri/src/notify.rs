//! OS notifications (spec 10.2) from the events the core emits. The core's
//! `Notifier` decides (fixed texts, one setting per kind, only approvals a
//! person must answer). This sends a notice only while the main window is
//! not focused, through `tauri-plugin-notification` called from Rust.

use std::sync::{Arc, Mutex};

use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_notification::{NotificationExt, PermissionState};
use ti_core::app::notify::{APPROVAL_GRACE, Action, Notice, NotificationSettings, Notifier};
use ti_core::events::CoreEvent;

use crate::core_state::CoreState;

#[derive(Clone, Default)]
pub struct Notifications(Arc<Mutex<Notifier>>);

fn focused<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.get_webview_window("main")
        .and_then(|w| w.is_focused().ok())
        .unwrap_or(true)
}

fn settings<R: Runtime>(app: &AppHandle<R>) -> NotificationSettings {
    app.try_state::<CoreState>()
        .and_then(|state| {
            state
                .0
                .try_read()
                .ok()
                .and_then(|g| g.as_ref().map(|c| c.notification_settings()))
        })
        .unwrap_or_default()
}

fn send<R: Runtime>(app: &AppHandle<R>, notice: &Notice) {
    if focused(app) {
        return;
    }
    let n = app.notification();
    if !matches!(n.permission_state(), Ok(PermissionState::Granted)) {
        let _ = n.request_permission();
    }
    let _ = n.builder().title(notice.title).body(notice.body).show();
}

impl Notifications {
    pub fn on_event<R: Runtime>(&self, app: &AppHandle<R>, event: &CoreEvent) {
        let action = self
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .on_event(event, settings(app));
        match action {
            Action::None => {}
            Action::Notify(notice) => send(app, &notice),
            Action::CheckLater(id) => {
                let app = app.clone();
                let notifier = self.0.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(APPROVAL_GRACE).await;
                    let due = notifier.lock().unwrap_or_else(|p| p.into_inner()).due(&id);
                    if let Some(notice) = due {
                        send(&app, &notice);
                    }
                });
            }
        }
    }
}
