//! Supervisor: bootstrap pipe, environment, restarts, quit, and the gated
//! smoke test with the real `ti-agent`.

use super::*;
use crate::events::ChannelSink;
use crate::model_proxy::ModelProxyOptions;
use crate::transport::NoUpstream;

fn python() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for name in ["python3", "python3.exe", "python.exe"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn fake_agent() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/harness/fake_agent.py"
    ))
}

struct Harness {
    _dir: tempfile::TempDir,
    paths: AppPaths,
    report: PathBuf,
    proxy: Arc<ModelProxy>,
    agent_pid: AgentPid,
    sink: Arc<dyn EventSink>,
    events: mpsc::UnboundedReceiver<CoreEvent>,
}

async fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(dir.path()).unwrap();
    let paths = AppPaths::new(base.join("app data"), base.join("logs"));
    std::fs::create_dir_all(paths.harness_cwd()).unwrap();
    let (sink, events) = ChannelSink::new();
    let sink: Arc<dyn EventSink> = Arc::new(sink);
    let agent_pid = AgentPid::default();
    let proxy = ModelProxy::start(ModelProxyOptions::new(
        Arc::new(NoUpstream),
        agent_pid.clone(),
        sink.clone(),
        &SecretString::new("api-key-canary"),
    ))
    .await
    .unwrap();
    Harness {
        report: base.join("report.jsonl"),
        _dir: dir,
        paths,
        proxy: Arc::new(proxy),
        agent_pid,
        sink,
        events,
    }
}

fn fake_launch(h: &Harness, mode: &str) -> Option<AgentLaunch> {
    let python = python()?;
    let mut launch = AgentLaunch::new(python, None, h.paths.clone(), "ti-large".into());
    launch.agent_args = vec![fake_agent().into(), h.report.clone().into(), mode.into()];
    launch.sandbox = false;
    launch.parent_env = vec![
        ("HOME".into(), "/home/t".into()),
        ("GH_TOKEN".into(), "gh-secret".into()),
        ("OPENAI_API_KEY".into(), "parent-key".into()),
    ];
    if cfg!(windows) {
        for name in ["SYSTEMROOT", "PATH", "PATHEXT", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(name) {
                launch.parent_env.push((name.into(), value));
            }
        }
    }
    Some(launch)
}

