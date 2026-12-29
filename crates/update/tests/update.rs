//! Check, download and install against a small local web server.

use orch_update::{Install, Package, Source, check, download, fetch_small};
use sha2::{Digest as _, Sha256};
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;
use std::path::Path;

/// Answers each request with the file of that path, 404 for others. Returns its address.
fn serve(files: Vec<(&'static str, Vec<u8>)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let first = lines.next().unwrap().unwrap();
            while lines.next().is_some_and(|l| !l.unwrap().is_empty()) {}
            let path = first.split(' ').nth(1).unwrap().to_string();
            let found = files.iter().find(|(p, _)| *p == path);
            let (status, body) = found.map_or(("404 Not Found", &[][..]), |(_, b)| ("200 OK", b));
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        }
    });
    base
}

fn sha(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

fn package(base: &str, bytes: &[u8]) -> Package {
    Package {
        name: "pkg".into(),
        url: format!("{base}/pkg"),
        size: bytes.len() as u64,
        sha256: sha(bytes),
    }
}

fn image(dir: &Path) -> Install {
    Install::AppImage(dir.join("Halyard.AppImage"))
}

#[test]
fn fetches_small_files() {
    let base = serve(vec![("/pic", vec![7; 100])]);
    let get = |path: &str, limit| fetch_small(&format!("{base}{path}"), false, limit);
    assert_eq!(get("/pic", 100).unwrap(), Some(vec![7; 100]));
    assert!(get("/pic", 50).is_err(), "too large");
    assert_eq!(get("/none", 100).unwrap(), None);
    assert!(
        fetch_small(&format!("{base}/pic"), true, 100).is_err(),
        "not https"
    );
}

#[test]
fn finds_newer_builds_only() {
    let arch = std::env::consts::ARCH;
    let name = format!("Halyard-build-8-linux-{arch}.AppImage");
    let release = |url: &str| {
        format!(
            r#"{{"tag_name":"build-8","body":"- New\n","assets":[
                {{"name":"other","browser_download_url":"x","size":1}},
                {{"name":"{name}","browser_download_url":"{url}","size":5,"digest":"sha256:AB"}}]}}"#
        )
    };
    let appimage = image(Path::new("/x"));
    let base = serve(vec![("/latest", release("https://elsewhere/pkg").into())]);
    let source = Source::local(&base);
    let found = check(&source, 7, &appimage).unwrap().unwrap();
    assert_eq!((found.number, found.notes.as_str()), (8, "- New"));
    assert_eq!(found.package, None, "not from the releases page");
    assert_eq!(check(&source, 8, &appimage).unwrap(), None);
    assert_eq!(check(&source, 9, &appimage).unwrap(), None);

    // The same answer, with the package where it belongs.
    let ok = Source {
        downloads: "https://elsewhere/".into(),
        ..source
    };
    let found = check(&ok, 7, &appimage).unwrap().unwrap();
    let package = found.package.unwrap();
    assert_eq!((package.name, package.sha256), (name, "ab".to_string()));
    let manual = check(&ok, 7, &Install::Manual("no".into())).unwrap();
    assert_eq!(manual.unwrap().package, None);
}

#[test]
fn no_release_yet_is_no_error() {
    let source = Source::local(&serve(vec![]));
    assert_eq!(check(&source, 1, &image(Path::new("/x"))).unwrap(), None);
    let bad = Source::local(&serve(vec![("/latest", b"<html>".to_vec())]));
    assert!(check(&bad, 1, &image(Path::new("/x"))).is_err());
}

#[test]
fn github_addresses_must_use_https() {
    let base = serve(vec![("/latest", b"{}".to_vec())]);
    let source = Source {
        https_only: true,
        ..Source::local(&base)
    };
    assert!(check(&source, 1, &image(Path::new("/x"))).is_err());
}

#[test]
fn downloads_are_checked_and_reused() {
    let dir = tempfile::tempdir().unwrap();
    let into = dir.path().join("updates");
    let bytes = vec![7u8; 200_000];
    let base = serve(vec![("/pkg", bytes.clone())]);
    let source = Source::local(&base);
    let good = package(&base, &bytes);

    for (what, bad) in [
        (
            "checksum",
            Package {
                sha256: sha(b"other"),
                ..good.clone()
            },
        ),
        (
            "size",
            Package {
                size: 10,
                ..good.clone()
            },
        ),
    ] {
        assert!(download(&source, &bad, &into, |_| {}).is_err(), "{what}");
        assert!(!into.join("pkg").exists(), "{what}");
    }

    let mut last = 0;
    let file = download(&source, &good, &into, |n| last = n).unwrap();
    assert_eq!((std::fs::read(&file).unwrap(), last), (bytes, 200_000));
    // The second time it is there already: the server is not asked.
    let gone = Source::local("http://127.0.0.1:1");
    download(&gone, &good, &into, |_| panic!("downloaded again")).unwrap();
}

