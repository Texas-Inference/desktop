//! Process trees (spec 6.11): kill a command's process group and every
//! descendant found by parent pid (Unix), or every descendant (Windows), and
//! the Windows Job Object that ties `ti-agent` and its children to the app.

/// Every descendant of `pid`, children first found, deepest last.
#[cfg(not(target_os = "macos"))]
pub fn descendants(pid: u32) -> Vec<u32> {
    let table = parent_table();
    let mut found = Vec::new();
    let mut frontier = vec![pid];
    while let Some(parent) = frontier.pop() {
        for &(child, ppid) in &table {
            if ppid == parent && child != pid && !found.contains(&child) {
                found.push(child);
                frontier.push(child);
            }
        }
    }
    found
}

/// Every descendant of `pid` on macOS, queried directly via
/// `proc_listchildpids` in BFS order instead of scanning all OS processes.
#[cfg(target_os = "macos")]
pub fn descendants(pid: u32) -> Vec<u32> {
    const INITIAL_CHILDREN: usize = 64;
    const MAX_CHILDREN: usize = 16_384;

    let mut found = Vec::new();
    let mut frontier = std::collections::VecDeque::from([pid]);
    while let Some(parent) = frontier.pop_front() {
        let Ok(ppid) = libc::pid_t::try_from(parent) else {
            continue;
        };
        let mut cap = INITIAL_CHILDREN;
        let children = loop {
            let mut buf = vec![0i32; cap];
            let Ok(buf_bytes) = libc::c_int::try_from(buf.len() * std::mem::size_of::<i32>())
            else {
                break Vec::new();
            };
            // SAFETY: valid buffer pointer and byte capacity; proc_listchildpids
            // returns the number of PIDs filled (or <= 0 on empty/error).
            let count =
                unsafe { libc::proc_listchildpids(ppid, buf.as_mut_ptr().cast(), buf_bytes) };
            if count <= 0 {
                break Vec::new();
            }
            let count_usize = count as usize;
            if count_usize >= buf.len() && cap < MAX_CHILDREN {
                cap = (cap * 2).min(MAX_CHILDREN);
                continue;
            }
            buf.truncate(count_usize.min(buf.len()));
            break buf;
        };
        for child in children {
            if child > 0 {
                let c = child as u32;
                if c != pid && !found.contains(&c) {
                    found.push(c);
                    frontier.push_back(c);
                }
            }
        }
    }
    found
}

#[cfg(target_os = "linux")]
fn parent_table() -> Vec<(u32, u32)> {
    let mut table = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return table;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // `pid (comm) state ppid ...`, where comm may hold spaces.
        if let Some(rest) = stat.rsplit_once(')').map(|(_, rest)| rest)
            && let Some(ppid) = rest.split_whitespace().nth(1).and_then(|p| p.parse().ok())
        {
            table.push((pid, ppid));
        }
    }
    table
}

#[cfg(windows)]
fn parent_table() -> Vec<(u32, u32)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    let mut table = Vec::new();
    // SAFETY: a snapshot handle closed below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return table;
    }
    // SAFETY: zeroed plain data with its size set.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: a live snapshot and a sized entry.
    let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) };
    while ok != 0 {
        table.push((entry.th32ProcessID, entry.th32ParentProcessID));
        // SAFETY: as above.
        ok = unsafe { Process32NextW(snapshot, &mut entry) };
    }
    // SAFETY: the snapshot handle from above.
    unsafe { CloseHandle(snapshot) };
    table
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn parent_table() -> Vec<(u32, u32)> {
    Vec::new()
}

/// A pid the core may kill: not 0 (the caller's group), not above
/// `i32::MAX` (negative as `pid_t`, a group or every process), not 1, and
/// not the app itself.
pub fn safe_target(pid: u32) -> bool {
    pid > 1 && pid <= i32::MAX as u32 && pid != std::process::id()
}

/// A process group the core may kill: a valid pid that is not the app's
/// own group.
pub fn safe_group(group: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: plain syscall with no arguments.
        let own = unsafe { libc::getpgrp() } as u32;
        safe_target(group) && group != own
    }
    #[cfg(not(unix))]
    {
        safe_target(group)
    }
}

/// Kills a command's tree: its process group (Unix), then every descendant
/// still found by parent pid, then the process itself.
/// True while any process of the group lives (a background job a finished
/// shell call left behind). Always false on Windows, where the command's
/// job ends with it.
pub fn group_alive(pgid: Option<u32>) -> bool {
    #[cfg(unix)]
    if let Some(group) = pgid.filter(|g| safe_group(*g)) {
        // SAFETY: signal 0 only checks that the group exists.
        return unsafe { libc::killpg(group as libc::pid_t, 0) } == 0;
    }
    let _ = pgid;
    false
}

