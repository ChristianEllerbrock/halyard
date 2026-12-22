//! Creating tags. Pushing them is in `sync.rs`.

use crate::{GitError, Repo, Result, git};

impl Repo {
    /// Tag `commit`. With a message the tag is annotated (and signed, if the user's git is set to
    /// sign tags); without one it is a plain name for the commit.
    pub fn create_tag(&self, name: &str, commit: &str, message: &str) -> Result<()> {
        let run = |args: &[&str]| git(self.root(), args);
        self.check_new_name("tag", "refs/tags/", name)?;
        let message = message.trim();
        if message.is_empty() {
            // Signing would need a message, and git would open an editor for it.
            run(&["tag", "--no-sign", name, commit])?;
        } else {
            // Else git drops lines that start with "#", such as "#12 is fixed".
            let keep = "--cleanup=whitespace";
            run(&["tag", "-a", keep, "-m", message, name, commit])?;
        }
        Ok(())
    }

    /// Delete a tag here only. If a remote has it, the next fetch brings it back.
    pub fn delete_tag(&self, name: &str) -> Result<()> {
        git(self.root(), &["tag", "-d", "--", name])?;
        Ok(())
    }

    /// Whether a new "tag" or "branch" (`what`) can have this name.
    pub(crate) fn check_new_name(&self, what: &str, prefix: &str, name: &str) -> Result<()> {
        let run = |args: &[&str]| git(self.root(), args);
        let full = format!("{prefix}{name}");
        if name.is_empty() {
            return Err(GitError::Refused(format!("Give the {what} a name.")));
        }
        if name.starts_with('-') || run(&["check-ref-format", &full]).is_err() {
            return Err(GitError::Refused(format!(
                "\"{name}\" can't be the name of a {what}. Spaces and some special characters \
                 are not allowed."
            )));
        }
        if run(&["show-ref", "--verify", "--quiet", &full]).is_ok() {
            return Err(GitError::Refused(format!(
                "There is already a {what} \"{name}\"."
            )));
        }
        Ok(())
    }
}
