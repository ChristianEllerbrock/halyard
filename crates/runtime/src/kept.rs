//! Copies of the pictures a task's report names and git does not have, so that they are
//! still there once the worktree is gone. Each task has a folder next to the database,
//! `kept/<task id>/`, mirroring the paths in its worktree.
//!
//! The report comes from an AI that may have read foreign web pages: only pictures (by their
//! first bytes) that lie inside the worktree, with symlinks and `..` resolved, are copied,
//! and only a path that stays inside the task's folder is opened.

use crate::mentions;
use anyhow::{Context, Result};
use orch_core::model::TaskId;
use orch_git::Repo;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const MB: u64 = 1024 * 1024;
/// Names looked up on disk per report, and files read per folder for a pattern, at most.
const MAX_LOOKUPS: usize = 1000;
const MAX_LISTED: usize = 5000;
/// What Halyard's own files in a task's folder start with; no picture is kept under it.
const OWN: &str = ".halyard-";
/// The pictures that were not kept, and why.
const LEFT_OUT: &str = ".halyard-left-out.json";

#[derive(Debug, Clone, Copy)]
struct Limits {
    picture: u64,
    /// Of all of a task's copies together, over all its runs.
    task: u64,
    files: usize,
}

const LIMITS: Limits = Limits {
    picture: 30 * MB,
    task: 100 * MB,
    files: 200,
};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
enum Why {
    TaskBytes,
    TaskFiles,
    Picture,
}

/// Whether a file that starts like this is a PNG, JPEG, GIF or WebP picture.
fn is_picture(start: &[u8]) -> bool {
    start.starts_with(b"\x89PNG\r\n\x1a\n")
        || start.starts_with(&[0xff, 0xd8, 0xff])
        || start.starts_with(b"GIF87a")
        || start.starts_with(b"GIF89a")
        || (start.starts_with(b"RIFF") && start.get(8..12) == Some(b"WEBP"))
}

/// The first bytes of a regular file.
fn start_of(path: &Path) -> Option<Vec<u8>> {
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut start = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(12)
        .read_to_end(&mut start)
        .ok()?;
    Some(start)
}

/// The path of `abs` inside `root` (which is resolved), and whether it is a folder.
fn inside(root: &Path, abs: &Path) -> Option<(String, bool)> {
    let real = abs.canonicalize().ok()?;
    let rel = real.strip_prefix(root).ok()?.to_str()?;
    let meta = fs::metadata(&real).ok()?;
    (meta.is_file() || meta.is_dir()).then(|| (rel.to_string(), meta.is_dir()))
}

/// The files of the worktree that `text` names, relative to it, in the order named.
fn named(worktree: &Path, text: &str) -> Result<Vec<String>> {
    let root = worktree.canonicalize().context("no worktree")?;
    let find = |name: &Path| inside(&root, &root.join(name));
    // The worktree may be named through a symlink: `root.join` keeps an absolute name, and
    // resolving it then leads into `root`.
    let spans = mentions::mentions(text);
    let found = mentions::resolve(&spans, &root, MAX_LOOKUPS, find);
    let mut files: Vec<String> = found.files.into_iter().map(|(_, rel)| rel).collect();

    for url in mentions::link_urls(text).into_iter().take(MAX_LOOKUPS) {
        let path = url.strip_prefix("file://").unwrap_or(&url);
        if let Some((rel, false)) =
            find(Path::new(path)).or_else(|| find(Path::new(&mentions::decode(path))))
        {
            files.push(rel);
        }
    }

    // A pattern counts in the folders named, and in the worktree itself.
    let folders: Vec<&str> = std::iter::once("")
        .chain(found.folders.iter().map(String::as_str))
        .collect();
    for pattern in mentions::patterns(text).iter().take(50) {
        let (folder, name) = match pattern.rsplit_once('/') {
            Some((folder, name)) => (folder, name),
            None => ("", pattern.as_str()),
        };
        if folder.contains('*') {
            continue;
        }
        for named in &folders {
            let Some((rel, true)) = find(&Path::new(named).join(folder)) else {
                continue;
            };
            let Ok(entries) = fs::read_dir(root.join(&rel)) else {
                continue;
            };
            let mut fitting: Vec<String> = entries
                .take(MAX_LISTED)
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .filter(|file| mentions::matches(name, file))
                .collect();
            fitting.sort();
            files.extend(fitting.iter().filter_map(|file| {
                match find(&Path::new(&rel).join(file))? {
                    (rel, false) => Some(rel),
                    _ => None,
                }
            }));
        }
    }

    let mut seen = HashSet::new();
    files.retain(|rel| {
        !Path::new(rel)
            .components()
            .any(|c| c.as_os_str().to_string_lossy().starts_with(OWN))
            && seen.insert(rel.clone())
    });
    Ok(files)
}

/// Keep copies in `into` of the pictures `text` names that the branch's commit does not
/// hold. A picture that cannot be copied is logged and skipped.
pub(crate) fn keep(worktree: &Path, into: &Path, text: &str) -> Result<()> {
    keep_within(worktree, into, text, LIMITS)
}

