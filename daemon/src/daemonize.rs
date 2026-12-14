//! Double-fork daemonization plus the pidfile helpers behind
//! start/stop/status, mirroring the Python proxy's lifecycle.

use std::ffi::CString;

pub const DEFAULT_CONFIG: &str = "/usr/local/etc/unifi-frontend/proxy.json";
pub const DEFAULT_PIDFILE: &str = "/var/run/unifi_frontend_proxy.pid";
pub const DEFAULT_LOG: &str = "/var/log/unifi_frontend_proxy.log";

/// Detach from the terminal: double fork, new session, `/` working
/// directory, stdio bound to the logfile. The parent exits 0; only the
/// daemon child returns.
pub fn daemonize(pidfile: &str, logfile: &str) -> Result<u32, String> {
    unsafe {
        // The intermediate child reports the daemon pid back through a pipe
        // so `start` can print it for configd before the parent exits.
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
            return Err(format!(
                "fork failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        if first > 0 {
            libc::close(write_fd);
            let mut pid_buf = [0u8; 16];
            let read = libc::read(
                read_fd,
                pid_buf.as_mut_ptr() as *mut libc::c_void,
                pid_buf.len(),
            );
            libc::close(read_fd);
            let mut status = 0;
            libc::waitpid(first, &mut status, 0);
            if read <= 0 {
                return Err("the daemon did not report its pid".to_string());
            }
            let text = String::from_utf8_lossy(&pid_buf[..read as usize]);
            return text
                .trim()
                .parse::<u32>()
                .map_err(|_| "the daemon reported a bad pid".to_string());
        }
        libc::close(read_fd);
        if libc::setsid() < 0 {
            return Err(format!(
                "setsid failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let second = libc::fork();
        if second < 0 {
            return Err(format!(
                "fork failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        if second > 0 {
            let text = format!("{}", second);
            libc::write(
                write_fd,
                text.as_ptr() as *const libc::c_void,
                text.len(),
            );
            libc::close(write_fd);
            libc::_exit(0);
        }
        libc::close(write_fd);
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
    write_pidfile(pidfile)?;
    // The daemon continues from here; 0 marks the daemon itself.
    Ok(0)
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
