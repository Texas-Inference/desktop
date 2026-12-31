//! The harness supervisor (spec 6.11, BE-14): one `ti-agent` per app run.
//!
//! Startup order: `permission.yaml` check, sidecar hashes, sandbox self-test
//! (macOS), config write, a fresh model token and the selected model in the
//! model proxy, the allowlisted environment, spawn with the bootstrap pipe
//! (fd 3 on Unix, `TI_BOOTSTRAP_HANDLE` on Windows), then ACP `initialize`.
//! The keychain read and the proxies come before, from the caller.
//!
//! A crash restarts the agent with backoff 1, 2, 4, 8, 16 s, at most 5
//! restarts in 5 minutes, then `harness_status { state: "failed" }`. Each
//! restart rotates the model token.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncWrite, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{Notify, mpsc};

use crate::egress::AgentPid;
use crate::events::{CoreEvent, EventSink, HarnessState};
use crate::harness::acp_client::{AcpClient, Inbound};
use crate::harness::config::{self, PermissionTampered};
use crate::harness::env::{self, EnvInput, LogLevel};
use crate::harness::sandbox::{self, ProfilePaths};
use crate::harness::selftest::{self, SelfTestError};
use crate::harness::sidecar::{self, SidecarChanged};
use crate::model_proxy::ModelProxy;
use crate::paths::{AppPaths, Os};
use crate::secret::SecretString;

pub const BACKOFF: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
];
pub const RESTART_WINDOW: Duration = Duration::from_secs(300);
pub const QUIT_GRACE: Duration = Duration::from_secs(3);
pub const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(30);
/// `<logs>/ti-agent.log` is capped at 5 MB with one rotation.
pub const LOG_CAP: u64 = 5 * 1024 * 1024;

/// Every process spawn of the core holds this lock, and the bootstrap pipe
/// is made and handed to the child under it, so no other child of the core
/// can inherit the bootstrap pipe (macOS has no `pipe2`, and Windows
/// inherits every inheritable handle into every child).
/// `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` would need a raw `CreateProcessW`,
/// which neither `std` nor `tokio` exposes on stable Rust.
pub static SPAWN_LOCK: Mutex<()> = Mutex::new(());

/// Restart backoff (pure, so tests drive the clock).
#[derive(Debug, Default)]
pub struct RestartPolicy {
    restarts: VecDeque<Instant>,
}

impl RestartPolicy {
    /// The delay before the next restart, or `None` when 5 restarts already
    /// happened in the last 5 minutes (the harness has failed).
    pub fn next_delay(&mut self, now: Instant) -> Option<Duration> {
        while self
            .restarts
            .front()
            .is_some_and(|t| now.duration_since(*t) >= RESTART_WINDOW)
        {
            self.restarts.pop_front();
        }
        let delay = *BACKOFF.get(self.restarts.len())?;
        self.restarts.push_back(now);
        Some(delay)
    }

    pub fn reset(&mut self) {
        self.restarts.clear();
    }
}

/// `<logs>/ti-agent.log` with one rotation (`ti-agent.log.1`).
pub struct RotatingLog {
    path: PathBuf,
    cap: u64,
    file: Option<std::fs::File>,
    size: u64,
}

impl RotatingLog {
    pub fn new(path: PathBuf, cap: u64) -> Self {
        Self {
            path,
            cap,
            file: None,
            size: 0,
        }
    }

    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.file.is_none() {
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?;
            self.size = file.metadata().map(|m| m.len()).unwrap_or(0);
            self.file = Some(file);
        }
        if self.size + bytes.len() as u64 > self.cap && self.size > 0 {
            self.file = None;
            let mut rotated = self.path.as_os_str().to_os_string();
            rotated.push(".1");
            std::fs::rename(&self.path, PathBuf::from(rotated))?;
            let file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?;
            self.size = 0;
            self.file = Some(file);
        }
        if let Some(file) = &mut self.file {
            file.write_all(bytes)?;
            self.size += bytes.len() as u64;
        }
        Ok(())
    }
}

/// Embedded SHA-256 of the sidecars (`None` in development builds).
#[derive(Debug, Clone, Default)]
pub struct SidecarHashes {
    pub agent: Option<[u8; 32]>,
    pub probe: Option<[u8; 32]>,
}

