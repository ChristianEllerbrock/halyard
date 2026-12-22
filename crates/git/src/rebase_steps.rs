//! Interactive rebase: the commits after another one reordered, reworded, squashed or dropped.

use crate::rebase::KEEP_BRANCHES;
use crate::{GitError, Repo, ResetUndo, Result, git, git_env};
use std::collections::HashSet;
use std::path::Path;

/// More commits than this are not offered: nobody arranges them by hand.
const MAX: usize = 200;

/// A commit an interactive rebase can change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedCommit {
    pub id: String,
    pub short: String,
    pub author: String,
    pub email: String,
    /// The whole message.
    pub message: String,
    /// A remote has it, as of the last fetch.
    pub pushed: bool,
}

/// What an interactive rebase starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebaseRange {
    pub branch: String,
    /// The branch's commit when this was read; the rebase refuses if it moved on.
    pub head: String,
    /// The commit to rebase onto.
    pub onto: String,
    /// Newest first, without merge commits and without what `onto` has under another id.
    pub commits: Vec<PlannedCommit>,
    /// Merge commits among them, which a rebase does not keep.
    pub merges: usize,
    /// The commits follow `onto` in one line already: those before the first change stay.
    pub linear: bool,
}

/// A commit to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCommit {
    /// The commits that go into it, in this order; the first gives the author.
    pub commits: Vec<String>,
    /// `None` keeps the message of the first.
    pub message: Option<String>,
}

impl Repo {
    /// The commits of the branch checked out that `onto` does not have.
    pub fn rebase_range(&self, onto: &str) -> Result<RebaseRange> {
        let run = |args: &[&str]| git(self.root(), args);
        let branch = self.current_branch()?;
        let head = self.head_commit()?;
        let peeled = format!("{onto}^{{commit}}");
        let onto = run(&["rev-parse", "--verify", "--quiet", &peeled])
            .map_err(|_| GitError::Refused("This commit does not exist any more.".into()))?
            .trim()
            .to_string();
        let not = format!("^{onto}");
        let count = |more: &[&str]| {
            let n = run(&[&["rev-list", "--count"], more, &[&head, &not, "--"]].concat())?;
            n.trim().parse::<usize>().map_err(|_| GitError::Parse(n))
        };
        let (all, merges) = (count(&[])?, count(&["--merges"])?);
        if all - merges > MAX {
            return Err(GitError::Refused(format!(
                "{} commits come after this one; an interactive rebase takes up to {MAX}. Choose \
                 a newer commit.",
                all - merges
            )));
        }
        let unpushed = run(&["rev-list", &head, &not, "--not", "--remotes", "--"])?;
        let unpushed: HashSet<&str> = unpushed.lines().collect();
        let both = format!("{onto}...{head}");
        let out = run(&[
            "log",
            "-z",
            "--topo-order",
            "--no-merges",
            "--right-only",
            "--cherry-pick",
            "--no-show-signature",
            "--format=%H%x1f%h%x1f%aN%x1f%aE%x1f%B",
            &both,
            "--",
        ])?;
        let mut commits = Vec::new();
        for rec in out.split('\0').filter(|r| !r.trim().is_empty()) {
            let f: Vec<&str> = rec.splitn(5, '\x1f').collect();
            let [id, short, author, email, message] = f[..] else {
                return Err(GitError::Parse(rec.to_string()));
            };
            commits.push(PlannedCommit {
                id: id.trim().into(),
                short: short.into(),
                author: author.into(),
                email: email.into(),
                message: message.trim_end().into(),
                pushed: !unpushed.contains(id.trim()),
            });
        }
        let base = run(&["merge-base", &onto, &head]).unwrap_or_default();
        Ok(RebaseRange {
            branch,
            linear: merges == 0 && base.trim() == onto,
            head,
            onto,
            commits,
            merges,
        })
    }

