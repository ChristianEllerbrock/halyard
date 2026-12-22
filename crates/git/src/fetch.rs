//! Fetching from the remotes, in the background: it never asks for anything, and it only
//! moves the remote branches (and adds the tags on them). Pushing (`sync.rs`) runs git the same way.

use crate::{Repo, Result, Sync, git};
use std::io::Read as _;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

/// A fetch or push that takes longer is stopped. A stalled connection ends much sooner.
pub(crate) const LIMIT: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchInfo {
    pub has_remotes: bool,
    /// The last fetch in this folder that got an answer, whichever program made it.
    pub last: Option<SystemTime>,
    /// The branch checked out against its remote one.
    pub sync: Option<Sync>,
    /// The remote that tags are pushed to.
    pub tag_remote: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// The remote wants a login, a key or a host confirmation that git does not have.
    Login,
    /// The remote cannot be reached.
    Offline,
    Other(String),
}

impl Repo {
    pub fn fetch_info(&self) -> Result<FetchInfo> {
        let has_remotes = !git(&self.root, &["remote"])?.trim().is_empty();
        let head = git(&self.root, &["rev-parse", "--git-path", "FETCH_HEAD"])?;
        // git empties the file when a fetch starts, so one that failed leaves it empty.
        let last = std::fs::metadata(self.root.join(head.trim()))
            .ok()
            .filter(|m| m.len() > 0)
            .and_then(|m| m.modified().ok());
        Ok(FetchInfo {
            has_remotes,
            last,
            sync: if has_remotes { self.sync()? } else { None },
            tag_remote: self.tag_remote()?,
        })
    }

    /// Fetch all remotes. Blocks until done. Branches deleted on a remote stay, unless the
    /// user's git is set to prune.
    pub fn fetch(&self) -> std::result::Result<(), FetchError> {
        fetch(&self.root, LIMIT)
    }
}

fn fetch(root: &Path, limit: Duration) -> std::result::Result<(), FetchError> {
    let args = ["fetch", "--all", "--quiet", "--no-recurse-submodules"];
    remote_git(root, &args, limit)?.map_err(|stderr| why(&stderr))
}

/// Run a git command that talks to a remote, without it ever asking for anything. The inner error
/// is what git said when it failed.
pub(crate) fn remote_git(
    root: &Path,
    args: &[&str],
    limit: Duration,
) -> std::result::Result<std::result::Result<(), String>, FetchError> {
    let other = |e: std::io::Error| FetchError::Other(e.to_string());
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(root)
        // No cleanup of the user's repository from here, and no waiting on a dead connection.
        .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
        .args(["-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=30"])
        .args(args)
        .env("LC_ALL", "C")
        // Nothing may ask: not the terminal, not a window, not a browser.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "false")
        .env("SSH_ASKPASS", "false")
        .env("GCM_INTERACTIVE", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        // Its own group, so that stopping it also stops ssh and git's helpers.
        .process_group(0);
    if std::env::var_os("GIT_SSH").is_none() {
        let set = std::env::var("GIT_SSH_COMMAND")
            .ok()
            .or_else(|| git(root, &["config", "core.sshCommand"]).ok());
        if let Some(ssh) = quiet_ssh(set.as_deref()) {
            cmd.env("GIT_SSH_COMMAND", ssh);
        }
    }
    let mut child = cmd.spawn().map_err(other)?;
    let mut pipe = child.stderr.take().expect("stderr is piped");
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(other)? {
            break status;
        }
        if started.elapsed() > limit {
            let group = format!("-{}", child.id());
            let _ = Command::new("kill").args(["-KILL", "--", &group]).status();
            let _ = child.kill();
            let _ = child.wait();
            return Err(FetchError::Other("it took too long and was stopped".into()));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if status.success() {
        return Ok(Ok(()));
    }
    Ok(Err(reader.join().unwrap_or_default()))
}

/// The ssh command with the options that keep it from asking or hanging. `None` for a program
/// that may not know them: it runs as the user set it.
fn quiet_ssh(set: Option<&str>) -> Option<String> {
    let ssh = set
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("ssh");
    let program = ssh.split_whitespace().next()?;
    (program.rsplit('/').next() == Some("ssh"))
        .then(|| format!("{ssh} -o BatchMode=yes -o ConnectTimeout=15 -o ServerAliveInterval=15"))
}

pub(crate) fn why(stderr: &str) -> FetchError {
    let has = |parts: &[&str]| parts.iter().any(|p| stderr.contains(p));
    if has(&[
        "could not read Username",
        "could not read Password",
        "Authentication failed",
        "Permission denied (",
        "Host key verification failed",
        "error: 401",
        "error: 403",
    ]) {
        return FetchError::Login;
    }
    if has(&[
        "Could not resolve host",
        "Network is unreachable",
        "No route to host",
        "Connection refused",
        "Connection timed out",
        "Operation timed out",
        "Operation too slow",
        "Failed to connect",
        "Couldn't connect",
        "Could not connect",
    ]) {
        return FetchError::Offline;
    }
    let line = stderr
        .lines()
        .find_map(|l| {
            l.strip_prefix("fatal: ")
                .or_else(|| l.strip_prefix("ERROR: "))
                .or_else(|| l.strip_prefix("error: "))
        })
        .or_else(|| stderr.lines().find(|l| !l.trim().is_empty()))
        .unwrap_or("git gave no reason");
    FetchError::Other(line.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_why_a_fetch_failed() {
        let login = "fatal: could not read Username for 'https://x': terminal prompts disabled";
        assert_eq!(why(login), FetchError::Login);
        let key =
            "git@x: Permission denied (publickey).\nfatal: Could not read from remote repository.";
        assert_eq!(why(key), FetchError::Login);
        let offline = "fatal: unable to access 'https://x/': Could not resolve host: x";
        assert_eq!(why(offline), FetchError::Offline);
        let ssh = "ssh: Could not resolve hostname x: nodename nor servname provided";
        assert_eq!(why(ssh), FetchError::Offline);
        assert_eq!(
            why("fatal: 'gone' does not appear to be a git repository\nmore"),
            FetchError::Other("'gone' does not appear to be a git repository".into())
        );
    }

    #[test]
    fn ssh_never_asks() {
        assert!(quiet_ssh(None).unwrap().starts_with("ssh -o BatchMode=yes"));
        let own = quiet_ssh(Some("/usr/bin/ssh -i ~/.ssh/work\n")).unwrap();
        assert!(own.starts_with("/usr/bin/ssh -i ~/.ssh/work -o BatchMode=yes"));
        assert_eq!(quiet_ssh(Some("plink -batch")), None);
    }

    #[test]
    fn a_fetch_that_hangs_is_stopped() {
        let dir = std::env::temp_dir().join(format!("orch-git-hang-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]).unwrap();
        // A server that accepts and never answers.
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("git://{}/x", server.local_addr().unwrap());
        git(&dir, &["remote", "add", "origin", &url]).unwrap();
        let started = Instant::now();
        let res = fetch(&dir, Duration::from_millis(300));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(res, Err(FetchError::Other(_))), "{res:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
