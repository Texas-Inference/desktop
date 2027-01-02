// Hide the console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod core_state;
mod notify;
mod smoke;
mod updater;

use tauri::{Manager, WebviewWindowBuilder};

fn main() {
    let state = match smoke::from_args(std::env::args_os(), std::env::var_os(smoke::SMOKE_OUT_ENV))
    {
        Ok(state) => state,
        Err(err) => {
            eprintln!("smoke: {err}");
            std::process::exit(1);
        }
    };
    if state.enabled() {
        smoke::arm_timeout(smoke::SMOKE_TIMEOUT, || {
            eprintln!("smoke: the UI did not call smoke_ready within 90 s");
            std::process::exit(1);
        });
    }
    let smoke_enabled = state.enabled();
    if !smoke_enabled {
        core_state::install_core_log();
    }
    let harness_smoke = smoke::HarnessSmokeState::default();

    let builder = tauri::Builder::default()
        // Must be the first plugin: a second launch focuses the existing window.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init());
    // The updater only with a real public key (spec 6.14, updater/README.md).
    let builder = match updater::plugin() {
        Some(plugin) => builder.plugin(plugin),
        None => builder,
    };
    builder
        .manage(state)
        .manage(harness_smoke.clone())
        .manage(core_state::CoreState::default())
        .manage(commands::BoardRootAllowlist::default())
        .manage(commands::ConfirmedTerminals::default())
        .manage(ti_core::oauth::OAuthManager::default())
        .invoke_handler(tauri::generate_handler![
            commands::smoke_ready,
            commands::app_status,
            commands::set_api_key,
            commands::clear_api_key,
            commands::list_models,
            commands::set_model,
            commands::pick_folder,
            commands::list_projects,
            commands::create_project,
            commands::open_project,
            commands::locate_project,
            commands::remove_project,
            commands::list_chats,
            commands::create_chat,
            commands::rename_chat,
            commands::delete_chat,
            commands::load_chat,
            commands::send_prompt,
            commands::cancel_turn,
            commands::compact_chat,
            commands::answer_approval,
            commands::answer_egress,
            commands::answer_spend_pause,
            commands::list_processes,
            commands::stop_process,
            commands::list_tree,
            commands::read_file,
            commands::read_file_bytes,
            commands::file_diff,
            commands::restore_file,
            commands::open_in_obsidian,
            commands::reveal_in_os,
            commands::open_with_default_app,
            commands::open_link,
            commands::list_skills,
            commands::import_skill,
            commands::mcp_list,
            commands::mcp_add,
            commands::mcp_remove,
            commands::set_windows_commands,
            commands::refresh_path,
            commands::egress_log,
            commands::set_log_level,
            commands::export_diagnostics,
            commands::reset_agent_permissions,
            commands::check_updates,
            commands::answer_escalation,
            commands::set_auto_mode,
            commands::set_project_auto_mode,
            commands::open_terminal,
            commands::terminal_open,
            commands::terminal_write,
            commands::terminal_resize,
            commands::terminal_close,
            commands::generate_report,
            commands::list_reports,
            commands::draft_rule,
            commands::apply_rule,
            commands::remove_skill,
            commands::egress_grants,
            commands::revoke_egress_grant,
            commands::get_settings,
            commands::set_agent_settings,
            commands::install_update,
            commands::app_info,
            commands::voice_status,
            commands::transcribe_audio,
            commands::board_get_snapshot,
            commands::board_record_decision,
            commands::board_call_meeting,
            commands::eval_lab_get_state,
            commands::eval_lab_run_shootout,
            commands::eval_lab_record_grade,
            commands::loop_enqueue,
            commands::loop_control,
            commands::loop_status,
            commands::probation_list,
            commands::probation_decide,
            commands::morning_digest_get,
            commands::connect_local_server,
            commands::oauth_start,
            commands::oauth_complete,
            commands::oauth_cancel,
            commands::get_account_plan,
            commands::probe_chrome_debug_port,
            commands::verify_attestation
        ])
        .setup(move |app| {
            let config = app
                .config()
                .app
                .windows
                .iter()
                .find(|w| w.label == "main")
                .cloned()
                .ok_or("tauri.conf.json has no main window")?;
            let mut builder = WebviewWindowBuilder::from_config(app.handle(), &config)?;
            if smoke_enabled {
                builder = builder.initialization_script(smoke::SMOKE_INIT_SCRIPT);
            }
            builder.build()?;
            if !smoke_enabled {
                // The headless core: projects, store, proxies, and the agent.
                let handle = app.handle().clone();
                let state = app.state::<core_state::CoreState>().inner().clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(err) = core_state::restart(handle, &state).await {
                        eprintln!("core did not start: {err}");
                    }
                });
            }
            if smoke_enabled {
                // Spec 13.3: start the harness from the sidecars next to the
                // executable, with app data in a scratch folder.
                let exe_dir = std::env::current_exe()?
                    .parent()
                    .map(std::path::Path::to_path_buf)
                    .unwrap_or_default();
                let scratch = std::env::temp_dir().join(format!("ti-smoke-{}", std::process::id()));
                let state = harness_smoke.clone();
                tauri::async_runtime::spawn(async move {
                    let result = ti_core::harness::smoke::run(&exe_dir, &scratch).await;
                    if let Ok(mut slot) = state.result.lock() {
                        *slot = Some(result);
                    }
                    state.done.notify_waiters();
                    let _ = std::fs::remove_dir_all(&scratch);
                });
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Texas Inference")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                // Quit: approvals cancelled, terminals and the agent stopped,
                // unsaved history kept in app data.
                let state = app.state::<core_state::CoreState>().inner().clone();
                if let Ok(guard) = state.0.try_read()
                    && let Some(core) = guard.as_ref()
                {
                    core.quit();
                }
            }
        });
}