fn reports(h: &Harness) -> Vec<serde_json::Value> {
    std::fs::read_to_string(&h.report)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn log() -> Arc<Mutex<RotatingLog>> {
    Arc::new(Mutex::new(RotatingLog::new(
        std::env::temp_dir().join("ti-agent-test.log"),
        LOG_CAP,
    )))
}

#[tokio::test]
async fn token_on_the_bootstrap_pipe_and_nowhere_in_the_environment() {
    let h = harness().await;
    let Some(launch) = fake_launch(&h, "serve") else {
        eprintln!("NOTE: no Python on PATH; supervisor tests skipped");
        return;
    };
    let running = super::launch(&launch, &h.proxy, &h.agent_pid, log())
        .await
        .unwrap();
    assert_eq!(running.protocol, 1);
    assert!(!running.sandboxed);
    assert_eq!(h.agent_pid.get(), Some(running.pid));
    let first = reports(&h).remove(0);
    let token = first["token"].as_str().unwrap().to_string();
    assert_eq!(token.len(), 43, "32 random bytes, base64url");
    let env = first["env"].as_object().unwrap();
    assert!(!env.contains_key("OPENAI_API_KEY"));
    assert!(!env.contains_key("GH_TOKEN"));
    for (key, value) in env {
        let value = value.as_str().unwrap_or("");
        assert!(!value.contains(&token), "token in {key}");
        assert!(!value.contains("api-key-canary"), "API key in {key}");
    }
    assert_eq!(env["GOOSE_MODEL"], "ti-large");
    assert_eq!(env["GOOSE_SUBAGENT_MODEL"], "ti-large");
    assert_eq!(
        env["OPENAI_BASE_URL"],
        format!("http://127.0.0.1:{}/v1", h.proxy.addr().port()).as_str()
    );
    // Agent files were written before the spawn.
    assert!(h.paths.agent_root().join("config/config.yaml").is_file());
    assert_eq!(
        std::fs::read(config::permission_file(&h.paths.agent_root())).unwrap(),
        b""
    );
    stop(running).await;
    // A second launch rotates the token.
    let running = super::launch(&launch, &h.proxy, &h.agent_pid, log())
        .await
        .unwrap();
    let second = reports(&h).remove(1);
    assert_ne!(second["token"], first["token"]);
    stop(running).await;
}

#[tokio::test]
async fn tampered_permission_file_blocks_the_launch() {
    let h = harness().await;
    let Some(launch) = fake_launch(&h, "serve") else {
        return;
    };
    let config_dir = h.paths.agent_root().join("config");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(config_dir.join("permission.yaml"), "shell: always_allow\n").unwrap();
    let err = super::launch(&launch, &h.proxy, &h.agent_pid, log())
        .await
        .unwrap_err();
    assert_eq!(err, LaunchError::PermissionTampered(PermissionTampered));
    assert_eq!(err.code(), "permission_file_tampered");
    assert!(reports(&h).is_empty(), "the agent never started");
    // The same check runs before session/new and session/load.
    assert!(before_session(&launch).is_err());
    config::reset_permissions(&h.paths.agent_root()).unwrap();
    assert!(before_session(&launch).is_ok());
}

#[tokio::test]
async fn changed_sidecar_stops_the_agent() {
    let h = harness().await;
    let Some(mut launch) = fake_launch(&h, "serve") else {
        return;
    };
    launch.hashes.agent = Some([0u8; 32]);
    let err = super::launch(&launch, &h.proxy, &h.agent_pid, log())
        .await
        .unwrap_err();
    assert!(matches!(err, LaunchError::Sidecar(_)));
    assert!(err.to_string().contains("antivirus"));
}

#[tokio::test]
async fn quit_closes_stdin_then_kills_a_hanging_agent() {
    let h = harness().await;
    let Some(launch) = fake_launch(&h, "hang") else {
        return;
    };
    let running = super::launch(&launch, &h.proxy, &h.agent_pid, log())
        .await
        .unwrap();
    let pid = running.pid;
    let started = Instant::now();
    stop(running).await;
    assert!(
        started.elapsed() >= QUIT_GRACE,
        "waited the grace period first"
    );
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only checks existence.
        let gone = unsafe { libc::kill(pid as libc::pid_t, 0) } != 0;
        assert!(gone, "agent {pid} survived");
    }
    let _ = pid;
}

struct Recorder {
    connected: Mutex<u32>,
    exited: Mutex<u32>,
    quitting: Mutex<u32>,
}

impl ConnectionHandler for Recorder {
    fn connected(&self, _client: AcpClient, _inbound: mpsc::UnboundedReceiver<Inbound>) {
        *self.connected.lock().unwrap() += 1;
    }
    fn exited(&self) {
        *self.exited.lock().unwrap() += 1;
    }
    fn quitting(&self) {
        *self.quitting.lock().unwrap() += 1;
    }
}