/// Kills a process group by pgid (Unix only). Used to terminate verified
/// background-job groups whose shell parent has already exited without
/// signaling a potentially reused PID.
pub fn kill_group(pgid: u32) {
    #[cfg(unix)]
    if safe_group(pgid) {
        // SAFETY: plain syscall on a verified process group id.
        unsafe { libc::killpg(pgid as libc::pid_t, libc::SIGKILL) };
    }
    let _ = pgid;
}

pub fn kill_tree(pid: u32, pgid: Option<u32>) {
    if !safe_target(pid) {
        return;
    }
    let found: Vec<u32> = descendants(pid)
        .into_iter()
        .filter(|p| safe_target(*p))
        .collect();
    #[cfg(unix)]
    {
        if let Some(group) = pgid.filter(|g| safe_group(*g)) {
            // SAFETY: plain syscall on a process group id.
            unsafe { libc::killpg(group as libc::pid_t, libc::SIGKILL) };
        }
        for child in found.iter().rev().chain(std::iter::once(&pid)) {
            // SAFETY: plain syscall on a pid.
            unsafe { libc::kill(*child as libc::pid_t, libc::SIGKILL) };
        }
    }
    #[cfg(windows)]
    {
        let _ = pgid;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_TERMINATE, TerminateProcess,
        };
        for child in found.iter().rev().chain(std::iter::once(&pid)) {
            // SAFETY: a handle closed right after use.
            unsafe {
                let handle = OpenProcess(PROCESS_TERMINATE, 0, *child);
                if !handle.is_null() {
                    TerminateProcess(handle, 1);
                    CloseHandle(handle);
                }
            }
        }
    }
}

/// The Job Object of `ti-agent` (Windows): `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
/// and no `JOB_OBJECT_LIMIT_BREAKAWAY_OK`, so the agent and every child die
/// with the app, and Goose's per-command jobs nest under it.
#[cfg(windows)]
pub struct Job(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for Job {}
#[cfg(windows)]
unsafe impl Sync for Job {}

#[cfg(windows)]
impl Job {
    pub fn new() -> std::io::Result<Self> {
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        // SAFETY: an anonymous job with default security.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let job = Job(handle);
        // SAFETY: zeroed plain data with one flag set.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: a live job handle and a sized structure.
        let ok = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }

    /// Adds a process. Done before the bootstrap token is written, so
    /// `ti-agent` (which blocks reading it) starts no child outside the job.
    pub fn assign(&self, process: std::os::windows::io::RawHandle) -> std::io::Result<()> {
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        // SAFETY: live job and process handles.
        if unsafe { AssignProcessToJobObject(self.0, process as _) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the job handle this value owns. Closing it kills the tree.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

/// Keeps Windows Error Reporting from storing memory dumps of the app and
/// `ti-agent` (spec 6.11), for the current user.
#[cfg(windows)]
pub fn exclude_from_error_reporting() {
    use windows_sys::Win32::System::ErrorReporting::WerAddExcludedApplication;
    for name in ["texas-inference.exe", "ti-agent.exe"] {
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: a NUL-terminated wide string; FALSE means current user.
        unsafe { WerAddExcludedApplication(wide.as_ptr(), 0) };
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn refuses_zero_huge_own_pid_and_own_group() {
        let own = std::process::id();
        // SAFETY: plain syscall with no arguments.
        let group = unsafe { libc::getpgrp() } as u32;
        for pid in [0, 1, u32::MAX, i32::MAX as u32 + 1, own] {
            assert!(!safe_target(pid), "{pid}");
        }
        assert!(!safe_group(group));
        assert!(!safe_group(0));
        // Killing our own pid does nothing (the test is still running).
        kill_tree(own, Some(group));
        kill_tree(0, None);
    }

    #[test]
    fn kill_tree_kills_a_background_grandchild() {
        // sh starts a background sleep (a grandchild of the test) in its own
        // process group, prints its pid, and waits.
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("sleep 600 & echo $!; wait")
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(child.stdout.take().unwrap()),
            &mut line,
        )
        .unwrap();
        let sleeper: u32 = line.trim().parse().unwrap();
        let own_desc = descendants(std::process::id());
        assert!(
            own_desc.contains(&child.id()) && own_desc.contains(&sleeper),
            "descendants(self) must include child {} and grandchild {sleeper}: {own_desc:?}",
            child.id()
        );
        assert!(descendants(child.id()).contains(&sleeper));
        kill_tree(child.id(), None);
        let _ = child.wait();
        // The sleeper is gone (or a zombie reaped by init shortly).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            // SAFETY: signal 0 only checks existence.
            let alive = unsafe { libc::kill(sleeper as libc::pid_t, 0) } == 0
                && !std::fs::read_to_string(format!("/proc/{sleeper}/stat"))
                    .is_ok_and(|s| s.contains(") Z "));
            if !alive {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "sleeper {sleeper} survived"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}
