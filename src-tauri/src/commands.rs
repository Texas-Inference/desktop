//! Commands the UI may call (spec 7). Each one is listed in `build.rs` and
//! granted in `capabilities/default.json`. They are thin: each reaches the
//! headless `Core` in `ti-core`. Commands that widen what the agent may do
//! or run a program ask a native confirm from Rust first (spec 6.15), so
//! script in the webview cannot approve itself.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use ti_core::account_plan::{AccountPlanSnapshot, fetch_account_plan_with_secret};
use ti_core::app::history::ChatHistory;
use ti_core::app::notify::NotificationSettings;
use ti_core::app::probation::{ProbationDecideResponse, ProbationDecision, ProbationListResponse};
use ti_core::app::reports::MorningDigestResponse;
use ti_core::app::rules::RuleDraft;
use ti_core::app::settings::AgentSettings;
use ti_core::app::{
    AppStatus, CommandError, CommandResult, ConnectLocalServerResult, EgressGrantList, OpenPurpose,
};
use ti_core::events::{ChatMeta, EscalationOptionKind, Process, ProjectMeta, Report, ReportPeriod};
use ti_core::keychain::{Account, KeyringStore, SecretStore};
use ti_core::loop_engine::{
    LoopControlAction, LoopControlResponse, LoopEnqueueResponse, LoopStatusResponse,
};
use ti_core::mcp::McpServer;
use ti_core::oauth::{OAuthCompleteResult, OAuthManager, OAuthStartResult};
use ti_core::secret::SecretString;
use ti_core::updater::UpdateCheck;

use crate::core_state::{self, CoreState};
use crate::smoke::{self, HarnessSmokeState, ReadyOutcome, SmokeState};

/// The UI calls this once the shell has rendered, with the `data-region`
/// values it found. In smoke mode the core waits for the harness launch
/// (bounded by the 90 s smoke timer), writes the report, and exits. Outside
/// smoke mode it does nothing.
#[tauri::command]
pub async fn smoke_ready(
    app: AppHandle,
    state: State<'_, SmokeState>,
    harness: State<'_, HarnessSmokeState>,
    regions: Vec<String>,
) -> Result<(), String> {
    if !state.enabled() {
        return Ok(());
    }
    let result = harness.wait(Duration::from_secs(75)).await;
    if let ReadyOutcome::Exit(code) = smoke::on_ready(&state, regions, result) {
        app.exit(code);
    }
    Ok(())
}

/// A native OK or Cancel dialog, raised from Rust. True only when the user
/// presses the confirm button.
async fn confirm(app: &AppHandle, title: &str, message: String, ok: &str) -> bool {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .message(message)
        .title(title)
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            ok.to_string(),
            "Cancel".into(),
        ))
        .show(move |answer| {
            let _ = tx.send(answer);
        });
    rx.await.unwrap_or(false)
}

fn declined() -> CommandError {
    CommandError::new("cancelled", "Cancelled.")
}

/// Shows a file in the OS file manager.
fn reveal(target: &std::path::Path) -> CommandResult<()> {
    if cfg!(target_os = "macos") {
        os_open(&[std::ffi::OsStr::new("-R"), target.as_os_str()])
    } else if cfg!(windows) {
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(target.as_os_str());
        os_open(&[arg.as_os_str()])
    } else {
        os_open(&[target.parent().unwrap_or(target).as_os_str()])
    }
}

// ---- app ----

#[tauri::command]
pub async fn app_status(core: State<'_, CoreState>) -> CommandResult<AppStatus> {
    Ok(core.get().await?.app_status())
}

/// `set_api_key`: validated with `GET /v1/models`, stored in the keychain,
/// and only `{ set: true }` comes back. The core restarts with the new key.
#[tauri::command]
pub async fn set_api_key(
    app: AppHandle,
    core: State<'_, CoreState>,
    key: String,
) -> CommandResult<Value> {
    let store = Arc::new(KeyringStore::new());
    let validator = ti_core::transport::pooled::ModelsKeyValidator::new();
    ti_core::keychain::set_api_key(store.as_ref(), &validator, SecretString::new(key))
        .await
        .map_err(|e| CommandError::new("api_key", e.to_string()))?;
    if let Some(paths) = ti_core::paths::AppPaths::platform_default() {
        ti_core::app::clear_local_endpoint(&paths, store)?;
    }
    core_state::restart(app, &core).await?;
    Ok(serde_json::json!({ "set": true }))
}

/// The native confirm text shown before routing inference to a local HTTP server.
pub fn connect_local_server_confirm_text(normalized_url: &str) -> String {
    format!(
        "Route all prompts and code to the local HTTP server at {normalized_url}?\n\nTraffic to a loopback server uses cleartext HTTP with no hardware attestation or client-side encryption."
    )
}

/// Validates a loopback GPU/local OpenAI-compatible server (`127.0.0.1` or
/// `[::1]` only), requires a native confirm from Rust (spec 6.15), verifies
/// `/models` with an optional Bearer key, persists the URL in HMAC-protected
/// `settings.json` and the optional key in the OS keychain, and restarts
/// the core so primary chat routes to that loopback server.
#[tauri::command]
pub async fn connect_local_server(
    app: AppHandle,
    core: State<'_, CoreState>,
    base_url: String,
    api_key: Option<String>,
) -> CommandResult<ConnectLocalServerResult> {
    let normalized = ti_core::app::normalize_local_server_url(&base_url)?;
    if !confirm(
        &app,
        "Connect to local inference server",
        connect_local_server_confirm_text(&normalized),
        "Connect",
    )
    .await
    {
        return Err(declined());
    }
    let paths = ti_core::paths::AppPaths::platform_default()
        .ok_or_else(|| CommandError::new("app_data", "The app data folder could not be found."))?;
    let store = Arc::new(KeyringStore::new());
    let result = ti_core::app::connect_local_server(&paths, store, &normalized, api_key).await?;
    core_state::restart(app, &core).await?;
    Ok(result)
}

/// Starts a 1-click PKCE OAuth loopback sign-in flow against Texas Inference
/// Cloud Console (`https://console.texasinference.ai/oauth/authorize`), opens
/// the OS browser when available, and returns the authorize URL + session id.
#[tauri::command]
pub async fn oauth_start(oauth: State<'_, OAuthManager>) -> CommandResult<OAuthStartResult> {
    let (session_id, authorize_url, expires_at_ms) = oauth.start_default().await?;
    let browser_opened = os_open(&[std::ffi::OsStr::new(&authorize_url)]).is_ok();
    Ok(OAuthStartResult {
        session_id,
        authorize_url,
        browser_opened,
        expires_at_ms,
    })
}

/// Waits for the single-use loopback OAuth callback, exchanges the code with
/// PKCE verifier, stores the API token strictly in the OS keychain, and
/// restarts the core into the signed-in state.
#[tauri::command]
pub async fn oauth_complete(
    app: AppHandle,
    core: State<'_, CoreState>,
    oauth: State<'_, OAuthManager>,
    session_id: String,
) -> CommandResult<OAuthCompleteResult> {
    let paths = ti_core::paths::AppPaths::platform_default()
        .ok_or_else(|| CommandError::new("app_data", "The app data folder could not be found."))?;
    let store = Arc::new(KeyringStore::new());
    let result = oauth.complete(&session_id, &paths, store).await?;
    core_state::restart(app, &core).await?;
    Ok(result)
}

/// Cancels an active pending OAuth loopback sign-in session.
#[tauri::command]
pub async fn oauth_cancel(oauth: State<'_, OAuthManager>, session_id: String) -> CommandResult<()> {
    oauth.cancel(&session_id);
    Ok(())
}

