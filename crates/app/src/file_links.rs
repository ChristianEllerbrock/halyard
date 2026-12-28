//! File names in an agent's text become links that open the file in a tab.
//!
//! The text comes from an AI that may have read foreign web pages. So only a file inside the
//! project's folder (which holds the worktrees), or a picture Halyard kept of the task, is
//! ever opened, after symlinks and `..` are resolved, and only in Halyard: no file is run or
//! handed to another program. How paths are found in a text is in `orch_runtime::mentions`.

use crate::panels::tool_view::relative;
use crate::state::OpenTarget;
use orch_core::model::{ProjectId, TaskId};
use orch_runtime::kept;
use orch_runtime::mentions::{self, decode, without_line};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// What the links made here start with; the rest is the path in the project, encoded.
const SCHEME: &str = "halyard-file:";
/// Words of one message looked up on disk, at most.
const MAX_CANDIDATES: usize = 200;

/// Where the task's files are, to show paths short and open them.
#[derive(Clone, Default)]
pub struct Places {
    pub worktree: Option<String>,
    pub root: Option<PathBuf>,
    pub project: Option<ProjectId>,
    pub task: Option<TaskId>,
    /// The task's folder of kept pictures.
    pub kept: Option<PathBuf>,
}

/// The file a link leads to.
#[derive(Debug, PartialEq)]
pub enum Lead {
    /// Relative to the project's folder.
    Project(String),
    /// Relative to the task's folder of kept pictures.
    Kept(String),
}

/// A link that stays on the web, opened as before.
pub fn is_web(url: &str) -> bool {
    let url = url.to_ascii_lowercase();
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|s| url.starts_with(s))
}

impl Places {
    /// For a text about a project that is no task's: its relative links start at `root`.
    pub fn of_project(project: ProjectId, root: PathBuf) -> Self {
        Self {
            root: Some(root),
            project: Some(project),
            ..Self::default()
        }
    }

    /// For the text of the file `path` (relative to `root`, or absolute inside it): its
    /// relative links start at that file's folder.
    pub fn beside(project: ProjectId, root: PathBuf, path: &str) -> Self {
        let folder = root
            .join(path)
            .parent()
            .map(|p| p.to_string_lossy().into_owned());
        Self {
            worktree: folder,
            ..Self::of_project(project, root)
        }
    }

