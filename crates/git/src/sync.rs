//! Pushing the branch checked out or a tag, and bringing the commits of its remote branch into
//! the branch.

use crate::fetch::{LIMIT, remote_git, why};
use crate::{FetchError, GitError, Repo, Result, git};

/// How the branch checked out compares with the remote, as of the last fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sync {
    pub branch: String,
    /// The branch it pulls from, as `origin/name`; `None` without one, or when it is gone.
    pub upstream: Option<String>,
    /// Commits there that are not here.
    pub behind: usize,
    /// Where a push goes, or why there can be none.
    pub push: std::result::Result<PushTo, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushTo {
    pub remote: String,
    pub branch: String,
    /// The remote does not have this branch yet.
    pub new: bool,
    /// Commits here that are not there.
    pub commits: usize,
    /// The branch has no upstream yet; the push sets it.
    set_upstream: bool,
}

impl Repo {
    /// `None` while no branch is checked out, or before its first commit.
    pub fn sync(&self) -> Result<Option<Sync>> {
        let run = |args: &[&str]| git(self.root(), args).map(|s| s.trim().to_string());
        let Ok(branch) = run(&["symbolic-ref", "--quiet", "--short", "HEAD"]) else {
            return Ok(None);
        };
        let known = |name: &str| run(&["rev-parse", "--verify", "--quiet", name]).is_ok();
        if !known("HEAD") {
            return Ok(None);
        }
        let count = |args: &[&str]| -> Result<usize> {
            let n = run(&[&["rev-list", "--count"], args, &["--"]].concat())?;
            n.parse().map_err(|_| GitError::Parse(n))
        };
        let full = format!("refs/heads/{branch}");
        let line = run(&[
            "for-each-ref",
            "--format=%(upstream)|%(upstream:short)|%(upstream:remotename)|%(upstream:remoteref)|%(push:remotename)",
            &full,
        ])?;
        let mut parts = line.split('|');
        let mut next = || parts.next().unwrap_or_default();
        let (up_ref, up_name, up_remote, up_there, push_remote) =
            (next(), next(), next(), next(), next());
        let has_upstream = !up_ref.is_empty();
        let upstream = (has_upstream && known(up_ref)).then(|| up_name.to_string());
        let behind = match &upstream {
            Some(_) => count(&[&format!("HEAD..{up_ref}")])?,
            None => 0,
        };

        let remote = self.remote_or_default(push_remote)?;
        let push = match remote.as_deref() {
            None => Err("There is no remote to push to".to_string()),
            Some(remote) => {
                let same = has_upstream && remote == up_remote;
                let there = up_there.strip_prefix("refs/heads/").unwrap_or(up_there);
                let default = run(&["config", "push.default"]).unwrap_or_default();
                if same && there != branch && !matches!(&*default, "upstream" | "tracking") {
                    // Like git itself: a branch made from origin/main must not land on main.
                    Err(format!(
                        "\"{branch}\" follows {up_name}, which has another name. Push it once in \
                         the shell: git push -u {remote} {branch}"
                    ))
                } else {
                    let name = if same { there } else { &branch };
                    let tracking = if same {
                        up_ref.to_string()
                    } else {
                        format!("refs/remotes/{remote}/{name}")
                    };
                    let new = !known(&tracking);
                    let commits = if new {
                        count(&["HEAD", "--not", &format!("--remotes={remote}")])?
                    } else {
                        count(&[&format!("{tracking}..HEAD")])?
                    };
                    Ok(PushTo {
                        remote: remote.to_string(),
                        branch: name.to_string(),
                        new,
                        commits,
                        set_upstream: !has_upstream,
                    })
                }
            }
        };
        Ok(Some(Sync {
            branch,
            upstream,
            behind,
            push,
        }))
    }

    /// `wanted` if there is such a remote, else `origin`, else the only one.
    fn remote_or_default(&self, wanted: &str) -> Result<Option<String>> {
        let remotes = git(self.root(), &["remote"])?;
        let remotes: Vec<&str> = remotes.lines().collect();
        let remote = [wanted, "origin"]
            .into_iter()
            .find(|r| remotes.contains(r))
            .or(match remotes.as_slice() {
                [one] => Some(one),
                _ => None,
            });
        Ok(remote.map(str::to_string))
    }

    /// Where tags are pushed to; `None` without a remote, or when it is not clear which.
    pub fn tag_remote(&self) -> Result<Option<String>> {
        let set = git(self.root(), &["config", "remote.pushDefault"]).unwrap_or_default();
        self.remote_or_default(set.trim())
    }