fn keep_within(worktree: &Path, into: &Path, text: &str, limits: Limits) -> Result<()> {
    let mut pictures = named(worktree, text)?;
    pictures.retain(|rel| start_of(&worktree.join(rel)).is_some_and(|s| is_picture(&s)));
    if pictures.is_empty() {
        return Ok(());
    }
    let committed = Repo::open(worktree)?.committed(worktree, &pictures)?;
    pictures.retain(|rel| !committed.contains(rel));
    if pictures.is_empty() {
        return Ok(());
    }

    private_dir(into)?;
    let (mut bytes, mut files) = used(into);
    let mut left = left_out(into);
    for rel in pictures {
        let (from, to) = (worktree.join(&rel), into.join(&rel));
        let Ok(size) = fs::metadata(&from).map(|m| m.len()) else {
            continue;
        };
        // A later run's picture takes the place of the earlier one.
        let old = fs::symlink_metadata(&to).ok().filter(|m| m.is_file());
        let others = bytes - old.as_ref().map_or(0, |m| m.len());
        let why = if size > limits.picture {
            Some(Why::Picture)
        } else if old.is_none() && files >= limits.files {
            Some(Why::TaskFiles)
        } else if others + size > limits.task {
            Some(Why::TaskBytes)
        } else {
            None
        };
        if let Some(why) = why {
            left.insert(rel, why);
            continue;
        }
        match copy(&from, &to, size) {
            Ok(()) => {
                bytes = others + size;
                files += usize::from(old.is_none());
                left.remove(&rel);
            }
            Err(e) => tracing::warn!("keeping {} failed: {e:#}", from.display()),
        }
    }
    let note = into.join(LEFT_OUT);
    if left.is_empty() {
        let _ = fs::remove_file(note);
    } else {
        write(&note, &serde_json::to_vec(&left)?)?;
    }
    Ok(())
}

/// Copy the picture `from`, which was `size` bytes when it was measured.
fn copy(from: &Path, to: &Path, size: u64) -> Result<()> {
    let mut data = Vec::new();
    fs::File::open(from)?
        .take(size + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 != size || !is_picture(&data) {
        anyhow::bail!("the file changed while it was copied");
    }
    private_dir(to.parent().context("no folder")?)?;
    write(to, &data)
}

/// Write through a temporary file, so that no half file is ever seen.
fn write(to: &Path, data: &[u8]) -> Result<()> {
    let tmp = to.with_file_name(format!("{OWN}tmp-{}", uuid::Uuid::new_v4()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options
        .open(&tmp)
        .and_then(|mut file| file.write_all(data))
        .and_then(|()| fs::rename(&tmp, to));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(written?)
}

fn private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    Ok(builder.create(dir)?)
}

/// Bytes and number of the pictures already kept in `dir`.
fn used(dir: &Path) -> (u64, usize) {
    let (mut bytes, mut files) = (0, 0);
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if entry.file_name().to_string_lossy().starts_with(OWN) {
            continue;
        }
        if meta.is_dir() {
            let (b, f) = used(&entry.path());
            bytes += b;
            files += f;
        } else if meta.is_file() {
            bytes += meta.len();
            files += 1;
        }
    }
    (bytes, files)
}

fn left_out(dir: &Path) -> BTreeMap<String, Why> {
    fs::read(dir.join(LEFT_OUT))
        .ok()
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default()
}

/// The line that says which of a task's pictures were not kept, if any. Reads the disk.
pub fn note(dir: &Path) -> Option<String> {
    let left = left_out(dir);
    let reasons: Vec<(usize, String)> = [
        (
            Why::TaskBytes,
            format!("over {} MB per task", LIMITS.task / MB),
        ),
        (
            Why::TaskFiles,
            format!("over {} files per task", LIMITS.files),
        ),
        (Why::Picture, format!("over {} MB", LIMITS.picture / MB)),
    ]
    .into_iter()
    .map(|(why, text)| (left.values().filter(|w| **w == why).count(), text))
    .filter(|(count, _)| *count > 0)
    .collect();
    let why = match reasons.as_slice() {
        [] => return None,
        [(_, only)] => only.clone(),
        several => several
            .iter()
            .map(|(count, text)| format!("{count} {text}"))
            .collect::<Vec<_>>()
            .join(", "),
    };
    Some(match left.len() {
        1 => format!("1 picture was not kept: {why}"),
        n => format!("{n} pictures were not kept: {why}"),
    })
}

/// What `rel` names in a task's folder `dir`: its path there with symlinks and `..` resolved,
/// and whether it is a folder. `None` if that leads out of the folder.
pub fn find(dir: &Path, rel: &str) -> Option<(String, bool)> {
    let root = dir.canonicalize().ok()?;
    let (rel, is_dir) = inside(&root, &root.join(rel))?;
    let own = Path::new(&rel)
        .components()
        .any(|c| c.as_os_str().to_string_lossy().starts_with(OWN));
    (!own).then_some((rel, is_dir))
}

/// The kept file `rel` names in a task's folder `dir`, if it lies inside it.
pub fn resolve(dir: &Path, rel: &str) -> Option<PathBuf> {
    match find(dir, rel)? {
        (rel, false) => dir.canonicalize().ok().map(|root| root.join(rel)),
        _ => None,
    }
}

/// Whether `path` is a folder itself, not a link to one.
fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// Delete a task's copies.
pub(crate) fn remove(base: &Path, task: TaskId) {
    let dir = base.join(task.to_string());
    if is_real_dir(base)
        && is_real_dir(&dir)
        && let Err(e) = fs::remove_dir_all(&dir)
    {
        tracing::warn!("removing {} failed: {e}", dir.display());
    }
}

/// Delete the folders of tasks that are gone. Only folders named like a task id are touched,
/// and only when `gone` is sure.
pub(crate) fn sweep(base: &Path, gone: impl Fn(TaskId) -> bool) {
    if !is_real_dir(base) {
        return;
    }
    for entry in fs::read_dir(base).into_iter().flatten().flatten() {
        let Some(task) = entry.file_name().to_str().and_then(|name| {
            name.parse::<TaskId>()
                .ok()
                .filter(|t| t.to_string() == name)
        }) else {
            continue;
        };
        if gone(task) {
            remove(base, task);
        }
    }
}

#[cfg(test)]
mod tests;
