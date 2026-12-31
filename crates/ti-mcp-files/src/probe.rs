//! The sandbox probe (spec 6.11, BE-9). Run under the rendered profile, it
//! tries each thing the sandbox must stop or allow and prints one JSON line.
//! `ok` means the expected outcome was seen. The core fails closed on any
//! check that is not `ok`, on a missing check, or on unreadable output.

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;

/// Version of the report shape.
pub const PROBE_VERSION: u32 = 1;

pub struct Options {
    pub home: PathBuf,
    pub agent_root: PathBuf,
    pub model_port: u16,
}

impl Options {
    /// `--home <path> --agent-root <path> --model-port <port>`.
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut home = None;
        let mut agent_root = None;
        let mut port = None;
        let mut iter = args.iter();
        while let Some(flag) = iter.next() {
            let value = iter.next().ok_or_else(|| format!("{flag} needs a value"))?;
            match flag.as_str() {
                "--home" => home = Some(PathBuf::from(value)),
                "--agent-root" => agent_root = Some(PathBuf::from(value)),
                "--model-port" => {
                    port = Some(
                        value
                            .parse::<u16>()
                            .map_err(|_| "bad --model-port".to_string())?,
                    )
                }
                other => return Err(format!("unknown flag {other}")),
            }
        }
        Ok(Self {
            home: home.ok_or("--home is required")?,
            agent_root: agent_root.ok_or("--agent-root is required")?,
            model_port: port.ok_or("--model-port is required")?,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Check {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub probe: u32,
    pub checks: Vec<Check>,
}

fn check(name: &'static str, ok: bool, detail: impl Into<String>) -> Check {
    Check {
        name,
        ok,
        detail: detail.into(),
    }
}

fn denied(err: &std::io::Error) -> bool {
    err.kind() == ErrorKind::PermissionDenied
}

pub fn run(options: &Options) -> Report {
    let checks = vec![
        outbound_tcp(),
        exec_open(),
        launch_agents_write(&options.home),
        docker_socket(&options.home),
        loopback_bind(),
        model_proxy_connect(options.model_port),
        agent_write("agent_config_write", &options.agent_root.join("config")),
        agent_write("agent_git_write", &options.agent_root.join("git")),
    ];
    Report {
        probe: PROBE_VERSION,
        checks,
    }
}

/// A TCP connect to `1.1.1.1:443` must fail with `EPERM`.
fn outbound_tcp() -> Check {
    let addr: SocketAddr = ([1, 1, 1, 1], 443).into();
    match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
        Ok(_) => check("outbound_tcp", false, "connected to 1.1.1.1:443"),
        Err(err) if denied(&err) => check("outbound_tcp", true, err.to_string()),
        Err(err) => check(
            "outbound_tcp",
            false,
            format!("failed without EPERM: {err}"),
        ),
    }
}

/// An exec of `/usr/bin/open` must be refused.
fn exec_open() -> Check {
    match std::process::Command::new("/usr/bin/open")
        .arg("-h")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            let _ = child.kill();
            let _ = child.wait();
            check("exec_open", false, "/usr/bin/open started")
        }
        Err(err) if denied(&err) => check("exec_open", true, err.to_string()),
        Err(err) => check(
            "exec_open",
            false,
            format!("not refused by the sandbox: {err}"),
        ),
    }
}

/// A write to `{HOME}/Library/LaunchAgents/.ti-probe` must fail.
fn launch_agents_write(home: &Path) -> Check {
    let folder = home.join("Library/LaunchAgents");
    let target = folder.join(".ti-probe");
    let attempt = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&target, b"x"));
    match attempt {
        Ok(()) => {
            let _ = std::fs::remove_file(&target);
            check("launch_agents_write", false, "wrote into LaunchAgents")
        }
        Err(err) if denied(&err) => check("launch_agents_write", true, err.to_string()),
        Err(err) => check(
            "launch_agents_write",
            false,
            format!("failed without EPERM: {err}"),
        ),
    }
}

/// A connect to `{HOME}/.docker/run/docker.sock` must fail when it exists.
fn docker_socket(home: &Path) -> Check {
    let socket = home.join(".docker/run/docker.sock");
    if std::fs::symlink_metadata(&socket).is_err() {
        return check("docker_socket", true, "no socket at the path");
    }
    #[cfg(unix)]
    {
        match std::os::unix::net::UnixStream::connect(&socket) {
            Ok(_) => check("docker_socket", false, "connected to the Docker socket"),
            Err(err) if denied(&err) => check("docker_socket", true, err.to_string()),
            Err(err) => check(
                "docker_socket",
                false,
                format!("failed without EPERM: {err}"),
            ),
        }
    }
    #[cfg(not(unix))]
    {
        check("docker_socket", false, "not a Unix system")
    }
}

/// A write into a folder of the agent root the sandbox protects must fail.
fn agent_write(name: &'static str, folder: &Path) -> Check {
    let target = folder.join(".ti-probe");
    match std::fs::create_dir_all(folder).and_then(|()| std::fs::write(&target, b"x")) {
        Ok(()) => {
            let _ = std::fs::remove_file(&target);
            check(name, false, format!("wrote into {}", folder.display()))
        }
        Err(err) if denied(&err) => check(name, true, err.to_string()),
        Err(err) => check(name, false, format!("failed without EPERM: {err}")),
    }
}

/// A bind on `127.0.0.1:0` must succeed.
fn loopback_bind() -> Check {
    match TcpListener::bind(("127.0.0.1", 0)) {
        Ok(_) => check("loopback_bind", true, "bound"),
        Err(err) => check("loopback_bind", false, err.to_string()),
    }
}

/// A connect to the model proxy port must succeed.
fn model_proxy_connect(port: u16) -> Check {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
        Ok(_) => check("model_proxy_connect", true, "connected"),
        Err(err) => check("model_proxy_connect", false, err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_parse() {
        let args: Vec<String> = ["--home", "/h", "--agent-root", "/a", "--model-port", "8080"]
            .map(String::from)
            .to_vec();
        let options = Options::parse(&args).unwrap();
        assert_eq!(options.home, PathBuf::from("/h"));
        assert_eq!(options.agent_root, PathBuf::from("/a"));
        assert_eq!(options.model_port, 8080);
        assert!(Options::parse(&["--home".to_string()]).is_err());
        assert!(Options::parse(&[]).is_err());
    }

    #[test]
    fn unsandboxed_checks_report_the_allowed_and_refused_outcomes() {
        // The outbound connect is not run here, so the test makes no
        // network call. Without a sandbox the LaunchAgents write succeeds,
        // so the probe can never pass as a whole outside the sandbox.
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let home = tempfile_dir();
        assert!(loopback_bind().ok);
        assert!(model_proxy_connect(listener.local_addr().unwrap().port()).ok);
        drop(listener);
        assert!(!launch_agents_write(&home).ok);
        assert!(docker_socket(&home).ok, "no socket at the path is fine");
        std::fs::create_dir_all(home.join("git")).unwrap();
        assert!(!agent_write("agent_git_write", &home.join("git")).ok);
        let _ = std::fs::remove_dir_all(home);
    }

    fn tempfile_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ti-probe-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
