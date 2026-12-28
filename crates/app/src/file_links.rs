//! File names in an agent's text become links that open the file in a tab.
//!
//! The text comes from an AI that may have read foreign web pages. So only a file inside the
//! project's folder (which holds the worktrees) is ever opened, after symlinks and `..` are
//! resolved, and only in Halyard: no file is run or handed to another program.

use crate::panels::tool_view::relative;
use crate::state::OpenTarget;
use markdown::mdast::Node;
use orch_core::model::ProjectId;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// What the links made here start with; the rest is the path in the project, encoded.
const SCHEME: &str = "halyard-file:";
/// Words of one message looked up on disk, at most.
const MAX_CANDIDATES: usize = 200;
const MAX_FOLDERS: usize = 10;
/// Longer than this is no path.
const MAX_PATH: usize = 1024;

/// Where the task's files are, to show paths short and open them.
#[derive(Clone, Default)]
pub struct Places {
    pub worktree: Option<String>,
    pub root: Option<PathBuf>,
    pub project: Option<ProjectId>,
}

/// A piece of the Markdown source that may name a file.
struct Span {
    start: usize,
    end: usize,
    /// The path as meant, in the order to try: with and without punctuation around it.
    names: Vec<String>,
    code: bool,
}

/// A link that stays on the web, opened as before.
pub fn is_web(url: &str) -> bool {
    let url = url.to_ascii_lowercase();
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|s| url.starts_with(s))
}