/// Fetches the signed-in organization's brand, active plan, plan credits, and
/// brand-filtered plans from `GET https://console.texasinference.ai/v1/account/plan`.
#[tauri::command]
pub async fn get_account_plan(core: State<'_, CoreState>) -> CommandResult<AccountPlanSnapshot> {
    if core.get().await?.app_status().local_endpoint.is_some() {
        return Err(CommandError::new(
            "local_mode",
            "Connected to a local server; cloud plan details are unavailable.",
        ));
    }
    let store = KeyringStore::new();
    let api_key = tokio::task::spawn_blocking(move || store.get(&Account::ApiKey))
        .await
        .map_err(|e| CommandError::new("account_plan_keychain", e.to_string()))?
        .map_err(|_| {
            CommandError::new(
                "no_api_key",
                "Sign in with Texas Inference or save an API key to view your plan.",
            )
        })?;
    fetch_account_plan_with_secret(&api_key).await
}

#[tauri::command]
pub async fn clear_api_key(app: AppHandle, core: State<'_, CoreState>) -> CommandResult<()> {
    let store = Arc::new(KeyringStore::new());
    match store.delete(&Account::ApiKey) {
        Ok(()) | Err(ti_core::keychain::KeychainError::NotFound) => {}
        Err(e) => return Err(CommandError::new(e.code(), e.to_string())),
    }
    if let Some(paths) = ti_core::paths::AppPaths::platform_default() {
        ti_core::app::clear_local_endpoint(&paths, store)?;
    }
    core_state::restart(app, &core).await
}

#[tauri::command]
pub async fn list_models(core: State<'_, CoreState>) -> CommandResult<Value> {
    core.get().await?.list_models().await
}

#[tauri::command]
pub async fn set_model(core: State<'_, CoreState>, model: String) -> CommandResult<()> {
    core.get().await?.set_model(&model)
}

#[tauri::command]
pub async fn pick_folder(
    app: AppHandle,
    board_roots: State<'_, BoardRootAllowlist>,
) -> CommandResult<Option<String>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog().file().pick_folder(move |folder| {
        let _ = tx.send(folder.and_then(|f| f.into_path().ok()));
    });
    let picked = rx.await.ok().flatten();
    if let Some(ref path) = picked
        && let Ok(canonical) = ti_core::board::canonicalize_board_root(path)
    {
        board_roots.allow(canonical);
    }
    Ok(picked.map(|p| p.display().to_string()))
}

#[tauri::command]
pub async fn set_windows_commands(
    app: AppHandle,
    core: State<'_, CoreState>,
    on: bool,
) -> CommandResult<()> {
    if on
        && !confirm(
            &app,
            "Allow agent commands and local MCP servers",
            "On Windows, commands the agent runs are not network-contained yet. A command you approve can reach the internet directly and can read the saved API key.".into(),
            "Allow",
        )
        .await
    {
        return Err(declined());
    }
    core.get().await?.set_windows_commands(on)
}

#[tauri::command]
pub async fn refresh_path(core: State<'_, CoreState>) -> CommandResult<Option<String>> {
    Ok(core.get().await?.refresh_path().await)
}

#[tauri::command]
pub async fn egress_log(core: State<'_, CoreState>) -> CommandResult<Value> {
    serde_json::to_value(core.get().await?.egress_log())
        .map_err(|e| CommandError::new("egress_log", e.to_string()))
}

#[tauri::command]
pub async fn set_log_level(core: State<'_, CoreState>, level: String) -> CommandResult<()> {
    core.get().await?.set_log_level(&level)
}

/// `export_diagnostics`: a native save dialog, the redacted zip, then the
/// file shown in Finder or Explorer. Returns the path, or `None` when the
/// user cancels the dialog.
#[tauri::command]
pub async fn export_diagnostics(
    app: AppHandle,
    core: State<'_, CoreState>,
) -> CommandResult<Option<String>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Save diagnostics")
        .set_file_name("texas-inference-diagnostics.zip")
        .add_filter("Zip archive", &["zip"])
        .save_file(move |path| {
            let _ = tx.send(path.and_then(|p| p.into_path().ok()));
        });
    let Some(path) = rx.await.ok().flatten() else {
        return Ok(None);
    };
    let written = core.get().await?.export_diagnostics(&path)?;
    let _ = reveal(&written);
    Ok(Some(written.display().to_string()))
}

#[tauri::command]
pub async fn reset_agent_permissions(
    app: AppHandle,
    core: State<'_, CoreState>,
) -> CommandResult<()> {
    if !confirm(
        &app,
        "Reset the agent's permission file",
        "The agent's permission file was changed outside the app. Reset it to empty and start the agent?".into(),
        "Reset",
    )
    .await
    {
        return Err(declined());
    }
    core.get().await?.reset_agent_permissions()
}

/// "Check for updates" (spec 6.14). "Updates not configured" until the
/// founder adds the public key.
#[tauri::command]
pub async fn check_updates(app: AppHandle) -> CommandResult<UpdateCheck> {
    Ok(crate::updater::check(&app).await)
}

/// Installs a checked update after a confirm. Refused without a key.
#[tauri::command]
pub async fn install_update(app: AppHandle, core: State<'_, CoreState>) -> CommandResult<()> {
    let version = crate::updater::install_plan(
        &crate::updater::config(),
        crate::updater::verified_version(),
    )
    .map_err(|m| CommandError::new("update_not_ready", m))?;
    if !confirm(
        &app,
        "Install the update",
        format!("Install Texas Inference {version}? Its signature verified. Running turns stop, the agent and its MCP servers quit, and the app restarts after the update installs."),
        "Install and restart",
    )
    .await
    {
        return Err(declined());
    }
    let running = core.0.read().await.clone();
    crate::updater::install(&app, running, &version).await
}

/// Version, Goose commit, and whether updates are configured (About).
#[tauri::command]
pub async fn app_info() -> CommandResult<Value> {
    let (commit, patches) = ti_core::app::diagnostics::goose_pin();
    Ok(serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "gooseCommit": commit,
        "patches": patches.len(),
        "updatesConfigured": crate::updater::config().is_ok(),
        "os": std::env::consts::OS,
    }))
}

/// Settings, Agent and Notifications.
#[tauri::command]
pub async fn get_settings(core: State<'_, CoreState>) -> CommandResult<AgentSettings> {
    Ok(core.get().await?.agent_settings())
}

/// Turning auto mode on for new projects widens what the agent may do
/// without asking, so it needs a native confirm (audit minor 9).
#[tauri::command]
pub async fn set_agent_settings(
    app: AppHandle,
    core: State<'_, CoreState>,
    auto_mode_default: bool,
    subagent_max_turns: u32,
    notifications: NotificationSettings,
) -> CommandResult<AgentSettings> {
    let core = core.get().await?;
    let widening = auto_mode_widens(core.agent_settings().auto_mode_default, auto_mode_default);
    if widening
        && !confirm(
            &app,
            "Auto mode for new projects",
            "New projects will start with auto mode on: edits and commands that stay inside the project run without asking. It still asks for anything outside the project, new network hosts, protected files, deletes, and history rewrites.".into(),
            "Turn on",
        )
        .await
    {
        return Err(declined());
    }
    core.set_agent_settings(auto_mode_default, subagent_max_turns, notifications)
}

/// True when a settings change turns auto mode on for new projects.
pub fn auto_mode_widens(before: bool, after: bool) -> bool {
    !before && after
}

// ---- projects ----

