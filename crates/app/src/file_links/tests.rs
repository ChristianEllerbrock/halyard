use super::*;
use std::fs;

/// A project with a task's worktree inside, and a file outside of it.
struct Project {
    _dir: tempfile::TempDir,
    root: PathBuf,
    worktree: PathBuf,
}

impl Project {
    fn new(files: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("air");
        let worktree = root.join(".halyard/worktrees/e2598e65");
        fs::create_dir_all(&worktree).unwrap();
        fs::write(base.join("secret.txt"), "x").unwrap();
        for file in files {
            let path = worktree.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "x").unwrap();
        }
        Self {
            _dir: dir,
            root,
            worktree,
        }
    }

    fn places(&self) -> Places {
        Places {
            worktree: Some(self.worktree.to_string_lossy().into_owned()),
            root: Some(self.root.clone()),
            project: None,
            task: None,
            kept: None,
        }
    }

    fn linkify(&self, text: &str) -> Option<String> {
        self.places().linkify(text)
    }

    /// The link made for a file of the worktree.
    fn link(&self, shown: &str, file: &str) -> String {
        format!(
            "[{}](halyard-file:.halyard/worktrees/e2598e65/{file})",
            literal(shown)
        )
    }
}

fn in_project(rel: &str) -> Option<Lead> {
    Some(Lead::Project(rel.to_string()))
}

/// A plain word as a link's text: the temporary folder's name may hold "_".
fn literal(shown: &str) -> String {
    let mut out = String::new();
    if shown.starts_with('`') {
        out.push_str(shown);
    } else {
        escape(shown, &mut out);
    }
    out
}

#[test]
fn bare_names_in_a_named_folder() {
    let p = Project::new(&[
        "Logs/Seaplane/compare-chase-old-placeholder.png",
        "Logs/Seaplane/compare-chase-new-model.png",
        "Logs/Seaplane/game-chase-flight.png",
        "Logs/Seaplane/game-chase-turn.png",
        "Logs/Seaplane/close-nose.png",
    ]);
    let folder = p.worktree.join("Logs/Seaplane");
    let text = format!(
        "All are in {}/:\n\
         Old and new: compare-chase-old-placeholder.png and compare-chase-new-model.png\n\
         In the game: game-chase-flight.png, game-chase-turn.png\n\
         The rest: the other close-*, cockpit-* pictures",
        folder.display()
    );
    let mut expected = text.clone();
    for name in [
        "compare-chase-old-placeholder.png",
        "compare-chase-new-model.png",
        "game-chase-flight.png",
        "game-chase-turn.png",
    ] {
        expected = expected.replace(name, &p.link(name, &format!("Logs/Seaplane/{name}")));
    }
    assert_eq!(p.linkify(&text).unwrap(), expected);
}

#[test]
fn absolute_relative_and_missing() {
    let p = Project::new(&["src/main.rs", "Makefile"]);
    let abs = p.worktree.join("src/main.rs").display().to_string();
    assert_eq!(
        p.linkify(&format!("See {abs}.")).unwrap(),
        format!("See {}.", p.link(&abs, "src/main.rs"))
    );
    assert_eq!(
        p.linkify("(src/main.rs) and `Makefile`").unwrap(),
        format!(
            "({}) and {}",
            p.link("src/main.rs", "src/main.rs"),
            p.link("`Makefile`", "Makefile")
        )
    );
    // Ordinary words are not looked up, missing files and folders are no links.
    assert_eq!(
        p.linkify("Makefile, src/lib.rs, `other.rs`, src/ and e.g. this"),
        None
    );
}

#[test]
fn line_numbers() {
    let p = Project::new(&["src/main.rs"]);
    for shown in ["src/main.rs:12", "src/main.rs:12:5"] {
        assert_eq!(
            p.linkify(&format!("At {shown}: here")).unwrap(),
            format!("At {}: here", p.link(shown, "src/main.rs"))
        );
    }
    assert_eq!(
        p.places().link_target("src/main.rs:12"),
        in_project(".halyard/worktrees/e2598e65/src/main.rs")
    );
    assert_eq!(without_line("a:b"), None);
}

