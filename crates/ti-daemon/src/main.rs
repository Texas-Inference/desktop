//! Headless `ti-daemon` for Mac Mini, Windows PC, and Linux Server (RFC-1 Ticket L6).
//!
//! Zero Tauri dependency: runs `ti_core`'s 24/7 Loop Engine, Quota Governor,
//! and 1-Week Probation Protocol behind a hardened local JSON-RPC interface.

use ti_daemon::pairing::{PairingStore, now_unix_ms};
use ti_daemon::rpc::{self, DaemonBackend, HostPolicy, RpcState, build_router, parse_loopback_tcp};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ti_core::app::probation::{
    ProbationDecideResponse, ProbationDecision, ProbationListResponse, ProbationStore,
};
use ti_core::app::{CommandError, CommandResult};
use ti_core::events::{CoreEvent, EventSink};
use ti_core::loop_engine::{
    LoopControlAction, LoopControlResponse, LoopEngine, LoopEnqueueResponse, LoopStatusResponse,
};
use ti_core::quota_governor::QuotaGovernor;
use ti_core::store::atomic::write_atomic_0600;
use ti_core::store::integrity::Integrity;

struct LogSink;

impl EventSink for LogSink {
    fn emit(&self, event: CoreEvent) {
        tracing::info!(?event, "daemon core event");
    }
}

struct HeadlessBackend {
    data_dir: PathBuf,
    loop_engine: Arc<LoopEngine>,
    probation: ProbationStore,
    projects: Mutex<HashMap<String, PathBuf>>,
}

impl HeadlessBackend {
    fn new(data_dir: PathBuf, integrity: Integrity, events: Arc<dyn EventSink>) -> Self {
        let quota = Arc::new(QuotaGovernor::new(
            Some(data_dir.join("quota-state.json")),
            events.clone(),
        ));
        let loop_engine = Arc::new(LoopEngine::new("ti-daemon", quota, events.clone()));
        let probation = ProbationStore::new(data_dir.join("probation.json"), integrity, events);
        Self {
            data_dir,
            loop_engine,
            probation,
            projects: Mutex::new(HashMap::new()),
        }
    }

    fn resolve_project_root(
        &self,
        project_id: &str,
        create_if_missing: bool,
    ) -> CommandResult<PathBuf> {
        const MAX_PROJECTS: usize = 64;
        let clean = project_id.trim();
        let valid_id = !clean.is_empty()
            && clean.len() <= 64
            && clean
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !valid_id {
            return Err(CommandError::new(
                "project_not_found",
                "Project ID must be 1..=64 ASCII alphanumeric, '-', or '_' characters.",
            ));
        }

        let mut map = self.projects.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(root) = map.get(clean) {
            return Ok(root.clone());
        }

        let root = self.data_dir.join("projects").join(clean);
        match std::fs::symlink_metadata(&root) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(CommandError::new(
                        "project_not_found",
                        "Refusing symlink or non-directory project path.",
                    ));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if !create_if_missing {
                    return Err(CommandError::new(
                        "project_not_found",
                        format!("Project '{clean}' not found."),
                    ));
                }
                if map.len() >= MAX_PROJECTS {
                    return Err(CommandError::new(
                        "project_limit",
                        "Maximum tracked daemon projects reached.",
                    ));
                }
                std::fs::create_dir_all(&root)
                    .map_err(|e| CommandError::new("project_io", e.to_string()))?;
            }
            Err(err) => return Err(CommandError::new("project_io", err.to_string())),
        }

        if map.len() >= MAX_PROJECTS {
            return Err(CommandError::new(
                "project_limit",
                "Maximum tracked daemon projects reached.",
            ));
        }
        map.insert(clean.to_string(), root.clone());
        Ok(root)
    }
}

impl DaemonBackend for HeadlessBackend {
    fn loop_enqueue(
        &self,
        project_id: &str,
        title: String,
        prompt: String,
        start_stage: &str,
        source: String,
        priority: u32,
    ) -> CommandResult<LoopEnqueueResponse> {
        let root = self.resolve_project_root(project_id, true)?;
        let stage = ti_core::events::LoopStage::parse_name(start_stage)
            .ok_or_else(|| CommandError::new("invalid_stage", "Unknown loop stage."))?;
        self.loop_engine
            .enqueue(project_id, &root, title, prompt, stage, source, priority)
            .map_err(|e| CommandError::new(e.code(), e.to_string()))
    }

    fn loop_control(
        &self,
        project_id: &str,
        action: LoopControlAction,
    ) -> CommandResult<LoopControlResponse> {
        let root = self.resolve_project_root(project_id, true)?;
        self.loop_engine
            .control(project_id, &root, action)
            .map_err(|e| CommandError::new(e.code(), e.to_string()))
    }