#[tokio::test]
async fn crash_restarts_with_a_new_token_and_marks_turns_interrupted() {
    let mut h = harness().await;
    let Some(launch) = fake_launch(&h, "crash") else {
        return;
    };
    let recorder = Arc::new(Recorder {
        connected: Mutex::new(0),
        exited: Mutex::new(0),
        quitting: Mutex::new(0),
    });
    let supervisor = Supervisor::new(
        launch,
        h.proxy.clone(),
        h.agent_pid.clone(),
        h.sink.clone(),
        recorder.clone(),
    );
    let task = tokio::spawn(supervisor.clone().run());
    let mut states = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    while states.iter().filter(|s| **s == HarnessState::Ready).count() < 2 {
        assert!(Instant::now() < deadline, "{states:?}");
        if let Ok(Some(CoreEvent::HarnessStatus { state, .. })) =
            tokio::time::timeout(Duration::from_secs(5), h.events.recv()).await
        {
            states.push(state);
        }
    }
    assert_eq!(
        &states[..4],
        [
            HarnessState::Starting,
            HarnessState::Ready,
            HarnessState::Restarting,
            HarnessState::Ready
        ]
    );
    assert!(*recorder.exited.lock().unwrap() >= 1);
    let tokens: Vec<_> = reports(&h)
        .iter()
        .map(|r| r["token"].as_str().unwrap().to_string())
        .collect();
    assert!(tokens.len() >= 2);
    assert_ne!(tokens[0], tokens[1]);
    supervisor.quit();
    tokio::time::timeout(Duration::from_secs(30), task)
        .await
        .unwrap()
        .unwrap();
}

#[test]
fn restart_backoff_and_failure() {
    let t0 = Instant::now();
    let mut policy = RestartPolicy::default();
    let delays: Vec<_> = (0..5)
        .map(|i| policy.next_delay(t0 + Duration::from_secs(i)).unwrap())
        .collect();
    assert_eq!(delays, BACKOFF);
    assert_eq!(
        policy.next_delay(t0 + Duration::from_secs(10)),
        None,
        "failed after 5 in 5 minutes"
    );
    // The window slides: restarts older than 5 minutes no longer count.
    assert_eq!(
        policy.next_delay(t0 + Duration::from_secs(301)),
        Some(Duration::from_secs(8))
    );
    policy.reset();
    assert_eq!(policy.next_delay(t0), Some(Duration::from_secs(1)));
}

#[test]
fn stderr_log_rotates_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("logs/ti-agent.log");
    let mut log = RotatingLog::new(path.clone(), 10);
    log.write(b"123456").unwrap();
    log.write(b"7890").unwrap();
    log.write(b"abc").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"abc");
    assert_eq!(
        std::fs::read(dir.path().join("logs/ti-agent.log.1")).unwrap(),
        b"1234567890"
    );
    log.write(b"defghijk").unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("logs/ti-agent.log.1")).unwrap(),
        b"abc"
    );
}

/// The real Linux `ti-agent` through the supervisor: the token on fd 3 and
/// ACP `initialize` answered with protocol 1. Set
/// `TI_AGENT_SMOKE=<path to ti-agent>` to run it.
#[tokio::test]
async fn real_ti_agent_initializes() {
    let Some(agent) = std::env::var_os("TI_AGENT_SMOKE") else {
        eprintln!("NOTE: TI_AGENT_SMOKE is not set; the real ti-agent smoke test is skipped");
        return;
    };
    let h = harness().await;
    let mut launch = AgentLaunch::new(
        PathBuf::from(agent),
        None,
        h.paths.clone(),
        "ti-large".into(),
    );
    launch.sandbox = false;
    launch.home = h.paths.app_data().join("home");
    std::fs::create_dir_all(&launch.home).unwrap();
    let running = super::launch(&launch, &h.proxy, &h.agent_pid, log())
        .await
        .unwrap();
    assert_eq!(running.protocol, 1);
    // Without the bootstrap line the same binary refuses to start (patch
    // 0011), so reaching initialize proves the token arrived on fd 3.
    stop(running).await;
}

#[cfg(unix)]
#[test]
fn bootstrap_pipe_ends_are_close_on_exec_from_the_start() {
    use std::os::fd::AsRawFd;
    let pipe = Bootstrap::new().unwrap();
    for fd in [pipe.read.as_raw_fd(), pipe.write.as_raw_fd()] {
        // SAFETY: a descriptor the pipe owns.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert_ne!(flags & libc::FD_CLOEXEC, 0, "fd {fd}");
    }
}

