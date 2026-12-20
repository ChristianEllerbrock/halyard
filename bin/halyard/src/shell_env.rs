//! PATH from the user's login shell, for an app started from Finder, the Dock or a Linux
//! app launcher.
//!
//! macOS starts GUI apps with the minimal PATH `/usr/bin:/bin:/usr/sbin:/sbin` (Linux
//! desktops with the session's, without what ~/.zshrc or ~/.bashrc add), where
//! `claude`, `grok`, `agy` (in ~/.local/bin, Homebrew, nvm, …) are not found. Like Zed, ask
//! the login shell for its PATH once at startup and put it in front of ours.

use std::io::Read as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const MARK: &str = "__HALYARD_PATH__";

/// How long a slow shell profile may take before we go on without it.
const TIMEOUT: Duration = Duration::from_secs(5);

/// Ask `$SHELL` (interactive login, so both .zprofile and .zshrc run) for its PATH.
pub fn login_path() -> Option<String> {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/zsh".into());
    let mut child = Command::new(&shell)
        .args([
            "-l",
            "-i",
            "-c",
            &format!("printf '{MARK}%s{MARK}' \"$PATH\""),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Poll rather than wait on a thread: this runs before any other thread exists.
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < TIMEOUT => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    between_marks(&out)
}

/// The PATH printed between the marks (a profile may print other text around it).
fn between_marks(out: &str) -> Option<String> {
    let start = out.find(MARK)? + MARK.len();
    let len = out[start..].find(MARK)?;
    let path = out[start..start + len].trim();
    (!path.is_empty()).then(|| path.to_string())
}

/// `login`'s entries first, then those of `current` it lacks; no duplicates or empties.
pub fn merge(login: &str, current: &str) -> String {
    let mut seen = Vec::new();
    for dir in login.split(':').chain(current.split(':')) {
        if !dir.is_empty() && !seen.contains(&dir) {
            seen.push(dir);
        }
    }
    seen.join(":")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_path_among_profile_noise() {
        let out = format!("Welcome!\n{MARK}/opt/homebrew/bin:/usr/bin{MARK}\nbye");
        assert_eq!(
            between_marks(&out).as_deref(),
            Some("/opt/homebrew/bin:/usr/bin")
        );
        assert_eq!(between_marks("no marks here"), None);
        assert_eq!(between_marks(&format!("{MARK}{MARK}")), None);
    }

    #[test]
    fn login_entries_come_first_without_duplicates() {
        assert_eq!(
            merge("/a/bin:/usr/bin::/a/bin", "/usr/bin:/bin:/sbin"),
            "/a/bin:/usr/bin:/bin:/sbin"
        );
    }
}