/// Everything a launch needs.
#[derive(Debug, Clone)]
pub struct AgentLaunch {
    pub agent_exe: PathBuf,
    /// Extra arguments (tests run a scripted agent through an interpreter).
    pub agent_args: Vec<OsString>,
    /// `ti-mcp-files`, for the macOS self-test.
    pub probe_exe: Option<PathBuf>,
    /// Run under `sandbox-exec` with the self-test (macOS).
    pub sandbox: bool,
    pub paths: AppPaths,
    pub home: PathBuf,
    pub os: Os,
    pub model: String,
    pub context_length: Option<u64>,
    pub log_level: LogLevel,
    pub subagent_max_turns: u32,
    /// The verified hints override (Settings rules), appended to the hints.
    pub extra_hints: Option<String>,
    pub path_probe: Option<String>,
    pub project_roots: Vec<PathBuf>,
    pub hashes: SidecarHashes,
    /// The app version for `clientInfo`.
    pub version: String,
    pub parent_env: Vec<(OsString, OsString)>,
}

impl AgentLaunch {
    /// Production defaults for this OS: sandbox on macOS.
    pub fn new(
        agent_exe: PathBuf,
        probe_exe: Option<PathBuf>,
        paths: AppPaths,
        model: String,
    ) -> Self {
        let os = Os::current();
        Self {
            agent_exe,
            agent_args: Vec::new(),
            probe_exe,
            sandbox: os == Os::MacOs,
            home: std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)
                .unwrap_or_default(),
            paths,
            os,
            model,
            context_length: None,
            log_level: LogLevel::Warn,
            subagent_max_turns: env::SUBAGENT_MAX_TURNS,
            extra_hints: None,
            path_probe: None,
            project_roots: Vec::new(),
            hashes: SidecarHashes::default(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            parent_env: std::env::vars_os().collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LaunchError {
    #[error(transparent)]
    PermissionTampered(#[from] PermissionTampered),
    #[error(transparent)]
    Sidecar(#[from] SidecarChanged),
    #[error("{}", .0.user_message())]
    SelfTest(SelfTestError),
    #[error("The agent could not start: {0}")]
    Spawn(String),
    #[error("The agent did not complete ACP initialize: {0}")]
    Initialize(String),
}

impl LaunchError {
    pub fn code(&self) -> &'static str {
        match self {
            LaunchError::PermissionTampered(_) => "permission_file_tampered",
            LaunchError::Sidecar(_) => "sidecar_changed",
            LaunchError::SelfTest(_) => "sandbox_check_failed",
            LaunchError::Spawn(_) => "harness_spawn_failed",
            LaunchError::Initialize(_) => "harness_initialize_failed",
        }
    }
}

/// A stdin the core can close (quit closes it before killing the group).
#[derive(Clone)]
pub struct ClosableStdin(Arc<Mutex<Option<ChildStdin>>>);

impl ClosableStdin {
    pub fn close(&self) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).take();
    }
}

impl AsyncWrite for ClosableStdin {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        match guard.as_mut() {
            Some(stdin) => Pin::new(stdin).poll_write(cx, buf),
            None => Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut guard = self.0.lock().unwrap_or_else(|p| p.into_inner());
        match guard.as_mut() {
            Some(stdin) => Pin::new(stdin).poll_flush(cx),
            None => Poll::Ready(Ok(())),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.close();
        Poll::Ready(Ok(()))
    }
}

/// A launched agent.
pub struct Running {
    pub client: AcpClient,
    pub inbound: mpsc::UnboundedReceiver<Inbound>,
    pub protocol: u32,
    pub pid: u32,
    /// True when the macOS self-test passed and the agent runs sandboxed.
    pub sandboxed: bool,
    pub stdin: ClosableStdin,
    pub child: Child,
    #[cfg(windows)]
    pub job: crate::harness::proctree::Job,
}

impl std::fmt::Debug for Running {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Running {{ pid: {}, protocol: {} }}",
            self.pid, self.protocol
        )
    }
}

/// The checks the core repeats before every `session/new` and
/// `session/load`: `permission.yaml` and the sidecar hashes.
pub fn before_session(launch: &AgentLaunch) -> Result<(), LaunchError> {
    if !ti_break!("permission-yaml-skip") && !ti_break!("it-permission-yaml-skip") {
        config::check_permissions(&launch.paths.agent_root())?;
    }
    sidecar::verify(&launch.agent_exe, "ti-agent", launch.hashes.agent.as_ref())?;
    if let Some(probe) = &launch.probe_exe {
        sidecar::verify(probe, "ti-mcp-files", launch.hashes.probe.as_ref())?;
    }
    Ok(())
}

/// Launches `ti-agent` and completes ACP `initialize`.
pub async fn launch(
    launch: &AgentLaunch,
    proxy: &ModelProxy,
    agent_pid: &AgentPid,
    log: Arc<Mutex<RotatingLog>>,
) -> Result<Running, LaunchError> {
    let agent_root = launch.paths.agent_root();
    before_session(launch)?;
    // Create app_data, agent_root (config, git), and logs before rendering the
    // macOS sandbox profile so `dunce::canonicalize` resolves real `/private/...`
    // paths instead of falling back to uncanonicalized symlinked paths.
    ensure_sandbox_dirs(launch.paths.app_data(), &agent_root, launch.paths.logs())
        .map_err(|e| LaunchError::Spawn(format!("agent dirs: {e}")))?;
    config::write_agent_files(
        &agent_root,
        launch.os == Os::Windows,
        launch.extra_hints.as_deref(),
    )
    .map_err(|e| LaunchError::Spawn(format!("agent files: {e}")))?;
    let mut sandboxed = false;
    let profile =
        if launch.sandbox {
            let profile = sandbox::render(&ProfilePaths {
                home: launch.home.clone(),
                app_data: launch.paths.app_data().to_path_buf(),
                agent_root: agent_root.clone(),
                logs: launch.paths.logs().to_path_buf(),
            });
            let probe = launch.probe_exe.as_ref().ok_or(LaunchError::SelfTest(
                SelfTestError::SpawnFailed("ti-mcp-files is missing".into()),
            ))?;
            selftest::run(
                Path::new(sandbox::SANDBOX_EXEC),
                &profile,
                probe,
                &launch.home,
                &agent_root,
                proxy.addr().port(),
            )
            .await
            .map_err(LaunchError::SelfTest)?;
            sandboxed = true;
            Some(profile)
        } else {
            None
        };
    let token = proxy.rotate_token();
    struct TokenGuard<'a> {
        proxy: &'a ModelProxy,
        agent_pid: &'a AgentPid,
        armed: bool,
    }
    impl Drop for TokenGuard<'_> {
        fn drop(&mut self) {
            if self.armed && !ti_break!("supervisor-leak-on-init-fail") {
                self.proxy.revoke_token();
                self.agent_pid.clear();
            }
        }
    }
    let mut token_guard = TokenGuard {
        proxy,
        agent_pid,
        armed: true,
    };
    proxy.set_allowed_models([launch.model.clone()]);

    let mut command = match &profile {
        Some(profile) => {
            let mut c = tokio::process::Command::new(sandbox::SANDBOX_EXEC);
            c.arg("-p").arg(profile).arg(&launch.agent_exe);
            c
        }
        None => tokio::process::Command::new(&launch.agent_exe),
    };
    command.args(&launch.agent_args);
    command
        .current_dir(launch.paths.harness_cwd())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .env_clear();

    // Held from the pipe to the spawn: see SPAWN_LOCK.
    let spawn_guard = SPAWN_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let bootstrap =
        Bootstrap::new().map_err(|e| LaunchError::Spawn(format!("bootstrap pipe: {e}")))?;
    let env_values = env::build(&EnvInput {
        os: launch.os,
        parent: launch.parent_env.clone(),
        agent_root: agent_root.clone(),
        model_port: proxy.addr().port(),
        model: launch.model.clone(),
        context_length: launch.context_length,
        log_level: launch.log_level,
        subagent_max_turns: launch.subagent_max_turns,
        path_probe: launch.path_probe.clone(),
        project_roots: launch.project_roots.clone(),
        bootstrap_handle: bootstrap.handle_value(),
        bootstrap_token: Some(&token),
    });
    command.envs(&env_values);
    bootstrap.prepare(&mut command);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    bootstrap.inherit_for_spawn(true);
    let spawned = command.spawn();
    bootstrap.inherit_for_spawn(false);
    drop(spawn_guard);
    let mut child = spawned.map_err(|e| LaunchError::Spawn(e.to_string()))?;
    let pid = child
        .id()
        .ok_or_else(|| LaunchError::Spawn("the agent exited at once".into()))?;
    struct ProcessGuard {
        pid: u32,
        armed: bool,
    }
    impl Drop for ProcessGuard {
        fn drop(&mut self) {
            if self.armed && !ti_break!("supervisor-leak-on-init-fail") {
                crate::harness::proctree::kill_tree(self.pid, Some(self.pid));
            }
        }
    }
    let mut process_guard = ProcessGuard { pid, armed: true };
    #[cfg(windows)]
    let job = {
        let job =
            crate::harness::proctree::Job::new().map_err(|e| LaunchError::Spawn(e.to_string()))?;
        if let Some(handle) = child.raw_handle() {
            job.assign(handle)
                .map_err(|e| LaunchError::Spawn(e.to_string()))?;
        }
        job
    };
    agent_pid.set(pid);
    // The token goes to the pipe only after the agent is in its job, and
    // the agent blocks on the pipe before doing anything else.
    bootstrap
        .send(&token)
        .map_err(|e| LaunchError::Spawn(format!("bootstrap write: {e}")))?;

    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut log = log.lock().unwrap_or_else(|p| p.into_inner());
                let _ = log.write(line.as_bytes());
                let _ = log.write(b"\n");
            }
        });
    }
    let stdin = ClosableStdin(Arc::new(Mutex::new(child.stdin.take())));
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| LaunchError::Spawn("no stdout".into()))?;
    let (client, inbound) = AcpClient::connect(stdin.clone(), stdout)
        .await
        .map_err(|e| LaunchError::Initialize(e.to_string()))?;
    let protocol = tokio::time::timeout(INITIALIZE_TIMEOUT, client.initialize(&launch.version))
        .await
        .map_err(|_| LaunchError::Initialize("timed out".into()))?
        .map_err(|e| LaunchError::Initialize(e.to_string()))?;
    process_guard.armed = false;
    token_guard.armed = false;
    Ok(Running {
        client,
        inbound,
        protocol,
        pid,
        sandboxed,
        stdin,
        child,
        #[cfg(windows)]
        job,
    })
}