#[tauri::command]
pub async fn list_projects(core: State<'_, CoreState>) -> CommandResult<Vec<ProjectMeta>> {
    Ok(core.get().await?.list_projects())
}

/// The native confirm text shown before creating a new project folder.
pub fn create_project_confirm_text(parent: &std::path::Path, name: &str) -> String {
    let target = parent.join(name);
    format!(
        "Create a new project folder at {}?\n\nThe agent will be able to create and change files inside it.",
        target.display()
    )
}

#[tauri::command]
pub async fn create_project(
    app: AppHandle,
    core: State<'_, CoreState>,
    parent: String,
    name: String,
) -> CommandResult<ProjectMeta> {
    let parent_path = PathBuf::from(&parent);
    if !confirm(
        &app,
        "Create project folder",
        create_project_confirm_text(&parent_path, &name),
        "Create",
    )
    .await
    {
        return Err(declined());
    }
    core.get().await?.create_project(&parent_path, &name)
}

#[tauri::command]
pub async fn open_project(
    app: AppHandle,
    core: State<'_, CoreState>,
    folder: String,
) -> CommandResult<ProjectMeta> {
    if !confirm(
        &app,
        "Open this folder as a project",
        format!("The agent will be able to create and change files in {folder}."),
        "Open",
    )
    .await
    {
        return Err(declined());
    }
    core.get().await?.open_project(&PathBuf::from(folder))
}

#[tauri::command]
pub async fn locate_project(
    app: AppHandle,
    core: State<'_, CoreState>,
    project_id: String,
    folder: String,
) -> CommandResult<ProjectMeta> {
    if !confirm(
        &app,
        "Locate the project",
        format!("Use {folder} as this project's folder?"),
        "Use this folder",
    )
    .await
    {
        return Err(declined());
    }
    core.get()
        .await?
        .locate_project(&project_id, &PathBuf::from(folder))
}

#[tauri::command]
pub async fn remove_project(core: State<'_, CoreState>, project_id: String) -> CommandResult<()> {
    core.get().await?.remove_project(&project_id)
}

#[tauri::command]
pub async fn set_project_auto_mode(
    app: AppHandle,
    core: State<'_, CoreState>,
    project_id: String,
    on: bool,
) -> CommandResult<ProjectMeta> {
    let core = core.get().await?;
    let before = core.project_auto_mode(&project_id)?;
    if auto_mode_widens(before, on)
        && !confirm(
            &app,
            "Turn on auto mode for this project",
            "Edits and commands that stay inside this project will run without asking. The agent still asks for anything outside the project, new network hosts, protected files, deletes, and history rewrites.".into(),
            "Turn on",
        )
        .await
    {
        return Err(declined());
    }
    core.set_project_auto_mode(&project_id, on)
}

// ---- chats ----

#[tauri::command]
pub async fn list_chats(
    core: State<'_, CoreState>,
    project_id: String,
) -> CommandResult<Vec<ChatMeta>> {
    core.get().await?.list_chats(&project_id)
}

#[tauri::command]
pub async fn create_chat(
    core: State<'_, CoreState>,
    project_id: String,
) -> CommandResult<ChatMeta> {
    core.get().await?.create_chat(&project_id)
}

#[tauri::command]
pub async fn rename_chat(
    core: State<'_, CoreState>,
    chat_id: String,
    title: String,
) -> CommandResult<()> {
    core.get().await?.rename_chat(&chat_id, &title)
}

#[tauri::command]
pub async fn delete_chat(core: State<'_, CoreState>, chat_id: String) -> CommandResult<()> {
    core.get().await?.delete_chat(&chat_id)
}

#[tauri::command]
pub async fn load_chat(core: State<'_, CoreState>, chat_id: String) -> CommandResult<ChatHistory> {
    core.get().await?.load_chat(&chat_id)
}

#[tauri::command]
pub async fn send_prompt(
    core: State<'_, CoreState>,
    chat_id: String,
    text: String,
    source: Option<String>,
) -> CommandResult<()> {
    core.get()
        .await?
        .send_prompt(&chat_id, &text, source.as_deref())
        .await
}

#[tauri::command]
pub async fn cancel_turn(core: State<'_, CoreState>, chat_id: String) -> CommandResult<()> {
    core.get().await?.cancel_turn(&chat_id);
    Ok(())
}

#[tauri::command]
pub async fn compact_chat(core: State<'_, CoreState>, chat_id: String) -> CommandResult<()> {
    core.get().await?.compact_chat(&chat_id).await
}

#[tauri::command]
pub async fn set_auto_mode(
    app: AppHandle,
    core: State<'_, CoreState>,
    chat_id: String,
    on: bool,
) -> CommandResult<()> {
    let core = core.get().await?;
    let (chat_before, project_before) = core.chat_auto_mode(&chat_id)?;
    if (auto_mode_widens(chat_before, on) || auto_mode_widens(project_before, on))
        && !confirm(
            &app,
            "Turn on auto mode",
            "Edits and commands that stay inside this project will run without asking. The agent still asks for anything outside the project, new network hosts, protected files, deletes, and history rewrites.".into(),
            "Turn on",
        )
        .await
    {
        return Err(declined());
    }
    core.set_auto_mode(&chat_id, on)
}

#[tauri::command]
pub async fn answer_approval(
    core: State<'_, CoreState>,
    approval_id: String,
    option_id: String,
) -> CommandResult<bool> {
    Ok(core.get().await?.answer_approval(&approval_id, &option_id))
}

#[tauri::command]
pub async fn answer_egress(
    app: AppHandle,
    core: State<'_, CoreState>,
    request_id: String,
    answer: String,
) -> CommandResult<bool> {
    if answer == "always"
        && !confirm(
            &app,
            "Always allow this host",
            "The host will be allowed for every command in this project from now on.".into(),
            "Always allow",
        )
        .await
    {
        return Err(declined());
    }
    core.get().await?.answer_egress(&request_id, &answer)
}

#[tauri::command]
pub async fn answer_spend_pause(core: State<'_, CoreState>, resume: bool) -> CommandResult<()> {
    core.get().await?.answer_spend_pause(resume);
    Ok(())
}

#[tauri::command]
pub async fn answer_escalation(
    core: State<'_, CoreState>,
    chat_id: String,
    escalation_id: String,
    kind: EscalationOptionKind,
    text: Option<String>,
) -> CommandResult<()> {
    core.get()
        .await?
        .answer_escalation(&chat_id, &escalation_id, kind, text.as_deref())
        .await
}

#[tauri::command]
pub async fn list_processes(
    core: State<'_, CoreState>,
    chat_id: String,
) -> CommandResult<Vec<Process>> {
    Ok(core.get().await?.list_processes(&chat_id))
}

#[tauri::command]
pub async fn stop_process(
    core: State<'_, CoreState>,
    chat_id: String,
    pid: u32,
) -> CommandResult<bool> {
    Ok(core.get().await?.stop_process(&chat_id, pid))
}

// ---- files ----

#[tauri::command]
pub async fn list_tree(
    core: State<'_, CoreState>,
    project_id: String,
) -> CommandResult<Vec<String>> {
    core.get().await?.list_tree(&project_id)
}

#[tauri::command]
pub async fn read_file(
    core: State<'_, CoreState>,
    project_id: String,
    path: String,
) -> CommandResult<Option<String>> {
    core.get().await?.read_file(&project_id, &path)
}

/// Images up to 10 MB, base64.
#[tauri::command]
pub async fn read_file_bytes(
    core: State<'_, CoreState>,
    project_id: String,
    path: String,
) -> CommandResult<Option<String>> {
    core.get().await?.read_file_bytes(&project_id, &path)
}