#[test]
fn nothing_outside_the_project() {
    let p = Project::new(&["a.txt"]);
    let secret = p.root.parent().unwrap().join("secret.txt");
    std::os::unix::fs::symlink(&secret, p.worktree.join("link.txt")).unwrap();
    std::os::unix::fs::symlink(p.root.parent().unwrap(), p.worktree.join("up")).unwrap();
    let text = format!(
        "{} ../../../../secret.txt link.txt up/secret.txt `{}`",
        secret.display(),
        p.root.parent().unwrap().display(),
    );
    assert_eq!(p.linkify(&text), None);
    // A folder outside lends no names either.
    let outside = format!("In {}/: secret.txt", p.root.parent().unwrap().display());
    assert_eq!(p.linkify(&outside), None);
    let places = p.places();
    for url in [
        "halyard-file:../secret.txt",
        "halyard-file:.halyard/worktrees/e2598e65/link.txt",
        "halyard-file:%2E%2E/secret.txt",
        "file:///etc/hosts",
        "/etc/hosts",
        &secret.display().to_string(),
        "vscode://file/a.txt",
        "#1",
        "https://example.com/a.txt",
    ] {
        assert_eq!(places.link_target(url), None, "{url}");
    }
    // A symlink that stays inside leads to the file it names.
    std::os::unix::fs::symlink(p.worktree.join("a.txt"), p.worktree.join("same.txt")).unwrap();
    assert_eq!(p.linkify("same.txt").unwrap(), p.link("same.txt", "a.txt"));
}

#[test]
fn leaves_code_blocks_links_and_urls() {
    let p = Project::new(&["a.txt", "docs/a.txt"]);
    for text in [
        "```\na.txt\n```",
        "    a.txt",
        "[a.txt](https://example.com/a.txt) and [the file][r]\n\n[r]: a.txt",
        "[see a.txt](docs/a.txt)",
        "https://example.com/docs/a.txt and <http://x.org/a.txt> and www.a.txt",
        "![a.txt](a.txt)",
        "<div>a.txt</div>",
    ] {
        assert_eq!(p.linkify(text), None, "{text}");
    }
    // An existing link to a file still opens it.
    assert_eq!(
        p.places().link_target("docs/a.txt"),
        in_project(".halyard/worktrees/e2598e65/docs/a.txt")
    );
    // "!" before a name must not make a picture of it.
    assert_eq!(
        p.linkify("Done!`a.txt`").unwrap(),
        format!("Done\\!{}", p.link("`a.txt`", "a.txt"))
    );
}

#[test]
fn spaces_brackets_and_underscores() {
    let p = Project::new(&["My Shots/shot 1 (b).png", "a_b_c.txt", "app/[id].tsx"]);
    let linked = p.linkify("`My Shots/shot 1 (b).png`").unwrap();
    assert_eq!(
        linked,
        "[`My Shots/shot 1 (b).png`](halyard-file:.halyard/worktrees/e2598e65/\
         My%20Shots/shot%201%20%28b%29.png)"
    );
    let url = linked.split("](").nth(1).unwrap().trim_end_matches(')');
    assert_eq!(
        p.places().link_target(url),
        in_project(".halyard/worktrees/e2598e65/My Shots/shot 1 (b).png")
    );
    assert_eq!(
        p.linkify("a_b_c.txt and a\\_b\\_c.txt").unwrap(),
        format!(
            "{} and {}",
            p.link("a_b_c.txt", "a_b_c.txt"),
            p.link("a_b_c.txt", "a_b_c.txt")
        )
    );
    assert_eq!(
        p.linkify("app/[id].tsx").unwrap(),
        p.link("app/[id].tsx", "app/%5Bid%5D.tsx")
    );
    // What is shown reads as before.
    let tree = markdown::to_mdast(&p.linkify("x app/[id].tsx y").unwrap(), &Default::default());
    assert_eq!(tree.unwrap().to_string(), "x app/[id].tsx y");
}

