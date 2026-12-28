//! The paths an agent names in its text. Without UI: the app turns them into links
//! (`file_links`), and the pictures among them are kept (`kept`).

use markdown::mdast::Node;
use std::collections::HashMap;
use std::path::Path;

const MAX_FOLDERS: usize = 10;
/// Longer than this is no path.
const MAX_PATH: usize = 1024;

/// Punctuation around a word that is not part of the path.
const BEFORE: &[char] = &['(', '[', '{', '<', '"', '\'', '“', '„', '‘', '«'];
const AFTER: &[char] = &[
    ')', ']', '}', '>', '"', '\'', '”', '“', '’', '»', ',', ';', ':', '.', '!', '?', '…',
];

/// A piece of the Markdown source that may name a file.
#[derive(Debug)]
pub struct Mention {
    pub start: usize,
    pub end: usize,
    /// The path as meant.
    pub name: String,
    /// An inline code span.
    pub code: bool,
}

fn tree(text: &str) -> Option<Node> {
    markdown::to_mdast(text, &markdown::ParseOptions::gfm()).ok()
}

/// The words and code spans of a text that may be paths, outside code blocks, links,
/// pictures and HTML.
pub fn mentions(text: &str) -> Vec<Mention> {
    let mut found = Vec::new();
    if let Some(tree) = tree(text) {
        collect(&tree, text, &mut found);
    }
    found
}

/// What the Markdown links and pictures of a text point at.
pub fn link_urls(text: &str) -> Vec<String> {
    fn walk(node: &Node, urls: &mut Vec<String>) {
        match node {
            Node::Link(link) => urls.push(link.url.clone()),
            Node::Image(image) => urls.push(image.url.clone()),
            Node::Definition(definition) => urls.push(definition.url.clone()),
            _ => {}
        }
        for child in node.children().into_iter().flatten() {
            walk(child, urls);
        }
    }
    let mut urls = Vec::new();
    if let Some(tree) = tree(text) {
        walk(&tree, &mut urls);
    }
    urls
}

/// The file names with `*` in a text, such as `close-*` or `shots/cockpit-*.png`, outside
/// code blocks. Read from the source: Markdown takes two stars for emphasis.
pub fn patterns(text: &str) -> Vec<String> {
    fn blocks(node: &Node, skip: &mut Vec<(usize, usize)>) {
        if let Node::Code(code) = node
            && let Some(position) = &code.position
        {
            skip.push((position.start.offset, position.end.offset));
        }
        for child in node.children().into_iter().flatten() {
            blocks(child, skip);
        }
    }
    let mut skip = Vec::new();
    if let Some(tree) = tree(text) {
        blocks(&tree, &mut skip);
    }
    let mut prose = String::new();
    let mut at = 0;
    for (start, end) in skip {
        prose.push_str(text.get(at..start).unwrap_or_default());
        prose.push('\n');
        at = end;
    }
    prose.push_str(text.get(at..).unwrap_or_default());

    let mut patterns: Vec<String> = Vec::new();
    for word in prose.split(|c: char| c.is_whitespace() || c == ',') {
        let mut word = word
            .trim_start_matches(|c| c == '`' || BEFORE.contains(&c))
            .trim_end_matches(|c| c == '`' || AFTER.contains(&c));
        // Bold.
        if let Some(inner) = word.strip_prefix("**") {
            word = inner.strip_suffix("**").unwrap_or(inner);
        }
        let word = unescape(word.trim_end_matches(|c| c == '`' || AFTER.contains(&c)));
        if !word.contains('*') || word.len() > MAX_PATH || word.contains("://") {
            continue;
        }
        let (folder, name) = word.rsplit_once('/').unwrap_or(("", &word));
        // A lone star, or one around a word, says too little.
        let telling = name.contains(['-', '_', '.']) || (name == "*" && !folder.is_empty());
        if telling && !patterns.contains(&word) {
            patterns.push(word);
        }
    }
    patterns
}