#[tauri::command]
pub async fn file_diff(
    core: State<'_, CoreState>,
    project_id: String,
    path: String,
) -> CommandResult<Option<Value>> {
    core.get().await?.file_diff(&project_id, &path)
}

#[tauri::command]
pub async fn restore_file(
    app: AppHandle,
    core: State<'_, CoreState>,
    project_id: String,
    path: String,
) -> CommandResult<()> {
    if !confirm(&app, "Restore the previous version", format!("Replace {path} with the version from before the agent changed it? A file the agent created moves to the trash."), "Restore").await {
        return Err(declined());
    }
    core.get().await?.restore_file(&project_id, &path)
}

fn os_open(args: &[&std::ffi::OsStr]) -> CommandResult<()> {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program)
        .args(args)
        .spawn()
        .map(|_| ())
        .map_err(|e| CommandError::new("open", e.to_string()))
}

#[tauri::command]
pub async fn open_in_obsidian(
    core: State<'_, CoreState>,
    project_id: String,
    path: String,
) -> CommandResult<()> {
    let target = core
        .get()
        .await?
        .open_target(&project_id, &path, OpenPurpose::Obsidian)?;
    let url = format!(
        "obsidian://open?path={}",
        url_escape(&target.display().to_string())
    );
    os_open(&[std::ffi::OsStr::new(&url)])
}

fn url_escape(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Through pathguard like every file command (audit B3).
#[tauri::command]
pub async fn reveal_in_os(
    core: State<'_, CoreState>,
    project_id: String,
    path: String,
) -> CommandResult<()> {
    let target = core
        .get()
        .await?
        .open_target(&project_id, &path, OpenPurpose::Reveal)?;
    reveal(&target)
}

/// Only the spec 7 extensions, and only when the magic bytes match.
#[tauri::command]
pub async fn open_with_default_app(
    core: State<'_, CoreState>,
    project_id: String,
    path: String,
) -> CommandResult<()> {
    let target = core
        .get()
        .await?
        .open_target(&project_id, &path, OpenPurpose::DefaultApp)?;
    os_open(&[target.as_os_str()])
}

/// `http` and `https` links only, after a confirm.
#[tauri::command]
pub async fn open_link(app: AppHandle, url: String) -> CommandResult<()> {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return Err(CommandError::new(
            "link_refused",
            "Only http and https links open.",
        ));
    }
    if !confirm(
        &app,
        "Open link",
        format!("Open {url} in your browser?"),
        "Open",
    )
    .await
    {
        return Err(declined());
    }
    os_open(&[std::ffi::OsStr::new(&url)])
}

// ---- skills and MCP ----

#[tauri::command]
pub async fn list_skills(
    core: State<'_, CoreState>,
    project_id: String,
) -> CommandResult<Vec<Value>> {
    core.get().await?.list_skills(&project_id)
}

/// `import_skill`: a folder picker, then a native confirm naming the folder,
/// then the core copies regular files only into the bundled skill folder.
/// Returns the skill name, or `None` when the user cancels the picker.
#[tauri::command]
pub async fn import_skill(
    app: AppHandle,
    core: State<'_, CoreState>,
) -> CommandResult<Option<Value>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Choose a skill folder")
        .pick_folder(move |folder| {
            let _ = tx.send(folder.and_then(|f| f.into_path().ok()));
        });
    let Some(folder) = rx.await.ok().flatten() else {
        return Ok(None);
    };
    let name = folder
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !confirm(
        &app,
        "Import skill",
        format!(
            "Copy the skill {name} from {} into the app's skill folder? Only regular files are copied (no links, at most 500 files and 20 MB). An older copy of {name} is replaced. Every chat can load it.",
            folder.display()
        ),
        "Import",
    )
    .await
    {
        return Err(declined());
    }
    let core = core.get().await?;
    match core.import_skill(&folder, false) {
        Err(err) if err.code == "skill_in_project" => {
            // Second, explicit warning: an agent may have written this folder.
            if !confirm(
                &app,
                "This folder is inside a project",
                format!(
                    "{} is inside one of your projects, so an agent may have written or changed it. An imported skill is loaded by every chat. Import it anyway?",
                    folder.display()
                ),
                "Import anyway",
            )
            .await
            {
                return Err(declined());
            }
            core.import_skill(&folder, true).map(Some)
        }
        other => other.map(Some),
    }
}

/// Removes an imported skill (never a project's own skills), after a
/// native confirm (audit minor 9).
#[tauri::command]
pub async fn remove_skill(
    app: AppHandle,
    core: State<'_, CoreState>,
    name: String,
) -> CommandResult<()> {
    if !confirm(
        &app,
        "Remove skill",
        format!("Remove the imported skill {name}? Chats can no longer load it."),
        "Remove",
    )
    .await
    {
        return Err(declined());
    }
    core.get().await?.remove_skill(&name)
}

/// Settings, Network: the hosts a project may reach.
#[tauri::command]
pub async fn egress_grants(
    core: State<'_, CoreState>,
    project_id: String,
) -> CommandResult<EgressGrantList> {
    core.get().await?.egress_grants(&project_id)
}

/// Revoking only narrows what the agent may do, so it needs no confirm.
#[tauri::command]
pub async fn revoke_egress_grant(
    core: State<'_, CoreState>,
    project_id: String,
    host: String,
) -> CommandResult<bool> {
    core.get().await?.revoke_egress_grant(&project_id, &host)
}

#[tauri::command]
pub async fn mcp_list(
    core: State<'_, CoreState>,
    project_id: String,
) -> CommandResult<Vec<McpServer>> {
    Ok(core.get().await?.mcp_list(&project_id))
}

#[tauri::command]
pub async fn mcp_add(
    app: AppHandle,
    core: State<'_, CoreState>,
    project_id: String,
    name: String,
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
) -> CommandResult<McpServer> {
    let core = core.get().await?;
    let previous = core
        .mcp_list(&project_id)
        .into_iter()
        .find(|s| s.name == name);
    let text = mcp_confirm_text(previous.as_ref(), &command, &args, &env);
    let title = if previous.is_some() {
        "Change a local MCP server"
    } else {
        "Add a local MCP server"
    };
    if !confirm(&app, title, text, "Save server").await {
        return Err(declined());
    }
    core.mcp_add(&project_id, &name, &command, args, env)
}

#[tauri::command]
pub async fn mcp_remove(
    core: State<'_, CoreState>,
    project_id: String,
    name: String,
) -> CommandResult<()> {
    core.get().await?.mcp_remove(&project_id, &name)
}