    fn loop_status(&self, project_id: Option<&str>) -> CommandResult<LoopStatusResponse> {
        let target = match project_id {
            Some(id) => Some((id.to_string(), self.resolve_project_root(id, false)?)),
            None => None,
        };
        let target_ref = target
            .as_ref()
            .map(|(id, root)| (id.as_str(), root.as_path()));
        self.loop_engine
            .status(target_ref)
            .map_err(|e| CommandError::new(e.code(), e.to_string()))
    }

    fn probation_list(&self) -> CommandResult<ProbationListResponse> {
        self.probation.list(now_unix_ms())
    }

    fn probation_decide(
        &self,
        rule_id: &str,
        decision: ProbationDecision,
        expected_old: Option<&str>,
    ) -> CommandResult<ProbationDecideResponse> {
        // RFC 8.3: Remote/headless RPC can NEVER satisfy interactive confirmation!
        self.probation.decide(
            rule_id,
            decision,
            expected_old,
            false,
            now_unix_ms(),
            |_t, _r, _e| {
                Err(CommandError::new(
                    "interactive_confirm_required",
                    "Promoting a probation rule requires interactive local confirmation.",
                ))
            },
        )
    }
}

fn load_or_create_integrity(data_dir: &Path) -> Result<Integrity, String> {
    std::fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(data_dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
    }
    let key_path = data_dir.join("daemon-integrity.key");
    if let Ok(meta) = std::fs::symlink_metadata(&key_path)
        && meta.file_type().is_symlink()
    {
        return Err("Refusing symlink for daemon-integrity.key.".into());
    }
    let key_bytes = match std::fs::read(&key_path) {
        Ok(b) if b.len() == 32 => b,
        Ok(_) => return Err("Corrupt daemon integrity key length.".into()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let mut key = vec![0u8; 32];
            getrandom::fill(&mut key).map_err(|e| e.to_string())?;
            write_atomic_0600(&key_path, &key).map_err(|e| e.to_string())?;
            key
        }
        Err(err) => return Err(err.to_string()),
    };
    let key = zeroize::Zeroizing::new(key_bytes);
    Ok(Integrity::new(key, None, data_dir.join("integrity.json")))
}

fn default_data_dir() -> PathBuf {
    if let Some(paths) = ti_core::paths::AppPaths::platform_default() {
        return paths.app_data().join("daemon");
    }
    std::env::temp_dir().join("ti-daemon")
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sigterm) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sigterm.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

fn usage() {
    eprintln!(
        "Usage:
  ti-daemon run [--data-dir <dir>] [--socket <path> | --tcp 127.0.0.1:<port>] [--pairing-code-out <path>]
  ti-daemon status [--data-dir <dir>]
  ti-daemon enqueue --project <id> --title <t> --prompt <p> [--stage Audit] [--source cli] [--data-dir <dir>]
  ti-daemon pause --project <id> [--data-dir <dir>]
  ti-daemon resume --project <id> [--data-dir <dir>]
  ti-daemon pairing create [--client <hint>] [--data-dir <dir>]
  ti-daemon pairing approve <client> --code <code> [--data-dir <dir>]"
    );
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        usage();
        return;
    }

    let data_dir = flag_value(&args, "--data-dir")
        .map(PathBuf::from)
        .unwrap_or_else(default_data_dir);

    let exit_code = match run_cli(&args, &data_dir).await {
        Ok(()) => 0,
        Err(msg) => {
            eprintln!("error: {msg}");
            1
        }
    };
    if exit_code != 0 {
        std::process::exit(exit_code);
    }
}

