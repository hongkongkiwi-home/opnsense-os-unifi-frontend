//! Login guard: a persistent circuit breaker around the session login
//! endpoint. UniFi OS throttles login attempts, and the helper runs as a
//! fresh process per call, so wrong credentials in the settings would
//! otherwise fire a login POST on every dashboard poll and keep the account
//! banned forever. Port of the Python `LoginGuard`.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::files::{lock_file, read_json_file, write_private};
use crate::{now, sha256_hex16, UnifiError};

pub const LOGIN_COOLDOWN_SECONDS: f64 = 90.0;

fn entry_i64(entry: &Value, key: &str) -> i64 {
    match entry.get(key) {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        Some(Value::Bool(b)) => *b as i64,
        _ => 0,
    }
}

fn entry_f64(entry: &Value, key: &str) -> f64 {
    match entry.get(key) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

pub struct LoginGuard {
    path: PathBuf,
    base_url: String,
    fingerprint: String,
    pub max_attempts: i64,
    entry: Value,
}

impl LoginGuard {
    pub fn new(state_dir: &Path, base_url: &str, fingerprint: &str, max_attempts: i64) -> Self {
        let path = state_dir.join(format!("login-guard-{}.json", sha256_hex16(base_url)));
        let entry = Self::load(&path, base_url, fingerprint);
        LoginGuard {
            path,
            base_url: base_url.to_string(),
            fingerprint: fingerprint.to_string(),
            max_attempts,
            entry,
        }
    }

    /// A different controller or a changed credential set starts over: that
    /// is exactly the "one attempt per password change" rule.
    fn load(path: &Path, base_url: &str, fingerprint: &str) -> Value {
        match read_json_file(path) {
            Ok(loaded) if loaded.is_object()
                && loaded.get("base_url").and_then(|v| v.as_str()) == Some(base_url)
                && loaded.get("fingerprint").and_then(|v| v.as_str()) == Some(fingerprint) =>
            {
                loaded
            }
            _ => json!({}),
        }
    }

    /// Load, mutate and rewrite the entry under an exclusive lock. Parallel
    /// helper processes (three dashboard widgets with wrong credentials)
    /// would otherwise each count one failure against a stale read, and the
    /// guard would trip after the controller's own ban limit — the failure it
    /// exists to prevent.
    fn with_entry<F: FnOnce(&mut Value)>(&mut self, mutate: F) {
        let lock_path = self.path.with_extension("lock");
        let _lock = lock_file(&lock_path).ok();
        let mut entry = Self::load(&self.path, &self.base_url, &self.fingerprint);
        mutate(&mut entry);
        if let Some(map) = entry.as_object_mut() {
            map.insert("base_url".into(), Value::String(self.base_url.clone()));
            map.insert("fingerprint".into(), Value::String(self.fingerprint.clone()));
            map.insert("updated".into(), json!(now()));
        }
        // A read-only /var/db must not break reads.
        let _ = write_private(&self.path, &entry.to_string());
        self.entry = entry;
    }

    /// Raise without contacting the controller when login is paused.
    pub fn check(&self, force: bool) -> Result<(), UnifiError> {
        if force {
            return Ok(());
        }
        let cooldown_until = entry_f64(&self.entry, "cooldown_until");
        let remaining = cooldown_until - now();
        if remaining > 0.0 {
            return Err(UnifiError::with_status(
                format!(
                    "the controller is temporarily refusing logins for this \
                     account (too many failed attempts); the next login attempt \
                     is allowed in about {} seconds",
                    (remaining as i64) + 1
                ),
                429,
            ));
        }
        if self.entry.get("tripped").and_then(Value::as_bool).unwrap_or(false) {
            return Err(UnifiError::with_status(
                format!(
                    "login paused: the controller rejected these credentials {} \
                     times (limit {}), and it may have locked the account. Save \
                     changed credentials in Settings to allow one new attempt, \
                     or use Force retry for a single attempt.",
                    entry_i64(&self.entry, "fail_count"),
                    self.max_attempts
                ),
                423,
            ));
        }
        Ok(())
    }

    pub fn record_credentials_failure(&mut self) {
        let max = self.max_attempts;
        self.with_entry(move |entry| {
            let count = entry_i64(entry, "fail_count") + 1;
            if let Some(map) = entry.as_object_mut() {
                map.insert("fail_count".into(), json!(count));
                if count >= max {
                    map.insert("tripped".into(), json!(true));
                }
            }
        });
    }

    /// A controller-side ban is not evidence the password is wrong, so it
    /// does not advance the failure count; it only pauses attempts.
    pub fn record_ban(&mut self, cooldown_seconds: Option<f64>) {
        let cooldown = cooldown_seconds.filter(|c| *c != 0.0).unwrap_or(LOGIN_COOLDOWN_SECONDS);
        self.with_entry(move |entry| {
            if let Some(map) = entry.as_object_mut() {
                map.insert("cooldown_until".into(), json!(now() + cooldown));
            }
        });
    }

    pub fn record_success(&mut self) {
        self.entry = json!({});
        let _ = std::fs::remove_file(&self.path);
    }

    pub fn status(&self) -> Value {
        let cooldown_until = entry_f64(&self.entry, "cooldown_until");
        json!({
            "tripped": self.entry.get("tripped").and_then(Value::as_bool).unwrap_or(false),
            "fail_count": entry_i64(&self.entry, "fail_count"),
            "max_attempts": self.max_attempts,
            "cooldown_remaining": ((cooldown_until - now()) as i64 + 1).max(0),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("unifi-guard-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn tripped_after_repeated_rejections() {
        let dir = temp_dir("trip");
        let mut guard = LoginGuard::new(&dir, "https://c", "fp", 3);
        guard.check(false).unwrap();
        guard.record_credentials_failure();
        guard.check(false).unwrap();
        guard.record_credentials_failure();
        guard.check(false).unwrap();
        guard.record_credentials_failure();
        let error = guard.check(false).unwrap_err();
        assert_eq!(error.status, Some(423));
        assert!(error.message.contains("login paused"));
        // A changed credential set starts over.
        let fresh = LoginGuard::new(&dir, "https://c", "fp2", 3);
        fresh.check(false).unwrap();
        // The file is private.
        let mut entries = std::fs::read_dir(&dir).unwrap();
        let file = entries.next().unwrap().unwrap().path();
        let mode = std::fs::metadata(file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_failures_are_counted_once_each() {
        let dir = temp_dir("concurrent");
        let mut handles = Vec::new();
        for _ in 0..2 {
            let dir = dir.clone();
            handles.push(std::thread::spawn(move || {
                let mut guard = LoginGuard::new(&dir, "https://c", "fp", 1000);
                for _ in 0..10 {
                    guard.record_credentials_failure();
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let file = std::fs::read_dir(&dir).unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .find(|path| path.extension().map(|ext| ext == "json").unwrap_or(false))
            .expect("guard file");
        let body: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        assert_eq!(body["fail_count"], 20, "every failure must be counted once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ban_pauses_without_counting() {
        let dir = temp_dir("ban");
        let mut guard = LoginGuard::new(&dir, "https://c", "fp", 3);
        guard.record_ban(None);
        let error = guard.check(false).unwrap_err();
        assert_eq!(error.status, Some(429));
        assert!(error.message.contains("temporarily refusing"));
        let status = guard.status();
        assert_eq!(status["fail_count"], 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn success_clears_the_file() {
        let dir = temp_dir("clear");
        let mut guard = LoginGuard::new(&dir, "https://c", "fp", 3);
        guard.record_credentials_failure();
        assert!(dir.read_dir().unwrap().next().is_some());
        guard.record_success();
        // The guard record is gone; the lock file may stay, it holds no state.
        assert!(!dir.read_dir().unwrap().any(|entry| {
            entry.map(|entry| entry.path().extension().map(|ext| ext == "json").unwrap_or(false))
                .unwrap_or(false)
        }));
        assert_eq!(guard.status()["fail_count"], 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