#[test]
fn a_merged_task_opens_the_projects_copy() {
    let p = Project::new(&[]);
    fs::create_dir_all(p.root.join("Logs")).unwrap();
    fs::write(p.root.join("Logs/a.png"), "x").unwrap();
    fs::remove_dir_all(&p.worktree).unwrap();
    let abs = p.worktree.join("Logs/a.png").display().to_string();
    let link = "[a.png](halyard-file:Logs/a.png)";
    assert_eq!(
        p.linkify("Logs/a.png").unwrap(),
        "[Logs/a.png](halyard-file:Logs/a.png)"
    );
    assert_eq!(
        p.linkify(&abs).unwrap(),
        format!("[{}](halyard-file:Logs/a.png)", literal(&abs))
    );
    assert_eq!(
        p.linkify(&format!("In {}/: a.png", p.worktree.join("Logs").display()))
            .unwrap(),
        format!("In {}/: {link}", p.worktree.join("Logs").display())
    );
    // A link made before the merge still works.
    assert_eq!(
        p.places()
            .link_target("halyard-file:.halyard/worktrees/e2598e65/Logs/a.png"),
        in_project("Logs/a.png")
    );
    // Tool lines open the same copy, also a file that is gone altogether.
    let places = Places {
        project: Some(orch_core::model::ProjectId::new()),
        ..p.places()
    };
    let Some(OpenTarget::File { path, .. }) = places.open_target("gone.txt") else {
        panic!("no target");
    };
    assert_eq!(path, "gone.txt");
}

#[test]
fn a_cache_entry_counts_for_its_text_and_state() {
    let mut cache: LinkCache<usize, u8> = LinkCache::default();
    assert!(cache.want(0, "a", 1));
    assert!(!cache.want(0, "a", 1), "being worked out");
    cache.store(0, "a".into(), 1, Some("[a](x)".into()));
    assert!(!cache.want(0, "a", 1));
    assert_eq!(cache.shown(0, "a"), "[a](x)");
    assert_eq!(cache.shown(0, "ab"), "ab");
    assert!(cache.want(0, "a", 2));
}

#[test]
fn a_kept_picture_comes_after_the_worktree_and_the_project() {
    let p = Project::new(&["Logs/Seaplane/close-nose.png"]);
    let store = tempfile::tempdir().unwrap();
    let kept = store.path().canonicalize().unwrap().join("task");
    fs::create_dir_all(kept.join("Logs/Seaplane")).unwrap();
    for name in ["close-nose.png", "close-tail.png"] {
        fs::write(kept.join("Logs/Seaplane").join(name), "x").unwrap();
    }
    let task = TaskId::new();
    let places = Places {
        project: Some(ProjectId::new()),
        task: Some(task),
        kept: Some(kept.clone()),
        ..p.places()
    };
    let nose = "halyard-file:.halyard/worktrees/e2598e65/Logs/Seaplane/close-nose.png";
    let in_worktree = ".halyard/worktrees/e2598e65/Logs/Seaplane/close-nose.png";
    assert_eq!(places.link_target(nose), in_project(in_worktree));

    // Merged: the worktree is gone.
    fs::remove_dir_all(&p.worktree).unwrap();
    let merged = Places {
        worktree: None,
        ..places.clone()
    };
    let lead = |name: &str| Some(Lead::Kept(format!("Logs/Seaplane/{name}")));
    assert_eq!(merged.link_target(nose), lead("close-nose.png"));
    let folder = p.worktree.join("Logs/Seaplane");
    let text = format!("All are in {}/:\nclose-tail.png", folder.display());
    let linked = merged.linkify(&text).unwrap();
    assert!(
        linked.contains("[close-tail.png](halyard-file:Logs/Seaplane/close-tail.png)"),
        "{linked}"
    );
    let url = "halyard-file:Logs/Seaplane/close-tail.png";
    assert_eq!(merged.link_target(url), lead("close-tail.png"));
    assert_eq!(
        merged.tooltip(url),
        format!(
            "Kept by Halyard: {}",
            kept.join("Logs/Seaplane/close-tail.png").display()
        )
    );
    assert_eq!(
        merged.open_target(&folder.join("close-tail.png").display().to_string()),
        Some(OpenTarget::Kept {
            task,
            path: "Logs/Seaplane/close-tail.png".into()
        })
    );
    // The project's own copy goes before the kept one.
    fs::create_dir_all(p.root.join("Logs/Seaplane")).unwrap();
    fs::write(p.root.join("Logs/Seaplane/close-nose.png"), "x").unwrap();
    assert_eq!(
        merged.link_target(nose),
        in_project("Logs/Seaplane/close-nose.png")
    );
}

