//! Double-fork daemonization plus the pidfile helpers behind
//! start/stop/status, mirroring the Python proxy's lifecycle.

use std::ffi::CString;

pub const DEFAULT_CONFIG: &str = "/usr/local/etc/unifi-frontend/proxy.json";
pub const DEFAULT_PIDFILE: &str = "/var/run/unifi_frontend_proxy.pid";
pub const DEFAULT_LOG: &str = "/var/log/unifi_frontend_proxy.log";

/// Detach from the terminal: double fork, new session, `/` working
/// directory, stdio bound to the logfile.
///
/// `validate` runs in the daemon child *before* the pidfile is written and
/// before the parent reports anything — typically it builds the server and
/// binds the listener, so `start` reports real readiness. The parent gets
/// `Ok(pid)` only after validation succeeded; `Err` carries the daemon's
/// failure message. Only the daemon child returns (with pid 0); state the
/// child needs must be stashed by `validate` (the fork copies memory).
pub fn daemonize(
    pidfile: &str,
    logfile: &str,
    validate: &mut dyn FnMut() -> Result<(), String>,
) -> Result<u32, String> {
    unsafe {
        let mut pipe_fds = [0i32; 2];
        if libc::pipe(pipe_fds.as_mut_ptr()) != 0 {
            return Err(format!(
                "pipe failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let (read_fd, write_fd) = (pipe_fds[0], pipe_fds[1]);
        let first = libc::fork();
        if first < 0 {
            libc::close(read_fd);
            libc::close(write_fd);
            return Err(format!(
                "fork failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        if first > 0 {
            libc::close(write_fd);
            let report = read_report(read_fd);
            libc::close(read_fd);
            let mut status = 0;
            libc::waitpid(first, &mut status, 0);
            return match report {
                Ok(pid) => Ok(pid),
                Err(message) => Err(message),
            };
        }
        libc::close(read_fd);
        if libc::setsid() < 0 {
            let message = format!(
                "setsid failed: {}",
                std::io::Error::last_os_error()
            );
            let report = format!("err:{}", message);
            libc::write(
                write_fd,
                report.as_ptr() as *const libc::c_void,
                report.len(),
            );
            libc::close(write_fd);
            libc::_exit(1);
        }
        // Keep the write fd reachable in the grandchild for its report.
        std::env::set_var("UNIFI_PROXY_REPORT_FD", write_fd.to_string());
        let second = libc::fork();
        if second < 0 {
            let report = format!(
                "err:fork failed: {}",
                std::io::Error::last_os_error()
            );
            libc::write(
                write_fd,
                report.as_ptr() as *const libc::c_void,
                report.len(),
            );
            libc::close(write_fd);
            libc::_exit(1);
        }
        if second > 0 {
            // The write end must stay open in the grandchild: it reports
            // ok/err itself, after validation. Just relay exit implicitly.
            libc::_exit(0);
        }
        let root = CString::new("/").unwrap();
        libc::chdir(root.as_ptr());
        libc::umask(0o022);
        let devnull = CString::new("/dev/null").unwrap();
        let stdin_fd = libc::open(devnull.as_ptr(), libc::O_RDONLY);
        if stdin_fd >= 0 {
            libc::dup2(stdin_fd, 0);
            if stdin_fd > 2 {
                libc::close(stdin_fd);
            }
        }
        let log = CString::new(logfile).unwrap();
        let log_fd = libc::open(
            log.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND,
            0o640,
        );
        if log_fd >= 0 {
            libc::dup2(log_fd, 1);
            libc::dup2(log_fd, 2);
            if log_fd > 2 {
                libc::close(log_fd);
            }
        }
    }
    // Validation runs before the pidfile exists, so a failed start leaves
    // no stale pidfile behind.
    if let Err(message) = validate() {
        unsafe { report_failure_to_parent(&message) };
        std::process::exit(1);
    }
    if let Err(message) = write_pidfile(pidfile) {
        unsafe { report_failure_to_parent(&message) };
        std::process::exit(1);
    }
    unsafe { report_success_to_parent() };
    // Close the report pipe so the parent sees EOF if it ever waits for one;
    // the report itself was delivered by the write above.
    unsafe { close_report_fd() };
    std::env::remove_var("UNIFI_PROXY_REPORT_FD");
    // The daemon continues from here; 0 marks the daemon itself.
    Ok(0)
}

/// Blocking read of the child's report with a 15 s cap, so a wedged child
/// cannot hang configd forever. `ok:<pid>` resolves; `err:<message>` fails.
unsafe fn read_report(read_fd: i32) -> Result<u32, String> {
    let mut poll_fd = libc::pollfd {
        fd: read_fd,
        events: libc::POLLIN,
        revents: 0,
    };
    let ready = libc::poll(&mut poll_fd, 1, 15_000);
    if ready <= 0 {
        return Err("the daemon did not report readiness in time".to_string());
    }
    let mut buffer = [0u8; 512];
    let read = libc::read(
        read_fd,
        buffer.as_mut_ptr() as *mut libc::c_void,
        buffer.len(),
    );
    if read <= 0 {
        return Err("the daemon exited without reporting".to_string());
    }
    let report = String::from_utf8_lossy(&buffer[..read as usize]).to_string();
    if let Some(pid) = report.strip_prefix("ok:") {
        return pid
            .trim()
            .parse::<u32>()
            .map_err(|_| "the daemon reported a bad pid".to_string());
    }
    if let Some(message) = report.strip_prefix("err:") {
        return Err(message.trim().to_string());
    }
    Err("the daemon reported an unreadable status".to_string())
}

/// From inside the daemon child (write end still open): tell the parent it
/// succeeded, with the daemon pid.
unsafe fn report_success_to_parent() {
    if let Ok(raw) = std::env::var("UNIFI_PROXY_REPORT_FD") {
        if let Ok(fd) = raw.parse::<i32>() {
            let report = format!("ok:{}", std::process::id());
            libc::write(
                fd,
                report.as_ptr() as *const libc::c_void,
                report.len(),
            );
        }
    }
}

/// Drop the report pipe write end from inside the daemon after reporting.
unsafe fn close_report_fd() {
    if let Ok(raw) = std::env::var("UNIFI_PROXY_REPORT_FD") {
        if let Ok(fd) = raw.parse::<i32>() {
            libc::close(fd);
        }
    }
}

/// From inside the daemon child (write end still open): tell the parent it
/// failed, then exit.
unsafe fn report_failure_to_parent(message: &str) {
    if let Ok(raw) = std::env::var("UNIFI_PROXY_REPORT_FD") {
        if let Ok(fd) = raw.parse::<i32>() {
            let report = format!("err:{}", message);
            libc::write(
                fd,
                report.as_ptr() as *const libc::c_void,
                report.len(),
            );
            libc::close(fd);
        }
    }
}

/// Reopen the logfile onto fds 1 and 2. Called on SIGHUP after newsyslog has
/// rotated the file away, so the daemon keeps writing to the fresh file.
pub fn reopen_logfile(path: &str) -> Result<(), String> {
    let cpath = CString::new(path)
        .map_err(|_| "logfile path contains NUL".to_string())?;
    let fd = unsafe {
        libc::open(
            cpath.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND,
            0o640,
        )
    };
    if fd < 0 {
        return Err(format!(
            "cannot reopen {}: {}",
            path,
            std::io::Error::last_os_error()
        ));
    }
    unsafe {
        libc::dup2(fd, 1);
        libc::dup2(fd, 2);
        if fd > 2 {
            libc::close(fd);
        }
    }
    Ok(())
}

pub fn write_pidfile(pidfile: &str) -> Result<(), String> {
    std::fs::write(pidfile, std::process::id().to_string())
        .map_err(|error| format!("cannot write pidfile {}: {}", pidfile, error))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(
            pidfile,
            std::fs::Permissions::from_mode(0o644),
        );
    }
    Ok(())
}

pub fn read_pid(pidfile: &str) -> Option<i32> {
    let text = std::fs::read_to_string(pidfile).ok()?;
    text.trim().parse().ok()
}

/// `kill(pid, 0)` semantics: existing processes answer 0; another user's
/// live process answers EPERM, which still counts as running.
pub fn process_alive(pid: i32) -> bool {
    unsafe {
        if libc::kill(pid, 0) == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

pub fn epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopen_logfile_redirects_fd_1_and_2() {
        // Park the harness's fds 1 and 2 so the test can restore them; the
        // dup2 below would otherwise swallow cargo's own output.
        let saved_stdout = unsafe { libc::dup(1) };
        let saved_stderr = unsafe { libc::dup(2) };
        let path = std::env::temp_dir().join("unifi-proxy-reopen-test.log");
        let _ = std::fs::remove_file(&path);
        reopen_logfile(path.to_str().unwrap()).expect("reopen should succeed");
        // libc::write bypasses the test harness output capture and proves
        // that fd 1 really points at the reopened file.
        let marker = b"reopen-marker";
        unsafe {
            libc::write(1, marker.as_ptr() as *const libc::c_void, marker.len());
        }
        unsafe {
            libc::dup2(saved_stdout, 1);
            libc::dup2(saved_stderr, 2);
            libc::close(saved_stdout);
            libc::close(saved_stderr);
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("reopen-marker"), "log content: {}", text);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reopen_logfile_fails_cleanly_on_a_bad_path() {
        assert!(reopen_logfile("/nonexistent-dir-xyz/no.log").is_err());
    }
}
