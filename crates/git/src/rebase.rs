//! Rebasing the branch checked out.

use crate::{GitError, Repo, ResetUndo, Result, git};

/// Other branches stay where they are, whatever git is set to: an undo would not move them back.
/// Not `--no-update-refs`, which git before 2.38 does not know.
pub(crate) const KEEP_BRANCHES: [&str; 2] = ["-c", "rebase.updateRefs=false"];

/// The commits a rebase replaces with new ones.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rewrite {
    pub commits: usize,
    /// How many of them a remote has, as of the last fetch.
    pub pushed: usize,
    /// There are uncommitted changes, so the rebase will be refused.
    pub dirty: bool,
}

impl Repo {
    /// What `rebase` onto `commit` would replace.
    pub fn rewrite(&self, commit: &str) -> Result<Rewrite> {
        let not = format!("^{commit}");
        let count = |more: &[&str]| {
            let args = [&["rev-list", "--count", "HEAD", &not], more, &["--"]].concat();
            let n = git(self.root(), &args)?;
            n.trim().parse::<usize>().map_err(|_| GitError::Parse(n))
        };
        let commits = count(&[])?;
        Ok(Rewrite {
            commits,
            pushed: commits.saturating_sub(count(&["--not", "--remotes"])?),
            dirty: self.has_tracked_changes()?,
        })
    }

    /// Put the commits of `branch` that `commit` does not have on top of it. Refuses when it is no
    /// longer the branch checked out, and with uncommitted changes. With conflicts everything is
    /// put back as it was. Gives what `undo_reset` needs.
    pub fn rebase(&self, branch: &str, commit: &str) -> Result<ResetUndo> {
        self.check_can_rebase(branch)?;
        let from = self.head_commit()?;
        if git(self.root(), &["merge-base", commit, "HEAD"]).is_ok_and(|b| b.trim() == commit) {
            return Err(GitError::Refused(format!(
                "\"{branch}\" already contains this commit."
            )));
        }
        let args = [&KEEP_BRANCHES[..], &["rebase", "--quiet", commit]].concat();
        if let Err(e) = git(self.root(), &args) {
            let files = self.abort(&["rebase", "--abort"]);
            if files.is_empty() {
                return Err(e);
            }
            return Err(GitError::Refused(format!(
                "The commits of \"{branch}\" conflict with the new base in {}. Everything is as \
                 before; rebase in the shell to solve it.",
                files.join(", ")
            )));
        }
        Ok(ResetUndo::rebase(
            branch.to_string(),
            from,
            self.head_commit()?,
        ))
    }

    pub(crate) fn check_can_rebase(&self, branch: &str) -> Result<()> {
        self.check_branch(branch)?;
        self.check_nothing_under_way()?;
        if self.has_tracked_changes()? {
            return Err(GitError::Refused(
                "There are uncommitted changes. Commit or discard them first.".into(),
            ));
        }
        Ok(())
    }

    /// Uncommitted changes, not counting files git does not know.
    fn has_tracked_changes(&self) -> Result<bool> {
        Ok(self.status(self.root())?.iter().any(|f| f.index != '?'))
    }

    /// Refuses while the user is in the middle of a merge or rebase, which `abort` would end.
    pub(crate) fn check_nothing_under_way(&self) -> Result<()> {
        for name in [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "rebase-merge",
            "rebase-apply",
        ] {
            let path = git(self.root(), &["rev-parse", "--git-path", name])?;
            if self.root().join(path.trim()).exists() {
                return Err(GitError::Refused(
                    "A merge or rebase is under way here. Finish or abort it first.".into(),
                ));
            }
        }
        Ok(())
    }

    /// Take a failed merge or rebase back. Gives the files with conflicts.
    pub(crate) fn abort(&self, abort: &[&str]) -> Vec<String> {
        let args = ["diff", "--name-only", "--diff-filter=U"];
        let files = git(self.root(), &args).unwrap_or_default();
        // Fails when git refused before it began; then there is nothing to put back.
        let _ = git(self.root(), abort);
        files.lines().map(str::to_string).collect()
    }
}