/// The native confirm for adding or editing an MCP server (audit minor
/// 10): the full command, and on an edit that changes the command, which
/// saved secrets the new command will receive.
pub fn mcp_confirm_text(
    previous: Option<&McpServer>,
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
) -> String {
    let shown = std::iter::once(command.to_string())
        .chain(args.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ");
    let mut text = format!(
        "This server will run on your computer whenever a chat in this project starts:\n\n{shown}"
    );
    if let Some(previous) = previous {
        let old = std::iter::once(previous.command.clone())
            .chain(previous.args.iter().cloned())
            .collect::<Vec<_>>()
            .join(" ");
        let kept: Vec<&str> = env
            .iter()
            .filter(|(k, v)| {
                v.as_str() == ti_core::mcp::KEEP_SECRET && previous.secret_env.contains(k)
            })
            .map(|(k, _)| k.as_str())
            .collect();
        let kept_args = args.iter().filter(|a| a.contains("[secret]")).count();
        if old != shown && (!kept.is_empty() || kept_args > 0) {
            text.push_str(
                "\n\nThe command changed. It will receive these saved secrets from the keychain:",
            );
            for k in &kept {
                text.push_str(&format!("\n- {k}"));
            }
            if kept_args > 0 {
                text.push_str(&format!("\n- {kept_args} secret argument(s)"));
            }
        }
    }
    text
}

// ---- terminals ----

/// The user's own terminal app in a project folder, after a confirm.
#[tauri::command]
pub async fn open_terminal(
    app: AppHandle,
    core: State<'_, CoreState>,
    project_id: String,
    rel_path: String,
) -> CommandResult<()> {
    let folder = core
        .get()
        .await?
        .open_terminal_folder(&project_id, &rel_path)?;
    if !confirm(
        &app,
        "Open in Terminal",
        format!("Open your terminal in {}?", folder.display()),
        "Open",
    )
    .await
    {
        return Err(declined());
    }
    let spawned = external_terminal(&folder).spawn();
    spawned
        .map(|_| ())
        .map_err(|e| CommandError::new("open_terminal", e.to_string()))
}

/// The user's terminal app at `folder`. The folder is only ever the
/// working directory (or, on macOS, one argument to `open`), never text a
/// shell reads, so a name like `x&calc` runs nothing (audit M3).
pub fn external_terminal(folder: &std::path::Path) -> std::process::Command {
    if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("/usr/bin/open");
        command.args(["-a", "Terminal"]).arg(folder);
        command
    } else if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let mut exe = std::path::PathBuf::from(root);
        exe.push(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let mut command = std::process::Command::new(exe);
        command.args(["-NoLogo", "-NoExit"]).current_dir(folder);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NEW_CONSOLE
            command.creation_flags(0x0000_0010);
        }
        command
    } else {
        let mut command = std::process::Command::new("x-terminal-emulator");
        command.current_dir(folder);
        command
    }
}

/// Tracks integrated terminal sessions opened after a native Rust confirm
/// (spec 6.15). Any `terminal_write` targeting an unconfirmed session id is
/// refused before reaching the PTY.
#[derive(Default, Clone)]
pub struct ConfirmedTerminals(Arc<Mutex<HashSet<String>>>);

impl ConfirmedTerminals {
    pub fn allow(&self, terminal_id: String) {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(terminal_id);
    }

    pub fn revoke(&self, terminal_id: &str) {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(terminal_id);
    }

    pub fn require_confirmed(&self, terminal_id: &str) -> CommandResult<()> {
        let confirmed = self
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains(terminal_id);
        if confirmed {
            Ok(())
        } else {
            Err(CommandError::new(
                "terminal_unconfirmed",
                "This terminal session was not confirmed.",
            ))
        }
    }
}

/// The native confirm text shown before opening an integrated terminal PTY.
pub fn terminal_open_confirm_text(folder: &std::path::Path) -> String {
    format!(
        "Start an interactive shell inside {}?\n\nCommands run in this terminal execute as your user outside the agent sandbox.",
        folder.display()
    )
}

#[tauri::command]
pub async fn terminal_open(
    app: AppHandle,
    core: State<'_, CoreState>,
    confirmed: State<'_, ConfirmedTerminals>,
    project_id: String,
    cwd: String,
) -> CommandResult<String> {
    let core = core.get().await?;
    let folder = core.open_terminal_folder(&project_id, &cwd)?;
    if !confirm(
        &app,
        "Open integrated terminal",
        terminal_open_confirm_text(&folder),
        "Open terminal",
    )
    .await
    {
        return Err(declined());
    }
    let id = core.terminal_open(&project_id, &cwd)?;
    confirmed.allow(id.clone());
    Ok(id)
}

#[tauri::command]
pub async fn terminal_write(
    core: State<'_, CoreState>,
    confirmed: State<'_, ConfirmedTerminals>,
    terminal_id: String,
    data: String,
) -> CommandResult<()> {
    confirmed.require_confirmed(&terminal_id)?;
    core.get().await?.terminal_write(&terminal_id, &data)
}

#[tauri::command]
pub async fn terminal_resize(
    core: State<'_, CoreState>,
    terminal_id: String,
    cols: u16,
    rows: u16,
) -> CommandResult<()> {
    core.get().await?.terminal_resize(&terminal_id, cols, rows)
}

#[tauri::command]
pub async fn terminal_close(
    core: State<'_, CoreState>,
    confirmed: State<'_, ConfirmedTerminals>,
    terminal_id: String,
) -> CommandResult<()> {
    confirmed.revoke(&terminal_id);
    core.get().await?.terminal_close(&terminal_id)
}

// ---- reports (spec 10.7) ----

#[tauri::command]
pub async fn list_reports(core: State<'_, CoreState>) -> CommandResult<Vec<Report>> {
    Ok(core.get().await?.list_reports())
}

/// `generate_report(scope, period)`: a project id or `all`, `day` or
/// `week`. The report also arrives as `report_ready`.
#[tauri::command]
pub async fn generate_report(
    core: State<'_, CoreState>,
    scope: String,
    period: ReportPeriod,
) -> CommandResult<Report> {
    core.get().await?.generate_report(&scope, period).await
}

#[tauri::command]
pub async fn draft_rule(core: State<'_, CoreState>, lesson_id: String) -> CommandResult<RuleDraft> {
    core.get().await?.draft_rule(&lesson_id)
}

/// The text of a native confirm for a rule: the file and the added lines.
pub fn rule_confirm_text(draft: &RuleDraft) -> String {
    let added: Vec<&str> = draft
        .new
        .lines()
        .skip(draft.old.lines().count())
        .filter(|l| !l.trim().is_empty())
        .collect();
    let removed = if draft.removed.is_empty() {
        String::new()
    } else {
        format!(
            "\n\nInvisible characters were removed from the rule: {}.",
            draft.removed.join(", ")
        )
    };
    format!(
        "Add to {}:\n\n{}{removed}\n\nThe agent follows it from its next start.",
        draft.file,
        added.join("\n")
    )
}

/// `apply_rule`: written only after the native confirm that shows the
/// change, and only to the hints override in app data.
#[tauri::command]
pub async fn apply_rule(
    app: AppHandle,
    core: State<'_, CoreState>,
    lesson_id: String,
) -> CommandResult<RuleDraft> {
    let core = core.get().await?;
    core.apply_rule(&lesson_id, |draft| {
        let app = app.clone();
        async move {
            confirm(
                &app,
                "Approve this rule",
                rule_confirm_text(&draft),
                "Approve change",
            )
            .await
        }
    })
    .await
}

// ---- voice (AB-305) ----

/// Availability of local on-device speech-to-text (`whisper-cli`, `whisper-cpp`,
/// or `mlx_whisper`).
#[tauri::command]
pub async fn voice_status() -> CommandResult<ti_core::voice::VoiceStatus> {
    Ok(ti_core::voice::voice_status())
}

/// Transcribes a base64-encoded RIFF/WAVE payload using the configured local
/// Whisper CLI engine. Audio is written only to a `0o600` temp file with RAII
/// cleanup and never leaves the machine.
#[tauri::command]
pub async fn transcribe_audio(
    wav_base64: String,
    language: Option<String>,
) -> CommandResult<ti_core::voice::TranscriptResult> {
    ti_core::voice::transcribe_audio(wav_base64, language).await
}