#[test]
#[cfg(unix)]
fn replaces_the_appimage_only_with_the_expected_build() {
    let dir = tempfile::tempdir().unwrap();
    let install = image(dir.path());
    let target = dir.path().join("Halyard.AppImage");
    let new = dir.path().join("download");
    std::fs::write(&target, "old").unwrap();
    for bad in ["halyard build 80 (x)", "halyard build 7", "nonsense"] {
        std::fs::write(&new, format!("#!/bin/sh\necho '{bad}'\n")).unwrap();
        assert!(install.install(&new, 8).is_err(), "{bad}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
    }
    let script = "#!/bin/sh\necho 'halyard build 8 (abc, 2026-12-21)'\n";
    std::fs::write(&new, script).unwrap();
    assert_eq!(install.install(&new, 8).unwrap(), target);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), script);
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        2,
        "no leftovers"
    );
}

#[test]
#[cfg(target_os = "macos")]
fn replaces_the_mac_app_from_a_dmg() {
    use std::process::Command;
    let dir = tempfile::tempdir().unwrap();
    let run = |cmd: &mut Command| assert!(cmd.output().unwrap().status.success(), "{cmd:?}");
    let make_app = |app: &Path, build: u32| {
        let bin = app.join("Contents/MacOS");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(
            bin.join("halyard"),
            format!("#!/bin/sh\necho 'halyard build {build}'\n"),
        )
        .unwrap();
        run(Command::new("chmod").arg("+x").arg(bin.join("halyard")));
        std::fs::write(
            app.join("Contents/Info.plist"),
            "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>halyard</string>\
             <key>CFBundleIdentifier</key><string>test.halyard</string></dict></plist>",
        )
        .unwrap();
        run(Command::new("codesign")
            .args(["--force", "--sign", "-"])
            .arg(app));
    };
    let installed = dir.path().join("Applications/Halyard.app");
    make_app(&installed, 7);
    make_app(&dir.path().join("staging/Halyard.app"), 8);
    let dmg = dir.path().join("Halyard.dmg");
    run(Command::new("hdiutil")
        .args(["create", "-quiet", "-volname", "HalyardTest", "-srcfolder"])
        .arg(dir.path().join("staging"))
        .arg(&dmg));

    let install = Install::MacApp(installed.clone());
    let program = installed.join("Contents/MacOS/halyard");
    assert!(install.install(&dmg, 9).is_err(), "wrong build");
    assert!(
        std::fs::read_to_string(&program)
            .unwrap()
            .contains("build 7")
    );
    assert_eq!(install.install(&dmg, 8).unwrap(), installed);
    assert!(
        std::fs::read_to_string(&program)
            .unwrap()
            .contains("build 8")
    );
    let left = std::fs::read_dir(installed.parent().unwrap()).unwrap();
    assert_eq!(left.count(), 1, "no leftovers");
}

/// The step to the signing certificate and every one after it: a build signed with it installs
/// over an ad-hoc one and over one signed with it, and those two count as the same app. Signs
/// with scripts/sign-macos.sh, so it needs the certificate in a keychain:
/// `SIGN_KEYCHAIN=/path cargo test -p orch-update -- --ignored`
#[test]
#[cfg(target_os = "macos")]
#[ignore = "needs a signing certificate"]
fn installs_certificate_signed_builds() {
    use std::process::Command;
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/sign-macos.sh");
    let dir = tempfile::tempdir().unwrap();
    let run = |cmd: &mut Command| {
        let out = cmd.output().unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{cmd:?}: {text}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let make_app = |app: &Path, build: u32, identity: Option<&str>| {
        let bin = app.join("Contents/MacOS");
        std::fs::create_dir_all(&bin).unwrap();
        let source = dir.path().join("main.c");
        let code = format!(
            "#include <stdio.h>\nint main(void) {{ puts(\"halyard build {build}\"); return 0; }}\n"
        );
        std::fs::write(&source, code).unwrap();
        run(Command::new("cc")
            .arg(&source)
            .arg("-o")
            .arg(bin.join("halyard")));
        std::fs::write(
            app.join("Contents/Info.plist"),
            "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>halyard</string>\
             <key>CFBundleIdentifier</key><string>dev.halyard.test</string></dict></plist>",
        )
        .unwrap();
        let mut sign = Command::new(&script);
        sign.arg(app);
        match identity {
            Some(identity) => sign.env("SIGN_IDENTITY", identity),
            None => sign.env_remove("SIGN_IDENTITY"),
        };
        run(&mut sign);
    };
    let requirement = |app: &Path| run(Command::new("codesign").args(["-d", "-r-"]).arg(app));

    let installed = dir.path().join("Applications/Halyard.app");
    make_app(&installed, 7, Some("-"));
    assert!(requirement(&installed).contains("cdhash"));

    let mut before = None;
    for build in [8, 9] {
        let staging = dir.path().join(format!("staging-{build}"));
        make_app(&staging.join("Halyard.app"), build, None);
        let dmg = dir.path().join(format!("Halyard-{build}.dmg"));
        run(Command::new("hdiutil")
            .args(["create", "-quiet", "-volname", "HalyardTest", "-srcfolder"])
            .arg(&staging)
            .arg(&dmg));
        Install::MacApp(installed.clone())
            .install(&dmg, build)
            .unwrap();
        let now = requirement(&installed);
        assert!(now.contains("certificate"), "not signed: {now}");
        if let Some(before) = before.replace(now.clone()) {
            assert_eq!(before, now);
        }
    }
}