/// Quit (spec 6.11): close stdin, wait 3 s, then kill the group (Unix) or
/// the job (Windows). The caller answers pending approvals first.
pub async fn stop(mut running: Running) {
    running.stdin.close();
    if tokio::time::timeout(QUIT_GRACE, running.child.wait())
        .await
        .is_err()
    {
        crate::harness::proctree::kill_tree(running.pid, Some(running.pid));
        let _ = running.child.kill().await;
    }
    #[cfg(windows)]
    drop(running.job);
}

fn ensure_sandbox_dirs(app_data: &Path, agent_root: &Path, logs: &Path) -> io::Result<()> {
    std::fs::create_dir_all(app_data)?;
    std::fs::create_dir_all(agent_root.join("config"))?;
    std::fs::create_dir_all(agent_root.join("git"))?;
    std::fs::create_dir_all(logs)?;
    Ok(())
}

/// The bootstrap pipe (patch 0011): one JSON line `{"model_token": ...}`.
struct Bootstrap {
    #[cfg(unix)]
    read: std::os::fd::OwnedFd,
    #[cfg(unix)]
    write: std::os::fd::OwnedFd,
    #[cfg(windows)]
    read: std::os::windows::io::OwnedHandle,
    #[cfg(windows)]
    write: std::os::windows::io::OwnedHandle,
}