/// Enqueues an item into a project's 24/7 Loop Engine queue (RFC-1 L2).
#[tauri::command]
pub async fn loop_enqueue(
    core: State<'_, CoreState>,
    project_id: String,
    title: String,
    prompt: String,
    start_stage: String,
    source: String,
    priority: Option<u32>,
) -> CommandResult<LoopEnqueueResponse> {
    core.get().await?.loop_enqueue(
        &project_id,
        title,
        prompt,
        &start_stage,
        source,
        priority.unwrap_or(0),
    )
}

/// Starts, pauses, resumes, or stops a project's 24/7 Loop Engine (RFC-1 L2).
#[tauri::command]
pub async fn loop_control(
    core: State<'_, CoreState>,
    project_id: String,
    action: LoopControlAction,
) -> CommandResult<LoopControlResponse> {
    core.get().await?.loop_control(&project_id, action)
}

/// Returns live 24/7 Loop Engine status, queue, limits, and quota snapshot (RFC-1 L2).
#[tauri::command]
pub async fn loop_status(
    core: State<'_, CoreState>,
    project_id: Option<String>,
) -> CommandResult<LoopStatusResponse> {
    core.get().await?.loop_status(project_id.as_deref())
}

/// Lists all candidate rules under the 7-day dogfooding probation protocol (RFC-1 L4).
#[tauri::command]
pub async fn probation_list(core: State<'_, CoreState>) -> CommandResult<ProbationListResponse> {
    core.get().await?.probation_list()
}

/// Applies a human decision (`promote`, `retire`, `extend`) on a probation rule (RFC-1 L4).
/// `promote` always raises a Rust native confirmation dialog showing the exact added line.
#[tauri::command]
pub async fn probation_decide(
    app: AppHandle,
    core: State<'_, CoreState>,
    rule_id: String,
    decision: ProbationDecision,
    expected_old: Option<String>,
) -> CommandResult<ProbationDecideResponse> {
    let core = core.get().await?;
    if decision == ProbationDecision::Promote {
        let preview = core.prepare_probation_promote(&rule_id, expected_old.as_deref())?;
        let text = format!(
            "Add to Agent hints (app override):\n\n{}\n\nThis rule passed 7-day dogfooding probation ({} invocations, {} catches, 0 regressions). The agent follows it from its next start.",
            preview.line, preview.rule.invocations, preview.rule.catches
        );
        if !confirm(&app, "Promote probation rule", text, "Promote rule").await {
            return Err(declined());
        }
        return core.probation_decide(&rule_id, decision, Some(&preview.expected_old), true);
    }
    core.probation_decide(&rule_id, decision, expected_old.as_deref(), false)
}

/// Returns the 5-minute Morning Executive Digest (RFC-1 L5).
#[tauri::command]
pub async fn morning_digest_get(
    core: State<'_, CoreState>,
    date: Option<String>,
) -> CommandResult<MorningDigestResponse> {
    core.get().await?.morning_digest_get(date.as_deref()).await
}

// ---- training & eval lab ----

fn eval_lab_app_data_dir() -> CommandResult<std::path::PathBuf> {
    let paths = ti_core::paths::AppPaths::platform_default()
        .ok_or_else(|| CommandError::new("app_data", "The app data folder could not be found."))?;
    Ok(paths.app_data().to_path_buf())
}

/// Returns saved shootout reports, human calibration grades, and live Cohen's kappa.
#[tauri::command]
pub async fn eval_lab_get_state() -> CommandResult<ti_core::eval_lab::EvalLabState> {
    let dir = eval_lab_app_data_dir()?;
    tokio::task::spawn_blocking(move || ti_core::eval_lab::load_eval_lab_state(&dir))
        .await
        .map_err(|e| CommandError::new("eval_store", format!("load task panicked: {e}")))?
}

/// Runs a NeMo Gym + vLLM shootout against loopback endpoints (or dry-run) and
/// persists the resulting report atomically.
#[tauri::command]
pub async fn eval_lab_run_shootout(
    gym_url: String,
    model_url: String,
    model_name: String,
    split: String,
    dry_run: bool,
) -> CommandResult<ti_core::eval_lab::ShootoutReport> {
    let dir = eval_lab_app_data_dir()?;
    let config = ti_core::eval_lab::EvalLabConfig {
        gym_url,
        model_url,
        model_name,
        split,
    };
    ti_core::eval_lab::run_shootout(&dir, config, dry_run).await
}

/// Persists one blind human grade and returns the updated calibration summary
/// with live Cohen's kappa.
#[tauri::command]
pub async fn eval_lab_record_grade(
    run_id: String,
    task_id: String,
    human_pass: bool,
    judge_pass: bool,
    critique: String,
) -> CommandResult<ti_core::eval_lab::CalibrationSummary> {
    let dir = eval_lab_app_data_dir()?;
    tokio::task::spawn_blocking(move || {
        ti_core::eval_lab::record_human_grade(
            &dir, run_id, task_id, human_pass, judge_pass, critique,
        )
    })
    .await
    .map_err(|e| CommandError::new("eval_store", format!("grade task panicked: {e}")))?
}

// ---- live board & team ops ----

/// Session allowlist of canonical workspace roots approved by the user via
/// the native folder picker or a native Rust confirmation dialog (spec 6.15).
#[derive(Default, Clone)]
pub struct BoardRootAllowlist(std::sync::Arc<std::sync::Mutex<std::collections::HashSet<PathBuf>>>);

impl BoardRootAllowlist {
    pub fn allow(&self, canonical_root: PathBuf) {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        guard.insert(canonical_root);
    }

    pub fn contains(&self, canonical_root: &std::path::Path) -> bool {
        let guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .iter()
            .any(|allowed| ti_core::board::is_within_root(allowed, canonical_root))
    }
}

fn is_board_root_preauthorized(
    canonical: &std::path::Path,
    project_roots: &[String],
    board_roots: &BoardRootAllowlist,
) -> bool {
    if board_roots.contains(canonical) {
        return true;
    }
    project_roots
        .iter()
        .any(|p| ti_core::board::is_within_root(std::path::Path::new(p), canonical))
}

async fn authorize_board_root(
    app: &AppHandle,
    core: &CoreState,
    board_roots: &BoardRootAllowlist,
    root: &str,
    write: bool,
) -> CommandResult<PathBuf> {
    let canonical = ti_core::board::canonicalize_board_root(std::path::Path::new(root))
        .map_err(|e| CommandError::new(e.code(), e.to_string()))?;

    let project_roots: Vec<String> = match core.get().await {
        Ok(c) => c.list_projects().into_iter().map(|p| p.root).collect(),
        Err(_) => Vec::new(),
    };

    if is_board_root_preauthorized(&canonical, &project_roots, board_roots) {
        return Ok(canonical);
    }

    let action = if write {
        "read and write board/meeting files inside"
    } else {
        "read board and meeting files inside"
    };
    let ok = confirm(
        app,
        "Allow board folder access",
        format!(
            "Allow Texas Inference to {action}:\n\n{}\n\nThis folder is not a registered project.",
            canonical.display()
        ),
        "Allow",
    )
    .await;
    if !ok {
        return Err(declined());
    }
    board_roots.allow(canonical.clone());
    Ok(canonical)
}

#[tauri::command]
pub async fn board_get_snapshot(
    app: AppHandle,
    core: State<'_, CoreState>,
    board_roots: State<'_, BoardRootAllowlist>,
    root: String,
) -> CommandResult<ti_core::board::BoardSnapshot> {
    let path = authorize_board_root(&app, &core, &board_roots, &root, false).await?;
    tokio::task::spawn_blocking(move || ti_core::board::load_snapshot(&path))
        .await
        .map_err(|e| CommandError::new("join", e.to_string()))?
        .map_err(|e| CommandError::new(e.code(), e.to_string()))
}