    /// The file a tool touched as a file to open (worktrees lie inside the project, under
    /// `.halyard/`).
    pub fn open_target(&self, path: &str) -> Option<OpenTarget> {
        let abs = if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            PathBuf::from(self.worktree.as_ref()?).join(path)
        };
        let root = self.root.as_ref()?;
        let rel = self.in_project(&abs, root)?;
        if !root.join(&rel).exists()
            && let Some((kept, false)) = self.find_kept(&abs)
        {
            return self.opens(Lead::Kept(kept));
        }
        self.opens(Lead::Project(rel))
    }

    /// The tab that shows what a link leads to.
    pub fn opens(&self, lead: Lead) -> Option<OpenTarget> {
        Some(match lead {
            Lead::Project(path) => OpenTarget::File {
                project: self.project?,
                path,
                rev: None,
            },
            Lead::Kept(path) => OpenTarget::Kept {
                task: self.task?,
                path,
            },
        })
    }

    /// `abs` relative to `root`. A merged task's worktree is gone: then the path of the
    /// project's copy of the file.
    fn in_project(&self, abs: &Path, root: &Path) -> Option<String> {
        let rel = abs.strip_prefix(root).ok()?;
        let mut path = rel.to_string_lossy().into_owned();
        if !abs.exists() {
            let short = relative(&path, None);
            if short != path {
                path = short.to_string();
            }
        }
        Some(path)
    }

    /// The file or folder `name` names (absolute, or relative to the worktree): in the
    /// worktree or the project, else among the task's kept pictures.
    fn find(&self, name: &Path) -> Option<(Lead, bool)> {
        let abs = if name.is_absolute() {
            name.to_path_buf()
        } else {
            match &self.worktree {
                Some(w) => Path::new(w).join(name),
                None => self.root.as_ref()?.join(name),
            }
        };
        if let Some((rel, is_dir)) = self.find_in_project(&abs) {
            return Some((Lead::Project(rel), is_dir));
        }
        let (rel, is_dir) = self.find_kept(&abs)?;
        Some((Lead::Kept(rel), is_dir))
    }

    /// What `abs` names, if it exists inside the project: its path there with everything
    /// resolved, and whether it is a folder.
    fn find_in_project(&self, abs: &Path) -> Option<(String, bool)> {
        let root = self.root.as_ref()?;
        let real_root = root.canonicalize().ok()?;
        let real = abs.canonicalize().ok().or_else(|| {
            let rel = self
                .in_project(abs, root)
                .or_else(|| self.in_project(abs, &real_root))?;
            root.join(rel).canonicalize().ok()
        })?;
        let rel = real.strip_prefix(&real_root).ok()?.to_str()?;
        let meta = std::fs::metadata(&real).ok()?;
        (meta.is_file() || meta.is_dir()).then(|| (rel.to_string(), meta.is_dir()))
    }

    /// The same among the kept pictures, which are filed by their path in the worktree.
    fn find_kept(&self, abs: &Path) -> Option<(String, bool)> {
        let dir = self.kept.as_ref()?;
        let in_worktree = self
            .worktree
            .as_ref()
            .and_then(|w| abs.strip_prefix(w).ok());
        let rel = match in_worktree {
            Some(rel) => rel.to_str()?,
            None => {
                let root = self.root.as_ref()?;
                let rel = abs
                    .strip_prefix(root)
                    .ok()
                    .map(Path::to_path_buf)
                    .or_else(|| {
                        let real = root.canonicalize().ok()?;
                        abs.strip_prefix(real).ok().map(Path::to_path_buf)
                    })?;
                return kept::find(dir, relative(rel.to_str()?, None));
            }
        };
        kept::find(dir, rel)
    }

    /// The file `name` names, also as `path:12` or `path:12:5`.
    fn file(&self, name: &str) -> Option<Lead> {
        [Some(name), without_line(name)]
            .into_iter()
            .flatten()
            .find_map(|n| match self.find(Path::new(n))? {
                (lead, false) => Some(lead),
                _ => None,
            })
    }

    /// The file a clicked link leads to. Checked again here: the text may hold any link,
    /// also one that looks like those made by [`Places::linkify`].
    pub fn link_target(&self, url: &str) -> Option<Lead> {
        if is_web(url) || url.starts_with('#') {
            return None;
        }
        if let Some(rest) = url.strip_prefix(SCHEME) {
            // Relative to the project, not to the worktree.
            let path = self.root.as_ref()?.join(decode(rest));
            return self.file(path.to_str()?);
        }
        let path = url.strip_prefix("file://").unwrap_or(url);
        let named = |path: &str| self.file(path).or_else(|| self.file(&decode(path)));
        // A name may hold "#" itself; else what follows it names a section of the file.
        named(path).or_else(|| named(path.split_once('#')?.0))
    }

    /// What hovering a link shows.
    pub fn tooltip(&self, url: &str) -> String {
        match (self.link_target(url), &self.root, &self.kept) {
            (Some(Lead::Project(rel)), Some(root), _) => root.join(rel).display().to_string(),
            (Some(Lead::Kept(rel)), _, Some(dir)) => {
                format!("Kept by Halyard: {}", dir.join(rel).display())
            }
            _ if is_web(url) => url.to_string(),
            _ => "No such file in this project".to_string(),
        }
    }

    /// `text` with the files it names turned into links; `None` if there are none. Reads the
    /// disk.
    pub fn linkify(&self, text: &str) -> Option<String> {
        let root = self.root.as_ref()?;
        let spans = mentions::mentions(text);
        let named = mentions::resolve(&spans, root, MAX_CANDIDATES, |name| {
            // A kept file's path reads like the project's: clicking it looks again.
            self.find(name).map(|(lead, is_dir)| match lead {
                Lead::Project(rel) | Lead::Kept(rel) => (rel, is_dir),
            })
        });
        let links: Vec<_> = named
            .files
            .into_iter()
            .map(|(ix, rel)| (&spans[ix], rel))
            .collect();
        if links.is_empty() {
            return None;
        }

        let mut out = String::with_capacity(text.len() + links.len() * 64);
        let mut at = 0;
        for (span, rel) in links {
            out.push_str(&text[at..span.start]);
            // "!" before a link would make it a picture.
            if out.ends_with('!') && !out.ends_with("\\!") {
                out.pop();
                out.push_str("\\!");
            }
            let shown = &text[span.start..span.end];
            out.push('[');
            if span.code {
                out.push_str(shown);
            } else {
                escape(shown, &mut out);
            }
            out.push_str("](");
            out.push_str(SCHEME);
            encode(&rel, &mut out);
            out.push(')');
            at = span.end;
        }
        out.push_str(&text[at..]);
        Some(out)
    }
}

/// A word of the source as a link's text: what was literal stays literal.
fn escape(word: &str, out: &mut String) {
    let mut escaped = false;
    for c in word.chars() {
        if !escaped && matches!(c, '[' | ']' | '_' | '*' | '~' | '`' | '<') {
            out.push('\\');
        }
        escaped = !escaped && c == '\\';
        out.push(c);
    }
}

fn encode(path: &str, out: &mut String) {
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
}

/// Messages worked out so far, so that rendering never reads the disk. An entry counts for
/// the text and the state (`S`) it was made for.
pub struct LinkCache<K, S> {
    entries: HashMap<K, Entry<S>>,
    /// Being worked out.
    busy: HashSet<K>,
}

struct Entry<S> {
    text: String,
    state: S,
    linked: Option<String>,
}

impl<K, S> Default for LinkCache<K, S> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            busy: HashSet::new(),
        }
    }
}

impl<K: std::hash::Hash + Eq + Copy, S: PartialEq + Copy> LinkCache<K, S> {
    /// The text to show for `key`.
    pub fn shown<'a>(&'a self, key: K, text: &'a str) -> &'a str {
        match self.entries.get(&key) {
            Some(Entry {
                text: of,
                linked: Some(linked),
                ..
            }) if of == text => linked,
            _ => text,
        }
    }

    /// Whether `key` is to be worked out (again). Then [`LinkCache::store`] is due.
    pub fn want(&mut self, key: K, text: &str, state: S) -> bool {
        let done = self
            .entries
            .get(&key)
            .is_some_and(|e| e.state == state && e.text == text);
        !done && self.busy.insert(key)
    }

    pub fn store(&mut self, key: K, text: String, state: S, linked: Option<String>) {
        self.busy.remove(&key);
        self.entries.insert(
            key,
            Entry {
                text,
                state,
                linked,
            },
        );
    }
}

#[cfg(test)]
mod tests;
