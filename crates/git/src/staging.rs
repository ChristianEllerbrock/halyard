//! Staging and committing in the project's own working tree: what is staged, what is not,
//! moving files between the two, and committing what is staged.

use crate::history::{EMPTY_TREE, FileChange};
use crate::{GitError, Repo, ResetUndo, Result, git};

/// The commit an amend replaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastCommit {
    pub id: String,
    pub subject: String,
    pub body: String,
    /// It is on a remote branch, as far as the last fetch or push knows.
    pub pushed: bool,
}

/// The uncommitted changes, split the way `git commit` sees them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkingState {
    /// Index against HEAD: what a commit would contain.
    pub staged: Vec<FileChange>,
    /// Working tree against the index, plus untracked files (status '?').
    pub unstaged: Vec<FileChange>,
}

impl Repo {
    fn has_head(&self) -> bool {
        git(&self.root, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_ok()
    }

    pub fn working_state(&self) -> Result<WorkingState> {
        let base = if self.has_head() { "HEAD" } else { EMPTY_TREE };
        let mut staged = self.changes(&["--cached", base])?;
        let mut unstaged = self.changes(&[])?;
        unstaged.extend(self.untracked_changes()?);
        staged.sort_by(|a, b| a.path.cmp(&b.path));
        unstaged.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(WorkingState { staged, unstaged })
    }

    /// Stage these paths as they are in the working tree (deletions included).
    pub fn stage(&self, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut args = vec!["add", "-A", "--"];
        args.extend(paths.iter().map(String::as_str));
        git(&self.root, &args).map(drop)
    }

    /// Take these paths out of the index again; the working tree keeps them. Give both
    /// paths of a rename.
    pub fn unstage(&self, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut args = if self.has_head() {
            vec!["restore", "--staged", "--"]
        } else {
            vec!["rm", "--cached", "-r", "-q", "--"]
        };
        args.extend(paths.iter().map(String::as_str));
        git(&self.root, &args).map(drop)
    }

    pub fn stage_all(&self) -> Result<()> {
        git(&self.root, &["add", "-A"]).map(drop)
    }

    pub fn unstage_all(&self) -> Result<()> {
        if self.has_head() {
            git(&self.root, &["reset", "-q"]).map(drop)
        } else {
            git(
                &self.root,
                &["rm", "--cached", "-r", "-q", "--ignore-unmatch", "."],
            )
            .map(drop)
        }
    }

    /// Commit what is staged (only that) and return the new commit's id. `amend` replaces the last
    /// commit, which has to be this one still; what is staged is added to it, which may be nothing.
    pub fn commit_staged(&self, message: &str, amend: Option<&str>) -> Result<String> {
        if message.trim().is_empty() {
            return Err(GitError::Refused("the commit message is empty".into()));
        }
        if let Some(last) = amend {
            if self.head_commit()? != last {
                return Err(GitError::Refused(
                    "There is a newer commit by now. Untick and tick \"Amend previous commit\" to \
                     see its message."
                        .into(),
                ));
            }
        } else if self.working_state()?.staged.is_empty() {
            return Err(GitError::Refused("nothing is staged".into()));
        }
        let mut args = vec!["commit", "-q", "-m", message];
        if amend.is_some() {
            args.push("--amend");
        }
        git(&self.root, &args)?;
        Ok(git(&self.root, &["rev-parse", "HEAD"])?.trim().to_string())
    }

    /// What a commit would contain now: a summary by file, then the diff. With `amend` the last
    /// commit's changes, too. Empty when there is nothing.
    pub fn staged_patch(&self, amend: bool) -> Result<String> {
        let base = if amend { "HEAD^" } else { "HEAD" };
        let known = git(&self.root, &["rev-parse", "--verify", "--quiet", base]);
        let base = known.map_or(EMPTY_TREE.to_string(), |id| id.trim().to_string());
        git(
            &self.root,
            &[
                "diff",
                "--cached",
                "-M",
                "--no-color",
                "--stat=160",
                "-p",
                &base,
                "--",
            ],
        )
    }

    /// The first lines of the last `max` commits that are not merges.
    pub fn last_subjects(&self, max: usize) -> Result<Vec<String>> {
        if !self.has_head() {
            return Ok(Vec::new());
        }
        let n = format!("-{max}");
        let out = git(&self.root, &["log", &n, "--no-merges", "--format=%s"])?;
        Ok(out.lines().map(str::to_string).collect())
    }

    /// The last commit; `None` before the first one.
    pub fn last_commit(&self) -> Result<Option<LastCommit>> {
        if !self.has_head() {
            return Ok(None);
        }
        let text = git(
            &self.root,
            &["log", "-1", "--format=%H%x00%s%x00%b", "HEAD"],
        )?;
        let mut parts = text.splitn(3, '\0');
        let mut part = || parts.next().unwrap_or_default().trim().to_string();
        let (id, subject, body) = (part(), part(), part());
        let on = git(&self.root, &["branch", "-r", "--contains", "HEAD"])?;
        Ok(Some(LastCommit {
            id,
            subject,
            body,
            pushed: !on.trim().is_empty(),
        }))
    }

    /// Discard every uncommitted change; files git does not know are deleted, ignored ones stay.
    /// `None` when there was nothing. Refused before the first commit and with merge conflicts:
    /// then the changes can't be kept for an undo.
    pub fn discard_all(&self) -> Result<Option<ResetUndo>> {
        let branch = self.current_branch()?;
        let head = self.head_commit()?;
        let stash = || {
            git(&self.root, &["rev-parse", "-q", "--verify", "refs/stash"])
                .map(|s| s.trim().to_string())
                .ok()
        };
        let before = stash();
        git(
            &self.root,
            &["stash", "push", "-q", "-u", "-m", "Discarded in Halyard"],
        )?;
        let Some(kept) = stash().filter(|now| before.as_ref() != Some(now)) else {
            return Ok(None);
        };
        // The undo knows the commit; the user's list of stashes stays as it was.
        git(&self.root, &["stash", "drop", "-q", "stash@{0}"])?;
        Ok(Some(ResetUndo::discard(branch, head, kept)))
    }
}