#[tauri::command]
pub async fn board_record_decision(
    app: AppHandle,
    core: State<'_, CoreState>,
    board_roots: State<'_, BoardRootAllowlist>,
    root: String,
    card_id: String,
    choice: String,
    note: String,
) -> CommandResult<ti_core::board::BoardSnapshot> {
    let path = authorize_board_root(&app, &core, &board_roots, &root, true).await?;
    tokio::task::spawn_blocking(move || {
        ti_core::board::record_decision(&path, &card_id, &choice, &note)
    })
    .await
    .map_err(|e| CommandError::new("join", e.to_string()))?
    .map_err(|e| CommandError::new(e.code(), e.to_string()))
}

#[tauri::command]
pub async fn board_call_meeting(
    app: AppHandle,
    core: State<'_, CoreState>,
    board_roots: State<'_, BoardRootAllowlist>,
    root: String,
    topic: String,
    participants: Vec<String>,
    agenda: String,
) -> CommandResult<ti_core::board::MeetingRoomSnapshot> {
    let path = authorize_board_root(&app, &core, &board_roots, &root, true).await?;
    tokio::task::spawn_blocking(move || {
        ti_core::board::create_bounded_meeting(&path, &topic, &participants, &agenda)
    })
    .await
    .map_err(|e| CommandError::new("join", e.to_string()))?
    .map_err(|e| CommandError::new(e.code(), e.to_string()))
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChromeDebugProbeResult {
    pub connected: bool,
    pub browser: Option<String>,
    pub detail: String,
}

const MAX_CHROME_PROBE_BYTES: u64 = 64 * 1024;

fn probe_chrome_debug_port_sync(port: u16) -> CommandResult<ChromeDebugProbeResult> {
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream};
    use std::time::Duration;

    if port < 1024 {
        return Err(CommandError::new(
            "invalid_port",
            "Chrome remote debugging port must be between 1024 and 65535.",
        ));
    }

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let timeout = Duration::from_secs(3);
    let mut stream = match TcpStream::connect_timeout(&addr, timeout) {
        Ok(s) => s,
        Err(_) => {
            return Ok(ChromeDebugProbeResult {
                connected: false,
                browser: None,
                detail: format!("Chrome remote debugging is not listening on 127.0.0.1:{port}."),
            });
        }
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let req = format!(
        "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return Ok(ChromeDebugProbeResult {
            connected: false,
            browser: None,
            detail: format!("Failed to reach Chrome DevTools on 127.0.0.1:{port}."),
        });
    }

    let mut raw = Vec::new();
    let _ = stream.take(MAX_CHROME_PROBE_BYTES).read_to_end(&mut raw);
    let text = String::from_utf8_lossy(&raw);
    let Some((headers, body)) = text.split_once("\r\n\r\n") else {
        return Ok(ChromeDebugProbeResult {
            connected: false,
            browser: None,
            detail: format!("Unexpected response from 127.0.0.1:{port}."),
        });
    };

    let status_code = headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    if status_code != 200 {
        return Ok(ChromeDebugProbeResult {
            connected: false,
            browser: None,
            detail: format!("Chrome returned HTTP {status_code} on port {port}."),
        });
    }

    let json_slice = match (body.find('{'), body.rfind('}')) {
        (Some(start), Some(end)) if end >= start => &body[start..=end],
        _ => body.trim(),
    };
    let browser = serde_json::from_str::<Value>(json_slice)
        .ok()
        .and_then(|v| v.get("Browser")?.as_str().map(str::to_string))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Chrome".to_string());

    Ok(ChromeDebugProbeResult {
        connected: true,
        browser: Some(browser.clone()),
        detail: format!("Connected to {browser} on 127.0.0.1:{port}."),
    })
}

/// Probes Chrome's loopback DevTools JSON endpoint (`http://127.0.0.1:<port>/json/version`)
/// from Rust so WebView CSP never blocks the local connection check.
#[tauri::command]
pub async fn probe_chrome_debug_port(port: u16) -> CommandResult<ChromeDebugProbeResult> {
    tokio::task::spawn_blocking(move || probe_chrome_debug_port_sync(port))
        .await
        .map_err(|e| CommandError::new("join", e.to_string()))?
}

/// Runs a live 4-step confidential security attestation check against the active
/// inference endpoint (loopback local server when configured, otherwise Texas Inference Cloud),
/// binding Step 1 strictly to the local client `TransportKind`.
#[tauri::command]
pub async fn verify_attestation(
    core: State<'_, CoreState>,
) -> CommandResult<ti_core::attestation::AttestationReport> {
    let core = core.get().await?;
    let local_endpoint = core.app_status().local_endpoint;
    let transport_kind = core.transport_kind();
    Ok(ti_core::attestation::verify_endpoint(local_endpoint.as_deref(), transport_kind).await)
}

/// Every command, for `build.rs`, the capability file, and the test that
/// keeps them in step with spec 7.
#[cfg(test)]
pub const COMMANDS: &[&str] = &[
    "smoke_ready",
    "app_status",
    "set_api_key",
    "clear_api_key",
    "list_models",
    "set_model",
    "pick_folder",
    "list_projects",
    "create_project",
    "open_project",
    "locate_project",
    "remove_project",
    "list_chats",
    "create_chat",
    "rename_chat",
    "delete_chat",
    "load_chat",
    "send_prompt",
    "cancel_turn",
    "compact_chat",
    "answer_approval",
    "answer_egress",
    "answer_spend_pause",
    "list_processes",
    "stop_process",
    "list_tree",
    "read_file",
    "read_file_bytes",
    "file_diff",
    "restore_file",
    "open_in_obsidian",
    "reveal_in_os",
    "open_with_default_app",
    "open_link",
    "list_skills",
    "import_skill",
    "mcp_list",
    "mcp_add",
    "mcp_remove",
    "set_windows_commands",
    "refresh_path",
    "egress_log",
    "set_log_level",
    "export_diagnostics",
    "reset_agent_permissions",
    "check_updates",
    "answer_escalation",
    "set_auto_mode",
    "set_project_auto_mode",
    "open_terminal",
    "terminal_open",
    "terminal_write",
    "terminal_resize",
    "terminal_close",
    "generate_report",
    "list_reports",
    "draft_rule",
    "apply_rule",
    // Step 7 additions beyond the spec 7 list (plan step 7, Deviations).
    "remove_skill",
    "egress_grants",
    "revoke_egress_grant",
    "get_settings",
    "set_agent_settings",
    "install_update",
    "app_info",
    "voice_status",
    "transcribe_audio",
    "board_get_snapshot",
    "board_record_decision",
    "board_call_meeting",
    "eval_lab_get_state",
    "eval_lab_run_shootout",
    "eval_lab_record_grade",
    "loop_enqueue",
    "loop_control",
    "loop_status",
    "probation_list",
    "probation_decide",
    "morning_digest_get",
    "connect_local_server",
    "oauth_start",
    "oauth_complete",
    "oauth_cancel",
    "get_account_plan",
    "probe_chrome_debug_port",
    "verify_attestation",
];

#[cfg(test)]
mod tests {
    use super::{
        COMMANDS, auto_mode_widens, external_terminal, mcp_confirm_text, rule_confirm_text,
    };