    /// Push one tag, with the commits it needs. Never replaces another tag of that name there.
    /// Blocks until done.
    pub fn push_tag(&self, remote: &str, name: &str) -> std::result::Result<(), FetchError> {
        let refs = format!("refs/tags/{name}:refs/tags/{name}");
        let args = ["push", "--quiet", "--no-follow-tags", remote, &refs];
        remote_git(self.root(), &args, LIMIT)?.map_err(|stderr| why_not_pushed(&stderr))
    }

    /// Delete a tag on the remote, then here. It stays in both places when the remote refuses, and
    /// when the one there is another tag of that name. Blocks until done.
    pub fn delete_pushed_tag(
        &self,
        remote: &str,
        name: &str,
    ) -> std::result::Result<(), FetchError> {
        let other = |e: GitError| FetchError::Other(e.to_string());
        let full = format!("refs/tags/{name}");
        let id = git(self.root(), &["rev-parse", "--verify", "--quiet", &full])
            .map_err(|_| FetchError::Other("there is no such tag here any more.".into()))?;
        if !self.delete_there(remote, &full, id.trim())? {
            return Err(FetchError::Other(
                "the remote has another tag with this name.".into(),
            ));
        }
        self.delete_tag(name).map_err(other)
    }

    /// Delete a branch on the remote, then its local one if `local`. Both stay when the remote
    /// refuses, and when the branch there has commits that were not fetched. Blocks until done.
    pub fn delete_remote_branch(
        &self,
        remote: &str,
        branch: &str,
        local: bool,
    ) -> std::result::Result<(), FetchError> {
        let other = |e: GitError| FetchError::Other(e.to_string());
        if local {
            self.check_not_in_use(branch).map_err(other)?;
        }
        let known = format!("refs/remotes/{remote}/{branch}");
        // Without it the branch is gone there already, as of the last fetch.
        if let Ok(id) = git(self.root(), &["rev-parse", "--verify", "--quiet", &known]) {
            if !self.delete_there(remote, &format!("refs/heads/{branch}"), id.trim())? {
                return Err(FetchError::Other(
                    "the branch has new commits on the remote. Fetch and look at them first."
                        .into(),
                ));
            }
            // The push does that itself, unless the branch was not there.
            git(self.root(), &["update-ref", "-d", &known]).map_err(other)?;
        }
        if local {
            self.delete_branch(branch, true).map_err(other)?;
        }
        Ok(())
    }

    /// Delete `full` (`refs/…`) on the remote if it is `id` there. `false` if it is something else;
    /// `true` also when the remote does not have it.
    fn delete_there(
        &self,
        remote: &str,
        full: &str,
        id: &str,
    ) -> std::result::Result<bool, FetchError> {
        let lease = format!("--force-with-lease={full}:{id}");
        let gone = format!(":{full}");
        let args = ["push", "--quiet", "--no-follow-tags", &lease, remote, &gone];
        let Err(stderr) = remote_git(self.root(), &args, LIMIT)? else {
            return Ok(true);
        };
        if !stderr.contains("(stale info)") {
            return Err(why_not_pushed(&stderr));
        }
        // Something else is there, or nothing.
        let args = ["ls-remote", "--exit-code", "--refs", remote, full];
        match remote_git(self.root(), &args, LIMIT)? {
            Ok(()) => Ok(false),
            Err(stderr) if stderr.trim().is_empty() => Ok(true),
            Err(stderr) => Err(why(&stderr)),
        }
    }

    fn sync_of(&self, branch: &str) -> std::result::Result<Sync, FetchError> {
        let other = |e: GitError| FetchError::Other(e.to_string());
        self.check_branch(branch).map_err(other)?;
        self.sync()
            .map_err(other)?
            .ok_or_else(|| FetchError::Other("no branch is checked out".into()))
    }

    /// Push `branch`, which has to be the one checked out. Never forces. Blocks until done.
    pub fn push(&self, branch: &str) -> std::result::Result<(), FetchError> {
        let to = self.sync_of(branch)?.push.map_err(FetchError::Other)?;
        let refs = format!("refs/heads/{branch}:refs/heads/{}", to.branch);
        let mut args = vec!["push", "--quiet"];
        if to.set_upstream {
            args.push("--set-upstream");
        }
        args.extend([to.remote.as_str(), &refs]);
        remote_git(self.root(), &args, LIMIT)?.map_err(|stderr| why_not_pushed(&stderr))
    }

