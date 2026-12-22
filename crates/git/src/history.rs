//! Repository history for the History view: commits across all refs with their labels,
//! the files a commit (or the working tree) changes, and single-file patches.

use crate::{GitError, Repo, Result, git};
use std::collections::HashMap;

/// git's well-known empty tree, the "parent" of a root commit.
pub(crate) const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefKind {
    /// A local branch; `current` when it is checked out.
    Local {
        current: bool,
    },
    Remote,
    Tag,
    /// HEAD when detached (no branch checked out).
    DetachedHead,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefLabel {
    /// Short name: `main`, `origin/main`, `v1.0`, `HEAD`.
    pub name: String,
    pub kind: RefKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphCommit {
    pub id: String,
    pub short: String,
    /// First parent first.
    pub parents: Vec<String>,
    /// Name and email as the repository's `.mailmap` has them, if there is one.
    pub author: String,
    pub email: String,
    /// Author date, ISO 8601.
    pub date: String,
    pub subject: String,
    /// Refs pointing at this commit: current branch first, then local, remote, tags.
    pub refs: Vec<RefLabel>,
}

/// One changed file. `status` is git's letter: A added, M modified, D deleted, R renamed,
/// C copied, T type change, `?` untracked (working tree only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    /// The old path of a rename or copy.
    pub old_path: Option<String>,
    pub status: char,
    /// `None` for binary files.
    pub added: Option<u32>,
    pub removed: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitDetails {
    pub id: String,
    pub short: String,
    pub parents: Vec<String>,
    pub author: String,
    pub email: String,
    pub date: String,
    pub committer: String,
    pub commit_date: String,
    pub subject: String,
    /// The message after the subject line, trimmed.
    pub body: String,
    /// Relative to the first parent (what a merge brought in).
    pub files: Vec<FileChange>,
}

/// What differs between two commits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    /// Both without their own `files`.
    pub base: CommitDetails,
    pub to: CommitDetails,
    pub files: Vec<FileChange>,
}

impl Repo {
    /// A file's content as it was in a commit.
    pub fn file_at(&self, rev: &str, path: &str) -> Result<Vec<u8>> {
        let spec = format!("{rev}:{path}");
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["show", &spec])
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .output()?;
        if !out.status.success() {
            return Err(GitError::Command {
                args: format!("show {spec}"),
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            });
        }
        Ok(out.stdout)
    }

    /// Every file in a commit's tree (paths with `/`, as git sorts them).
    pub fn files_at(&self, rev: &str) -> Result<Vec<String>> {
        let out = git(&self.root, &["ls-tree", "-r", "-z", "--name-only", rev])?;
        Ok(out
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect())
    }

    /// Up to `max` commits reachable from any branch, remote branch, tag or HEAD, in the
    /// order a graph draws them (children before parents, newest first otherwise).
    /// An empty repository gives an empty list.
    pub fn graph_log(&self, max: usize) -> Result<Vec<GraphCommit>> {
        let has_head = git(&self.root, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_ok();
        let refs = self.ref_labels()?;
        if !has_head && refs.is_empty() {
            return Ok(Vec::new());
        }
        let n = max.to_string();
        let mut args = vec![
            "log",
            "--date-order",
            "-n",
            &n,
            "--format=%H%x1f%h%x1f%P%x1f%aN%x1f%aE%x1f%aI%x1f%s%x1e",
            "--branches",
            "--tags",
            "--remotes",
        ];
        if has_head {
            args.push("HEAD");
        }
        let out = git(&self.root, &args)?;
        let mut res = Vec::new();
        for rec in out.split('\x1e') {
            let rec = rec.trim_matches(['\n', '\r']);
            if rec.is_empty() {
                continue;
            }
            let f: Vec<&str> = rec.split('\x1f').collect();
            let [id, short, parents, author, email, date, subject] = f[..] else {
                return Err(GitError::Parse(rec.to_string()));
            };
            res.push(GraphCommit {
                id: id.into(),
                short: short.into(),
                parents: parents.split_whitespace().map(String::from).collect(),
                author: author.into(),
                email: email.into(),
                date: date.into(),
                subject: subject.into(),
                refs: refs.get(id).cloned().unwrap_or_default(),
            });
        }
        Ok(res)
    }

    /// Ref labels by the commit they point at (tags peeled to their commit).
    fn ref_labels(&self) -> Result<HashMap<String, Vec<RefLabel>>> {
        let current = git(&self.root, &["symbolic-ref", "-q", "--short", "HEAD"])
            .ok()
            .map(|s| s.trim().to_string());
        let out = git(
            &self.root,
            &[
                "for-each-ref",
                "--format=%(objectname)%00%(*objectname)%00%(refname)",
                "refs/heads",
                "refs/remotes",
                "refs/tags",
            ],
        )?;
        let mut map: HashMap<String, Vec<RefLabel>> = HashMap::new();
        for line in out.lines() {
            let mut it = line.split('\0');
            let (Some(obj), Some(peeled), Some(name)) = (it.next(), it.next(), it.next()) else {
                continue;
            };
            let id = if peeled.is_empty() { obj } else { peeled };
            let label = if let Some(b) = name.strip_prefix("refs/heads/") {
                RefLabel {
                    name: b.into(),
                    kind: RefKind::Local {
                        current: current.as_deref() == Some(b),
                    },
                }
            } else if let Some(r) = name.strip_prefix("refs/remotes/") {
                if r.ends_with("/HEAD") {
                    continue;
                }
                RefLabel {
                    name: r.into(),
                    kind: RefKind::Remote,
                }
            } else if let Some(t) = name.strip_prefix("refs/tags/") {
                RefLabel {
                    name: t.into(),
                    kind: RefKind::Tag,
                }
            } else {
                continue;
            };
            map.entry(id.to_string()).or_default().push(label);
        }
        if current.is_none()
            && let Ok(head) = git(&self.root, &["rev-parse", "--verify", "--quiet", "HEAD"])
        {
            map.entry(head.trim().to_string())
                .or_default()
                .push(RefLabel {
                    name: "HEAD".into(),
                    kind: RefKind::DetachedHead,
                });
        }
        for labels in map.values_mut() {
            labels.sort_by_key(|l| match l.kind {
                RefKind::Local { current: true } | RefKind::DetachedHead => 0,
                RefKind::Local { current: false } => 1,
                RefKind::Remote => 2,
                RefKind::Tag => 3,
            });
        }
        Ok(map)
    }

    /// Every ref with the commit it points at: current branch first, then local branches,
    /// remote branches and tags, each group by name.
    pub fn refs(&self) -> Result<Vec<(RefLabel, String)>> {
        let mut out: Vec<(RefLabel, String)> = self
            .ref_labels()?
            .into_iter()
            .flat_map(|(id, labels)| labels.into_iter().map(move |l| (l, id.clone())))
            .collect();
        let rank = |k: &RefKind| match k {
            RefKind::Local { current: true } | RefKind::DetachedHead => 0,
            RefKind::Local { current: false } => 1,
            RefKind::Remote => 2,
            RefKind::Tag => 3,
        };
        out.sort_by(|a, b| {
            rank(&a.0.kind)
                .cmp(&rank(&b.0.kind))
                .then_with(|| a.0.name.cmp(&b.0.name))
        });
        Ok(out)
    }

    /// Everything a commit changed, against its first parent: a summary by file, then the diff.
    pub fn commit_patch(&self, rev: &str) -> Result<String> {
        let parents = git(&self.root, &["rev-list", "--parents", "-n", "1", rev, "--"])?;
        let mut ids = parents.split_whitespace();
        let commit = ids.next().unwrap_or(rev);
        let base = ids.next().unwrap_or(EMPTY_TREE);
        git(
            &self.root,
            &[
                "diff",
                "-M",
                "--no-color",
                "--stat=160",
                "-p",
                base,
                commit,
                "--",
            ],
        )
    }

    /// Metadata and changed files of one commit.
    pub fn commit_details(&self, rev: &str) -> Result<CommitDetails> {
        let mut d = self.commit_info(rev)?;
        let base = d.parents.first().map(String::as_str).unwrap_or(EMPTY_TREE);
        d.files = self.changes(&[base, &d.id])?;
        Ok(d)
    }

    /// Two commits, and the files that differ from `base` to `to`. They need not be related.
    pub fn compare(&self, base: &str, to: &str) -> Result<Comparison> {
        let (base, to) = (self.commit_info(base)?, self.commit_info(to)?);
        let files = self.changes(&[&base.id, &to.id])?;
        Ok(Comparison { base, to, files })
    }

    /// The patch from `base` to `to`: of all files, or of one (`old_path` as in `show_file`).
    pub fn compare_patch(
        &self,
        base: &str,
        to: &str,
        path: Option<&str>,
        old_path: Option<&str>,
    ) -> Result<String> {
        let mut args = vec!["diff", "-M", "--no-color", base, to, "--"];
        args.extend(old_path);
        args.extend(path);
        git(&self.root, &args)
    }

    /// Metadata of one commit, without its files.
    fn commit_info(&self, rev: &str) -> Result<CommitDetails> {
        let out = git(
            &self.root,
            &[
                "show",
                "-s",
                "--format=%H%x1f%h%x1f%P%x1f%aN%x1f%aE%x1f%aI%x1f%cN%x1f%cI%x1f%s%x1f%b",
                rev,
                "--",
            ],
        )?;
        let f: Vec<&str> = out.splitn(10, '\x1f').collect();
        let [
            id,
            short,
            parents,
            author,
            email,
            date,
            committer,
            commit_date,
            subject,
            body,
        ] = f[..]
        else {
            return Err(GitError::Parse(out));
        };
        let parents: Vec<String> = parents.split_whitespace().map(String::from).collect();
        Ok(CommitDetails {
            id: id.into(),
            short: short.into(),
            parents,
            author: author.into(),
            email: email.into(),
            date: date.into(),
            committer: committer.into(),
            commit_date: commit_date.into(),
            subject: subject.into(),
            body: body.trim().into(),
            files: Vec::new(),
        })
    }

    /// Uncommitted changes against HEAD (staged and unstaged), plus untracked files as `?`.
    pub fn working_changes(&self) -> Result<Vec<FileChange>> {
        let has_head = git(&self.root, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_ok();
        let mut files = if has_head {
            self.changes(&["HEAD"])?
        } else {
            Vec::new()
        };
        files.extend(self.untracked_changes()?);
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }

    /// Untracked (not ignored) files as status '?', with their line counts.
    pub(crate) fn untracked_changes(&self) -> Result<Vec<FileChange>> {
        let mut files = Vec::new();
        let untracked = git(
            &self.root,
            &["ls-files", "--others", "--exclude-standard", "-z"],
        )?;
        for path in untracked.split('\0').filter(|p| !p.is_empty()) {
            let added = std::fs::read(self.root.join(path))
                .ok()
                .filter(|b| !b.contains(&0))
                .map(|b| {
                    let lines = b.iter().filter(|c| **c == b'\n').count();
                    (lines + usize::from(!b.is_empty() && !b.ends_with(b"\n"))) as u32
                });
            files.push(FileChange {
                path: path.into(),
                old_path: None,
                status: '?',
                added,
                removed: added.map(|_| 0),
            });
        }
        Ok(files)
    }

    /// Files a `git diff <range>` changes, with line counts. `range` is what follows `diff`:
    /// `[base, to]`, `[base]` (to the working tree), `["--cached", base]` (to the index),
    /// or nothing (index to working tree).
    pub(crate) fn changes(&self, range: &[&str]) -> Result<Vec<FileChange>> {
        let mut status_args = vec!["diff", "--name-status", "-M", "-z"];
        let mut num_args = vec!["diff", "--numstat", "-M", "-z"];
        status_args.extend(range);
        num_args.extend(range);
        let status = git(&self.root, &status_args)?;
        let numstat = git(&self.root, &num_args)?;

        let mut files = Vec::new();
        let mut it = status.split('\0').filter(|s| !s.is_empty());
        while let Some(code) = it.next() {
            let letter = code
                .chars()
                .next()
                .ok_or_else(|| GitError::Parse(code.into()))?;
            let first = it.next().ok_or_else(|| GitError::Parse(status.clone()))?;
            let (path, old_path) = if matches!(letter, 'R' | 'C') {
                let new = it.next().ok_or_else(|| GitError::Parse(status.clone()))?;
                (new.to_string(), Some(first.to_string()))
            } else {
                (first.to_string(), None)
            };
            files.push(FileChange {
                path,
                old_path,
                status: letter,
                added: None,
                removed: None,
            });
        }

        // numstat -z: "added\tremoved\tpath\0", or for renames "added\tremoved\t\0old\0new\0".
        let mut counts: HashMap<String, (Option<u32>, Option<u32>)> = HashMap::new();
        let mut it = numstat.split('\0');
        while let Some(rec) = it.next() {
            if rec.is_empty() {
                continue;
            }
            let mut parts = rec.splitn(3, '\t');
            let (Some(a), Some(r), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
                return Err(GitError::Parse(rec.into()));
            };
            let path = if path.is_empty() {
                let _old = it.next();
                it.next().unwrap_or_default().to_string()
            } else {
                path.to_string()
            };
            counts.insert(path, (a.parse().ok(), r.parse().ok()));
        }
        for f in &mut files {
            if let Some((a, r)) = counts.get(&f.path) {
                f.added = *a;
                f.removed = *r;
            }
        }
        Ok(files)
    }

    /// The patch one commit made to one file (relative to its first parent). Pass the
    /// rename source as `old_path` so the patch shows a rename, not a new file.
    pub fn show_file(&self, commit: &str, path: &str, old_path: Option<&str>) -> Result<String> {
        let parents = git(&self.root, &["rev-list", "--parents", "-n", "1", commit])?;
        let base = parents.split_whitespace().nth(1).unwrap_or(EMPTY_TREE);
        self.compare_patch(base, commit, Some(path), old_path)
    }
}
