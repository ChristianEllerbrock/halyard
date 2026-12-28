//! Git worktree, diff and merge operations via the `git` CLI.

mod branches;
mod fetch;
mod history;
mod rebase;
mod rebase_steps;
mod staging;
mod sync;
mod tags;

pub use branches::{BranchLoss, Branches, ResetMode, ResetUndo, SwitchTo};
pub use fetch::{FetchError, FetchInfo};
pub use history::{CommitDetails, Comparison, FileChange, GraphCommit, RefKind, RefLabel};
pub use rebase::Rewrite;
pub use rebase_steps::{NewCommit, PlannedCommit, RebaseRange};
pub use staging::{LastCommit, WorkingState};
pub use sync::{PushTo, Sync};

use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("not a git repository: {0}")]
    NotARepo(PathBuf),
    #[error("git {args} failed: {stderr}")]
    Command { args: String, stderr: String },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unexpected git output: {0}")]
    Parse(String),
    /// A request that makes no sense in the current state (e.g. committing nothing).
    #[error("{0}")]
    Refused(String),
}

pub type Result<T> = std::result::Result<T, GitError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: String,
}

/// Porcelain v1 XY status codes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStatus {
    pub path: String,
    pub index: char,
    pub worktree: char,
}

/// `None` counts mean a binary file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffStat {
    pub path: String,
    pub added: Option<u32>,
    pub removed: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    Merged { commit: String },
    UpToDate,
    Conflict { files: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub short: String,
    pub author: String,
    /// ISO 8601 as git prints it.
    pub date: String,
    pub subject: String,
}

#[derive(Debug, Clone)]
pub struct Repo {
    root: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    git_env(dir, args, &[])
}

