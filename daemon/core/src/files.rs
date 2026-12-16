//! Config and session-file helpers: JSON in, 0600 files out, written
//! atomically so a crash never leaves a half-written secret behind.

use std::io::Write;
use std::os::unix::fs::{PermissionsExt, OpenOptionsExt};

use serde_json::Value;

use crate::UnifiError;

fn is_root() -> bool {
    // SAFETY: geteuid is always safe to call.
    unsafe { libc::geteuid() == 0 }
}

fn fsync_dir(path: &std::path::Path) {
    if let Ok(fd) = std::fs::File::open(path) {
        // Best effort: a filesystem that cannot fsync directories (some
        // overlays) must not break the write.
        unsafe {
            libc::fsync(std::os::unix::io::AsRawFd::as_raw_fd(&fd));
        }
    }
}

/// Serialize a read-modify-write across processes sharing a state file.
/// `flock` releases on drop and on process exit, so a crashed helper can
/// never wedge the next one.
pub struct FileLock {
    file: std::fs::File,
}

impl Drop for FileLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&self.file), libc::LOCK_UN);
        }
    }
}

/// Take an exclusive advisory lock on `path`, creating it 0600 if needed.
pub fn lock_file(path: &std::path::Path) -> std::io::Result<FileLock> {
    if let Some(directory) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(directory)?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    let rc = unsafe { libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&file), libc::LOCK_EX) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(FileLock { file })
}

/// Write `data` to `path` with 0600 permissions, atomically.
pub fn write_private(path: &std::path::Path, data: &str) -> std::io::Result<()> {
    let directory = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    let existed = directory.exists();
    std::fs::create_dir_all(directory)?;
    if !existed {
        let _ = std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700));
    }
    let unique = format!(".tmp-{}-{}", std::process::id(), std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0));
    let tmp = directory.join(unique);
    {
        let mut handle = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        handle.write_all(data.as_bytes())?;
        handle.flush()?;
        handle.sync_all()?;
    }
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => {
            fsync_dir(directory);
            Ok(())
        }
        Err(error) => {
            let _ = std::fs::remove_file(&tmp);
            Err(error)
        }
    }
}

/// Read a JSON file, tightening the mode first when running as root: the
/// template engine writes with its own umask, so tighten the file here.
pub fn read_json_file(path: &std::path::Path) -> Result<Value, UnifiError> {
    let display = path.display().to_string();
    if is_root() {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    let raw = std::fs::read(path)
        .map_err(|error| UnifiError::new(format!("cannot read {}: {}", display, error)))?;
    serde_json::from_slice(&raw)
        .map_err(|error| UnifiError::new(format!("cannot parse {}: {}", display, error)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_private_is_atomic_and_0600() {
        let dir = std::env::temp_dir().join(format!("unifi-core-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("sub").join("state.json");
        write_private(&path, "{\"a\":1}").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let parsed: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed["a"], 1);
        // A rewrite replaces the file, it does not append.
        write_private(&path, "{\"b\":2}").unwrap();
        let parsed: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed["b"], 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lock_file_serializes_and_is_private() {
        let dir = std::env::temp_dir().join(format!("unifi-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("state.lock");
        {
            let _guard = lock_file(&path).unwrap();
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // Released: the next lock is granted immediately.
        let _again = lock_file(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_errors_are_actionable() {
        let error = read_json_file(std::path::Path::new("/nonexistent/nope.json")).unwrap_err();
        assert!(error.message.starts_with("cannot read"));
        let dir = std::env::temp_dir().join(format!("unifi-core-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bad.json");
        std::fs::write(&path, "{broken").unwrap();
        let error = read_json_file(&path).unwrap_err();
        assert!(error.message.starts_with("cannot parse"), "{}", error.message);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
