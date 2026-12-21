//! Tells the app which commit it was built from (shown on the About page and by
//! `halyard --version`). Without git, for example from a source archive, it stays empty.

use std::path::Path;
use std::process::Command;

/// Everything the app is built from, relative to the repository.
const SOURCES: [&str; 4] = ["crates", "bin", "Cargo.toml", "Cargo.lock"];

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("--no-optional-locks")
            .args(args)
            .current_dir(&root)
            .output()
            .ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        out.status.success().then(|| text.trim().to_string())
    };
    // Look again when a source changes, and after a commit or checkout (which add a line
    // to HEAD's log).
    println!("cargo:rerun-if-changed=build.rs");
    for path in SOURCES {
        println!("cargo:rerun-if-changed={}", root.join(path).display());
    }
    if let Some(log) = git(&["rev-parse", "--git-path", "logs/HEAD"]) {
        let log = root.join(log);
        if log.exists() {
            println!("cargo:rerun-if-changed={}", log.display());
        }
    }
    let mut build = git(&["log", "-1", "--format=%h, %cs"]).unwrap_or_default();
    let mut status = vec!["status", "--porcelain", "--"];
    status.extend(SOURCES);
    if !build.is_empty() && git(&status).is_some_and(|s| !s.is_empty()) {
        build.push_str(", with uncommitted changes");
    }
    println!("cargo:rustc-env=HALYARD_BUILD={build}");
}
