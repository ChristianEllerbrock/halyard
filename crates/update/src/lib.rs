//! Finds, downloads and installs new builds of Halyard from its GitHub releases.
//!
//! All calls block; the app runs them on background threads. Nothing is replaced before the
//! download matches the checksum GitHub publishes for it and the new program has started once
//! and named the expected build.

mod install;

pub use install::Install;

use anyhow::{Context as _, Result, bail, ensure};
use sha2::{Digest as _, Sha256};
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Where all builds can be downloaded by hand.
pub const RELEASES_PAGE: &str = "https://github.com/ChristianEllerbrock/halyard/releases";

/// Where to look for releases.
#[derive(Debug, Clone)]
pub struct Source {
    /// Answers with the latest release, as GitHub's API does.
    pub latest: String,
    /// Packages are only downloaded from addresses that start with this.
    pub downloads: String,
    /// Refuse anything but https, also after a redirect.
    pub https_only: bool,
}

impl Source {
    pub fn github() -> Self {
        Self {
            latest: "https://api.github.com/repos/ChristianEllerbrock/halyard/releases/latest"
                .into(),
            downloads: format!("{RELEASES_PAGE}/download/"),
            https_only: true,
        }
    }

    /// For tests: a server on this machine that answers `/latest`.
    pub fn local(base: &str) -> Self {
        Self {
            latest: format!("{base}/latest"),
            downloads: format!("{base}/"),
            https_only: false,
        }
    }

    fn get(&self, url: &str, timeout: Duration) -> Result<ureq::Body> {
        http_get(url, self.https_only, timeout)
    }
}

fn http_get(url: &str, https_only: bool, timeout: Duration) -> Result<ureq::Body> {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(https_only)
        .user_agent("Halyard")
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_global(Some(timeout))
        .tls_config(tls)
        .build()
        .into();
    Ok(agent.get(url).call()?.into_body())
}

/// A small file, `limit` bytes at most; `None` when the server does not have it (404).
pub fn fetch_small(url: &str, https_only: bool, limit: u64) -> Result<Option<Vec<u8>>> {
    match http_get(url, https_only, Duration::from_secs(30)) {
        Ok(mut body) => Ok(Some(body.with_config().limit(limit).read_to_vec()?)),
        Err(e) if matches!(e.downcast_ref(), Some(ureq::Error::StatusCode(404))) => Ok(None),
        Err(e) => Err(e),
    }
}

/// SHA-256 of `text`, in hex.
pub fn sha256_hex(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

/// A build newer than the running one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub number: u32,
    /// What changed, as Markdown.
    pub notes: String,
    /// The package for this installation; `None` when it has to be downloaded by hand.
    pub package: Option<Package>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(serde::Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(serde::Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

/// The latest release if it is newer than build `current`.
pub fn check(source: &Source, current: u32, install: &Install) -> Result<Option<Release>> {
    let body = match source.get(&source.latest, Duration::from_secs(30)) {
        Ok(mut body) => body.read_to_string()?,
        // No release published yet.
        Err(e) if matches!(e.downcast_ref(), Some(ureq::Error::StatusCode(404))) => {
            return Ok(None);
        }
        Err(e) => return Err(e.context("could not ask GitHub for the latest build")),
    };
    parse(&body, source, current, install)
}

fn parse(json: &str, source: &Source, current: u32, install: &Install) -> Result<Option<Release>> {
    let api: ApiRelease = serde_json::from_str(json).context("unexpected answer from GitHub")?;
    let number: u32 = api
        .tag_name
        .strip_prefix("build-")
        .and_then(|n| n.parse().ok())
        .with_context(|| format!("unexpected release name '{}'", api.tag_name))?;
    if number <= current {
        return Ok(None);
    }
    let package = install.package_name(number).and_then(|name| {
        let asset = api.assets.into_iter().find(|a| a.name == name)?;
        let sha256 = asset.digest?.strip_prefix("sha256:")?.to_lowercase();
        asset
            .browser_download_url
            .starts_with(&source.downloads)
            .then_some(Package {
                name,
                url: asset.browser_download_url,
                size: asset.size,
                sha256,
            })
    });
    Ok(Some(Release {
        number,
        notes: api.body.unwrap_or_default().trim().to_string(),
        package,
    }))
}

/// Download `package` into `dir` (emptied first, except for this package already being there)
/// and check it. `progress` gets the bytes received so far.
pub fn download(
    source: &Source,
    package: &Package,
    dir: &Path,
    mut progress: impl FnMut(u64),
) -> Result<PathBuf> {
    let file = dir.join(&package.name);
    if file.is_file() && sha256(&file)? == package.sha256 {
        return Ok(file);
    }
    clear(dir)?;
    std::fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    let part = dir.join(format!("{}.part", package.name));
    let mut out = std::fs::File::create(&part)
        .with_context(|| format!("could not write to {}", dir.display()))?;
    let mut body = source
        .get(&package.url, Duration::from_secs(60 * 60))
        .context("the download failed")?
        .into_reader();
    let (mut buf, mut done, mut hash) = (vec![0; 64 * 1024], 0u64, Sha256::new());
    loop {
        let n = body.read(&mut buf).context("the download broke off")?;
        if n == 0 {
            break;
        }
        done += n as u64;
        ensure!(
            done <= package.size,
            "the download is larger than announced"
        );
        hash.update(&buf[..n]);
        out.write_all(&buf[..n])
            .context("could not save the download")?;
        progress(done);
    }
    out.sync_all().context("could not save the download")?;
    if hex(&hash.finalize()) != package.sha256 {
        let _ = std::fs::remove_file(&part);
        bail!("the download is damaged (its checksum is wrong)");
    }
    std::fs::rename(&part, &file)?;
    Ok(file)
}

/// Remove earlier downloads.
pub fn clear(dir: &Path) -> Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("could not empty {}", dir.display()))
        }
        _ => Ok(()),
    }
}

fn sha256(file: &Path) -> Result<String> {
    let mut file = std::fs::File::open(file)?;
    let (mut buf, mut hash) = (vec![0; 64 * 1024], Sha256::new());
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(hex(&hash.finalize()));
        }
        hash.update(&buf[..n]);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
