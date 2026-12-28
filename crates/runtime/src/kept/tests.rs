use super::*;
use std::process::Command;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// A repository that ignores `Logs/`, standing in for a task's worktree, and a folder to
/// keep pictures in.
struct Task {
    _dir: tempfile::TempDir,
    base: PathBuf,
    worktree: PathBuf,
    into: PathBuf,
}

impl Task {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let worktree = base.join("wt");
        fs::create_dir_all(worktree.join("Logs")).unwrap();
        fs::write(worktree.join(".gitignore"), "Logs/\n").unwrap();
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "init",
            ],
        ] {
            let status = Command::new("git")
                .arg("-C")
                .arg(&worktree)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        }
        Self {
            _dir: dir,
            into: base.join("kept/task"),
            base,
            worktree,
        }
    }

    /// A picture of `size` bytes.
    fn picture(&self, path: &str, size: usize) {
        let mut data = PNG.to_vec();
        data.resize(size.max(PNG.len()), 0);
        let path = self.worktree.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn keep(&self, text: &str, limits: Limits) {
        keep_within(&self.worktree, &self.into, text, limits).unwrap();
    }

    fn kept(&self) -> Vec<String> {
        fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                if entry.path().is_dir() {
                    walk(&entry.path(), root, out);
                } else if entry.file_name() != LEFT_OUT {
                    let path = entry.path();
                    let rel = path.strip_prefix(root).unwrap();
                    out.push(rel.display().to_string());
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.into, &self.into, &mut out);
        out.sort();
        out
    }
}

#[test]
fn only_pictures_inside_the_worktree() {
    let t = Task::new();
    t.picture("Logs/a.png", 20);
    t.picture("Logs/b b.webp.bin", 20);
    fs::write(t.worktree.join("Logs/text.png"), "not a picture").unwrap();
    let outside = t.base.join("outside.png");
    fs::write(&outside, PNG).unwrap();
    std::os::unix::fs::symlink(&outside, t.worktree.join("Logs/link.png")).unwrap();
    std::os::unix::fs::symlink(&t.base, t.worktree.join("Logs/up")).unwrap();
    let text = format!(
        "Logs/a.png, `Logs/b b.webp.bin`, Logs/text.png, Logs/link.png, Logs/up/outside.png, \
         ../outside.png, {} and Logs/link*.png in Logs/up/",
        outside.display()
    );
    t.keep(&text, LIMITS);
    // By content, not by name: the second is a PNG.
    assert_eq!(t.kept(), ["Logs/a.png", "Logs/b b.webp.bin"]);
    assert_eq!(note(&t.into), None);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&t.into), 0o700);
        assert_eq!(mode(&t.into.join("Logs")), 0o700);
    }
}

#[test]
fn links_count_and_nothing_named_keeps_nothing() {
    let t = Task::new();
    t.picture("Logs/my shot.png", 20);
    t.keep("Nothing to see", LIMITS);
    assert!(!t.into.exists());
    t.keep("![shot](Logs/my%20shot.png)", LIMITS);
    assert_eq!(t.kept(), ["Logs/my shot.png"]);
}

#[test]
fn limits_count_over_all_runs_and_are_noted() {
    let limits = Limits {
        picture: 100,
        task: 150,
        files: 3,
    };
    let t = Task::new();
    t.picture("Logs/big.png", 101);
    t.picture("Logs/a.png", 90);
    t.picture("Logs/b.png", 70);
    t.keep("Logs/big.png Logs/a.png Logs/b.png", limits);
    assert_eq!(t.kept(), ["Logs/a.png"]);
    assert_eq!(
        note(&t.into).unwrap(),
        "2 pictures were not kept: 1 over 100 MB per task, 1 over 30 MB"
    );

    // A later run: the same path is replaced and counts once, the others stay.
    t.picture("Logs/a.png", 40);
    t.keep("Logs/a.png Logs/b.png", limits);
    assert_eq!(t.kept(), ["Logs/a.png", "Logs/b.png"]);
    assert_eq!(fs::metadata(t.into.join("Logs/a.png")).unwrap().len(), 40);
    assert_eq!(note(&t.into).unwrap(), "1 picture was not kept: over 30 MB");

    t.picture("Logs/c.png", 10);
    t.picture("Logs/d.png", 10);
    t.keep("Logs/c.png Logs/d.png", limits);
    assert_eq!(t.kept(), ["Logs/a.png", "Logs/b.png", "Logs/c.png"]);
    assert_eq!(
        note(&t.into).unwrap(),
        "2 pictures were not kept: 1 over 200 files per task, 1 over 30 MB"
    );
}

#[test]
fn sweeping_touches_only_folders_of_gone_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("kept");
    let (gone, known, linked) = (TaskId::new(), TaskId::new(), TaskId::new());
    let elsewhere = dir.path().join("elsewhere");
    for folder in [
        base.join(gone.to_string()),
        base.join(known.to_string()),
        base.join("notes"),
        base.join(gone.0.simple().to_string()),
        elsewhere.clone(),
    ] {
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("a.png"), PNG).unwrap();
    }
    std::os::unix::fs::symlink(&elsewhere, base.join(linked.to_string())).unwrap();
    // A link inside a folder that goes is not followed either.
    std::os::unix::fs::symlink(&elsewhere, base.join(gone.to_string()).join("out")).unwrap();
    sweep(&base, |task| task != known);
    assert!(!base.join(gone.to_string()).exists());
    for left in [
        known.to_string(),
        "notes".into(),
        gone.0.simple().to_string(),
        linked.to_string(),
    ] {
        assert!(base.join(&left).exists(), "{left}");
    }
    assert!(elsewhere.join("a.png").exists());
}
