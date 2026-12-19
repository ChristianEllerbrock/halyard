//! Staging and committing in the project's own working tree: what is staged, what is not,
//! moving files between the two, and committing what is staged.

use crate::history::{EMPTY_TREE, FileChange};
use crate::{GitError, Repo, Result, git};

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

    /// Commit what is staged (only that) and return the new commit's id.
    pub fn commit_staged(&self, message: &str) -> Result<String> {
        if message.trim().is_empty() {
            return Err(GitError::Refused("the commit message is empty".into()));
        }
        if self.working_state()?.staged.is_empty() {
            return Err(GitError::Refused("nothing is staged".into()));
        }
        git(&self.root, &["commit", "-q", "-m", message])?;
        Ok(git(&self.root, &["rev-parse", "HEAD"])?.trim().to_string())
    }
}
