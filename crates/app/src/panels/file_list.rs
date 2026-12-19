//! What the Inspector's file list shows, without drawing it: which files (only the changed
//! ones, or all of a commit's files), the filter, the sort order, and the folder tree with
//! each folder's change counts (as GitKraken shows them).

use orch_git::FileChange;
use std::collections::{BTreeMap, HashMap, HashSet};

/// How many files of each kind of change.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub modified: usize,
    pub added: usize,
    pub deleted: usize,
    pub renamed: usize,
}

impl Counts {
    pub fn add(&mut self, status: char) {
        match status {
            'A' | '?' | 'C' => self.added += 1,
            'D' => self.deleted += 1,
            'R' => self.renamed += 1,
            _ => self.modified += 1,
        }
    }

    pub fn of(files: &[FileChange]) -> Self {
        let mut c = Self::default();
        for f in files {
            c.add(f.status);
        }
        c
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn merge(&mut self, o: Counts) {
        self.modified += o.modified;
        self.added += o.added;
        self.deleted += o.deleted;
        self.renamed += o.renamed;
    }
}

/// One row's file: its path and, when it changed, its index in the changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub change: Option<usize>,
}

/// The files to list: the changes, or with `all` every file of the commit plus the deleted
/// ones; only those whose path contains `filter` (any case).
pub fn entries(files: &[FileChange], all: Option<&[String]>, filter: &str) -> Vec<Entry> {
    let changed: HashMap<&str, usize> = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.path.as_str(), i))
        .collect();
    let mut list: Vec<Entry> = match all {
        Some(all) => {
            let mut seen = HashSet::new();
            let mut v: Vec<Entry> = all
                .iter()
                .map(|p| {
                    seen.insert(p.as_str());
                    Entry {
                        path: p.clone(),
                        change: changed.get(p.as_str()).copied(),
                    }
                })
                .collect();
            // Deleted files are no longer in the tree.
            v.extend(
                files
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| !seen.contains(f.path.as_str()))
                    .map(|(i, f)| Entry {
                        path: f.path.clone(),
                        change: Some(i),
                    }),
            );
            v
        }
        None => files
            .iter()
            .enumerate()
            .map(|(i, f)| Entry {
                path: f.path.clone(),
                change: Some(i),
            })
            .collect(),
    };
    let filter = filter.trim().to_lowercase();
    if !filter.is_empty() {
        list.retain(|e| e.path.to_lowercase().contains(&filter));
    }
    list
}

/// Entries in path order (folder by folder), A→Z or Z→A.
pub fn path_order(entries: &[Entry], desc: bool) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..entries.len()).collect();
    idx.sort_by(|&a, &b| {
        let o = entries[a]
            .path
            .to_lowercase()
            .split('/')
            .cmp(entries[b].path.to_lowercase().split('/'));
        if desc { o.reverse() } else { o }
    });
    idx
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Folder {
        /// Full path, the key for its open state.
        path: String,
        name: String,
        depth: usize,
        open: bool,
        /// Changes below it; empty for an unchanged folder.
        counts: Counts,
    },
    File {
        /// Index into the entries.
        entry: usize,
        depth: usize,
    },
}

#[derive(Default)]
struct Dir {
    dirs: BTreeMap<String, Dir>,
    files: Vec<(String, usize)>,
    counts: Counts,
}

/// The entries as a folder tree: folders first, then files, each A→Z or Z→A. A closed
/// folder's contents are left out.
pub fn tree_rows(
    entries: &[Entry],
    files: &[FileChange],
    desc: bool,
    is_open: impl Fn(&str) -> bool,
) -> Vec<Row> {
    let mut root = Dir::default();
    for (i, e) in entries.iter().enumerate() {
        let parts: Vec<&str> = e.path.split('/').collect();
        let (name, dirs) = parts.split_last().expect("split gives one part");
        let mut counts = Counts::default();
        if let Some(c) = e.change {
            counts.add(files[c].status);
        }
        let mut d = &mut root;
        d.counts.merge(counts);
        for part in dirs {
            d = d.dirs.entry((*part).to_string()).or_default();
            d.counts.merge(counts);
        }
        d.files.push(((*name).to_string(), i));
    }
    let mut rows = Vec::new();
    flatten(&root, "", 0, desc, &is_open, &mut rows);
    rows
}

