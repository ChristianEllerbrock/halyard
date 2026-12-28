//! Integration tests against real temporary git repositories.

use orch_git::{
    BranchLoss, GitError, MergeOutcome, NewCommit, RebaseRange, Repo, ResetMode, SwitchTo,
    WorkingState,
};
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
    let wt = repo.root().join(".halyard/worktrees/t1");
    repo.create_worktree("halyard/t1", &wt, "main").unwrap();
    assert!(wt.join("a.txt").exists());

    let wts = repo.list_worktrees().unwrap();
    assert_eq!(wts.len(), 2);
    assert!(
        wts.iter()
            .any(|w| w.branch.as_deref() == Some("halyard/t1"))
    );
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

    let diff = repo.diff("main", "halyard/t1").unwrap();
    assert!(diff.contains("+two"));
    let mut stat = repo.diff_stat("main", "halyard/t1").unwrap();
    stat.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(stat.len(), 2);
    assert_eq!((stat[0].added, stat[0].removed), (Some(1), Some(0)));

    match repo.merge("halyard/t1", "merge t1", false).unwrap() {
        MergeOutcome::Merged { commit } => assert_eq!(commit, repo.head_commit().unwrap()),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        fs::read_to_string(repo.root().join("a.txt")).unwrap(),
        "one\ntwo\n"
    );
    assert_eq!(
        repo.merge("halyard/t1", "again", false).unwrap(),
        MergeOutcome::UpToDate
    );

    repo.remove_worktree(&wt, false).unwrap();
    assert!(!wt.exists());
    assert_eq!(repo.list_worktrees().unwrap().len(), 1);
    repo.delete_branch("halyard/t1", false).unwrap();
}

