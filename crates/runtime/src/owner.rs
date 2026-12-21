//! Which Halyard process a run belongs to, and whether that process and the run's agent are
//! still there. Lets the next start tell tasks that were cut off from tasks that another
//! Halyard (such as `halyard run`) is working on.

use anyhow::{Context, Result};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// This process's lock file. The system releases the lock when the process ends, however it
/// ends.
pub(crate) struct Owner {
    pub id: String,
    _lock: File,
}

fn lock_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("owner-{id}.lock"))
}

impl Owner {
    pub fn claim(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let id = orch_core::model::TaskId::new().to_string();
        // Locked before it gets its name, so nobody sees it unlocked.
        let new = dir.join(format!("owner-{id}.new"));
        let file = File::create(&new).with_context(|| format!("{}", new.display()))?;
        file.lock()?;
        std::fs::rename(&new, lock_path(dir, &id))?;
        Ok(Self { id, _lock: file })
    }
}

/// Whether the process with this owner id still runs. When unsure (the file cannot be read),
/// it counts as running: its tasks are then left alone.
pub(crate) fn is_alive(dir: &Path, id: &str) -> bool {
    match File::open(lock_path(dir, id)) {
        Ok(f) => !matches!(f.try_lock(), Ok(())),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Delete the lock files of processes that ended.
pub(crate) fn sweep(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|e| e.path()) {
        let is_lock = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("owner-") && n.ends_with(".lock"));
        if is_lock && let Ok(f) = File::open(&path) {
            match f.try_lock() {
                Ok(()) => {
                    let _ = std::fs::remove_file(&path);
                }
                Err(TryLockError::WouldBlock | TryLockError::Error(_)) => {}
            }
        }
    }
}

/// When process `pid` started, as `ps` prints it; `None` when it is gone. Together with the
/// pid it names one process: pids are reused.
pub(crate) fn started_at(pid: u32) -> Option<String> {
    let out = Command::new("ps")
        .args(["-o", "stat=,lstart=", "-p", &pid.to_string()])
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (stat, start) = text.trim().split_once(char::is_whitespace)?;
    // A zombie has ended; only its parent has not noticed.
    (!stat.starts_with('Z')).then(|| start.trim().to_string())
}

/// Stop process `pid` if it is still the one that started at `started`.
pub(crate) fn stop(pid: u32, started: &str) {
    let same = || started_at(pid).as_deref() == Some(started);
    for (signal, wait) in [("-TERM", 2000), ("-KILL", 500)] {
        if !same() {
            return;
        }
        let _ = Command::new("kill")
            .args([signal, &pid.to_string()])
            .status();
        let until = Instant::now() + Duration::from_millis(wait);
        while same() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// One test at a time: a process being started shares this one's open files, and with them
    /// a lock, for a moment.
    static ALONE: Mutex<()> = Mutex::new(());

    #[test]
    fn an_owner_is_alive_until_it_is_dropped() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("halyard-owner-{}", std::process::id()));
        let owner = Owner::claim(&dir).unwrap();
        let id = owner.id.clone();
        assert!(is_alive(&dir, &id));
        sweep(&dir);
        assert!(is_alive(&dir, &id), "sweeping keeps a live owner's file");
        // An agent that outlives Halyard must not hold on to the lock. A process being started
        // shares it for a moment, until its program is loaded.
        let mut agent = Command::new("sleep").arg("30").spawn().unwrap();
        drop(owner);
        let until = Instant::now() + Duration::from_secs(5);
        while is_alive(&dir, &id) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!is_alive(&dir, &id));
        assert!(agent.try_wait().unwrap().is_none(), "still running");
        agent.kill().unwrap();
        agent.wait().unwrap();
        sweep(&dir);
        assert!(!lock_path(&dir, &id).exists());
        assert!(!is_alive(&dir, "never-there"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stop_only_hits_the_process_it_means() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let started = started_at(child.id()).unwrap();
        stop(child.id(), "Mon Jan  1 00:00:00 2001");
        assert!(child.try_wait().unwrap().is_none(), "another start time");
        stop(child.id(), &started);
        assert!(child.wait().unwrap().code().is_none(), "ended by a signal");
        assert_eq!(started_at(child.id()), None);
    }
}