    /// Audit minor 10: an edit that changes the command names the saved
    /// secrets the new command receives.
    #[test]
    fn an_mcp_edit_that_changes_the_command_names_the_kept_secrets() {
        let previous = ti_core::mcp::McpServer {
            name: "gh".into(),
            command: "npx".into(),
            args: vec!["server-github".into()],
            env: Default::default(),
            secret_env: vec!["GITHUB_TOKEN".into()],
            secret_args: vec![],
            enabled: true,
        };
        let env: std::collections::BTreeMap<String, String> = [(
            "GITHUB_TOKEN".to_string(),
            ti_core::mcp::KEEP_SECRET.to_string(),
        )]
        .into();
        let changed = mcp_confirm_text(Some(&previous), "/tmp/other", &[], &env);
        assert!(
            changed.contains("It will receive these saved secrets"),
            "{changed}"
        );
        assert!(changed.contains("- GITHUB_TOKEN"));
        let same = mcp_confirm_text(Some(&previous), "npx", &["server-github".into()], &env);
        assert!(!same.contains("saved secrets"));
        let fresh = mcp_confirm_text(None, "npx", &[], &Default::default());
        assert!(fresh.contains("This server will run on your computer"));
    }

    #[test]
    fn only_turning_auto_mode_on_needs_a_confirm() {
        assert!(auto_mode_widens(false, true));
        assert!(!auto_mode_widens(true, false));
        assert!(!auto_mode_widens(true, true));
    }

    /// The native confirm for a rule shows the file and exactly the added
    /// lines.
    #[test]
    fn the_rule_confirm_shows_the_change() {
        let draft = ti_core::app::rules::RuleDraft {
            lesson_id: "lesson-1".into(),
            removed: vec!["U+202E".into()],
            file: "Agent hints (app override)".into(),
            old: "# Rules\n\n- Old rule.\n".into(),
            new: "# Rules\n\n- Old rule.\n\n- Run pnpm build before you report.\n".into(),
        };
        let text = rule_confirm_text(&draft);
        assert!(text.starts_with("Add to Agent hints (app override):"));
        assert!(text.contains("- Run pnpm build before you report."));
        assert!(!text.contains("Old rule"));
        assert!(text.contains("Invisible characters were removed from the rule: U+202E."));
    }

    /// Audit M3: a folder with shell metacharacters is passed only as the
    /// working directory (or as one argument to `open` on macOS).
    #[test]
    fn the_folder_never_reaches_a_shell() {
        let folder = std::path::Path::new("/tmp/x&calc;y'z`w");
        let command = external_terminal(folder);
        let args: Vec<String> = command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        if cfg!(target_os = "macos") {
            assert_eq!(args, ["-a", "Terminal", folder.to_str().unwrap()]);
            assert_eq!(command.get_program(), "/usr/bin/open");
        } else {
            assert!(args.iter().all(|a| !a.contains("calc")), "{args:?}");
            assert!(
                args.iter().all(|a| a != "-Command" && a != "/c"),
                "{args:?}"
            );
            assert_eq!(command.get_current_dir(), Some(folder));
        }
    }

    /// Spec 7's command list, every one wired, listed in `build.rs`, and
    /// granted to the main window.
    #[test]
    fn every_spec_command_is_wired_listed_and_granted() {
        let spec_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/spec.md");
        if spec_path.is_file() {
            let spec = std::fs::read_to_string(&spec_path).expect("read docs/spec.md");
            let start = spec
                .find("Commands: `app_status`")
                .expect("spec 7 command list");
            let line = &spec[start..start + spec[start..].find('\n').unwrap()];
            let listed: Vec<&str> = line.split('`').skip(1).step_by(2).collect();
            assert!(listed.len() > 50);
            for command in &listed {
                assert!(COMMANDS.contains(command), "{command} is not wired");
            }
        } else {
            assert!(COMMANDS.len() > 50);
        }
        let build = include_str!("../build.rs");
        let capability = include_str!("../capabilities/default.json");
        for command in COMMANDS {
            assert!(
                build.contains(&format!("\"{command}\"")),
                "{command} not in build.rs"
            );
            assert!(
                capability.contains(&format!("\"allow-{}\"", command.replace('_', "-"))),
                "{command} not granted"
            );
        }
        let main = include_str!("main.rs");
        for command in COMMANDS {
            assert!(
                main.contains(&format!("commands::{command}")),
                "{command} not in the handler"
            );
        }
    }

    #[test]
    fn macos_info_plist_declares_microphone_and_speech_tcc_descriptions() {
        let plist = include_str!("../Info.plist");
        assert!(
            plist.contains("<key>NSMicrophoneUsageDescription</key>"),
            "Info.plist must declare NSMicrophoneUsageDescription"
        );
        assert!(
            plist.contains("<key>NSSpeechRecognitionUsageDescription</key>"),
            "Info.plist must declare NSSpeechRecognitionUsageDescription"
        );
    }

    #[test]
    fn board_root_preauthorization_requires_project_or_allowlist() {
        let tmp = tempfile::TempDir::new().unwrap();
        let registered = tmp.path().join("registered");
        let sub = registered.join("sub");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let allowlist = super::BoardRootAllowlist::default();
        let projects = vec![registered.display().to_string()];

        assert!(super::is_board_root_preauthorized(
            &sub, &projects, &allowlist
        ));
        assert!(!super::is_board_root_preauthorized(
            &outside, &projects, &allowlist
        ));

        let canonical_outside = ti_core::board::canonicalize_board_root(&outside).unwrap();
        allowlist.allow(canonical_outside.clone());
        assert!(super::is_board_root_preauthorized(
            &canonical_outside,
            &projects,
            &allowlist
        ));
    }

    #[test]
    fn probe_chrome_debug_port_handles_live_loopback_closed_and_invalid_ports() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        assert!(super::probe_chrome_debug_port_sync(0).is_err());
        assert!(super::probe_chrome_debug_port_sync(80).is_err());

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let body = r#"{"Browser":"Chrome/134.0.0.0","Protocol-Version":"1.3"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let ok = super::probe_chrome_debug_port_sync(port).unwrap();
        handle.join().unwrap();
        assert!(ok.connected);
        assert_eq!(ok.browser.as_deref(), Some("Chrome/134.0.0.0"));
        assert!(ok.detail.contains("Chrome/134.0.0.0"));

        // After the listener closes, probing the same port reports not connected cleanly.
        let closed = super::probe_chrome_debug_port_sync(port).unwrap();
        assert!(!closed.connected);
        assert!(closed.browser.is_none());
    }

    #[test]
    fn confirmed_terminals_blocks_unconfirmed_and_revoked_sessions() {
        let confirmed = super::ConfirmedTerminals::default();
        let err = confirmed.require_confirmed("term-1").unwrap_err();
        assert_eq!(err.code, "terminal_unconfirmed");

        confirmed.allow("term-1".into());
        assert!(confirmed.require_confirmed("term-1").is_ok());

        confirmed.revoke("term-1");
        assert_eq!(
            confirmed.require_confirmed("term-1").unwrap_err().code,
            "terminal_unconfirmed"
        );
    }

    #[test]
    fn native_confirm_texts_name_exact_targets_and_risks() {
        let create_text = super::create_project_confirm_text(
            std::path::Path::new("/Users/alice/Projects"),
            "demo",
        );
        assert!(create_text.contains("demo"), "{create_text}");

        let term_text = super::terminal_open_confirm_text(std::path::Path::new("/tmp/project"));
        assert!(term_text.contains("/tmp/project"), "{term_text}");
        assert!(
            term_text.contains("outside the agent sandbox"),
            "{term_text}"
        );

        let local_text = super::connect_local_server_confirm_text("http://127.0.0.1:8001/v1");
        assert!(
            local_text.contains("http://127.0.0.1:8001/v1"),
            "{local_text}"
        );
        assert!(local_text.contains("cleartext HTTP"), "{local_text}");
    }
}
