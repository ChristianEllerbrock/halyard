//! How this Halyard was installed, and how to put a new build in its place.

use anyhow::{Context as _, Result, bail, ensure};
use std::path::{Path, PathBuf};
use std::process::Command;

const DEB_BINARY: &str = "/usr/bin/halyard";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    /// The macOS app (path of the .app).
    MacApp(PathBuf),
    /// The AppImage (path of the file).
    AppImage(PathBuf),
    /// Installed from the .deb: the system's package manager replaces it, after asking for
    /// the password.
    Deb,
    /// Cannot replace itself, with the reason.
    Manual(String),
}

impl Install {
    /// How the running program was installed.
    pub fn detect() -> Self {
        let Ok(exe) = std::env::current_exe().and_then(|e| e.canonicalize()) else {
            return Self::Manual("Halyard cannot find its own program file".into());
        };
        let image = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty());
        Self::of(&exe, image.map(PathBuf::from))
    }

    fn of(exe: &Path, appimage: Option<PathBuf>) -> Self {
        if cfg!(target_os = "macos") {
            let Some(app) = exe
                .ancestors()
                .nth(3)
                .filter(|a| a.extension().is_some_and(|e| e == "app"))
            else {
                return Self::Manual("Halyard does not run from its app".into());
            };
            // Started from the .dmg, or by macOS from a read-only copy of a downloaded app.
            if app.starts_with("/Volumes") || exe.iter().any(|c| c == "AppTranslocation") {
                return Self::Manual("Halyard must be in the Applications folder first".into());
            }
            return Self::if_writable(app, Self::MacApp(app.to_path_buf()));
        }
        if let Some(image) = appimage {
            return Self::if_writable(&image, Self::AppImage(image.clone()));
        }
        if exe == Path::new(DEB_BINARY) && Path::new("/var/lib/dpkg/info/halyard.list").exists() {
            return if in_path("pkexec") {
                Self::Deb
            } else {
                Self::Manual("the system has no password prompt for installing (pkexec)".into())
            };
        }
        Self::Manual("Halyard was not installed from one of its packages".into())
    }

    /// `then` if `path` can be replaced by this user.
    fn if_writable(path: &Path, then: Self) -> Self {
        let Some(dir) = path.parent() else {
            return Self::Manual("Halyard cannot find its folder".into());
        };
        let probe = dir.join(format!(".halyard-write-test-{}", std::process::id()));
        let ok = std::fs::write(&probe, b"").is_ok();
        let _ = std::fs::remove_file(&probe);
        if ok {
            then
        } else {
            Self::Manual(format!("you may not change files in {}", dir.display()))
        }
    }

    /// The release file for this installation (the names the packaging scripts give).
    pub(crate) fn package_name(&self, number: u32) -> Option<String> {
        let arch = std::env::consts::ARCH;
        match self {
            Self::MacApp(_) => {
                // As `uname -m` says it on a Mac.
                let arch = if arch == "aarch64" { "arm64" } else { arch };
                Some(format!("Halyard-build-{number}-macos-{arch}.dmg"))
            }
            Self::AppImage(_) => Some(format!("Halyard-build-{number}-linux-{arch}.AppImage")),
            Self::Deb => Some(format!("Halyard-build-{number}-linux-{arch}.deb")),
            Self::Manual(_) => None,
        }
    }

    /// Put build `number` from the downloaded `package` in place of the installed one. Returns
    /// what to start afterwards. On an error the installed build is still there.
    pub fn install(&self, package: &Path, number: u32) -> Result<PathBuf> {
        match self {
            Self::MacApp(app) => mac_app(package, app, number).map(|()| app.clone()),
            Self::AppImage(image) => appimage(package, image, number).map(|()| image.clone()),
            Self::Deb => deb(package).map(|()| DEB_BINARY.into()),
            Self::Manual(why) => bail!("Halyard cannot update itself: {why}"),
        }
    }
}

fn in_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|dir| dir.join(program).is_file()))
}

fn run(cmd: &mut Command) -> Result<String> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let out = cmd
        .output()
        .with_context(|| format!("could not run {name}"))?;
    if !out.status.success() {
        bail!("{name}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Start the new program once: it must run on this computer and be the expected build.
fn check_program(program: &Path, number: u32) -> Result<()> {
    let version = run(Command::new(program).arg("--version"))
        .context("the new build does not start on this computer")?;
    ensure!(
        version
            .strip_prefix(&format!("halyard build {number}"))
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_digit())),
        "the package contains '{}' instead of build {number}",
        version.trim()
    );
    Ok(())
}