async fn run_cli(args: &[String], data_dir: &Path) -> Result<(), String> {
    let integrity = load_or_create_integrity(data_dir)?;
    let pairing = Arc::new(PairingStore::new(
        data_dir.join("pairing.json"),
        integrity.clone(),
    ));
    let events: Arc<dyn EventSink> = Arc::new(LogSink);
    let backend = Arc::new(HeadlessBackend::new(
        data_dir.to_path_buf(),
        integrity,
        events,
    ));

    match args[0].as_str() {
        "run" => {
            if let Some(code_out) = flag_value(args, "--pairing-code-out") {
                let issued = pairing
                    .create_code("bootstrap", now_unix_ms())
                    .map_err(|e| e.to_string())?;
                write_atomic_0600(Path::new(&code_out), issued.code.as_bytes())
                    .map_err(|e| e.to_string())?;
            }

            if let Some(tcp_raw) = flag_value(args, "--tcp") {
                let addr = parse_loopback_tcp(&tcp_raw)?;
                let listener = tokio::net::TcpListener::bind(addr)
                    .await
                    .map_err(|e| e.to_string())?;
                let bound = listener.local_addr().map_err(|e| e.to_string())?;
                let state = Arc::new(RpcState {
                    pairing,
                    backend,
                    host_policy: HostPolicy::LoopbackTcp { port: bound.port() },
                    started_at: Instant::now(),
                });
                let app = build_router(state);
                tracing::info!(%bound, "ti-daemon listening on loopback TCP");
                axum::serve(listener, app)
                    .with_graceful_shutdown(shutdown_signal())
                    .await
                    .map_err(|e| e.to_string())?;
                tracing::info!("ti-daemon shut down cleanly");
                Ok(())
            } else {
                #[cfg(unix)]
                {
                    let sock_path = flag_value(args, "--socket")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| data_dir.join("ti-daemon.sock"));
                    let listener = rpc::PeerUidUnixListener::new(
                        rpc::bind_unix_socket_0600(&sock_path).map_err(|e| e.to_string())?,
                    );
                    let _cleanup = rpc::SocketCleanupGuard(sock_path.clone());
                    let state = Arc::new(RpcState {
                        pairing,
                        backend,
                        host_policy: HostPolicy::UnixSocket,
                        started_at: Instant::now(),
                    });
                    let app = build_router(state);
                    tracing::info!(socket = %sock_path.display(), "ti-daemon listening on Unix socket (0600)");
                    axum::serve(listener, app)
                        .with_graceful_shutdown(shutdown_signal())
                        .await
                        .map_err(|e| e.to_string())?;
                    tracing::info!("ti-daemon shut down cleanly");
                    Ok(())
                }
                #[cfg(not(unix))]
                {
                    Err("On Windows, pass --tcp 127.0.0.1:<port>.".into())
                }
            }
        }
        "status" => {
            let project_id = flag_value(args, "--project");
            let status = backend
                .loop_status(project_id.as_deref())
                .map_err(|e| e.message)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&status).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        "enqueue" => {
            let project = flag_value(args, "--project")
                .ok_or_else(|| "Missing --project <id>".to_string())?;
            let title =
                flag_value(args, "--title").ok_or_else(|| "Missing --title <text>".to_string())?;
            let prompt = flag_value(args, "--prompt")
                .ok_or_else(|| "Missing --prompt <text>".to_string())?;
            let stage = flag_value(args, "--stage").unwrap_or_else(|| "Audit".into());
            let source = flag_value(args, "--source").unwrap_or_else(|| "cli".into());
            let priority = flag_value(args, "--priority")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0);
            let res = backend
                .loop_enqueue(&project, title, prompt, &stage, source, priority)
                .map_err(|e| e.message)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        "pause" => {
            let project = flag_value(args, "--project")
                .ok_or_else(|| "Missing --project <id>".to_string())?;
            let res = backend
                .loop_control(&project, LoopControlAction::Pause)
                .map_err(|e| e.message)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        "resume" => {
            let project = flag_value(args, "--project")
                .ok_or_else(|| "Missing --project <id>".to_string())?;
            let res = backend
                .loop_control(&project, LoopControlAction::Resume)
                .map_err(|e| e.message)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        "pairing" => {
            let sub = args.get(1).map(String::as_str).unwrap_or("");
            match sub {
                "create" => {
                    let hint = flag_value(args, "--client").unwrap_or_else(|| "cli".into());
                    let issued = pairing
                        .create_code(&hint, now_unix_ms())
                        .map_err(|e| e.to_string())?;
                    println!(
                        "{}",
                        serde_json::json!({
                            "code": issued.code,
                            "expiresAtMs": issued.expires_at_ms,
                            "ttlSeconds": 300
                        })
                    );
                    Ok(())
                }
                "approve" => {
                    let client = args
                        .get(2)
                        .filter(|s| !s.starts_with("--"))
                        .ok_or_else(|| {
                            "Usage: ti-daemon pairing approve <client> --code <code>".to_string()
                        })?;
                    let code = flag_value(args, "--code")
                        .or_else(|| std::env::var("TI_PAIRING_CODE").ok())
                        .ok_or_else(|| {
                            "Missing --code <code> (or TI_PAIRING_CODE env)".to_string()
                        })?;
                    let (paired, token) = pairing
                        .approve_code(&code, client, now_unix_ms())
                        .map_err(|e| e.to_string())?;
                    println!(
                        "{}",
                        serde_json::json!({
                            "clientId": paired.client_id,
                            "clientName": paired.client_name,
                            "token": token,
                            "pairedAtMs": paired.paired_at_ms
                        })
                    );
                    Ok(())
                }
                _ => Err("Usage: ti-daemon pairing <create|approve> ...".into()),
            }
        }
        other => Err(format!("Unknown subcommand '{other}'. Run with --help.")),
    }
}
