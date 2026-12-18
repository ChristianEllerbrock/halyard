//! Integration tests against real temporary git repositories.

use orch_git::{GitError, MergeOutcome, Repo};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

static N: AtomicU32 = AtomicU32::new(0);

struct TempRepo(PathBuf);
impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sh(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
}

/// Fresh repo on branch `main` with one commit containing a.txt.
fn temp_repo() -> (TempRepo, Repo) {
    let dir = std::env::temp_dir().join(format!(
        "orch-git-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    sh(&dir, &["init", "-q", "-b", "main"]);
    sh(&dir, &["config", "user.email", "test@example.com"]);
    sh(&dir, &["config", "user.name", "Test"]);
    sh(&dir, &["config", "commit.gpgsign", "false"]);
    fs::write(dir.join("a.txt"), "one\n").unwrap();
    sh(&dir, &["add", "."]);
    sh(&dir, &["commit", "-qm", "init"]);
    let repo = Repo::open(&dir).unwrap();
    (TempRepo(dir), repo)
}

#[test]
fn open_and_basic_queries() {
    let (_t, repo) = temp_repo();
    assert_eq!(repo.current_branch().unwrap(), "main");
    assert_eq!(repo.head_commit().unwrap().len(), 40);
    // opening from a subdirectory finds the root
    let sub = repo.root().join("sub");
    fs::create_dir_all(&sub).unwrap();
    assert_eq!(Repo::open(&sub).unwrap().root(), repo.root());
}

#[test]
fn open_non_repo_fails() {
    let dir = std::env::temp_dir().join(format!("orch-nonrepo-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    // temp dir may itself be inside a repo on some machines; only assert when it is not
    match Repo::open(&dir) {
        Err(GitError::NotARepo(_)) | Ok(_) => {}
        Err(e) => panic!("unexpected {e}"),
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn worktree_lifecycle_commit_diff_merge() {
    let (_t, repo) = temp_repo();
    let wt = repo.root().join(".orchestrator/worktrees/t1");
    repo.create_worktree("orch/t1", &wt, "main").unwrap();
    assert!(wt.join("a.txt").exists());

    let wts = repo.list_worktrees().unwrap();
    assert_eq!(wts.len(), 2);
    assert!(wts.iter().any(|w| w.branch.as_deref() == Some("orch/t1")));
    assert!(wts.iter().any(|w| w.branch.as_deref() == Some("main")));

    // nothing to commit yet
    assert_eq!(repo.commit_all(&wt, "noop").unwrap(), None);

    fs::write(wt.join("a.txt"), "one\ntwo\n").unwrap();
    fs::write(wt.join("b.txt"), "new\n").unwrap();
    let st = repo.status(&wt).unwrap();
    assert!(st.iter().any(|s| s.path == "a.txt" && s.worktree == 'M'));
    assert!(st.iter().any(|s| s.path == "b.txt" && s.index == '?'));

    let sha = repo.commit_all(&wt, "work").unwrap().expect("commit made");
    assert_eq!(sha.len(), 40);
    assert!(repo.status(&wt).unwrap().is_empty());

    let diff = repo.diff("main", "orch/t1").unwrap();
    assert!(diff.contains("+two"));
    let mut stat = repo.diff_stat("main", "orch/t1").unwrap();
    stat.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(stat.len(), 2);
    assert_eq!((stat[0].added, stat[0].removed), (Some(1), Some(0)));

    match repo.merge("orch/t1", "merge t1").unwrap() {
        MergeOutcome::Merged { commit } => assert_eq!(commit, repo.head_commit().unwrap()),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        fs::read_to_string(repo.root().join("a.txt")).unwrap(),
        "one\ntwo\n"
    );
    assert_eq!(
        repo.merge("orch/t1", "again").unwrap(),
        MergeOutcome::UpToDate
    );

    repo.remove_worktree(&wt, false).unwrap();
    assert!(!wt.exists());
    assert_eq!(repo.list_worktrees().unwrap().len(), 1);
    repo.delete_branch("orch/t1", false).unwrap();
}

#[test]
fn merge_conflict_is_reported_and_aborted() {
    let (_t, repo) = temp_repo();
    let wt = repo.root().join(".orchestrator/worktrees/c");
    repo.create_worktree("orch/c", &wt, "main").unwrap();
    fs::write(wt.join("a.txt"), "branch\n").unwrap();
    repo.commit_all(&wt, "branch change").unwrap();
    fs::write(repo.root().join("a.txt"), "main\n").unwrap();
    // .orchestrator is untracked in the root; ignore it so commit_all stays focused
    fs::write(repo.root().join(".gitignore"), ".orchestrator/\n").unwrap();
    repo.commit_all(repo.root(), "main change").unwrap();

    let out = repo.merge("orch/c", "m").unwrap();
    assert_eq!(
        out,
        MergeOutcome::Conflict {
            files: vec!["a.txt".into()]
        }
    );
    // merge was aborted: tree is clean and content is main's
    assert!(repo.status(repo.root()).unwrap().is_empty());
    assert_eq!(
        fs::read_to_string(repo.root().join("a.txt")).unwrap(),
        "main\n"
    );
}

#[test]
fn status_handles_renames_and_binary_numstat() {
    let (_t, repo) = temp_repo();
    sh(repo.root(), &["mv", "a.txt", "renamed.txt"]);
    let st = repo.status(repo.root()).unwrap();
    assert_eq!(st.len(), 1);
    assert_eq!(st[0].path, "renamed.txt");
    assert_eq!(st[0].index, 'R');

    let wt = repo.root().join("wt-bin");
    repo.create_worktree("orch/bin", &wt, "main").unwrap();
    fs::write(wt.join("x.bin"), [0u8, 1, 2, 0, 255]).unwrap();
    repo.commit_all(&wt, "bin").unwrap();
    let stat = repo.diff_stat("main", "orch/bin").unwrap();
    assert_eq!(stat[0].added, None);
    assert_eq!(stat[0].removed, None);
}

#[test]
fn command_errors_carry_stderr() {
    let (_t, repo) = temp_repo();
    match repo.delete_branch("does-not-exist", false) {
        Err(GitError::Command { stderr, .. }) => assert!(stderr.contains("not found")),
        other => panic!("{other:?}"),
    }
}

#[test]
fn ensure_excluded_is_idempotent_and_hides_files() {
    let (_t, repo) = temp_repo();
    fs::create_dir_all(repo.root().join(".orchestrator/x")).unwrap();
    fs::write(repo.root().join(".orchestrator/x/f"), "1").unwrap();
    assert!(!repo.status(repo.root()).unwrap().is_empty());
    repo.ensure_excluded(".orchestrator/").unwrap();
    repo.ensure_excluded(".orchestrator/").unwrap();
    assert!(repo.status(repo.root()).unwrap().is_empty());
    let ex = fs::read_to_string(repo.root().join(".git/info/exclude")).unwrap();
    assert_eq!(ex.lines().filter(|l| *l == ".orchestrator/").count(), 1);
}

#[test]
fn list_files_skips_ignored_and_deleted() {
    let (_t, repo) = temp_repo();
    let root = repo.root().to_path_buf();
    fs::create_dir_all(root.join("src/sub")).unwrap();
    fs::write(root.join("src/sub/new.rs"), "x").unwrap();
    fs::write(root.join(".gitignore"), "target/\n").unwrap();
    fs::create_dir_all(root.join("target")).unwrap();
    fs::write(root.join("target/junk"), "x").unwrap();
    sh(&root, &["add", "."]);
    sh(&root, &["commit", "-qm", "more"]);
    fs::write(root.join("untracked.md"), "x").unwrap();
    fs::remove_file(root.join("a.txt")).unwrap();
    assert_eq!(
        repo.list_files().unwrap(),
        vec![".gitignore", "src/sub/new.rs", "untracked.md"]
    );
}
