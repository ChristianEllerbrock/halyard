//! A Markdown file as a PDF: rendered to HTML and printed by an installed browser of the
//! Chrome family, without a window. The text may come from web sites (a research report), so
//! the page runs no scripts and loads nothing from the network.

use anyhow::{Context as _, Result, bail};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const STYLE: &str = include_str!("pdf.css");
/// Only our style, and pictures from the disk.
const POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src file:";
const TIMEOUT: Duration = Duration::from_secs(60);

/// Write `markdown` as a PDF to `to`. `dir` is the folder its pictures are relative to.
/// Blocks for a few seconds.
pub fn export(markdown: &str, dir: &Path, to: &Path) -> Result<()> {
    let browser = find_browser().context(
        "Halyard needs Google Chrome, Chromium, Microsoft Edge or Brave to make a PDF, and \
         found none of them.",
    )?;
    let page = page(markdown, dir)?;
    let mut temp = tempfile::Builder::new();
    temp.prefix("halyard-pdf-");
    // On Linux a browser installed as a snap sees neither /tmp nor hidden folders.
    let temp = match to.parent().filter(|_| cfg!(target_os = "linux")) {
        Some(beside) => temp.tempdir_in(beside),
        None => temp.tempdir(),
    }
    .context("no temporary folder")?;
    let (html, pdf) = (temp.path().join("page.html"), temp.path().join("page.pdf"));
    std::fs::write(&html, page)?;
    print(&browser, temp.path(), &html, &pdf)?;
    if !std::fs::read(&pdf).is_ok_and(|b| b.starts_with(b"%PDF")) {
        bail!("{} made no PDF.", browser.display());
    }
    std::fs::copy(&pdf, to).with_context(|| format!("Cannot write {}", to.display()))?;
    Ok(())
}

fn print(browser: &Path, temp: &Path, html: &Path, pdf: &Path) -> Result<()> {
    let with = |flag: &str, path: &Path| {
        let mut arg = std::ffi::OsString::from(flag);
        arg.push(path);
        arg
    };
    let mut child = Command::new(browser)
        .args([
            "--headless",
            "--disable-gpu",
            "--disable-extensions",
            "--disable-background-networking",
            "--no-first-run",
            "--no-default-browser-check",
            // Never ask for the user's keychain.
            "--use-mock-keychain",
            "--password-store=basic",
            "--no-pdf-header-footer",
        ])
        // Its own profile: independent of a browser that is open.
        .arg(with("--user-data-dir=", &temp.join("profile")))
        .arg(with("--print-to-pdf=", pdf))
        .arg(file_url(html))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("Cannot start {}", browser.display()))?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                bail!("{} failed ({status}).", browser.display());
            }
            return Ok(());
        }
        if start.elapsed() > TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{} did not finish within a minute.", browser.display());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn find_browser() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        let folders = [
            Some(PathBuf::from("/Applications")),
            std::env::home_dir().map(|h| h.join("Applications")),
        ];
        let names = [
            "Google Chrome",
            "Chromium",
            "Microsoft Edge",
            "Brave Browser",
        ];
        names
            .iter()
            .flat_map(|n| {
                folders
                    .iter()
                    .flatten()
                    .map(move |f| f.join(format!("{n}.app/Contents/MacOS/{n}")))
            })
            .find(|p| p.is_file())
    } else {
        let path = std::env::var_os("PATH")?;
        [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
            "brave-browser",
        ]
        .iter()
        .flat_map(|n| std::env::split_paths(&path).map(move |d| d.join(n)))
        .find(|p| p.is_file())
    }
}

/// The whole HTML page.
fn page(markdown: &str, dir: &Path) -> Result<String> {
    // Raw HTML and script links in the text come out as harmless text.
    let body = markdown::to_html_with_options(markdown, &markdown::Options::gfm())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let body = map_attribute(&body, "<a href=\"", |link| {
        // Others would point to a place on this computer, and name it in the PDF.
        let keep = ["https://", "http://", "mailto:", "#"];
        keep.iter()
            .any(|p| link.starts_with(p))
            .then(|| link.to_string())
    });
    let body = map_attribute(&body, "<img src=\"", |src| {
        let relative = !src.contains(':') && !src.starts_with('/') && !src.contains("..");
        relative.then(|| format!("{}/{src}", file_url(dir)))
    });
    let title = title(markdown).unwrap_or_default();
    Ok(format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{POLICY}\">\
         <title>{}</title><style>{STYLE}</style></head><body>{body}</body></html>",
        escape(&title)
    ))
}

