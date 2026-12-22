//! The branches of a repository and switching its main working tree between them.

use crate::{GitError, Repo, Result, git};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Branches {
    /// `None` while no branch is checked out (a detached HEAD).
    pub current: Option<String>,
    /// Local branches, the one with the newest commit first.
    pub local: Vec<String>,
    /// Remote branches without a local one of the same name, as `origin/name`.
    pub remote: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchTo {
    Local(String),
    /// `origin/name`: creates the local branch `name` that tracks it.
    Remote(String),
    /// A new branch at the current commit.
    New(String),
    /// A new branch at another commit.
    NewAt {
        name: String,
        commit: String,
    },
}

impl Repo {
    pub fn branches(&self) -> Result<Branches> {
        let out = git(
            self.root(),
            &[
                "for-each-ref",
                "--sort=-committerdate",
                // `symref` is set for `origin/HEAD`, which is no branch of its own.
                "--format=%(refname)%09%(symref)",
                "refs/heads",
                "refs/remotes",
            ],
        )?;
        let mut res = Branches {
            current: git(self.root(), &["symbolic-ref", "--quiet", "--short", "HEAD"])
                .ok()
                .map(|b| b.trim().to_string()),
            ..Default::default()
        };
        for line in out.lines() {
            let Some((name, "")) = line.split_once('\t') else {
                continue;
            };
            if let Some(b) = name.strip_prefix("refs/heads/") {
                res.local.push(b.to_string());
            } else if let Some(b) = name.strip_prefix("refs/remotes/") {
                res.remote.push(b.to_string());
            }
        }
        let local = &res.local;
        res.remote.retain(|r| {
            r.split_once('/')
                .is_some_and(|(_, name)| !local.iter().any(|l| l == name))
        });
        Ok(res)
    }

    /// Check out another branch in the main working tree. Uncommitted changes come along; git
    /// refuses when the switch would overwrite them.
    pub fn switch(&self, to: &SwitchTo) -> Result<()> {
        if let SwitchTo::New(name) | SwitchTo::NewAt { name, .. } = to {
            self.check_new_name("branch", "refs/heads/", name)?;
        }
        let args = match to {
            SwitchTo::Local(b) => vec!["switch", "--no-guess", b],
            SwitchTo::Remote(b) => vec!["switch", "--track", b],
            SwitchTo::New(b) => vec!["switch", "-c", b],
            SwitchTo::NewAt { name, commit } => vec!["switch", "-c", name, commit],
        };
        git(self.root(), &args)?;
        Ok(())
    }

    /// Move `branch` to `commit`. Refuses when it is no longer the branch checked out: that one
    /// would be moved instead. Gives what `undo_reset` needs; `None` when nothing changed, or
    /// when git can't keep the state before (files with merge conflicts).
    pub fn reset(&self, branch: &str, commit: &str, mode: ResetMode) -> Result<Option<ResetUndo>> {
        self.check_branch(branch)?;
        let from = self.head_commit()?;
        let line = |args: &[&str]| git(self.root(), args).map(|s| s.trim().to_string());
        // Taken before the reset; both only add objects and touch no file.
        let (flag, kept) = match mode {
            ResetMode::Soft => ("--soft", Ok(String::new())),
            ResetMode::Mixed => ("--mixed", line(&["write-tree"])),
            ResetMode::Hard => ("--hard", line(&["stash", "create"])),
        };
        git(self.root(), &["reset", "-q", flag, commit, "--"])?;
        let to = self.head_commit()?;
        let Ok(kept) = kept else { return Ok(None) };
        let same = from == to
            && match mode {
                ResetMode::Mixed => line(&["write-tree"]).is_ok_and(|now| now == kept),
                _ => kept.is_empty(),
            };
        Ok((!same).then(|| ResetUndo {
            branch: branch.to_string(),
            from,
            to,
            mode,
            kept,
            how: How::Reset,
        }))
    }

    /// Put the branch, and what the reset changed besides, back. Refuses when the branch moved on
    /// since, or when it would run into newer uncommitted changes.
    pub fn undo_reset(&self, undo: &ResetUndo) -> Result<()> {
        self.check_branch(&undo.branch)?;
        if self.head_commit()? != undo.to {
            return Err(GitError::Refused(format!(
                "\"{}\" has moved on since then.",
                undo.branch
            )));
        }
        let run = |args: &[&str]| git(self.root(), args).map(|_| ());
        match undo.mode {
            ResetMode::Soft => run(&["reset", "-q", "--soft", &undo.from, "--"]),
            ResetMode::Mixed => {
                run(&["reset", "-q", "--soft", &undo.from, "--"])?;
                run(&["read-tree", &undo.kept])
            }
            ResetMode::Hard => {
                let changed = self.status(self.root())?;
                if changed.iter().any(|f| f.index != '?') {
                    return Err(GitError::Refused(
                        "There are new uncommitted changes since then. Commit or discard them \
                         first."
                            .into(),
                    ));
                }
                // Unlike --hard, this never overwrites a file git does not know.
                run(&["reset", "-q", "--keep", &undo.from, "--"])?;
                if undo.kept.is_empty() {
                    return Ok(());
                }
                run(&["stash", "apply", "-q", "--index", &undo.kept]).inspect_err(|_| {
                    // E.g. a new file is in the way: as before, so that it can be tried again.
                    let _ = run(&["reset", "-q", "--keep", &undo.to, "--"]);
                })
            }
        }
    }

    pub(crate) fn check_branch(&self, branch: &str) -> Result<()> {
        let current = self.current_branch()?;
        if current != branch {
            return Err(GitError::Refused(format!(
                "The branch checked out is \"{current}\" now, not \"{branch}\"."
            )));
        }
        Ok(())
    }

    /// How many commits the branch checked out loses when it is reset to `commit`.
    pub fn commits_after(&self, commit: &str) -> Result<usize> {
        let range = format!("{commit}..HEAD");
        let n = git(self.root(), &["rev-list", "--count", &range, "--"])?;
        n.trim().parse().map_err(|_| GitError::Parse(n))
    }
}

/// How to take a reset, a discard or a rebase back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetUndo {
    pub branch: String,
    /// The commits the branch was on before and after the reset.
    pub from: String,
    pub to: String,
    mode: ResetMode,
    /// Mixed: the tree of the index before. Hard: the uncommitted changes as a stash commit that
    /// is not in the stash list; empty if there were none.
    kept: String,
    how: How,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum How {
    Reset,
    Rebase,
    /// A commit was deleted.
    Delete,
}

impl ResetUndo {
    /// All uncommitted changes were discarded into the stash commit `kept`.
    pub(crate) fn discard(branch: String, head: String, kept: String) -> Self {
        Self {
            branch,
            from: head.clone(),
            to: head,
            mode: ResetMode::Hard,
            kept,
            how: How::Reset,
        }
    }

    /// The branch got new commits by `how`, with no uncommitted changes.
    pub(crate) fn rewritten(how: How, branch: String, from: String, to: String) -> Self {
        Self {
            branch,
            from,
            to,
            mode: ResetMode::Hard,
            kept: String::new(),
            how,
        }
    }

    pub fn is_rebase(&self) -> bool {
        self.how == How::Rebase
    }

    pub fn is_delete(&self) -> bool {
        self.how == How::Delete
    }

    /// Only uncommitted changes were discarded; the branch stayed where it is.
    pub fn is_discard(&self) -> bool {
        self.mode == ResetMode::Hard && self.from == self.to
    }
}

/// What a reset does with the changes after the commit and those not committed yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetMode {
    /// They stay, staged.
    Soft,
    /// They stay in the files, unstaged.
    Mixed,
    /// They are gone.
    Hard,
}