    /// Replace the commits of `range` by `new` (oldest first); what is not in there is dropped.
    /// Refuses when the branch moved on, and with uncommitted changes. With conflicts everything
    /// is put back as it was. Gives what `undo_reset` needs.
    pub fn rebase_steps(&self, range: &RebaseRange, new: &[NewCommit]) -> Result<ResetUndo> {
        self.check_can_rebase(&range.branch)?;
        if self.head_commit()? != range.head {
            return Err(GitError::Refused(format!(
                "\"{}\" has moved on since the commits were listed.",
                range.branch
            )));
        }
        let mut open: HashSet<&str> = range.commits.iter().map(|c| c.id.as_str()).collect();
        let used = || new.iter().flat_map(|n| &n.commits);
        // Each at most once, and only listed ones: the ids become lines of git's instructions.
        if new.iter().any(|n| n.commits.is_empty()) || !used().all(|id| open.remove(id.as_str())) {
            return Err(GitError::Refused(
                "The steps do not fit the commits.".into(),
            ));
        }
        if new.is_empty() {
            return Err(GitError::Refused("At least one commit has to stay.".into()));
        }

        let dir = git(self.root(), &["rev-parse", "--git-path", "halyard-rebase"])?;
        let dir = std::path::absolute(self.root().join(dir.trim()))?;
        std::fs::create_dir_all(&dir)?;
        let res = self.run_steps(range, new, &open, &dir);
        let _ = std::fs::remove_dir_all(&dir);
        res
    }

    fn run_steps(
        &self,
        range: &RebaseRange,
        new: &[NewCommit],
        dropped: &HashSet<&str>,
        dir: &Path,
    ) -> Result<ResetUndo> {
        let mut todo = String::new();
        for (ix, n) in new.iter().enumerate() {
            for (nth, id) in n.commits.iter().enumerate() {
                let what = if nth == 0 { "pick" } else { "fixup" };
                todo += &format!("{what} {id}\n");
            }
            if let Some(message) = &n.message {
                let file = dir.join(format!("message-{ix}"));
                std::fs::write(&file, message)?;
                // Lines with # stay, and hooks do not run, as for the other commits.
                todo += &format!(
                    "exec git commit --amend --quiet --no-verify --allow-empty \
                     --cleanup=whitespace -F {}\n",
                    quoted(&file)
                );
            }
        }
        // Said to git, which can be set to refuse when commits are missing.
        for id in dropped {
            todo += &format!("drop {id}\n");
        }
        let file = dir.join("todo");
        std::fs::write(&file, todo)?;
        let editor = format!("cp {}", quoted(&file));
        let args = [
            KEEP_BRANCHES[0],
            KEEP_BRANCHES[1],
            "rebase",
            "--interactive",
            "--quiet",
            "--no-rebase-merges",
            "--no-autosquash",
            // Dropping one that became empty would amend the commit before it instead.
            "--empty=keep",
            &range.onto,
        ];
        let env = [("GIT_SEQUENCE_EDITOR", &*editor), ("GIT_EDITOR", "true")];
        if let Err(e) = git_env(self.root(), &args, &env) {
            let args = ["log", "-1", "--format=%s", "REBASE_HEAD", "--"];
            let at = git(self.root(), &args).unwrap_or_default();
            let files = self.abort(&["rebase", "--abort"]);
            if !files.is_empty() {
                return Err(GitError::Refused(format!(
                    "\"{}\" conflicts in {}. Everything is as before.",
                    at.trim(),
                    files.join(", ")
                )));
            }
            if e.to_string().contains("--allow-empty") {
                return Err(GitError::Refused(
                    "Commits squashed together cancel each other out. Drop them instead. \
                     Everything is as before."
                        .into(),
                ));
            }
            return Err(e);
        }
        Ok(ResetUndo::rebase(
            range.branch.clone(),
            range.head.clone(),
            self.head_commit()?,
        ))
    }
}

/// For the shell git runs commands in.
fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}