    /// The first half of a pull: fetch the remote that `branch` follows. Changes no file.
    pub fn fetch_upstream(&self, branch: &str) -> std::result::Result<(), FetchError> {
        self.sync_of(branch)?;
        let key = format!("branch.{branch}.remote");
        let remote = git(self.root(), &["config", &key])
            .map_err(|_| FetchError::Other(format!("\"{branch}\" follows no remote branch")))?;
        let args = ["fetch", "--quiet", "--no-recurse-submodules", remote.trim()];
        remote_git(self.root(), &args, LIMIT)?.map_err(|stderr| why(&stderr))
    }

    /// The second half: bring the fetched commits into `branch`. Fast-forwards if it can, else
    /// merges, or rebases if the user's git is set to pull that way. With conflicts everything
    /// is put back as it was.
    pub fn merge_upstream(&self, branch: &str) -> Result<()> {
        self.check_branch(branch)?;
        let run = |args: &[&str]| git(self.root(), args).map(|s| s.trim().to_string());
        self.check_nothing_under_way()?;
        let set = |key: &str| run(&["config", key]).unwrap_or_default();
        let ahead = run(&["rev-list", "--count", "@{upstream}..HEAD", "--"])? != "0";
        let own = set(&format!("branch.{branch}.rebase"));
        let rebase = if own.is_empty() {
            set("pull.rebase")
        } else {
            own
        };
        let (args, abort): (&[&str], _) = match rebase.as_str() {
            "true" | "yes" | "on" | "1" if ahead => {
                (&["rebase", "--quiet", "@{upstream}"], ["rebase", "--abort"])
            }
            "merges" if ahead => (
                &["rebase", "--quiet", "--rebase-merges", "@{upstream}"],
                ["rebase", "--abort"],
            ),
            _ if !ahead || set("pull.ff") == "only" => (
                &["merge", "--quiet", "--ff-only", "@{upstream}"],
                ["merge", "--abort"],
            ),
            _ => (
                &["merge", "--quiet", "--no-edit", "@{upstream}"],
                ["merge", "--abort"],
            ),
        };
        let Err(e) = run(args) else { return Ok(()) };
        let files = self.abort(&abort);
        if files.is_empty() {
            return Err(e);
        }
        Err(GitError::Refused(format!(
            "Your commits and those of the remote conflict in {}. Everything is as before; pull \
             in the shell to solve it.",
            files.join(", ")
        )))
    }
}

fn why_not_pushed(stderr: &str) -> FetchError {
    if stderr.contains("(fetch first)") || stderr.contains("(non-fast-forward)") {
        return FetchError::Other("the remote has commits that you don't have. Pull first.".into());
    }
    if stderr.contains("(already exists)") {
        return FetchError::Other("the remote has another tag with this name.".into());
    }
    let refused = stderr.lines().find(|l| l.contains("[remote rejected]"));
    if let Some(reason) = refused.and_then(|l| l.rsplit_once(" (")) {
        let reason = reason.1.trim_end_matches(')');
        return FetchError::Other(format!("the remote refused it: {reason}"));
    }
    match why(stderr) {
        // What a hook in the repository said stands before git's own line.
        FetchError::Other(line) if line.starts_with("failed to push some refs") => {
            let said = stderr
                .lines()
                .take_while(|l| !l.starts_with("error: failed to push"))
                .filter(|l| !l.trim().is_empty())
                .last();
            FetchError::Other(said.unwrap_or("a git hook stopped it").trim().to_string())
        }
        e => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_why_a_push_failed() {
        let text = |s: &str| match why_not_pushed(s) {
            FetchError::Other(t) => t,
            e => format!("{e:?}"),
        };
        let end = "error: failed to push some refs to 'x'";
        let behind = format!(" ! [rejected]        main -> main (fetch first)\n{end}");
        assert!(text(&behind).contains("Pull first"));
        let protected = format!(
            "remote: error: GH006\n ! [remote rejected] main -> main (protected branch hook declined)\n{end}"
        );
        assert_eq!(
            text(&protected),
            "the remote refused it: protected branch hook declined"
        );
        assert_eq!(
            text(&format!("lint: 2 problems\n{end}")),
            "lint: 2 problems"
        );
        assert_eq!(text(end), "a git hook stopped it");
        let login = "fatal: could not read Username for 'https://x': terminal prompts disabled";
        assert_eq!(why_not_pushed(login), FetchError::Login);
    }
}