fn git_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .envs(env.iter().copied())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .output()?;
    if !out.status.success() {
        return Err(GitError::Command {
            args: args.join(" "),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Like [`git`], but exit status 1 also counts as success (`git diff --no-index` with differences).
fn git_allow_1(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .output()?;
    if !matches!(out.status.code(), Some(0 | 1)) {
        return Err(GitError::Command {
            args: args.join(" "),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

impl Repo {
    /// Make `path` a repository with a first commit of its files (minus what a .gitignore
    /// excludes; an empty commit for an empty folder). Tasks branch off a commit, so a
    /// repository without one cannot run them.
    pub fn init(path: &Path) -> Result<Self> {
        git(path, &["init", "-q"])?;
        git(path, &["add", "-A"])?;
        git(
            path,
            &["commit", "-q", "--allow-empty", "-m", "Initial commit"],
        )?;
        Self::open(path)
    }

    pub fn open(path: &Path) -> Result<Self> {
        let top = git(path, &["rev-parse", "--show-toplevel"])
            .map_err(|_| GitError::NotARepo(path.to_path_buf()))?;
        let root = std::fs::canonicalize(top.trim())?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn current_branch(&self) -> Result<String> {
        Ok(git(&self.root, &["rev-parse", "--abbrev-ref", "HEAD"])?
            .trim()
            .to_string())
    }

    pub fn head_commit(&self) -> Result<String> {
        head_of(&self.root)
    }

    /// Make `branch` from `base` and check it out at `path`. Several may run at once. When it
    /// fails, the branch is not left behind.
    pub fn create_worktree(&self, branch: &str, path: &Path, base: &str) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let p = path.to_string_lossy();
        git(&self.root, &["branch", branch, base])?;
        let mut attempt = 0;
        loop {
            attempt += 1;
            match git(&self.root, &["worktree", "add", &p, branch]) {
                Ok(_) => return Ok(()),
                // Git reads every worktree, also one that another `worktree add` has only half
                // written: that one is complete a moment later.
                Err(GitError::Command { stderr, .. })
                    if attempt < 10
                        && stderr.contains("failed to read")
                        && stderr.contains("/commondir") =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(20 * attempt));
                }
                Err(e) => {
                    // Not `branch -D`, which reads the worktrees too.
                    let name = format!("refs/heads/{branch}");
                    let _ = git(&self.root, &["update-ref", "-d", &name]);
                    return Err(e);
                }
            }
        }
    }

    pub fn remove_worktree(&self, path: &Path, force: bool) -> Result<()> {
        let p = path.to_string_lossy();
        let mut args = vec!["worktree", "remove"];
        if force {
            args.push("--force");
        }
        args.push(&p);
        git(&self.root, &args)?;
        git(&self.root, &["worktree", "prune"])?;
        Ok(())
    }

    pub fn list_worktrees(&self) -> Result<Vec<Worktree>> {
        let out = git(&self.root, &["worktree", "list", "--porcelain"])?;
        let mut list = Vec::new();
        for block in out.split("\n\n") {
            let mut path = None;
            let mut head = String::new();
            let mut branch = None;
            for line in block.lines() {
                if let Some(v) = line.strip_prefix("worktree ") {
                    path = Some(PathBuf::from(v));
                } else if let Some(v) = line.strip_prefix("HEAD ") {
                    head = v.to_string();
                } else if let Some(v) = line.strip_prefix("branch ") {
                    branch = Some(v.strip_prefix("refs/heads/").unwrap_or(v).to_string());
                }
            }
            match path {
                Some(path) => list.push(Worktree { path, branch, head }),
                None if block.trim().is_empty() => {}
                None => return Err(GitError::Parse(block.to_string())),
            }
        }
        Ok(list)
    }

    /// Whether a local branch of this name exists.
    pub fn branch_exists(&self, branch: &str) -> bool {
        git(
            &self.root,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ],
        )
        .is_ok()
    }

    pub fn delete_branch(&self, branch: &str, force: bool) -> Result<()> {
        let flag = if force { "-D" } else { "-d" };
        git(&self.root, &["branch", flag, branch])?;
        Ok(())
    }

    /// The work tree's files as git sees them: tracked plus untracked, minus ignored ones and
    /// tracked files deleted from disk. Relative paths with `/`, sorted, no duplicates.
    pub fn list_files(&self) -> Result<Vec<String>> {
        let out = git(
            &self.root,
            &[
                "ls-files",
                "--cached",
                "--others",
                "--exclude-standard",
                "-z",
            ],
        )?;
        let mut files: Vec<String> = out
            .split('\0')
            .filter(|f| !f.is_empty() && self.root.join(f).exists())
            .map(str::to_string)
            .collect();
        files.sort();
        files.dedup();
        Ok(files)
    }

    pub fn status(&self, dir: &Path) -> Result<Vec<FileStatus>> {
        let out = git(dir, &["status", "--porcelain=v1", "-z"])?;
        let mut res = Vec::new();
        let mut parts = out.split('\0');
        while let Some(entry) = parts.next() {
            if entry.is_empty() {
                continue;
            }
            let mut chars = entry.chars();
            let (Some(index), Some(worktree), Some(' ')) =
                (chars.next(), chars.next(), chars.next())
            else {
                return Err(GitError::Parse(entry.to_string()));
            };
            let path = chars.as_str().to_string();
            if index == 'R' || index == 'C' || worktree == 'R' || worktree == 'C' {
                parts.next(); // original path
            }
            res.push(FileStatus {
                path,
                index,
                worktree,
            });
        }
        Ok(res)
    }

    /// Which of the files `paths` (relative to the work tree `dir`) its last commit holds.
    pub fn committed(
        &self,
        dir: &Path,
        paths: &[String],
    ) -> Result<std::collections::HashSet<String>> {
        let mut args = vec!["ls-tree", "-r", "-z", "--name-only", "HEAD", "--"];
        args.extend(paths.iter().map(String::as_str));
        let out = git(dir, &args)?;
        Ok(out
            .split('\0')
            .filter(|f| !f.is_empty())
            .map(str::to_string)
            .collect())
    }

    pub fn commit_all(&self, dir: &Path, message: &str) -> Result<Option<String>> {
        git(dir, &["add", "-A"])?;
        match git(dir, &["diff", "--cached", "--quiet"]) {
            Ok(_) => Ok(None),
            Err(GitError::Command { .. }) => {
                git(dir, &["commit", "-m", message])?;
                Ok(Some(head_of(dir)?))
            }
            Err(e) => Err(e),
        }
    }

    pub fn diff(&self, base: &str, branch: &str) -> Result<String> {
        let range = format!("{base}...{branch}");
        git(&self.root, &["diff", &range])
    }

    /// Up to `max` commits reachable from `rev`, newest first. No commits yet gives an empty list.
    pub fn log(&self, rev: &str, max: usize) -> Result<Vec<Commit>> {
        if git(&self.root, &["rev-parse", "--verify", "--quiet", rev]).is_err() {
            return Ok(Vec::new());
        }
        let n = max.to_string();
        let out = git(
            &self.root,
            &[
                "log",
                "-n",
                &n,
                "--format=%H%x1f%h%x1f%an%x1f%aI%x1f%s%x1e",
                rev,
            ],
        )?;
        let mut res = Vec::new();
        for rec in out.split('\x1e') {
            let rec = rec.trim_matches(['\n', '\r']);
            if rec.is_empty() {
                continue;
            }
            let f: Vec<&str> = rec.split('\x1f').collect();
            let [id, short, author, date, subject] = f[..] else {
                return Err(GitError::Parse(rec.to_string()));
            };
            res.push(Commit {
                id: id.into(),
                short: short.into(),
                author: author.into(),
                date: date.into(),
                subject: subject.into(),
            });
        }
        Ok(res)
    }

    /// The patch a commit introduces (works for a root commit; for a merge, relative to its
    /// first parent).
    pub fn show(&self, commit: &str) -> Result<String> {
        git(
            &self.root,
            &[
                "show",
                "--format=",
                "--patch",
                "--no-color",
                // A merge shows what it brought into the first parent (the merged branch).
                "--diff-merges=first-parent",
                commit,
            ],
        )
    }

    /// Everything not yet committed: staged and unstaged changes against HEAD plus untracked
    /// (not ignored) files as new-file patches. `path` restricts it to one file.
    pub fn diff_working(&self, path: Option<&str>) -> Result<String> {
        let has_head = git(&self.root, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_ok();
        let mut out = String::new();
        if has_head {
            let mut args = vec!["diff", "HEAD", "--no-color"];
            if let Some(p) = path {
                args.extend(["--", p]);
            }
            out.push_str(&git(&self.root, &args)?);
        }
        let mut args = vec!["ls-files", "--others", "--exclude-standard", "-z"];
        if let Some(p) = path {
            args.extend(["--", p]);
        }
        let untracked = git(&self.root, &args)?;
        for file in untracked.split('\0').filter(|f| !f.is_empty()) {
            let patch = git_allow_1(
                &self.root,
                &["diff", "--no-index", "--no-color", "--", "/dev/null", file],
            )?;
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&patch);
        }
        Ok(out)
    }

    pub fn diff_stat(&self, base: &str, branch: &str) -> Result<Vec<DiffStat>> {
        let range = format!("{base}...{branch}");
        let out = git(&self.root, &["diff", "--numstat", &range])?;
        let mut res = Vec::new();
        for line in out.lines().filter(|l| !l.is_empty()) {
            let mut it = line.splitn(3, '\t');
            let (Some(a), Some(r), Some(path)) = (it.next(), it.next(), it.next()) else {
                return Err(GitError::Parse(line.to_string()));
            };
            let num = |s: &str| -> Result<Option<u32>> {
                if s == "-" {
                    Ok(None)
                } else {
                    s.parse()
                        .map(Some)
                        .map_err(|_| GitError::Parse(line.to_string()))
                }
            };
            res.push(DiffStat {
                path: path.to_string(),
                added: num(a)?,
                removed: num(r)?,
            });
        }
        Ok(res)
    }

    /// Merge `branch` into the current branch. With `fast_forward`, the current branch just
    /// moves to `branch` when it has no commits of its own since; otherwise, and always
    /// without `fast_forward`, a merge commit with `message` is made. The flag is always
    /// passed, so the user's `merge.ff` does not decide.
    pub fn merge(&self, branch: &str, message: &str, fast_forward: bool) -> Result<MergeOutcome> {
        let ff = if fast_forward { "--ff" } else { "--no-ff" };
        match git(&self.root, &["merge", ff, "-m", message, branch]) {
            Ok(out) => {
                if out.contains("Already up to date") {
                    Ok(MergeOutcome::UpToDate)
                } else {
                    Ok(MergeOutcome::Merged {
                        commit: self.head_commit()?,
                    })
                }
            }
            Err(err) => {
                let files: Vec<String> =
                    git(&self.root, &["diff", "--name-only", "--diff-filter=U"])
                        .unwrap_or_default()
                        .lines()
                        .filter(|l| !l.is_empty())
                        .map(String::from)
                        .collect();
                let _ = git(&self.root, &["merge", "--abort"]);
                if files.is_empty() {
                    Err(err)
                } else {
                    Ok(MergeOutcome::Conflict { files })
                }
            }
        }
    }
}

impl Repo {
    /// Paths with uncommitted changes in the main working tree: modified, staged or
    /// untracked (ignored and excluded files are left out).
    pub fn uncommitted_files(&self) -> Result<Vec<String>> {
        let out = git(
            &self.root,
            &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        )?;
        let mut files = Vec::new();
        let mut parts = out.split('\0');
        while let Some(entry) = parts.next() {
            if entry.len() < 4 {
                continue;
            }
            let (code, path) = entry.split_at(3);
            if code.contains('R') || code.contains('C') {
                parts.next(); // original path
            }
            files.push(path.to_string());
        }
        files.sort();
        Ok(files)
    }

    /// The patches of the commits that merging `branch` into the current branch would bring in.
    pub fn patches_of(&self, branch: &str) -> Result<String> {
        git(
            &self.root,
            &[
                "log",
                "-p",
                "--no-color",
                "--format=%B",
                &format!("HEAD..{branch}"),
            ],
        )
    }

    /// Files that merging `branch` into the current branch would change.
    pub fn files_changed_by(&self, branch: &str) -> Result<Vec<String>> {
        let out = git(
            &self.root,
            &["diff", "--name-only", "-z", &format!("HEAD...{branch}")],
        )?;
        Ok(out
            .split('\0')
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect())
    }
}

impl Repo {
    /// Add `pattern` to the repository's `info/exclude` (shared by all worktrees) if absent.
    /// Used to keep `.halyard/` out of `git status` without touching `.gitignore`.
    pub fn ensure_excluded(&self, pattern: &str) -> Result<()> {
        let rel = git(&self.root, &["rev-parse", "--git-path", "info/exclude"])?;
        let path = self.root.join(rel.trim());
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        if current.lines().any(|l| l.trim() == pattern) {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut next = current;
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str(pattern);
        next.push('\n');
        std::fs::write(path, next)?;
        Ok(())
    }
}

fn head_of(dir: &Path) -> Result<String> {
    Ok(git(dir, &["rev-parse", "HEAD"])?.trim().to_string())
}