fn token_line(token: &SecretString) -> zeroize::Zeroizing<Vec<u8>> {
    let mut line = serde_json::to_vec(&serde_json::json!({ "model_token": token.expose() }))
        .unwrap_or_default();
    line.push(b'\n');
    zeroize::Zeroizing::new(line)
}

#[cfg(unix)]
impl Bootstrap {
    fn new() -> io::Result<Self> {
        use std::os::fd::FromRawFd;
        let mut fds = [0i32; 2];
        // Linux makes both ends close-on-exec atomically. macOS has no
        // pipe2, so `pipe` and `fcntl` run under SPAWN_LOCK, which every
        // spawn of the core also holds, so no fork sees the ends without
        // the flag.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            // SAFETY: a two-element out array.
            if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            // SAFETY: a two-element out array.
            if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
                return Err(io::Error::last_os_error());
            }
            for fd in fds {
                // SAFETY: a descriptor this call just made.
                unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
            }
        }
        // SAFETY: both descriptors are fresh and owned from here on.
        Ok(unsafe {
            Self {
                read: std::os::fd::OwnedFd::from_raw_fd(fds[0]),
                write: std::os::fd::OwnedFd::from_raw_fd(fds[1]),
            }
        })
    }

    fn handle_value(&self) -> Option<u64> {
        None
    }

    fn inherit_for_spawn(&self, _on: bool) {}

    /// The read end becomes fd 3 in the child. Every other descriptor of
    /// the pipe is close-on-exec.
    fn prepare(&self, command: &mut tokio::process::Command) {
        use std::os::fd::AsRawFd;
        let read = self.read.as_raw_fd();
        // SAFETY: dup2 and fcntl are async-signal-safe.
        unsafe {
            command.pre_exec(move || {
                if read == 3 {
                    let flags = libc::fcntl(3, libc::F_GETFD);
                    libc::fcntl(3, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
                } else if libc::dup2(read, 3) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    fn send(self, token: &SecretString) -> io::Result<()> {
        drop(self.read);
        let mut file = std::fs::File::from(self.write);
        file.write_all(&token_line(token))?;
        Ok(())
    }
}

#[cfg(windows)]
impl Bootstrap {
    fn new() -> io::Result<Self> {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
        use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
        use windows_sys::Win32::System::Pipes::CreatePipe;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 0,
        };
        let mut read = std::ptr::null_mut();
        let mut write = std::ptr::null_mut();
        // SAFETY: valid out pointers and attributes.
        if unsafe { CreatePipe(&mut read, &mut write, &attributes, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: both handles are fresh and owned by OwnedHandle from here on.
        let bootstrap = unsafe {
            Self {
                read: OwnedHandle::from_raw_handle(read as _),
                write: OwnedHandle::from_raw_handle(write as _),
            }
        };
        // SAFETY: a handle this value owns. The write end is never inherited.
        use std::os::windows::io::AsRawHandle;
        if unsafe {
            SetHandleInformation(bootstrap.write.as_raw_handle() as _, HANDLE_FLAG_INHERIT, 0)
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(bootstrap)
    }

    /// Makes the read end inheritable (true) for the one spawn, then not
    /// (false). Called under SPAWN_LOCK.
    fn inherit_for_spawn(&self, on: bool) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
        let flags = if on { HANDLE_FLAG_INHERIT } else { 0 };
        // SAFETY: a handle this value owns.
        unsafe { SetHandleInformation(self.read.as_raw_handle() as _, HANDLE_FLAG_INHERIT, flags) };
    }

    fn handle_value(&self) -> Option<u64> {
        use std::os::windows::io::AsRawHandle;
        Some(self.read.as_raw_handle() as usize as u64)
    }

    fn prepare(&self, _command: &mut tokio::process::Command) {}

    fn send(self, token: &SecretString) -> io::Result<()> {
        drop(self.read);
        let mut file = std::fs::File::from(self.write);
        file.write_all(&token_line(token))?;
        Ok(())
    }
}

/// What happens to a launched connection (the dispatcher in production).
pub trait ConnectionHandler: Send + Sync + 'static {
    /// Updates the live `ti-agent` PID for shell process ancestry verification.
    fn agent_pid(&self, _pid: Option<u32>) {}
    /// A new agent is ready: its client and message queue.
    fn connected(&self, client: AcpClient, inbound: mpsc::UnboundedReceiver<Inbound>);
    /// The agent stopped unexpectedly: mark turns in flight interrupted.
    fn exited(&self);
    /// The app quits: answer pending approvals `cancelled`.
    fn quitting(&self);
}

/// Runs the agent and restarts it on crashes.
pub struct Supervisor {
    launch: Mutex<AgentLaunch>,
    proxy: Arc<ModelProxy>,
    agent_pid: AgentPid,
    events: Arc<dyn EventSink>,
    handler: Arc<dyn ConnectionHandler>,
    policy: Mutex<RestartPolicy>,
    log: Arc<Mutex<RotatingLog>>,
    quit: Notify,
    restart: Notify,
    quitting: std::sync::atomic::AtomicBool,
    status: Mutex<Option<(u32, bool)>>,
}

impl Supervisor {
    pub fn new(
        launch: AgentLaunch,
        proxy: Arc<ModelProxy>,
        agent_pid: AgentPid,
        events: Arc<dyn EventSink>,
        handler: Arc<dyn ConnectionHandler>,
    ) -> Arc<Self> {
        let log = RotatingLog::new(launch.paths.logs().join("ti-agent.log"), LOG_CAP);
        Arc::new(Self {
            launch: Mutex::new(launch),
            proxy,
            agent_pid,
            events,
            handler,
            policy: Mutex::new(RestartPolicy::default()),
            log: Arc::new(Mutex::new(log)),
            quit: Notify::new(),
            restart: Notify::new(),
            quitting: std::sync::atomic::AtomicBool::new(false),
            status: Mutex::new(None),
        })
    }

    fn emit(&self, state: HarnessState, detail: &str) {
        self.events.emit(CoreEvent::HarnessStatus {
            state,
            detail: detail.to_string(),
        });
    }

    /// The `initialize` protocol version and the sandbox result of the
    /// running agent.
    pub fn status(&self) -> Option<(u32, bool)> {
        *self.status.lock().unwrap_or_else(|p| p.into_inner())
    }

    #[cfg(test)]
    pub(crate) fn set_test_status(&self, status: Option<(u32, bool)>) {
        *self.status.lock().unwrap_or_else(|p| p.into_inner()) = status;
    }

    /// Checks before `session/new` and `session/load`.
    pub fn before_session(&self) -> Result<(), LaunchError> {
        before_session(&self.launch.lock().unwrap_or_else(|p| p.into_inner()))
    }

    /// Starts the agent and supervises it until `quit`.
    pub async fn run(self: Arc<Self>) {
        self.emit(HarnessState::Starting, "Starting the agent");
        loop {
            let launch = self
                .launch
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            match launch_once(&launch, &self.proxy, &self.agent_pid, self.log.clone()).await {
                Ok(running) => {
                    *self.status.lock().unwrap_or_else(|p| p.into_inner()) =
                        Some((running.protocol, running.sandboxed));
                    self.emit(HarnessState::Ready, "Agent ready");
                    let Running {
                        client,
                        inbound,
                        protocol,
                        pid,
                        sandboxed,
                        stdin,
                        mut child,
                        #[cfg(windows)]
                        job,
                    } = running;
                    self.handler.agent_pid(Some(pid));
                    self.handler.connected(client.clone(), inbound);
                    let outcome = tokio::select! {
                        _ = child.wait() => Outcome::Crashed,
                        _ = self.quit.notified() => Outcome::Quit,
                        _ = self.restart.notified() => Outcome::Restart,
                    };
                    let running = Running {
                        client,
                        inbound: mpsc::unbounded_channel().1,
                        protocol,
                        pid,
                        sandboxed,
                        stdin,
                        child,
                        #[cfg(windows)]
                        job,
                    };
                    self.proxy.revoke_token();
                    self.agent_pid.clear();
                    *self.status.lock().unwrap_or_else(|p| p.into_inner()) = None;
                    match outcome {
                        Outcome::Quit => {
                            self.handler.quitting();
                            stop(running).await;
                            self.handler.agent_pid(None);
                            return;
                        }
                        Outcome::Restart => {
                            self.handler.exited();
                            stop(running).await;
                            self.handler.agent_pid(None);
                            self.policy
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .reset();
                            self.emit(HarnessState::Restarting, "Restarting the agent");
                            continue;
                        }
                        Outcome::Crashed => {
                            self.handler.exited();
                            stop(running).await;
                            self.handler.agent_pid(None);
                        }
                    }
                }
                Err(err) => {
                    self.events
                        .emit(CoreEvent::error(err.code(), &err.to_string()));
                    if !matches!(err, LaunchError::Spawn(_) | LaunchError::Initialize(_)) {
                        // A tampered permission file, a changed sidecar, or
                        // a failed sandbox check never restarts on its own.
                        self.emit(HarnessState::Failed, &err.to_string());
                        if !self.wait_for_restart().await {
                            return;
                        }
                        continue;
                    }
                }
            }
            if self.quitting.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            let delay = self
                .policy
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .next_delay(Instant::now());
            match delay {
                Some(delay) => {
                    self.emit(HarnessState::Restarting, "The agent stopped. Restarting.");
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {}
                        _ = self.quit.notified() => return,
                    }
                }
                None => {
                    self.emit(
                        HarnessState::Failed,
                        "The agent stopped 5 times in 5 minutes.",
                    );
                    if !self.wait_for_restart().await {
                        return;
                    }
                }
            }
        }
    }

    /// Waits for the Restart button. False when the app quits instead.
    async fn wait_for_restart(&self) -> bool {
        tokio::select! {
            _ = self.restart.notified() => {
                self.policy.lock().unwrap_or_else(|p| p.into_inner()).reset();
                self.emit(HarnessState::Starting, "Starting the agent");
                true
            }
            _ = self.quit.notified() => false,
        }
    }

    /// The Restart button, a model change, or the watchdog.
    pub fn restart(&self) {
        self.restart.notify_one();
    }

    /// Changes the model for the next start (spec 6.11: a model change
    /// restarts the harness when no turn runs).
    pub fn set_model(&self, model: String) {
        self.launch.lock().unwrap_or_else(|p| p.into_inner()).model = model;
    }

    /// New verified hints override text for the next start.
    pub fn set_extra_hints(&self, text: Option<String>) {
        self.launch
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .extra_hints = text;
    }

    /// A new subagent turn cap for the next start.
    pub fn set_subagent_turns(&self, turns: u32) {
        self.launch
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .subagent_max_turns = turns;
    }

    /// A new login-shell `PATH` for the next start.
    pub fn set_path_probe(&self, path: Option<String>) {
        self.launch
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .path_probe = path;
    }

    /// Updated project roots for the next start (when projects are added,
    /// located, or removed).
    pub fn set_project_roots(&self, roots: Vec<PathBuf>) {
        self.launch
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .project_roots = roots;
    }

    /// The project roots configured for the next start.
    pub fn project_roots(&self) -> Vec<PathBuf> {
        self.launch
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .project_roots
            .clone()
    }
    pub fn quit(&self) {
        self.quitting
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.quit.notify_one();
    }
}

enum Outcome {
    Crashed,
    Quit,
    Restart,
}

async fn launch_once(
    launch: &AgentLaunch,
    proxy: &ModelProxy,
    agent_pid: &AgentPid,
    log: Arc<Mutex<RotatingLog>>,
) -> Result<Running, LaunchError> {
    self::launch(launch, proxy, agent_pid, log).await
}

#[cfg(test)]
mod dir_tests {
    use super::*;

    #[test]
    fn ensure_sandbox_dirs_creates_missing_paths_before_render() {
        let dir = tempfile::tempdir().unwrap();
        let app_data = dir.path().join("app-data");
        let agent_root = dir.path().join("agent-root");
        let logs = dir.path().join("logs");
        assert!(!app_data.exists());
        assert!(!agent_root.exists());
        assert!(!logs.exists());
        ensure_sandbox_dirs(&app_data, &agent_root, &logs).unwrap();
        assert!(app_data.is_dir());
        assert!(agent_root.join("config").is_dir());
        assert!(agent_root.join("git").is_dir());
        assert!(logs.is_dir());
        let profile = sandbox::render(&ProfilePaths {
            home: dir.path().to_path_buf(),
            app_data: app_data.clone(),
            agent_root: agent_root.clone(),
            logs: logs.clone(),
        });
        let canon_logs = dunce::canonicalize(&logs).unwrap();
        assert!(
            profile.contains(&canon_logs.display().to_string()),
            "sandbox profile must contain canonicalized logs path"
        );
    }
}

#[cfg(test)]
#[path = "supervisor_tests.rs"]
mod tests;