fn flatten(
    dir: &Dir,
    prefix: &str,
    depth: usize,
    desc: bool,
    is_open: &impl Fn(&str) -> bool,
    rows: &mut Vec<Row>,
) {
    let mut dirs: Vec<(&String, &Dir)> = dir.dirs.iter().collect();
    dirs.sort_by(|a, b| {
        let o = a.0.to_lowercase().cmp(&b.0.to_lowercase());
        if desc { o.reverse() } else { o }
    });
    for (name, sub) in dirs {
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let open = is_open(&path);
        rows.push(Row::Folder {
            path: path.clone(),
            name: name.clone(),
            depth,
            open,
            counts: sub.counts,
        });
        if open {
            flatten(sub, &path, depth + 1, desc, is_open, rows);
        }
    }
    let mut files: Vec<&(String, usize)> = dir.files.iter().collect();
    files.sort_by(|a, b| {
        let o = a.0.to_lowercase().cmp(&b.0.to_lowercase());
        if desc { o.reverse() } else { o }
    });
    for (_, entry) in files {
        rows.push(Row::File {
            entry: *entry,
            depth,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fc(path: &str, status: char) -> FileChange {
        FileChange {
            path: path.into(),
            old_path: None,
            status,
            added: Some(1),
            removed: Some(0),
        }
    }

    fn names(rows: &[Row], entries: &[Entry]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                Row::Folder {
                    name, depth, open, ..
                } => format!(
                    "{}{name}/{}",
                    "  ".repeat(*depth),
                    if *open { "" } else { "+" }
                ),
                Row::File { entry, depth } => {
                    let p = &entries[*entry].path;
                    format!("{}{}", "  ".repeat(*depth), p.rsplit('/').next().unwrap())
                }
            })
            .collect()
    }

    #[test]
    fn counts_by_kind() {
        let c = Counts::of(&[
            fc("a", 'M'),
            fc("b", 'A'),
            fc("c", '?'),
            fc("d", 'D'),
            fc("e", 'R'),
        ]);
        assert_eq!((c.modified, c.added, c.deleted, c.renamed), (1, 2, 1, 1));
    }

    #[test]
    fn all_files_mark_changes_and_keep_deleted_ones() {
        let files = [fc("src/a.rs", 'M'), fc("gone.txt", 'D')];
        let all = ["README.md".to_string(), "src/a.rs".to_string()];
        let e = entries(&files, Some(&all), "");
        assert_eq!(
            e,
            vec![
                Entry {
                    path: "README.md".into(),
                    change: None
                },
                Entry {
                    path: "src/a.rs".into(),
                    change: Some(0)
                },
                Entry {
                    path: "gone.txt".into(),
                    change: Some(1)
                },
            ]
        );
        assert_eq!(entries(&files, None, "").len(), 2);
        let f = entries(&files, Some(&all), "SRC");
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].path, "src/a.rs");
    }

    #[test]
    fn path_order_both_ways() {
        let e = entries(&[fc("b/x", 'M'), fc("a", 'M'), fc("B/a", 'M')], None, "");
        let asc: Vec<&str> = path_order(&e, false)
            .iter()
            .map(|&i| e[i].path.as_str())
            .collect();
        assert_eq!(asc, vec!["a", "B/a", "b/x"]);
        let desc: Vec<&str> = path_order(&e, true)
            .iter()
            .map(|&i| e[i].path.as_str())
            .collect();
        assert_eq!(desc, vec!["b/x", "B/a", "a"]);
    }

    #[test]
    fn tree_puts_folders_first_counts_changes_and_hides_closed_folders() {
        let files = [
            fc("crates/app/x.rs", 'M'),
            fc("crates/new.rs", 'A'),
            fc("z.txt", 'M'),
        ];
        let all: Vec<String> = [
            "Cargo.toml",
            "crates/app/x.rs",
            "crates/new.rs",
            "docs/a.md",
            "z.txt",
        ]
        .map(String::from)
        .to_vec();
        let e = entries(&files, Some(&all), "");
        let rows = tree_rows(&e, &files, false, |_| true);
        assert_eq!(
            names(&rows, &e),
            vec![
                "crates/",
                "  app/",
                "    x.rs",
                "  new.rs",
                "docs/",
                "  a.md",
                "Cargo.toml",
                "z.txt"
            ]
        );
        let Row::Folder { counts, .. } = &rows[0] else {
            panic!()
        };
        assert_eq!((counts.modified, counts.added), (1, 1));
        let Row::Folder { counts, .. } = &rows[4] else {
            panic!()
        };
        assert!(counts.is_empty(), "docs/ has no changes");

        let closed = tree_rows(&e, &files, false, |p| p != "crates");
        assert_eq!(
            names(&closed, &e),
            vec!["crates/+", "docs/", "  a.md", "Cargo.toml", "z.txt"]
        );
        let desc = tree_rows(&e, &files, true, |_| false);
        assert_eq!(
            names(&desc, &e),
            vec!["docs/+", "crates/+", "z.txt", "Cargo.toml"]
        );
    }
}