#[cfg(windows)]
#[test]
fn bootstrap_read_end_is_inheritable_only_for_the_spawn() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT};
    let pipe = Bootstrap::new().unwrap();
    let inherit = |handle| {
        let mut flags = 0u32;
        // SAFETY: a handle the pipe owns and a valid out pointer.
        unsafe { GetHandleInformation(handle, &mut flags) };
        flags & HANDLE_FLAG_INHERIT != 0
    };
    assert!(!inherit(pipe.read.as_raw_handle()));
    pipe.inherit_for_spawn(true);
    assert!(inherit(pipe.read.as_raw_handle()));
    pipe.inherit_for_spawn(false);
    assert!(!inherit(pipe.read.as_raw_handle()));
    assert!(!inherit(pipe.write.as_raw_handle()));
}

#[tokio::test]
async fn failed_initialize_revokes_token_and_clears_agent_pid() {
    let h = harness().await;
    let Some(python) = python() else {
        return;
    };
    let token_path = h.paths.app_data().join("captured-token.txt");
    let script = r#"
import json, os, sys
raw = b""
if os.name == "nt":
    import msvcrt
    fd = msvcrt.open_osfhandle(int(os.environ["TI_BOOTSTRAP_HANDLE"]), os.O_RDONLY)
    raw = os.read(fd, 4096)
else:
    raw = os.read(3, 4096)
tok = json.loads(raw.decode().splitlines()[0])["model_token"]
with open(sys.argv[1], "w") as f:
    f.write(tok)
sys.exit(1)
"#;
    let mut launch = AgentLaunch::new(python, None, h.paths.clone(), "ti-large".into());
    launch.agent_args = vec!["-c".into(), script.into(), token_path.clone().into()];
    launch.sandbox = false;
    let err = super::launch(&launch, &h.proxy, &h.agent_pid, log())
        .await
        .expect_err("launch must fail when agent exits before initialize");
    assert!(
        matches!(err, LaunchError::Initialize(_) | LaunchError::Spawn(_)),
        "unexpected error: {err:?}"
    );
    assert_eq!(
        h.agent_pid.get(),
        None,
        "agent_pid must be cleared when post-spawn launch fails"
    );
    let captured = std::fs::read_to_string(&token_path).expect("bootstrap token captured");
    // Even with our own PID authorized as peer, the revoked token must be rejected with 401.
    h.agent_pid.set(std::process::id());
    let auth = format!("Bearer {}", captured.trim());
    let reply = crate::testutil::Conn::open(h.proxy.addr())
        .await
        .unwrap()
        .send("GET", "/v1/models", &[("authorization", auth.as_str())], "")
        .await
        .unwrap();
    assert_eq!(
        reply.status, 401,
        "rotated model proxy token must be revoked when post-spawn launch fails"
    );
}

#[tokio::test]
async fn set_project_roots_updates_launch_roots() {
    let h = harness().await;
    let initial = PathBuf::from("/projects/alpha");
    let added = PathBuf::from("/projects/beta");
    let mut launch = AgentLaunch::new(
        PathBuf::from("/bin/true"),
        None,
        h.paths.clone(),
        "ti-large".into(),
    );
    launch.sandbox = false;
    launch.project_roots = vec![initial.clone()];
    let recorder = Arc::new(Recorder {
        connected: Mutex::new(0),
        exited: Mutex::new(0),
        quitting: Mutex::new(0),
    });
    let supervisor = Supervisor::new(launch, h.proxy, h.agent_pid, h.sink, recorder);
    assert_eq!(
        supervisor.launch.lock().unwrap().project_roots,
        vec![initial.clone()]
    );

    supervisor.set_project_roots(vec![initial.clone(), added.clone()]);
    assert_eq!(
        supervisor.launch.lock().unwrap().project_roots,
        vec![initial, added.clone()]
    );

    supervisor.set_project_roots(vec![added.clone()]);
    assert_eq!(supervisor.launch.lock().unwrap().project_roots, vec![added]);
}