#[test]
fn nothing_outside_the_kept_folder() {
    let p = Project::new(&[]);
    let store = tempfile::tempdir().unwrap();
    let base = store.path().canonicalize().unwrap();
    let kept = base.join("task");
    fs::create_dir_all(&kept).unwrap();
    fs::write(base.join("halyard.db"), "x").unwrap();
    fs::write(kept.join(".halyard-left-out.json"), "{}").unwrap();
    std::os::unix::fs::symlink(base.join("halyard.db"), kept.join("db.png")).unwrap();
    let places = Places {
        kept: Some(kept.clone()),
        ..p.places()
    };
    let abs = base.join("halyard.db").display().to_string();
    for url in [
        "halyard-file:../halyard.db",
        "halyard-file:%2E%2E/halyard.db",
        "halyard-file:db.png",
        "halyard-file:.halyard-left-out.json",
        "../halyard.db",
        &abs,
    ] {
        assert_eq!(places.link_target(url), None, "{url}");
    }
    assert_eq!(places.linkify("`db.png` and ../halyard.db"), None);
    assert_eq!(kept::resolve(&kept, "../halyard.db"), None);
    assert_eq!(kept::resolve(&kept, &abs), None);
}

#[test]
fn links_of_a_file_start_at_its_folder() {
    let p = Project::new(&[
        "topic/sub/report.md",
        "topic/sub/other.md",
        "topic/sub/C# notes.md",
        "topic/data/a.json",
    ]);
    let worktree = ".halyard/worktrees/e2598e65";
    let report = format!("{worktree}/topic/sub/report.md");
    let places = Places::beside(ProjectId::new(), p.root.clone(), &report);
    let found = |file: &str| in_project(&format!("{worktree}/{file}"));
    for (url, file) in [
        ("../data/a.json", "topic/data/a.json"),
        ("other.md", "topic/sub/other.md"),
        ("./other.md#section", "topic/sub/other.md"),
        ("other.md#", "topic/sub/other.md"),
        ("../data/a.json#a/b", "topic/data/a.json"),
        ("C#%20notes.md", "topic/sub/C# notes.md"),
        ("C%23%20notes.md#top", "topic/sub/C# notes.md"),
    ] {
        assert_eq!(places.link_target(url), found(file), "{url}");
    }
    // Not from the project's folder or the worktree, and a section alone leads nowhere.
    for url in [
        "topic/data/a.json",
        "data/a.json",
        "#section",
        "no.md#other.md",
    ] {
        assert_eq!(places.link_target(url), None, "{url}");
    }
}

#[test]
fn links_of_a_file_stay_in_the_project() {
    let p = Project::new(&["topic/report.md"]);
    let base = p.root.parent().unwrap();
    let secret = base.join("secret.txt");
    fs::write(p.root.join("README.md"), "x").unwrap();
    std::os::unix::fs::symlink(&secret, p.worktree.join("topic/link.txt")).unwrap();
    std::os::unix::fs::symlink(base, p.worktree.join("topic/up")).unwrap();
    let places = Places::beside(
        ProjectId::new(),
        p.root.clone(),
        ".halyard/worktrees/e2598e65/topic/report.md",
    );
    // Out of the worktree, but still in the project.
    assert_eq!(
        places.link_target("../../../../README.md"),
        in_project("README.md")
    );
    for url in [
        "../../../../../secret.txt",
        "../../../../../secret.txt#part",
        "%2E%2E/%2E%2E/%2E%2E/%2E%2E/%2E%2E/secret.txt",
        "link.txt",
        "link.txt#part",
        "up/secret.txt",
        &format!("file://{}", secret.display()),
        "file:///etc/hosts#x",
        "vscode://file/report.md",
        "x-apple.systempreferences:com.apple.preference.security",
        "javascript:alert(1)",
    ] {
        assert_eq!(places.link_target(url), None, "{url}");
    }
}

#[test]
fn links_of_a_text_about_a_project_start_at_its_folder() {
    let p = Project::new(&[]);
    fs::write(p.root.join("README.md"), "x").unwrap();
    let places = Places::of_project(ProjectId::new(), p.root.clone());
    assert_eq!(places.link_target("README.md"), in_project("README.md"));
    assert_eq!(places.link_target("../secret.txt"), None);
    assert!(places.opens(Lead::Project("README.md".into())).is_some());
}
