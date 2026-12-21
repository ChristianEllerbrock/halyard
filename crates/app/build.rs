//! Tells the app its build number (`HALYARD_BUILD_NUMBER`, set by the release workflow; empty
//! for a development build) and which commit it was built from (empty without git, for example
//! from a source archive). Shown on the About page and by `halyard --version`.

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
    println!("cargo:rerun-if-env-changed=HALYARD_BUILD_NUMBER");
    for path in SOURCES {
        println!("cargo:rerun-if-changed={}", root.join(path).display());
    }
    if let Some(log) = git(&["rev-parse", "--git-path", "logs/HEAD"]) {
        let log = root.join(log);
        if log.exists() {
            println!("cargo:rerun-if-changed={}", log.display());
        }
    }
    let number = std::env::var("HALYARD_BUILD_NUMBER").unwrap_or_default();
    println!("cargo:rustc-env=HALYARD_NUMBER={number}");
    let mut commit = git(&["log", "-1", "--format=%h, %cs"]).unwrap_or_default();
    let mut status = vec!["status", "--porcelain", "--"];
    status.extend(SOURCES);
    if !commit.is_empty() && git(&status).is_some_and(|s| !s.is_empty()) {
        commit.push_str(", with uncommitted changes");
    }
    println!("cargo:rustc-env=HALYARD_COMMIT={commit}");
}