/// A path next to `target` (same disk, so renaming is one step).
fn beside(target: &Path, what: &str) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    target.with_file_name(format!(".{name}.{what}-{}", std::process::id()))
}

fn appimage(package: &Path, image: &Path, number: u32) -> Result<()> {
    let new = beside(image, "new");
    let result = (|| {
        std::fs::copy(package, &new).context("could not copy the new build")?;
        make_executable(&new)?;
        check_program(&new, number)?;
        // The running program keeps its opened file.
        std::fs::rename(&new, image).context("could not replace the AppImage")
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    result
}

fn make_executable(file: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755))?;
    }
    let _ = file;
    Ok(())
}

fn mac_app(dmg: &Path, app: &Path, number: u32) -> Result<()> {
    let mount = dmg.with_extension("mount");
    std::fs::create_dir_all(&mount)?;
    let new = beside(app, "new");
    let _ = std::fs::remove_dir_all(&new);
    run(Command::new("/usr/bin/hdiutil")
        .args(["attach", "-quiet", "-nobrowse", "-readonly", "-mountpoint"])
        .arg(&mount)
        .arg(dmg))
    .context("could not open the package")?;
    let copied = run(Command::new("/usr/bin/ditto")
        .arg(mount.join("Halyard.app"))
        .arg(&new))
    .context("could not copy the new build");
    let _ = run(Command::new("/usr/bin/hdiutil")
        .args(["detach", "-quiet", "-force"])
        .arg(&mount));
    let _ = std::fs::remove_dir(&mount);
    let result = copied.and_then(|_| {
        run(Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&new))
        .context("the new build's signature is not valid")?;
        check_program(&new.join("Contents/MacOS/halyard"), number)?;
        swap(&new, app)
    });
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&new);
    }
    result
}

/// Replace folder `target` with `new`; puts the old one back if that fails.
fn swap(new: &Path, target: &Path) -> Result<()> {
    let old = beside(target, "old");
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(target, &old).context("could not move the installed build away")?;
    if let Err(e) = std::fs::rename(new, target) {
        std::fs::rename(&old, target)
            .with_context(|| format!("the installed build is now at {}", old.display()))?;
        return Err(e).context("could not put the new build in place");
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

fn deb(package: &Path) -> Result<()> {
    let out = Command::new("pkexec")
        .args(["/usr/bin/apt-get", "install", "-y", "--no-remove"])
        .arg(package)
        .output()
        .context("could not run pkexec")?;
    match out.status.code() {
        Some(0) => Ok(()),
        // pkexec: the prompt was closed, or the password was refused.
        Some(126 | 127) => bail!("the installation was not allowed"),
        _ => bail!(
            "the package could not be installed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "macos")]
    fn finds_the_mac_app() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Halyard.app");
        let exe = app.join("Contents/MacOS/halyard");
        std::fs::create_dir_all(&app).unwrap();
        assert_eq!(Install::of(&exe, None), Install::MacApp(app));
        for exe in [
            "/Users/me/target/debug/halyard",
            "/Volumes/Halyard/Halyard.app/Contents/MacOS/halyard",
            "/private/var/folders/x/AppTranslocation/1/d/Halyard.app/Contents/MacOS/halyard",
            "/no/such/folder/Halyard.app/Contents/MacOS/halyard",
        ] {
            let found = Install::of(Path::new(exe), None);
            assert!(matches!(found, Install::Manual(_)), "{exe}: {found:?}");
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn finds_the_appimage() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("Halyard.AppImage");
        let exe = Path::new("/tmp/.mount_x/usr/bin/halyard");
        assert_eq!(
            Install::of(exe, Some(image.clone())),
            Install::AppImage(image)
        );
        assert!(matches!(Install::of(exe, None), Install::Manual(_)));
    }

    #[test]
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    fn names_the_mac_package_like_the_packaging_script() {
        let app = Install::MacApp("/x/Halyard.app".into());
        let name = app.package_name(3).unwrap();
        assert_eq!(name, "Halyard-build-3-macos-arm64.dmg");
    }

    #[test]
    fn a_failed_swap_keeps_the_installed_build() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Halyard.app");
        std::fs::create_dir(&app).unwrap();
        std::fs::write(app.join("old"), "").unwrap();
        assert!(swap(&dir.path().join("missing"), &app).is_err());
        assert!(app.join("old").exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