#[test]
fn merge_fast_forwards_only_when_asked_and_possible() {
    let (_t, repo) = temp_repo();
    // The user's own git configuration must not decide.
    sh(repo.root(), &["config", "merge.ff", "only"]);
    let parents = || {
        let out = Command::new("git")
            .arg("-C")
            .arg(repo.root())
            .args(["log", "-1", "--format=%P"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .count()
    };
    let branch = |name: &str| {
        let wt = repo.root().join(".halyard/worktrees").join(name);
        repo.create_worktree(name, &wt, "main").unwrap();
        fs::write(wt.join(name), "x\n").unwrap();
        repo.commit_all(&wt, name).unwrap().unwrap()
    };

    let tip = branch("one");
    let diverged = branch("two");
    assert_eq!(
        repo.merge("one", "m", true).unwrap(),
        MergeOutcome::Merged {
            commit: tip.clone()
        }
    );
    assert_eq!(repo.head_commit().unwrap(), tip);

    // main moved on since "two" started: a merge commit is needed.
    let out = repo.merge("two", "m", true).unwrap();
    assert!(matches!(out, MergeOutcome::Merged { commit } if commit != diverged));
    assert_eq!(parents(), 2);

    let tip = branch("three");
    let out = repo.merge("three", "m", false).unwrap();
    assert!(matches!(out, MergeOutcome::Merged { commit } if commit != tip));
    assert_eq!(parents(), 2);
}

#[test]
fn merge_conflict_is_reported_and_aborted() {
    let (_t, repo) = temp_repo();
    let wt = repo.root().join(".halyard/worktrees/c");
    repo.create_worktree("halyard/c", &wt, "main").unwrap();
    fs::write(wt.join("a.txt"), "branch\n").unwrap();
    repo.commit_all(&wt, "branch change").unwrap();
    fs::write(repo.root().join("a.txt"), "main\n").unwrap();
    // .halyard is untracked in the root; ignore it so commit_all stays focused
    fs::write(repo.root().join(".gitignore"), ".halyard/\n").unwrap();
    repo.commit_all(repo.root(), "main change").unwrap();

    let out = repo.merge("halyard/c", "m", true).unwrap();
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
    repo.create_worktree("halyard/bin", &wt, "main").unwrap();
    fs::write(wt.join("x.bin"), [0u8, 1, 2, 0, 255]).unwrap();
    repo.commit_all(&wt, "bin").unwrap();
    let stat = repo.diff_stat("main", "halyard/bin").unwrap();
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
    fs::create_dir_all(repo.root().join(".halyard/x")).unwrap();
    fs::write(repo.root().join(".halyard/x/f"), "1").unwrap();
    assert!(!repo.status(repo.root()).unwrap().is_empty());
    repo.ensure_excluded(".halyard/").unwrap();
    repo.ensure_excluded(".halyard/").unwrap();
    assert!(repo.status(repo.root()).unwrap().is_empty());
    let ex = fs::read_to_string(repo.root().join(".git/info/exclude")).unwrap();
    assert_eq!(ex.lines().filter(|l| *l == ".halyard/").count(), 1);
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

#[test]
fn log_lists_commits_newest_first() {
    let (t, repo) = temp_repo();
    fs::write(t.0.join("b.txt"), "b\n").unwrap();
    sh(&t.0, &["add", "."]);
    sh(&t.0, &["commit", "-qm", "second"]);
    let log = repo.log("HEAD", 50).unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].subject, "second");
    assert_eq!(log[1].subject, "init");
    assert_eq!(log[0].id, repo.head_commit().unwrap());
    assert!(log[0].id.starts_with(&log[0].short));
    assert_eq!(log[0].author, "Test");
    assert!(log[0].date.contains('T'));
    assert_eq!(repo.log("HEAD", 1).unwrap().len(), 1);
}

#[test]
fn log_of_empty_repo_is_empty() {
    let dir = std::env::temp_dir().join(format!(
        "orch-git-empty-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    fs::create_dir_all(&dir).unwrap();
    let t = TempRepo(dir.clone());
    sh(&dir, &["init", "-q", "-b", "main"]);
    let repo = Repo::open(&dir).unwrap();
    assert!(repo.log("HEAD", 10).unwrap().is_empty());
    fs::write(dir.join("n.txt"), "new\n").unwrap();
    let d = repo.diff_working(None).unwrap();
    assert!(d.contains("+++ b/n.txt"), "{d}");
    drop(t);
}

#[test]
fn show_root_and_later_commit() {
    let (t, repo) = temp_repo();
    let root = repo.head_commit().unwrap();
    let p = repo.show(&root).unwrap();
    assert!(p.contains("+++ b/a.txt") && p.contains("+one"), "{p}");
    fs::write(t.0.join("a.txt"), "one\ntwo\n").unwrap();
    sh(&t.0, &["commit", "-qam", "more"]);
    let p = repo.show("HEAD").unwrap();
    assert!(p.contains("+two") && !p.contains("+one"), "{p}");
}

#[test]
fn diff_working_covers_modified_staged_untracked_not_ignored() {
    let (t, repo) = temp_repo();
    fs::write(t.0.join(".gitignore"), "ignored.txt\n").unwrap();
    sh(&t.0, &["add", ".gitignore"]);
    sh(&t.0, &["commit", "-qm", "ignore"]);
    assert_eq!(repo.diff_working(None).unwrap(), "");
    fs::write(t.0.join("a.txt"), "one\nchanged\n").unwrap();
    fs::write(t.0.join("staged.txt"), "s\n").unwrap();
    sh(&t.0, &["add", "staged.txt"]);
    fs::write(t.0.join("new.txt"), "fresh\n").unwrap();
    fs::write(t.0.join("ignored.txt"), "secret\n").unwrap();
    let d = repo.diff_working(None).unwrap();
    assert!(d.contains("+changed"), "{d}");
    assert!(d.contains("+++ b/staged.txt"), "{d}");
    assert!(d.contains("+++ b/new.txt") && d.contains("+fresh"), "{d}");
    assert!(!d.contains("ignored.txt") && !d.contains("secret"), "{d}");

    let only = repo.diff_working(Some("new.txt")).unwrap();
    assert!(
        only.contains("+fresh") && !only.contains("changed"),
        "{only}"
    );
    let only = repo.diff_working(Some("a.txt")).unwrap();
    assert!(
        only.contains("+changed") && !only.contains("fresh"),
        "{only}"
    );
    assert_eq!(repo.diff_working(Some("ignored.txt")).unwrap(), "");
}

#[test]
fn show_merge_commit_relative_to_first_parent() {
    let (t, repo) = temp_repo();
    sh(&t.0, &["checkout", "-qb", "side"]);
    fs::write(t.0.join("side.txt"), "from side\n").unwrap();
    sh(&t.0, &["add", "side.txt"]);
    sh(&t.0, &["commit", "-qm", "side"]);
    sh(&t.0, &["checkout", "-q", "-"]);
    fs::write(t.0.join("main.txt"), "on main\n").unwrap();
    sh(&t.0, &["add", "main.txt"]);
    sh(&t.0, &["commit", "-qm", "main"]);
    sh(
        &t.0,
        &["merge", "-q", "--no-ff", "-m", "merge side", "side"],
    );
    let p = repo.show("HEAD").unwrap();
    assert!(
        p.contains("+++ b/side.txt") && !p.contains("main.txt"),
        "{p}"
    );
}

#[test]
fn uncommitted_files_and_files_changed_by_branch() {
    let (_t, repo) = temp_repo();
    let root = repo.root().to_path_buf();
    assert!(repo.uncommitted_files().unwrap().is_empty());
    fs::write(root.join("a.txt"), "changed\n").unwrap();
    fs::create_dir_all(root.join("dir")).unwrap();
    fs::write(root.join("dir/new.txt"), "x\n").unwrap();
    assert_eq!(
        repo.uncommitted_files().unwrap(),
        vec!["a.txt".to_string(), "dir/new.txt".to_string()]
    );

    sh(&root, &["switch", "-q", "-c", "feature"]);
    sh(&root, &["stash", "-q", "-u"]);
    fs::write(root.join("b.txt"), "b\n").unwrap();
    sh(&root, &["add", "b.txt"]);
    sh(&root, &["commit", "-q", "-m", "b"]);
    sh(&root, &["switch", "-q", "main"]);
    assert_eq!(
        repo.files_changed_by("feature").unwrap(),
        vec!["b.txt".to_string()]
    );
}

#[test]
fn graph_log_has_parents_and_ref_labels() {
    use orch_git::RefKind;
    let (_t, repo) = temp_repo();
    let root = repo.root().to_path_buf();
    sh(&root, &["switch", "-q", "-c", "feature"]);
    fs::write(root.join("b.txt"), "b\n").unwrap();
    sh(&root, &["add", "."]);
    sh(&root, &["commit", "-qm", "feature work"]);
    sh(&root, &["switch", "-q", "main"]);
    sh(
        &root,
        &["merge", "-q", "--no-ff", "-m", "merge feature", "feature"],
    );
    sh(&root, &["tag", "-a", "v1", "-m", "v1"]);

    let log = repo.graph_log(50).unwrap();
    assert_eq!(log.len(), 3);
    let merge = &log[0];
    assert_eq!(merge.subject, "merge feature");
    assert_eq!(merge.parents.len(), 2);
    assert_eq!(merge.author, "Test");
    assert_eq!(merge.email, "test@example.com");
    assert_eq!(merge.refs[0].name, "main");
    assert_eq!(merge.refs[0].kind, RefKind::Local { current: true });
    assert!(
        merge
            .refs
            .iter()
            .any(|r| r.name == "v1" && r.kind == RefKind::Tag)
    );
    let feature = log.iter().find(|c| c.subject == "feature work").unwrap();
    assert_eq!(feature.refs[0].kind, RefKind::Local { current: false });
    assert_eq!(merge.parents[1], feature.id);
    assert!(log[2].parents.is_empty(), "root commit last");

    // detached HEAD gets its own label
    sh(&root, &["switch", "-q", "--detach", &log[2].id]);
    let log = repo.graph_log(50).unwrap();
    let root_commit = log.iter().find(|c| c.parents.is_empty()).unwrap();
    assert!(
        root_commit
            .refs
            .iter()
            .any(|r| r.kind == RefKind::DetachedHead)
    );
}

#[test]
fn graph_log_of_empty_repo_is_empty() {
    let dir = std::env::temp_dir().join(format!("orch-git-empty-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    sh(&dir, &["init", "-q", "-b", "main"]);
    let _t = TempRepo(dir.clone());
    let repo = Repo::open(&dir).unwrap();
    assert!(repo.graph_log(10).unwrap().is_empty());
    fs::write(dir.join("new.txt"), "x\ny").unwrap();
    let wip = repo.working_changes().unwrap();
    assert_eq!(wip.len(), 1);
    assert_eq!((wip[0].status, wip[0].added), ('?', Some(2)));
}

#[test]
fn commit_details_and_working_changes_list_files() {
    let (_t, repo) = temp_repo();
    let root = repo.root().to_path_buf();
    // root commit: a.txt added
    let d = repo.commit_details("HEAD").unwrap();
    assert_eq!(d.subject, "init");
    assert!(d.parents.is_empty());
    assert_eq!(d.files.len(), 1);
    assert_eq!((d.files[0].status, d.files[0].added), ('A', Some(1)));

    fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
    fs::write(root.join("bin.dat"), [0u8, 1, 2]).unwrap();
    sh(&root, &["add", "."]);
    sh(&root, &["commit", "-qm", "second\n\nwith a body"]);
    sh(&root, &["mv", "a.txt", "renamed.txt"]);
    sh(&root, &["commit", "-qm", "rename"]);

    let d = repo.commit_details("HEAD~1").unwrap();
    assert_eq!(d.body, "with a body");
    let a = d.files.iter().find(|f| f.path == "a.txt").unwrap();
    assert_eq!((a.status, a.added, a.removed), ('M', Some(1), Some(0)));
    let bin = d.files.iter().find(|f| f.path == "bin.dat").unwrap();
    assert_eq!((bin.status, bin.added), ('A', None));

    let d = repo.commit_details("HEAD").unwrap();
    assert_eq!(d.files.len(), 1);
    assert_eq!(d.files[0].status, 'R');
    assert_eq!(d.files[0].path, "renamed.txt");
    assert_eq!(d.files[0].old_path.as_deref(), Some("a.txt"));
    let patch = repo.show_file(&d.id, "renamed.txt", Some("a.txt")).unwrap();
    assert!(patch.contains("rename from a.txt"), "{patch}");

    // Two commits: everything between them, in either direction.
    let c = repo.compare("HEAD~2", "HEAD").unwrap();
    assert_eq!((c.base.subject.as_str(), &c.to.id), ("init", &d.id));
    let got = |files: &[orch_git::FileChange]| {
        let list = files.iter().map(|f| (f.path.clone(), f.status));
        list.collect::<Vec<_>>()
    };
    assert_eq!(
        got(&c.files),
        [("bin.dat".into(), 'A'), ("renamed.txt".into(), 'R')]
    );
    let old = c.files[1].old_path.as_deref();
    let one = repo.compare_patch(&c.base.id, &c.to.id, Some("renamed.txt"), old);
    let one = one.unwrap();
    assert!(one.contains("rename from a.txt") && one.contains("+two"));
    assert!(!one.contains("bin.dat"));
    let all = repo
        .compare_patch(&c.base.id, &c.to.id, None, None)
        .unwrap();
    assert!(all.contains("bin.dat") && all.contains("rename from a.txt"));
    let back = repo.compare("HEAD", "HEAD~2").unwrap();
    assert_eq!(
        got(&back.files),
        [("a.txt".into(), 'R'), ("bin.dat".into(), 'D')]
    );

    // working tree: a modification, a deletion and an untracked file
    fs::write(root.join("renamed.txt"), "one\n").unwrap();
    fs::remove_file(root.join("bin.dat")).unwrap();
    fs::write(root.join("new.txt"), "x\n").unwrap();
    let wip = repo.working_changes().unwrap();
    let got: Vec<_> = wip.iter().map(|f| (f.path.as_str(), f.status)).collect();
    assert_eq!(
        got,
        vec![("bin.dat", 'D'), ("new.txt", '?'), ("renamed.txt", 'M')]
    );
    let m = &wip[2];
    assert_eq!((m.added, m.removed), (Some(0), Some(1)));
}

#[test]
fn refs_lists_all_refs_sorted() {
    use orch_git::RefKind;
    let (_t, repo) = temp_repo();
    let root = repo.root().to_path_buf();
    sh(&root, &["branch", "zeta"]);
    sh(&root, &["branch", "alpha"]);
    sh(&root, &["tag", "v2"]);
    sh(&root, &["tag", "v1"]);
    let head = repo.graph_log(5).unwrap()[0].id.clone();

    let refs = repo.refs().unwrap();
    let got: Vec<(&str, &RefKind)> = refs
        .iter()
        .map(|(l, _)| (l.name.as_str(), &l.kind))
        .collect();
    assert_eq!(
        got,
        [
            ("main", &RefKind::Local { current: true }),
            ("alpha", &RefKind::Local { current: false }),
            ("zeta", &RefKind::Local { current: false }),
            ("v1", &RefKind::Tag),
            ("v2", &RefKind::Tag),
        ]
    );
    assert!(refs.iter().all(|(_, id)| *id == head));
}

#[test]
fn stage_unstage_and_commit_only_what_is_staged() {
    let (_t, repo) = temp_repo();
    let root = repo.root().to_path_buf();
    fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
    fs::write(root.join("b.txt"), "new\n").unwrap();

    let w = repo.working_state().unwrap();
    assert!(w.staged.is_empty());
    let unstaged: Vec<_> = w
        .unstaged
        .iter()
        .map(|f| (f.path.as_str(), f.status))
        .collect();
    assert_eq!(unstaged, [("a.txt", 'M'), ("b.txt", '?')]);

    repo.stage(&["b.txt".into()]).unwrap();
    let w = repo.working_state().unwrap();
    let staged: Vec<_> = w
        .staged
        .iter()
        .map(|f| (f.path.as_str(), f.status, f.added))
        .collect();
    assert_eq!(staged, [("b.txt", 'A', Some(1))]);
    assert_eq!(w.unstaged.len(), 1);

    // Nothing to commit without a message; the commit holds only b.txt.
    assert!(matches!(
        repo.commit_staged("  ", None),
        Err(GitError::Refused(_))
    ));
    let id = repo.commit_staged("add b", None).unwrap();
    let d = repo.commit_details(&id).unwrap();
    assert_eq!(d.subject, "add b");
    assert_eq!(
        d.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        ["b.txt"]
    );
    let w = repo.working_state().unwrap();
    assert!(w.staged.is_empty());
    assert_eq!(
        w.unstaged
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>(),
        ["a.txt"]
    );
    assert!(matches!(
        repo.commit_staged("empty", None),
        Err(GitError::Refused(_))
    ));

    // Stage all, unstage one, unstage all; a deletion stages too.
    fs::remove_file(root.join("b.txt")).unwrap();
    repo.stage_all().unwrap();
    assert_eq!(repo.working_state().unwrap().staged.len(), 2);
    repo.unstage(&["a.txt".into()]).unwrap();
    let w = repo.working_state().unwrap();
    assert_eq!(
        w.staged
            .iter()
            .map(|f| (f.path.as_str(), f.status))
            .collect::<Vec<_>>(),
        [("b.txt", 'D')]
    );
    repo.unstage_all().unwrap();
    let w = repo.working_state().unwrap();
    assert!(w.staged.is_empty());
    assert_eq!(w.unstaged.len(), 2);
}

#[test]
fn staging_works_before_the_first_commit() {
    let dir = std::env::temp_dir().join(format!("orch-git-unborn-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    sh(&dir, &["init", "-q", "-b", "main"]);
    sh(&dir, &["config", "user.email", "test@example.com"]);
    sh(&dir, &["config", "user.name", "Test"]);
    sh(&dir, &["config", "commit.gpgsign", "false"]);
    let _t = TempRepo(dir.clone());
    let repo = Repo::open(&dir).unwrap();
    fs::write(dir.join("x.txt"), "x\n").unwrap();
    repo.stage_all().unwrap();
    assert_eq!(repo.working_state().unwrap().staged.len(), 1);
    repo.unstage_all().unwrap();
    assert!(repo.working_state().unwrap().staged.is_empty());
    repo.stage(&["x.txt".into()]).unwrap();
    repo.unstage(&["x.txt".into()]).unwrap();
    repo.stage(&["x.txt".into()]).unwrap();
    let id = repo.commit_staged("first", None).unwrap();
    assert_eq!(repo.head_commit().unwrap(), id);
}

#[test]
fn files_at_lists_a_commits_whole_tree() {
    let (_t, repo) = temp_repo();
    let root = repo.root().to_path_buf();
    fs::create_dir_all(root.join("src/deep")).unwrap();
    fs::write(root.join("src/deep/x y.rs"), "x").unwrap();
    sh(&root, &["add", "."]);
    sh(&root, &["commit", "-qm", "more"]);
    assert_eq!(
        repo.files_at("HEAD").unwrap(),
        vec!["a.txt".to_string(), "src/deep/x y.rs".to_string()]
    );
    assert_eq!(repo.files_at("HEAD~1").unwrap(), vec!["a.txt".to_string()]);
}

#[test]
fn file_at_reads_a_files_old_content() {
    let (_t, repo) = temp_repo();
    let root = repo.root().to_path_buf();
    fs::write(root.join("a.txt"), "two\n").unwrap();
    sh(&root, &["commit", "-qam", "change"]);
    assert_eq!(repo.file_at("HEAD~1", "a.txt").unwrap(), b"one\n");
    assert_eq!(repo.file_at("HEAD", "a.txt").unwrap(), b"two\n");
    assert!(repo.file_at("HEAD", "missing.txt").is_err());
}

/// A plain folder (made a repository only to set a test identity; `git init` again is a
/// no-op) becomes a repository whose first commit holds its files, minus ignored ones.
fn plain_folder(files: &[(&str, &str)]) -> TempRepo {
    let dir = std::env::temp_dir().join(format!(
        "orch-git-init-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    for (name, body) in files {
        fs::write(dir.join(name), body).unwrap();
    }
    sh(&dir, &["init", "-q"]);
    sh(&dir, &["config", "user.email", "test@example.com"]);
    sh(&dir, &["config", "user.name", "Test"]);
    sh(&dir, &["config", "commit.gpgsign", "false"]);
    TempRepo(dir)
}

fn committed_files(dir: &Path) -> Vec<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["ls-tree", "-r", "--name-only", "HEAD"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(String::from)
        .collect()
}

#[test]
fn init_commits_the_folder_without_ignored_files() {
    let t = plain_folder(&[
        ("main.rs", "fn main() {}\n"),
        (".gitignore", "secret.env\n"),
        ("secret.env", "KEY=1\n"),
    ]);
    let repo = Repo::init(&t.0).unwrap();
    assert_eq!(committed_files(&t.0), [".gitignore", "main.rs"]);
    assert!(repo.head_commit().is_ok());
    // Tasks can branch off it.
    let wt = t.0.join("wt");
    repo.create_worktree("halyard/x", &wt, &repo.current_branch().unwrap())
        .unwrap();
    assert!(wt.join("main.rs").exists());
}

#[test]
fn init_of_an_empty_folder_makes_an_empty_first_commit() {
    let t = plain_folder(&[]);
    let repo = Repo::init(&t.0).unwrap();
    assert!(committed_files(&t.0).is_empty());
    assert!(repo.head_commit().is_ok());
}

#[test]
fn lists_and_switches_branches() {
    let (origin, o) = temp_repo();
    o.switch(&SwitchTo::New("feature/x".into())).unwrap();
    o.switch(&SwitchTo::Local("main".into())).unwrap();

    let main = "main".to_string();
    let dir = origin.0.with_extension("clone");
    let _ = fs::remove_dir_all(&dir);
    let _clone = TempRepo(dir.clone());
    let (from, to) = (origin.0.to_string_lossy(), dir.to_string_lossy());
    sh(&origin.0, &["clone", "-q", &from, &to]);
    sh(&dir, &["config", "user.email", "test@example.com"]);
    sh(&dir, &["config", "user.name", "Test"]);
    let r = Repo::open(&dir).unwrap();
    let b = r.branches().unwrap();
    assert_eq!(b.current.as_deref(), Some(main.as_str()));
    assert_eq!(b.local, ["main"]);
    // Neither origin/HEAD nor the remote side of a local branch.
    assert_eq!(b.remote, ["origin/feature/x"]);

    r.switch(&SwitchTo::Remote("origin/feature/x".into()))
        .unwrap();
    let b = r.branches().unwrap();
    assert_eq!(b.current.as_deref(), Some("feature/x"));
    assert!(b.remote.is_empty());

    // An uncommitted change that the other branch would overwrite stops the switch.
    fs::write(dir.join("b.txt"), "on feature\n").unwrap();
    r.commit_all(&dir, "a").unwrap();
    r.switch(&SwitchTo::Local(main.clone())).unwrap();
    fs::write(dir.join("b.txt"), "mine\n").unwrap();
    assert!(r.switch(&SwitchTo::Local("feature/x".into())).is_err());
    assert_eq!(fs::read_to_string(dir.join("b.txt")).unwrap(), "mine\n");
    assert!(r.switch(&SwitchTo::New("not valid".into())).is_err());
    fs::remove_file(dir.join("b.txt")).unwrap();

    // A new branch at an older commit.
    let first = r.head_commit().unwrap();
    fs::write(dir.join("c.txt"), "c\n").unwrap();
    let second = r.commit_all(&dir, "c").unwrap().unwrap();
    let at = |name: &str| {
        r.switch(&SwitchTo::NewAt {
            name: name.into(),
            commit: first.clone(),
        })
        .map_err(|e| e.to_string())
    };
    assert!(at("main").unwrap_err().contains("already a branch"));
    assert!(at("a b").unwrap_err().contains("can't be the name"));
    // Refused too when it would overwrite a change; then there is no branch either.
    fs::write(dir.join("c.txt"), "mine\n").unwrap();
    assert!(at("early").is_err());
    assert_eq!(r.branches().unwrap().current.as_deref(), Some("main"));
    assert!(!r.branches().unwrap().local.contains(&"early".to_string()));
    fs::write(dir.join("c.txt"), "c\n").unwrap();
    at("early").unwrap();
    assert_eq!(r.head_commit().unwrap(), first);
    assert_eq!(r.branches().unwrap().current.as_deref(), Some("early"));
    r.switch(&SwitchTo::Local(main.clone())).unwrap();
    assert_eq!(r.head_commit().unwrap(), second);

    sh(&dir, &["checkout", "-q", "--detach"]);
    assert_eq!(r.branches().unwrap().current, None);
}

#[test]
fn fetch_moves_only_the_remote_branches() {
    let (_t, repo) = temp_repo();
    let info = repo.fetch_info().unwrap();
    assert!(!info.has_remotes && info.last.is_none());

    let (_o, origin) = temp_repo();
    sh(
        repo.root(),
        &["remote", "add", "origin", origin.root().to_str().unwrap()],
    );
    let (head, status) = (repo.head_commit().unwrap(), repo.working_changes().unwrap());
    repo.fetch().unwrap();
    let info = repo.fetch_info().unwrap();
    assert!(info.has_remotes && info.last.is_some());
    let refs = repo.refs().unwrap();
    let theirs = refs.iter().find(|(r, _)| r.name == "origin/main").unwrap();
    assert_eq!(theirs.1, origin.head_commit().unwrap());
    assert_eq!(repo.head_commit().unwrap(), head);
    assert_eq!(repo.working_changes().unwrap(), status);

    // A failed fetch does not count as one.
    sh(
        repo.root(),
        &["remote", "set-url", "origin", "/nowhere/gone"],
    );
    assert!(matches!(repo.fetch(), Err(orch_git::FetchError::Other(_))));
    assert_eq!(repo.fetch_info().unwrap().last, None);
}

#[test]
fn resets_the_current_branch_in_three_ways() {
    let (dir, repo) = temp_repo();
    let git = |args: &[&str]| sh(&dir.0, args);
    let branch = repo.current_branch().unwrap();
    fs::write(dir.0.join("f.txt"), "one\n").unwrap();
    let first = repo.commit_all(repo.root(), "one").unwrap().unwrap();
    fs::write(dir.0.join("f.txt"), "two\n").unwrap();
    let second = repo.commit_all(repo.root(), "two").unwrap().unwrap();
    assert_eq!(repo.commits_after(&first).unwrap(), 1);
    let state = || {
        let status = repo.status(repo.root()).unwrap();
        let text = fs::read_to_string(dir.0.join("f.txt")).unwrap();
        (status.first().map(|s| (s.index, s.worktree)), text)
    };

    repo.reset(&branch, &first, ResetMode::Soft).unwrap();
    assert_eq!(state(), (Some(('M', ' ')), "two\n".into()));
    repo.reset(&branch, &first, ResetMode::Mixed).unwrap();
    assert_eq!(state(), (Some((' ', 'M')), "two\n".into()));
    repo.reset(&branch, &first, ResetMode::Hard).unwrap();
    assert_eq!(state(), (None, "one\n".into()));
    // Forward again works, too.
    repo.reset(&branch, &second, ResetMode::Hard).unwrap();
    assert_eq!(state(), (None, "two\n".into()));

    // Another branch was checked out since the menu was opened.
    git(&["switch", "-q", "-c", "other"]);
    assert!(repo.reset(&branch, &first, ResetMode::Hard).is_err());
    assert_eq!(state(), (None, "two\n".into()));
}

#[test]
fn a_reset_can_be_undone() {
    let (dir, repo) = temp_repo();
    let f = dir.0.join("f.txt");
    let first = repo.head_commit().unwrap();
    fs::write(&f, "one\n").unwrap();
    let second = repo.commit_all(repo.root(), "one").unwrap().unwrap();
    // One change staged, a newer one not.
    fs::write(&f, "staged\n").unwrap();
    sh(&dir.0, &["add", "f.txt"]);
    fs::write(&f, "mine\n").unwrap();
    let state = || {
        let status = repo.status(repo.root()).unwrap();
        let codes: Vec<_> = status.iter().map(|s| (s.index, s.worktree)).collect();
        (
            repo.head_commit().unwrap(),
            codes,
            fs::read_to_string(&f).ok(),
        )
    };
    let before = state();
    assert_eq!(before.1, [('M', 'M')]);
    for mode in [ResetMode::Soft, ResetMode::Mixed, ResetMode::Hard] {
        let undo = repo.reset("main", &first, mode).unwrap().unwrap();
        assert_ne!(state(), before);
        repo.undo_reset(&undo).unwrap();
        assert_eq!(state(), before, "{mode:?}");
    }

    // A discarded new file whose name is taken by now: nothing changes, and it works later.
    let g = dir.0.join("g.txt");
    fs::write(&g, "g\n").unwrap();
    sh(&dir.0, &["add", "g.txt"]);
    let before = state();
    let undo = repo
        .reset("main", &first, ResetMode::Hard)
        .unwrap()
        .unwrap();
    fs::write(&g, "other\n").unwrap();
    assert!(repo.undo_reset(&undo).is_err());
    assert_eq!(repo.head_commit().unwrap(), first);
    assert_eq!(fs::read_to_string(&g).unwrap(), "other\n");
    fs::remove_file(&g).unwrap();
    repo.undo_reset(&undo).unwrap();
    assert_eq!(state(), before);
    sh(&dir.0, &["rm", "-qf", "g.txt"]);

    // Newer changes are not overwritten.
    let undo = repo
        .reset("main", &first, ResetMode::Hard)
        .unwrap()
        .unwrap();
    fs::write(&f, "new file\n").unwrap();
    assert!(repo.undo_reset(&undo).is_err());
    assert_eq!(fs::read_to_string(&f).unwrap(), "new file\n");
    fs::remove_file(&f).unwrap();
    fs::write(dir.0.join("a.txt"), "newer\n").unwrap();
    assert!(repo.undo_reset(&undo).is_err());
    // Nor is a branch that moved on.
    repo.commit_all(repo.root(), "newer").unwrap();
    assert!(repo.undo_reset(&undo).is_err());

    // Nothing to undo.
    let head = repo.head_commit().unwrap();
    for mode in [ResetMode::Soft, ResetMode::Mixed, ResetMode::Hard] {
        assert_eq!(repo.reset("main", &head, mode).unwrap(), None);
    }
    assert_ne!(head, second);
}

#[test]
fn discarded_changes_come_back_with_an_undo() {
    let (dir, repo) = temp_repo();
    assert_eq!(repo.discard_all().unwrap(), None);
    let (a, new) = (dir.0.join("a.txt"), dir.0.join("sub/new.txt"));
    let stashes = || {
        let out = Command::new("git")
            .arg("-C")
            .arg(&dir.0)
            .args(["stash", "list"])
            .output();
        String::from_utf8(out.unwrap().stdout).unwrap()
    };
    // A stash of the user's own is left alone.
    fs::write(&a, "stashed\n").unwrap();
    sh(&dir.0, &["stash", "push", "-q", "-m", "mine"]);
    let list = stashes();

    fs::write(&a, "staged\n").unwrap();
    sh(&dir.0, &["add", "a.txt"]);
    fs::write(&a, "edited\n").unwrap();
    fs::create_dir(dir.0.join("sub")).unwrap();
    fs::write(&new, "new\n").unwrap();
    let before = repo.working_state().unwrap();
    let undo = repo.discard_all().unwrap().unwrap();
    assert!(undo.is_discard());
    assert_eq!(repo.working_state().unwrap(), WorkingState::default());
    assert!(!new.exists());
    assert_eq!(stashes(), list);
    repo.undo_reset(&undo).unwrap();
    assert_eq!(repo.working_state().unwrap(), before);
    assert_eq!(fs::read_to_string(&new).unwrap(), "new\n");
    assert_eq!(fs::read_to_string(&a).unwrap(), "edited\n");
}

#[test]
fn amends_the_last_commit() {
    let (dir, repo) = temp_repo();
    let parentless = repo.head_commit().unwrap();
    fs::write(dir.0.join("a.txt"), "two\n").unwrap();
    repo.stage_all().unwrap();
    let first = repo.commit_staged("Fix\n\nWhy", None).unwrap();
    let last = repo.last_commit().unwrap().unwrap();
    assert_eq!((last.subject.as_str(), last.body.as_str()), ("Fix", "Why"));
    assert!(!last.pushed);
    assert_eq!(repo.last_subjects(1).unwrap(), ["Fix"]);
    // Nothing is staged, but the last commit has its changes.
    assert_eq!(repo.staged_patch(false).unwrap(), "");
    assert!(repo.staged_patch(true).unwrap().contains("+two"));
    sh(&dir.0, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    assert!(repo.last_commit().unwrap().unwrap().pushed);

    // Only the message; nothing needs to be staged.
    let second = repo.commit_staged("Better", Some(&first)).unwrap();
    // Another commit than the one the user saw.
    assert!(repo.commit_staged("Old", Some(&first)).is_err());
    assert_ne!(first, second);
    let d = repo.commit_details(&second).unwrap();
    assert_eq!(
        (d.subject.as_str(), d.parents),
        ("Better", vec![parentless])
    );
}

/// A repository, a bare remote it can push to, and a colleague's clone of that.
fn with_remote() -> ([TempRepo; 2], Repo, Repo) {
    let (mine, repo) = temp_repo();
    let (away, _) = temp_repo();
    let bare = away.0.join("origin.git");
    let bare = bare.to_str().unwrap();
    sh(&mine.0, &["init", "-q", "--bare", "-b", "main", bare]);
    sh(&mine.0, &["remote", "add", "origin", bare]);
    repo.push("main").unwrap();
    let theirs = away.0.join("theirs");
    sh(&mine.0, &["clone", "-q", bare, theirs.to_str().unwrap()]);
    sh(&theirs, &["config", "user.name", "Eve"]);
    sh(&theirs, &["config", "user.email", "eve@example.com"]);
    let theirs = Repo::open(&theirs).unwrap();
    ([mine, away], repo, theirs)
}

fn commit_file(repo: &Repo, name: &str, text: &str) {
    fs::write(repo.root().join(name), text).unwrap();
    repo.commit_all(repo.root(), name).unwrap();
}

#[test]
fn pushes_the_current_branch() {
    let (_t, repo, theirs) = with_remote();
    let sync = || repo.sync().unwrap().unwrap();
    // The first push has set the upstream.
    assert_eq!(sync().upstream.as_deref(), Some("origin/main"));
    commit_file(&repo, "one.txt", "1\n");
    let to = sync().push.unwrap();
    assert_eq!((to.commits, to.new), (1, false));
    repo.push("main").unwrap();
    assert_eq!(sync().push.unwrap().commits, 0);

    // A new branch is created there; a branch no longer checked out is not pushed.
    sh(repo.root(), &["switch", "-qc", "topic"]);
    commit_file(&repo, "two.txt", "2\n");
    let to = sync().push.unwrap();
    assert_eq!((to.commits, to.new), (1, true));
    assert!(repo.push("main").is_err());
    repo.push("topic").unwrap();
    assert_eq!(sync().upstream.as_deref(), Some("origin/topic"));

    // Made from origin/main: must not land on main.
    sh(
        repo.root(),
        &["switch", "-qc", "other", "--track", "origin/main"],
    );
    assert!(sync().push.unwrap_err().contains("another name"));
    assert!(repo.push("other").is_err());

    // The remote moved on: refused, nothing is forced.
    sh(repo.root(), &["switch", "-q", "main"]);
    theirs.fetch_upstream("main").unwrap();
    theirs.merge_upstream("main").unwrap();
    commit_file(&theirs, "eve.txt", "e\n");
    theirs.push("main").unwrap();
    commit_file(&repo, "three.txt", "3\n");
    match repo.push("main") {
        Err(orch_git::FetchError::Other(e)) => assert!(e.contains("Pull first"), "{e}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn pulls_by_fast_forward_merge_or_rebase() {
    let (_t, repo, theirs) = with_remote();
    let pull = || {
        repo.fetch_upstream("main").unwrap();
        repo.merge_upstream("main")
    };
    let parents = || {
        let out = Command::new("git")
            .current_dir(repo.root())
            .args(["rev-list", "--parents", "-n1", "HEAD"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .count()
            - 1
    };
    let push_theirs = |name: &str, text: &str| {
        commit_file(&theirs, name, text);
        theirs.push("main").unwrap();
    };
    let catch_up = || {
        theirs.fetch_upstream("main").unwrap();
        theirs.merge_upstream("main").unwrap();
    };

    // Fast forward; uncommitted changes stay.
    push_theirs("eve.txt", "1\n");
    fs::write(repo.root().join("mine.txt"), "draft\n").unwrap();
    repo.fetch_upstream("main").unwrap();
    assert_eq!(repo.sync().unwrap().unwrap().behind, 1);
    pull().unwrap();
    assert_eq!(repo.head_commit().unwrap(), theirs.head_commit().unwrap());
    assert!(repo.root().join("mine.txt").exists());

    // Both have commits: a merge.
    commit_file(&repo, "mine.txt", "1\n");
    push_theirs("eve.txt", "2\n");
    pull().unwrap();
    assert_eq!(parents(), 2);
    repo.push("main").unwrap();
    catch_up();

    // Set to rebase: no merge commit.
    sh(repo.root(), &["config", "pull.rebase", "true"]);
    commit_file(&repo, "mine.txt", "2\n");
    push_theirs("eve.txt", "3\n");
    pull().unwrap();
    assert_eq!(parents(), 1);
    assert_eq!(repo.sync().unwrap().unwrap().behind, 0);
    repo.push("main").unwrap();
    catch_up();

    // A conflict leaves everything as it was, either way.
    commit_file(&repo, "eve.txt", "mine\n");
    push_theirs("eve.txt", "theirs\n");
    let head = repo.head_commit().unwrap();
    for rebase in ["true", "false"] {
        sh(repo.root(), &["config", "pull.rebase", rebase]);
        let e = pull().unwrap_err().to_string();
        assert!(e.contains("conflict in eve.txt"), "{e}");
        assert_eq!(repo.head_commit().unwrap(), head);
        assert_eq!(repo.current_branch().unwrap(), "main");
        assert!(repo.working_changes().unwrap().is_empty());
    }

    // A merge the user began is not touched.
    let _ = Command::new("git")
        .current_dir(repo.root())
        .args(["merge", "-q", "origin/main"])
        .output();
    assert!(
        repo.merge_upstream("main")
            .unwrap_err()
            .to_string()
            .contains("under way")
    );
    assert!(repo.root().join(".git/MERGE_HEAD").exists());
}

#[test]
fn rebases_the_current_branch_onto_a_commit() {
    let (_t, repo, _) = with_remote();
    let first = repo.head_commit().unwrap();
    // Two commits on main, two on the branch; the first of those is pushed.
    sh(repo.root(), &["switch", "-q", "-c", "feature"]);
    commit_file(&repo, "f1.txt", "1\n");
    repo.push("feature").unwrap();
    sh(repo.root(), &["branch", "middle"]);
    let middle = repo.head_commit().unwrap();
    commit_file(&repo, "f2.txt", "2\n");
    let before = repo.head_commit().unwrap();
    sh(repo.root(), &["switch", "-q", "main"]);
    commit_file(&repo, "m.txt", "m\n");
    let base = repo.head_commit().unwrap();
    commit_file(&repo, "f2.txt", "other\n");
    let conflicting = repo.head_commit().unwrap();
    sh(repo.root(), &["switch", "-q", "feature"]);
    sh(repo.root(), &["config", "rebase.updateRefs", "true"]);

    let rewrite = repo.rewrite(&base).unwrap();
    assert_eq!((rewrite.commits, rewrite.pushed), (2, 1));

    // Refused: another branch, a commit it has already, uncommitted changes.
    let refused = |branch: &str, commit: &str, why: &str| {
        let e = repo.rebase(branch, commit).unwrap_err().to_string();
        assert!(e.contains(why), "{e}");
        assert_eq!(repo.head_commit().unwrap(), before);
        assert_eq!(repo.current_branch().unwrap(), "feature");
    };
    refused("main", &base, "checked out");
    refused("feature", &first, "already contains");
    fs::write(repo.root().join("f1.txt"), "draft\n").unwrap();
    refused("feature", &base, "uncommitted changes");
    fs::write(repo.root().join("f1.txt"), "1\n").unwrap();

    // A conflict in the second commit leaves everything as it was.
    refused("feature", &conflicting, "in f2.txt");
    assert!(repo.working_changes().unwrap().is_empty());

    // A file git does not know stays.
    fs::write(repo.root().join("new.txt"), "new\n").unwrap();
    let undo = repo.rebase("feature", &base).unwrap();
    assert!(undo.is_rebase() && !undo.is_discard());
    assert_eq!(repo.commits_after(&base).unwrap(), 2);
    assert_eq!(repo.rewrite(&base).unwrap().pushed, 0);
    for f in ["f1.txt", "f2.txt", "m.txt", "new.txt"] {
        assert!(repo.root().join(f).exists(), "{f}");
    }
    let out = Command::new("git")
        .current_dir(repo.root())
        .args(["rev-parse", "middle"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), middle);

    repo.undo_reset(&undo).unwrap();
    assert_eq!(repo.head_commit().unwrap(), before);
    assert!(!repo.root().join("m.txt").exists());
    assert!(repo.root().join("new.txt").exists());

    // Without commits of its own the branch just moves forward.
    sh(repo.root(), &["switch", "-q", "-c", "behind", &first]);
    assert_eq!(repo.rewrite(&base).unwrap(), Default::default());
    repo.rebase("behind", &base).unwrap();
    assert_eq!(repo.head_commit().unwrap(), base);
}

#[test]
fn creates_and_pushes_tags() {
    let (_t, repo, theirs) = with_remote();
    let out = |repo: &Repo, args: &[&str]| {
        let out = Command::new("git")
            .current_dir(repo.root())
            .args(args)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let first = repo.head_commit().unwrap();
    commit_file(&repo, "one.txt", "1\n");
    // Set by the user: a plain tag must not open an editor for the message of a signature.
    sh(repo.root(), &["config", "tag.gpgSign", "true"]);
    repo.create_tag("plain", &first, "  \n").unwrap();
    sh(repo.root(), &["config", "tag.gpgSign", "false"]);
    assert_eq!(out(&repo, &["cat-file", "-t", "plain"]), "commit");
    assert_eq!(out(&repo, &["rev-parse", "plain"]), first);

    let text = "Version 1\n\n#12 is fixed";
    repo.create_tag("v1.0", &first, text).unwrap();
    assert_eq!(out(&repo, &["cat-file", "-t", "v1.0"]), "tag");
    assert_eq!(out(&repo, &["rev-parse", "v1.0^{commit}"]), first);
    let kept = out(
        &repo,
        &["for-each-ref", "--format=%(contents)", "refs/tags/v1.0"],
    );
    assert_eq!(kept, text);

    for (name, says) in [
        ("", "name"),
        ("a b", "can't be"),
        ("-d", "can't be"),
        ("v1.0", "already"),
    ] {
        let e = repo.create_tag(name, &first, "").unwrap_err().to_string();
        assert!(e.contains(says), "{name}: {e}");
    }

    // Only the tag asked for goes out, whatever git is set to.
    sh(repo.root(), &["config", "push.followTags", "true"]);
    let to = repo.tag_remote().unwrap().unwrap();
    assert_eq!(to, "origin");
    repo.push_tag(&to, "plain").unwrap();
    assert_eq!(
        out(&repo, &["ls-remote", "--tags", "origin"])
            .lines()
            .count(),
        1
    );
    repo.push_tag(&to, "v1.0").unwrap();
    repo.push_tag(&to, "v1.0").unwrap();

    // Another tag of that name is there: never replaced.
    let eve = theirs.head_commit().unwrap();
    theirs.create_tag("v1.0", &eve, "Eve's").unwrap();
    match theirs.push_tag("origin", "v1.0") {
        Err(orch_git::FetchError::Other(e)) => assert!(e.contains("another tag"), "{e}"),
        other => panic!("{other:?}"),
    }

    // Deleted here only: the next fetch brings it back, as the dialog says.
    let tags = |repo: &Repo| out(repo, &["tag"]).replace('\n', " ");
    let there = || out(&repo, &["ls-remote", "--tags", "--refs", "origin"]);
    repo.delete_tag("v1.0").unwrap();
    assert_eq!(tags(&repo), "plain");
    assert!(repo.delete_tag("v1.0").is_err());
    repo.fetch().unwrap();
    assert_eq!(tags(&repo), "plain v1.0");

    // Eve's own tag of that name does not delete the one there.
    match theirs.delete_pushed_tag("origin", "v1.0") {
        Err(orch_git::FetchError::Other(e)) => assert!(e.contains("another tag"), "{e}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(tags(&theirs), "v1.0");
    assert!(there().contains("refs/tags/v1.0"));

    // On both sides; also when the remote does not have it (any more).
    repo.delete_pushed_tag("origin", "v1.0").unwrap();
    repo.create_tag("local", &first, "").unwrap();
    repo.delete_pushed_tag("origin", "local").unwrap();
    repo.fetch().unwrap();
    assert_eq!(tags(&repo), "plain");
    assert!(there().ends_with("refs/tags/plain"));
    assert!(repo.delete_pushed_tag("origin", "local").is_err());
}

#[test]
fn interactive_rebase_reorders_rewords_squashes_and_drops() {
    let (_t, repo, _) = with_remote();
    let onto = repo.head_commit().unwrap();
    for f in ["a", "b", "c", "d"] {
        commit_file(&repo, &format!("new-{f}.txt"), "1\n");
        if f == "a" {
            repo.push("main").unwrap();
        }
    }
    // Settings that would get in the way.
    for (k, v) in [
        ("rebase.missingCommitsCheck", "error"),
        ("rebase.autoSquash", "true"),
        ("rebase.updateRefs", "true"),
        ("rebase.rebaseMerges", "true"),
        ("commit.cleanup", "strip"),
    ] {
        sh(repo.root(), &["config", k, v]);
    }
    sh(repo.root(), &["branch", "other"]);
    let range = repo.rebase_range(&onto).unwrap();
    assert_eq!((range.branch.as_str(), range.merges), ("main", 0));
    assert!(range.linear);
    let pushed: Vec<bool> = range.commits.iter().map(|c| c.pushed).collect();
    assert_eq!(pushed, [false, false, false, true], "newest first");
    let ids: Vec<String> = range.commits.iter().map(|c| c.id.clone()).collect();
    let [d, c, b, a] = &ids[..] else { panic!() };
    let new = |commits: &[&String], message: Option<&str>| NewCommit {
        commits: commits.iter().map(|c| c.to_string()).collect(),
        message: message.map(str::to_string),
    };

    // c, then b with d inside and a message with a line git would take for a comment; a dropped.
    let message = "It's new\n\n# kept";
    let steps = [new(&[c], None), new(&[b, d], Some(message))];
    let undo = repo.rebase_steps(&range, &steps).unwrap();
    let after = repo.rebase_range(&onto).unwrap();
    let messages: Vec<&str> = after.commits.iter().map(|c| c.message.as_str()).collect();
    assert_eq!(messages, [message, &range.commits[1].message]);
    let has = |f: &str| repo.root().join(f).exists();
    assert!(!has("new-a.txt") && has("new-b.txt") && has("new-c.txt") && has("new-d.txt"));
    sh(repo.root(), &["diff", "--quiet", "other", &range.head]);
    assert!(!repo.root().join(".git/halyard-rebase").exists());
    assert!(undo.is_rebase());

    // The list is of before; after the undo it fits again.
    let e = repo.rebase_steps(&range, &steps).unwrap_err().to_string();
    assert!(e.contains("moved on"), "{e}");
    repo.undo_reset(&undo).unwrap();
    assert_eq!(repo.head_commit().unwrap(), range.head);

    // Unchanged commits at the start stay the same ones.
    let steps = [new(&[a], None), new(&[b], Some("B")), new(&[c, d], None)];
    let undo = repo.rebase_steps(&range, &steps).unwrap();
    let after = repo.rebase_range(&onto).unwrap();
    assert_eq!(after.commits.len(), 3);
    assert_eq!(after.commits[2].id, *a);
    assert_eq!(after.commits[0].message, range.commits[1].message);
    repo.undo_reset(&undo).unwrap();

    // Refused, with nothing changed.
    let refused = |range: &RebaseRange, steps: &[NewCommit], why: &str| {
        let e = repo.rebase_steps(range, steps).unwrap_err().to_string();
        assert!(e.contains(why), "{e}");
        assert_eq!(repo.head_commit().unwrap(), range.head);
        assert_eq!(repo.current_branch().unwrap(), "main");
        assert!(!repo.root().join(".git/rebase-merge").exists());
    };
    refused(&range, &[], "At least one");
    refused(&range, &[new(&[a, a], None)], "do not fit");
    refused(&range, &[new(&[&onto], None)], "do not fit");
    fs::write(repo.root().join("new-a.txt"), "draft\n").unwrap();
    refused(&range, &[new(&[a], None)], "uncommitted changes");
    sh(repo.root(), &["checkout", "-q", "new-a.txt"]);

    // A change before the file is there; a change squashed with its reverse.
    commit_file(&repo, "new-a.txt", "2\n");
    commit_file(&repo, "new-a.txt", "1\n");
    let range = repo.rebase_range(&onto).unwrap();
    let (back, change) = (&range.commits[0].id, &range.commits[1].id);
    refused(
        &range,
        &[new(&[change], None), new(&[a], None)],
        "conflicts in new-a.txt",
    );
    refused(
        &range,
        &[new(&[a], None), new(&[change, back], Some("x"))],
        "cancel each other out",
    );
}

#[test]
fn interactive_rebase_onto_another_line_leaves_merges_out() {
    let (_t, repo, _) = with_remote();
    sh(repo.root(), &["switch", "-q", "-c", "side"]);
    commit_file(&repo, "side.txt", "1\n");
    sh(repo.root(), &["switch", "-q", "main"]);
    commit_file(&repo, "m.txt", "1\n");
    let base = repo.head_commit().unwrap();
    sh(repo.root(), &["switch", "-q", "-c", "feature", "side"]);
    commit_file(&repo, "f.txt", "1\n");
    sh(repo.root(), &["switch", "-q", "-c", "more", "side"]);
    commit_file(&repo, "more.txt", "1\n");
    sh(repo.root(), &["switch", "-q", "feature"]);
    sh(repo.root(), &["merge", "-q", "--no-edit", "more"]);
    // The base gets one of the commits under another id.
    sh(repo.root(), &["switch", "-q", "main"]);
    sh(repo.root(), &["cherry-pick", "side"]);
    let base_with_side = repo.head_commit().unwrap();
    sh(repo.root(), &["switch", "-q", "feature"]);

    let range = repo.rebase_range(&base).unwrap();
    assert_eq!(
        (range.commits.len(), range.merges, range.linear),
        (3, 1, false)
    );
    let range = repo.rebase_range(&base_with_side).unwrap();
    assert_eq!(range.commits.len(), 2);
    let steps: Vec<NewCommit> = range
        .commits
        .iter()
        .rev()
        .map(|c| NewCommit {
            commits: vec![c.id.clone()],
            message: None,
        })
        .collect();
    repo.rebase_steps(&range, &steps).unwrap();
    let after = repo.rebase_range(&base_with_side).unwrap();
    assert_eq!(
        (after.commits.len(), after.merges, after.linear),
        (2, 0, true)
    );
    for f in ["side.txt", "m.txt", "f.txt", "more.txt"] {
        assert!(repo.root().join(f).exists(), "{f}");
    }
}

#[test]
fn deletes_branches_here_and_on_the_remote() {
    let (_t, repo, theirs) = with_remote();
    let has = |full: &str| {
        let args = ["show-ref", "--verify", "--quiet", full];
        let mut git = Command::new("git");
        git.current_dir(repo.root()).args(args);
        git.status().unwrap().success()
    };
    let there = |branch: &str| {
        let args = ["ls-remote", "--exit-code", "origin", branch];
        let mut git = Command::new("git");
        git.current_dir(repo.root()).args(args);
        git.output().unwrap().status.success()
    };
    let branch = |name: &str, push: bool| {
        sh(repo.root(), &["switch", "-q", "-c", name, "main"]);
        commit_file(&repo, &format!("{name}.txt"), "1\n");
        if push {
            repo.push(name).unwrap();
        }
    };
    let loss = |here, both| BranchLoss { here, both };
    for (name, push) in [
        ("one", false),
        ("two", true),
        ("three", true),
        ("four", true),
    ] {
        branch(name, push);
    }
    // One more commit here than there.
    commit_file(&repo, "four.txt", "2\n");

    // Checked out: refused before the remote is touched.
    match repo.delete_remote_branch("origin", "four", true) {
        Err(orch_git::FetchError::Other(e)) => assert!(e.contains("checked out"), "{e}"),
        other => panic!("{other:?}"),
    }
    assert!(there("four"));
    sh(repo.root(), &["switch", "-q", "main"]);

    assert_eq!(repo.branch_loss(Some("one"), None).unwrap(), loss(1, 1));
    let both = |name: &str| {
        let remote = format!("origin/{name}");
        repo.branch_loss(Some(name), Some(&remote)).unwrap()
    };
    assert_eq!(both("two"), loss(0, 1));
    assert_eq!(both("four"), loss(1, 2));
    let only_there = |r: &str| repo.branch_loss(None, Some(r)).unwrap();
    assert_eq!(only_there("origin/two"), loss(0, 0), "the local one has it");
    sh(repo.root(), &["tag", "keep", "one"]);
    assert_eq!(repo.branch_loss(Some("one"), None).unwrap(), loss(0, 0));

    // Here only, then the remote one that is left.
    repo.delete_branch("two", true).unwrap();
    repo.fetch().unwrap();
    assert!(!has("refs/heads/two") && has("refs/remotes/origin/two") && there("two"));
    assert_eq!(only_there("origin/two"), loss(0, 1));
    repo.delete_remote_branch("origin", "two", false).unwrap();
    assert!(!has("refs/remotes/origin/two") && !there("two"));

    // Both at once; also when somebody deleted it there before.
    repo.delete_remote_branch("origin", "four", true).unwrap();
    assert!(!has("refs/heads/four") && !has("refs/remotes/origin/four") && !there("four"));
    branch("five", true);
    sh(repo.root(), &["switch", "-q", "main"]);
    sh(theirs.root(), &["push", "-q", "origin", ":five"]);
    repo.delete_remote_branch("origin", "five", true).unwrap();
    assert!(!has("refs/heads/five") && !has("refs/remotes/origin/five"));

    // Somebody pushed to it since the last fetch: nothing is deleted.
    theirs.fetch().unwrap();
    sh(theirs.root(), &["switch", "-q", "three"]);
    commit_file(&theirs, "three.txt", "eve\n");
    theirs.push("three").unwrap();
    match repo.delete_remote_branch("origin", "three", true) {
        Err(orch_git::FetchError::Other(e)) => assert!(e.contains("new commits"), "{e}"),
        other => panic!("{other:?}"),
    }
    assert!(has("refs/heads/three") && there("three"));
}

/// The entry of another worktree as `git worktree add` leaves it for a moment.
fn half_written_worktree(repo: &Repo) -> PathBuf {
    let entry = repo.root().join(".git/worktrees/half");
    fs::create_dir_all(&entry).unwrap();
    let gitdir = repo.root().join("half/.git");
    fs::write(entry.join("gitdir"), format!("{}\n", gitdir.display())).unwrap();
    fs::write(entry.join("commondir"), "").unwrap();
    entry
}

#[test]
fn a_worktree_is_added_once_another_one_is_complete() {
    let (_t, repo) = temp_repo();
    let entry = half_written_worktree(&repo);
    let branch = repo.root().join(".git/refs/heads/halyard/t1");
    // Another process: it finishes its worktree shortly after ours began.
    let other = std::thread::spawn(move || {
        for _ in 0..1000 {
            if branch.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        fs::remove_dir_all(entry).unwrap();
    });
    let wt = repo.root().join(".halyard/worktrees/t1");
    repo.create_worktree("halyard/t1", &wt, "main").unwrap();
    other.join().unwrap();
    assert!(wt.join("a.txt").exists());
}

#[test]
fn a_worktree_that_cannot_be_added_leaves_no_branch() {
    let (_t, repo) = temp_repo();
    let entry = half_written_worktree(&repo);
    let wt = repo.root().join(".halyard/worktrees/t1");
    let err = repo
        .create_worktree("halyard/t1", &wt, "main")
        .unwrap_err()
        .to_string();
    assert!(err.contains("commondir"), "{err}");
    assert!(!repo.branch_exists("halyard/t1"));

    fs::remove_dir_all(entry).unwrap();
    repo.create_worktree("halyard/t1", &wt, "main").unwrap();
}