impl Places {
    /// The file a tool touched as a project file to open (worktrees lie inside the
    /// project, under `.halyard/`).
    pub fn open_target(&self, path: &str) -> Option<OpenTarget> {
        let abs = if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            PathBuf::from(self.worktree.as_ref()?).join(path)
        };
        Some(OpenTarget::File {
            project: self.project?,
            path: self.in_project(&abs, self.root.as_ref()?)?,
            rev: None,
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

    /// The file or folder `name` names (absolute, or relative to the worktree), if it
    /// exists inside the project: its path there with everything resolved, and whether it is
    /// a folder.
    fn find(&self, name: &Path) -> Option<(String, bool)> {
        let root = self.root.as_ref()?;
        let real_root = root.canonicalize().ok()?;
        let abs = if name.is_absolute() {
            name.to_path_buf()
        } else {
            match &self.worktree {
                Some(w) => Path::new(w).join(name),
                None => root.join(name),
            }
        };
        let real = abs.canonicalize().ok().or_else(|| {
            let rel = self
                .in_project(&abs, root)
                .or_else(|| self.in_project(&abs, &real_root))?;
            root.join(rel).canonicalize().ok()
        })?;
        let rel = real.strip_prefix(&real_root).ok()?.to_str()?;
        let meta = std::fs::metadata(&real).ok()?;
        (meta.is_file() || meta.is_dir()).then(|| (rel.to_string(), meta.is_dir()))
    }

    /// The file `name` names, also as `path:12` or `path:12:5`.
    fn file(&self, name: &str) -> Option<String> {
        [Some(name), without_line(name)]
            .into_iter()
            .flatten()
            .find_map(|n| match self.find(Path::new(n))? {
                (rel, false) => Some(rel),
                _ => None,
            })
    }

    /// The project file a clicked link leads to. Checked again here: the text may hold any
    /// link, also one that looks like those made by [`Places::linkify`].
    pub fn link_target(&self, url: &str) -> Option<String> {
        if is_web(url) || url.starts_with('#') {
            return None;
        }
        if let Some(rest) = url.strip_prefix(SCHEME) {
            // Relative to the project, not to the worktree.
            let path = self.root.as_ref()?.join(decode(rest));
            return self.file(path.to_str()?);
        }
        let path = url.strip_prefix("file://").unwrap_or(url);
        self.file(path).or_else(|| self.file(&decode(path)))
    }

    /// What hovering a link shows.
    pub fn tooltip(&self, url: &str) -> String {
        match (self.link_target(url), &self.root) {
            (Some(rel), Some(root)) => root.join(rel).display().to_string(),
            _ if is_web(url) => url.to_string(),
            _ => "No such file in this project".to_string(),
        }
    }

    /// `text` with the files it names turned into links; `None` if there are none. Reads the
    /// disk.
    pub fn linkify(&self, text: &str) -> Option<String> {
        self.root.as_ref()?;
        let tree = markdown::to_mdast(text, &markdown::ParseOptions::gfm()).ok()?;
        let mut spans = Vec::new();
        collect(&tree, text, &mut spans);

        let mut looked = HashMap::new();
        let mut budget = MAX_CANDIDATES;
        let mut find = |name: &str| -> Option<(String, bool)> {
            if let Some(found) = looked.get(name) {
                return Clone::clone(found);
            }
            budget = budget.checked_sub(1)?;
            let found = self.find(Path::new(name)).or_else(|| {
                let found = self.find(Path::new(without_line(name)?))?;
                (!found.1).then_some(found)
            });
            looked.insert(name.to_string(), found.clone());
            found
        };

        // Folders first: a bare name may come before the folder it is in.
        let mut folders: Vec<String> = Vec::new();
        for span in &spans {
            for name in &span.names {
                if (span.code || name.contains('/'))
                    && folders.len() < MAX_FOLDERS
                    && let Some((rel, true)) = find(name)
                    && !rel.is_empty()
                    && !folders.contains(&rel)
                {
                    folders.push(rel);
                    break;
                }
            }
        }
        let root = self.root.as_ref()?;
        let mut links = Vec::new();
        for span in &spans {
            let file = span.names.iter().find_map(|name| {
                // Ordinary words are not looked up.
                if !span.code && !path_like(name) {
                    return None;
                }
                if let Some(found) = find(name) {
                    return (!found.1).then_some(found.0);
                }
                if name.contains('/') || !path_like(name) {
                    return None;
                }
                folders.iter().find_map(|folder| {
                    let inside = root.join(folder).join(name);
                    match find(inside.to_str()?)? {
                        (rel, false) => Some(rel),
                        _ => None,
                    }
                })
            });
            if let Some(rel) = file {
                links.push((span, rel));
            }
        }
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

/// The words and code spans of a document, outside code blocks, links, pictures and HTML.
fn collect(node: &Node, source: &str, spans: &mut Vec<Span>) {
    match node {
        Node::Link(_)
        | Node::LinkReference(_)
        | Node::Definition(_)
        | Node::Image(_)
        | Node::ImageReference(_) => {}
        Node::InlineCode(code) => {
            if let Some(position) = &code.position {
                let name = code.value.trim();
                if plausible(name) {
                    spans.push(Span {
                        start: position.start.offset,
                        end: position.end.offset,
                        names: vec![name.to_string()],
                        code: true,
                    });
                }
            }
        }
        Node::Text(text) => {
            if let Some(position) = &text.position {
                words(source, position.start.offset, position.end.offset, spans);
            }
        }
        _ => {
            for child in node.children().into_iter().flatten() {
                collect(child, source, spans);
            }
        }
    }
}

/// The words of `source[start..end]`, without the punctuation around them.
fn words(source: &str, start: usize, end: usize, spans: &mut Vec<Span>) {
    const BEFORE: &[char] = &['(', '[', '{', '<', '"', '\'', '“', '„', '‘', '«'];
    const AFTER: &[char] = &[
        ')', ']', '}', '>', '"', '\'', '”', '“', '’', '»', ',', ';', ':', '.', '!', '?', '…',
    ];
    let Some(slice) = source.get(start..end) else {
        return;
    };
    for word in slice.split_whitespace() {
        let trimmed = word.trim_start_matches(BEFORE).trim_end_matches(AFTER);
        if trimmed.is_empty() {
            continue;
        }
        let offset = start + (trimmed.as_ptr() as usize - slice.as_ptr() as usize);
        let name = unescape(trimmed);
        if plausible(&name) {
            spans.push(Span {
                start: offset,
                end: offset + trimmed.len(),
                names: vec![name],
                code: false,
            });
        }
    }
}

/// Not a pattern, a web address or something too long.
fn plausible(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_PATH
        && !name.contains(['*', '?', '\n', '\0'])
        && !name.contains("://")
        && !name.chars().all(|c| matches!(c, '.' | '/'))
}

/// Whether a word looks like a path: it has a folder or an extension.
fn path_like(name: &str) -> bool {
    if name.contains('/') {
        return true;
    }
    let name = without_line(name).unwrap_or(name);
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        (1..=12).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric())
    })
}

/// `path` of `path:12` or `path:12:5`.
fn without_line(name: &str) -> Option<&str> {
    let strip = |s: &str| -> Option<usize> {
        let (path, line) = s.rsplit_once(':')?;
        (!path.is_empty() && !line.is_empty() && line.chars().all(|c| c.is_ascii_digit()))
            .then_some(path.len())
    };
    let once = &name[..strip(name)?];
    Some(strip(once).map_or(once, |len| &once[..len]))
}

/// A word of the source without its backslash escapes.
fn unescape(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    let mut chars = word.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek().is_some_and(char::is_ascii_punctuation) {
            continue;
        }
        out.push(c);
    }
    out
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

fn decode(url: &str) -> String {
    let bytes = url.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = (bytes[at] == b'%')
            .then(|| url.get(at + 1..at + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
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