/// Replace the values of an attribute that directly follows `start`; `None` empties it.
/// Quotes in texts are escaped, so `start` only matches real tags.
fn map_attribute(html: &str, start: &str, new: impl Fn(&str) -> Option<String>) -> String {
    let mut parts = html.split(start);
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let (value, rest) = part.split_once('"').unwrap_or((part, ""));
        match new(value) {
            Some(value) => {
                out.push_str(start);
                out.push_str(&value);
                out.push('"');
            }
            // The tag stays, without the attribute.
            None => out.push_str(start.split(' ').next().unwrap_or_default()),
        }
        out.push_str(rest);
    }
    out
}

/// The first heading, for the PDF's title.
fn title(markdown: &str) -> Option<String> {
    let line = markdown.lines().find_map(|l| l.strip_prefix("# "))?;
    Some(line.trim().trim_end_matches('#').trim().to_string())
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;")
}

fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for b in path.to_string_lossy().bytes() {
        match b {
            b'/' | b'-' | b'_' | b'.' | b'~' => url.push(b as char),
            _ if b.is_ascii_alphanumeric() => url.push(b as char),
            _ => url.push_str(&format!("%{b:02X}")),
        }
    }
    url
}

/// The name offered for the PDF. Every topic has a `report.md`, so that one is named after
/// its folder.
pub fn file_name(path: &str) -> String {
    let mut parts = path.rsplit('/');
    let file = parts.next().unwrap_or(path);
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    match parts.next() {
        Some(folder) if stem == "report" => format!("{folder}-report.pdf"),
        _ => format!("{stem}.pdf"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(markdown: &str) -> String {
        let page = page(markdown, Path::new("/a b/t")).unwrap();
        let (_, body) = page.split_once("<body>").unwrap();
        body.split_once("</body>").unwrap().0.trim().to_string()
    }

    #[test]
    fn tables_and_links_come_out() {
        let html = body("| a | b |\n|---|--:|\n| 1 | [x](https://a.de/?a=1&b=2) |");
        assert!(html.contains("<table>") && html.contains("align=\"right\""));
        assert!(html.contains("<a href=\"https://a.de/?a=1&amp;b=2\">x</a>"));
    }

    #[test]
    fn nothing_in_the_text_becomes_code() {
        let html = body("<script>alert(1)</script>\n\n[x](javascript:alert(1)) <b onclick=\"x\">");
        assert!(!html.contains("<script") && !html.contains("<b "), "{html}");
        assert!(!html.contains("javascript:"), "{html}");
        let page = page("# A </title><script>", Path::new("/")).unwrap();
        assert!(page.contains("<title>A &lt;/title>&lt;script></title>"));
    }

    #[test]
    fn local_links_go_and_local_pictures_stay() {
        assert_eq!(body("[data](data/debt.json)"), "<p><a>data</a></p>");
        assert_eq!(
            body("![c](img/c.png)"),
            "<p><img src=\"file:///a%20b/t/img/c.png\" alt=\"c\" /></p>"
        );
        for src in ["https://a.de/x.png", "../x.png", "/x.png", "//a.de/x.png"] {
            let html = body(&format!("![c]({src})"));
            assert_eq!(html, "<p><img alt=\"c\" /></p>", "{src}");
        }
    }

    #[test]
    fn names() {
        assert_eq!(file_name("town/report.md"), "town-report.pdf");
        assert_eq!(file_name("report.md"), "report.pdf");
        assert_eq!(file_name("docs/ui.design.md"), "ui.design.pdf");
    }

    /// Needs an installed browser: `cargo test -p orch-app pdf -- --ignored`. With
    /// `HALYARD_PDF_FROM` and `HALYARD_PDF_TO` it converts that file, to look at.
    #[test]
    #[ignore]
    fn a_browser_prints_it() {
        let temp = tempfile::tempdir().unwrap();
        let to = std::env::var_os("HALYARD_PDF_TO")
            .map_or_else(|| temp.path().join("ä b.pdf"), PathBuf::from);
        let from = std::env::var_os("HALYARD_PDF_FROM").map(PathBuf::from);
        let text = from.as_ref().map_or("# Hello\n\nWorld".into(), |f| {
            std::fs::read_to_string(f).unwrap()
        });
        let dir = from
            .as_ref()
            .and_then(|f| f.parent())
            .unwrap_or(temp.path());
        export(&text, dir, &to).unwrap();
        assert!(std::fs::read(&to).unwrap().starts_with(b"%PDF"));
    }
}