/// Whether `name` fits `pattern`, in which `*` stands for any characters.
pub fn matches(pattern: &str, name: &str) -> bool {
    let (pattern, name) = (pattern.as_bytes(), name.as_bytes());
    let (mut p, mut n) = (0, 0);
    // The last star and how far it reaches.
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if pattern.get(p) == Some(&b'*') {
            star = Some((p, n));
            p += 1;
        } else if pattern.get(p) == Some(&name[n]) {
            p += 1;
            n += 1;
        } else if let Some((at, reach)) = star {
            star = Some((at, reach + 1));
            p = at + 1;
            n = reach + 1;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == b'*')
}

/// What [`resolve`] found.
pub struct Named {
    /// The files, by the index of the mention naming them.
    pub files: Vec<(usize, String)>,
    /// The folders named, which lend their names to bare file names.
    pub folders: Vec<String>,
}

/// The files and folders the mentions name. `find` says whether a path exists (with `true`
/// for a folder) and returns it relative to `root`; `budget` caps the names looked up.
pub fn resolve(
    mentions: &[Mention],
    root: &Path,
    mut budget: usize,
    find: impl Fn(&Path) -> Option<(String, bool)>,
) -> Named {
    let mut looked = HashMap::new();
    let mut find = |name: &str| -> Option<(String, bool)> {
        if let Some(found) = looked.get(name) {
            return Clone::clone(found);
        }
        budget = budget.checked_sub(1)?;
        let found = find(Path::new(name)).or_else(|| {
            let found = find(Path::new(without_line(name)?))?;
            (!found.1).then_some(found)
        });
        looked.insert(name.to_string(), found.clone());
        found
    };

    // Folders first: a bare name may come before the folder it is in.
    let mut folders: Vec<String> = Vec::new();
    for mention in mentions {
        let name = &mention.name;
        if (mention.code || name.contains('/'))
            && folders.len() < MAX_FOLDERS
            && let Some((rel, true)) = find(name)
            && !rel.is_empty()
            && !folders.contains(&rel)
        {
            folders.push(rel);
        }
    }
    let mut files = Vec::new();
    for (ix, mention) in mentions.iter().enumerate() {
        let name = &mention.name;
        // Ordinary words are not looked up.
        if !mention.code && !path_like(name) {
            continue;
        }
        let file = match find(name) {
            Some(found) => (!found.1).then_some(found.0),
            None if name.contains('/') || !path_like(name) => None,
            None => folders.iter().find_map(|folder| {
                let inside = root.join(folder).join(name);
                match find(inside.to_str()?)? {
                    (rel, false) => Some(rel),
                    _ => None,
                }
            }),
        };
        if let Some(rel) = file {
            files.push((ix, rel));
        }
    }
    Named { files, folders }
}

fn collect(node: &Node, source: &str, found: &mut Vec<Mention>) {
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
                    found.push(Mention {
                        start: position.start.offset,
                        end: position.end.offset,
                        name: name.to_string(),
                        code: true,
                    });
                }
            }
        }
        Node::Text(text) => {
            if let Some(position) = &text.position {
                words(source, position.start.offset, position.end.offset, found);
            }
        }
        _ => {
            for child in node.children().into_iter().flatten() {
                collect(child, source, found);
            }
        }
    }
}

/// The words of `source[start..end]`, without the punctuation around them.
fn words(source: &str, start: usize, end: usize, found: &mut Vec<Mention>) {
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
            found.push(Mention {
                start: offset,
                end: offset + trimmed.len(),
                name,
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
pub fn without_line(name: &str) -> Option<&str> {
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

/// A link's target without its percent encoding.
pub fn decode(url: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_are_read_from_the_source() {
        assert_eq!(
            patterns("The rest: the other close-* and cockpit-* pictures"),
            ["close-*", "cockpit-*"]
        );
        assert_eq!(
            patterns("(`shots/cockpit-*.png`), **bold**, *word*, * item\n\n```\na-*.png\n```"),
            ["shots/cockpit-*.png"]
        );
        assert_eq!(patterns("All of Logs/* and *.png."), ["Logs/*", "*.png"]);
    }

    #[test]
    fn stars_match_any_characters() {
        assert!(matches("close-*", "close-nose.png"));
        assert!(matches("*-*.png", "a-b.png"));
        assert!(matches("a*a*b", "aaab"));
        assert!(!matches("close-*.png", "close-nose.jpg"));
        assert!(!matches("close-*", "enclose-a"));
    }
}
