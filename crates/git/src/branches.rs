//! The branches of a repository and switching its main working tree between them.

use crate::{Repo, Result, git};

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
        let args = match to {
            SwitchTo::Local(b) => vec!["switch", "--no-guess", b],
            SwitchTo::Remote(b) => vec!["switch", "--track", b],
            SwitchTo::New(b) => vec!["switch", "-c", b],
        };
        git(self.root(), &args)?;
        Ok(())
    }
}
