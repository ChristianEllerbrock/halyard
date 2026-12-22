//! New builds of Halyard: looks for them, downloads one when asked and restarts into it. The
//! footer and the About page show the state. The work itself is in the `orch-update` crate.

use crate::panels::build_number;
use crate::settings_dialog::{self, Section};
use crate::state::AppModel;
use crate::zoom::zpx;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::gpui::{
    AnyElement, App, AppContext as _, Context, Entity, Global, IntoElement, ParentElement as _,
    Styled as _, div,
};
use orch_update::{Install, Release, Source};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Setting: "off" stops the automatic checks.
const CHECK_KEY: &str = "update.check";
const FIRST_CHECK: Duration = Duration::from_secs(10);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    /// Not checked yet.
    Unknown,
    /// No newer build.
    Current,
    Available(Release),
    Downloading(Release),
    /// Downloaded and checked.
    Ready(Release, PathBuf),
    Installing(Release, PathBuf),
}

pub struct Updater {
    state: State,
    checking: bool,
    error: Option<String>,
    source: Source,
    /// Found out at the first check.
    install: Option<Install>,
    /// Bytes of the running download.
    received: Arc<AtomicU64>,
}

struct GlobalUpdater(Entity<Updater>);
impl Global for GlobalUpdater {}

/// Set up the updater and its regular checks (none in a development build).
pub fn init(cx: &mut App) {
    let mut source = Source::github();
    // To try updates against a server on this machine; not in released builds.
    if cfg!(debug_assertions)
        && let Ok(base) = std::env::var("HALYARD_UPDATE_URL")
    {
        source = Source::local(&base);
    }
    let updater = cx.new(|_| Updater {
        state: State::Unknown,
        checking: false,
        error: None,
        source,
        install: None,
        received: Arc::default(),
    });
    cx.set_global(GlobalUpdater(updater.clone()));
    if build_number().is_none() {
        return;
    }
    cx.spawn(async move |cx| {
        let mut wait = FIRST_CHECK;
        loop {
            cx.background_executor().timer(wait).await;
            wait = CHECK_EVERY;
            updater.update(cx, |u, cx| {
                if Updater::automatic(cx) {
                    u.check(false, cx);
                }
            });
        }
    })
    .detach();
}

fn downloads() -> PathBuf {
    orch_runtime::default_db_path().with_file_name("updates")
}

impl Updater {
    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalUpdater>().0.clone()
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn checking(&self) -> bool {
        self.checking
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Why this installation cannot update itself.
    pub fn manual_reason(&self) -> Option<&str> {
        match &self.install {
            Some(Install::Manual(why)) => Some(why),
            _ => None,
        }
    }

    /// Whether to look for new builds without being asked.
    pub fn automatic(cx: &App) -> bool {
        AppModel::global(cx).read(cx).setting(CHECK_KEY).as_deref() != Some("off")
    }

    pub fn set_automatic(&mut self, on: bool, cx: &mut Context<Self>) {
        let saved = AppModel::global(cx)
            .read(cx)
            .set_setting(CHECK_KEY, (!on).then_some("off"));
        self.error = saved.err().map(|e| format!("not saved: {e:#}"));
        cx.notify();
    }

    pub fn busy(&self) -> bool {
        matches!(self.state, State::Downloading(_) | State::Installing(..))
    }

    /// Look for a newer build. Only a check the user `asked` for reports that it failed.
    pub fn check(&mut self, asked: bool, cx: &mut Context<Self>) {
        let Some(current) = build_number() else {
            return;
        };
        if self.checking || self.busy() {
            return;
        }
        self.checking = true;
        if asked {
            self.error = None;
        }
        cx.notify();
        let (source, install) = (self.source.clone(), self.install.clone());
        let job = cx.background_executor().spawn(async move {
            let install = install.unwrap_or_else(Install::detect);
            let found = orch_update::check(&source, current, &install);
            if matches!(found, Ok(None)) {
                // What is there belongs to an update that is done.
                let _ = orch_update::clear(&downloads());
            }
            (install, found)
        });
        cx.spawn(async move |this, cx| {
            let (install, found) = job.await;
            let _ = this.update(cx, |this, cx| {
                this.checking = false;
                this.install = Some(install);
                match found {
                    Ok(found) if !this.busy() => this.found(found),
                    Ok(_) => {}
                    Err(e) if asked => this.error = Some(format!("{e:#}")),
                    Err(e) => tracing::warn!("looking for a new build failed: {e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn found(&mut self, release: Option<Release>) {
        match (release, &self.state) {
            (None, _) => self.state = State::Current,
            // Already downloaded.
            (Some(new), State::Ready(old, _)) if new == *old => {}
            (Some(new), _) => self.state = State::Available(new),
        }
    }

    /// The button's action in the current state.
    fn act(&mut self, cx: &mut Context<Self>) {
        match &self.state {
            State::Available(release) if release.package.is_some() => {
                let release = release.clone();
                self.download(release, cx)
            }
            State::Available(release) => cx.open_url(&format!(
                "{}/tag/build-{}",
                orch_update::RELEASES_PAGE,
                release.number
            )),
            State::Ready(..) => crate::workspace::restart_to_update(true, cx),
            _ => {}
        }
    }

    /// Download `release`, then restart into it.
    fn download(&mut self, release: Release, cx: &mut Context<Self>) {
        let Some(package) = release.package.clone() else {
            return;
        };
        self.error = None;
        self.state = State::Downloading(release.clone());
        self.received = Arc::default();
        cx.notify();
        let (source, received) = (self.source.clone(), self.received.clone());
        let job = cx.background_executor().spawn(async move {
            orch_update::download(&source, &package, &downloads(), |n| {
                received.store(n, Ordering::Relaxed)
            })
        });
        cx.spawn(async move |this, cx| {
            let done = job.await;
            let _ = this.update(cx, |this, cx| {
                match done {
                    Ok(file) => {
                        this.state = State::Ready(release, file);
                        crate::workspace::restart_to_update(false, cx);
                    }
                    Err(e) => {
                        this.error = Some(format!("{e:#}"));
                        this.state = State::Available(release);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        // Redraw the percentage while it runs.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let running = this.update(cx, |this, cx| {
                    cx.notify();
                    matches!(this.state, State::Downloading(_))
                });
                if !running.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Put the downloaded build in place and start it. Halyard keeps running if that fails.
    pub fn install_and_restart(&mut self, cx: &mut Context<Self>) {
        let (State::Ready(release, file), Some(install)) = (&self.state, &self.install) else {
            return;
        };
        let (release, file, install) = (release.clone(), file.clone(), install.clone());
        self.error = None;
        self.state = State::Installing(release.clone(), file.clone());
        cx.notify();
        let (package, number) = (file.clone(), release.number);
        let job = cx
            .background_executor()
            .spawn(async move { install.install(&package, number) });
        cx.spawn(async move |this, cx| {
            let done = job.await;
            let _ = this.update(cx, |this, cx| {
                match done {
                    Ok(program) => cx.defer(move |cx| {
                        cx.set_restart_path(program);
                        cx.restart();
                    }),
                    Err(e) => {
                        this.error = Some(format!("{e:#}"));
                        this.state = State::Ready(release, file);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// What the button says; the flag tells whether it can be clicked.
    fn label(&self) -> Option<(String, bool)> {
        Some(match &self.state {
            State::Unknown | State::Current => return None,
            State::Available(r) if r.package.is_none() => {
                (format!("Build {} available", r.number), true)
            }
            State::Available(r) => (format!("Update to build {} & restart", r.number), true),
            State::Downloading(r) => {
                let size = r.package.as_ref().map_or(0, |p| p.size).max(1);
                let percent = self.received.load(Ordering::Relaxed) * 100 / size;
                (
                    format!("Downloading build {}: {percent} %", r.number),
                    false,
                )
            }
            State::Ready(r, _) => (format!("Restart to update to build {}", r.number), true),
            State::Installing(r, _) => (format!("Installing build {}\u{2026}", r.number), false),
        })
    }
}

/// The update button while there is a newer build; plain text while it is at work.
pub fn button(cx: &App) -> Option<AnyElement> {
    let (label, clickable) = Updater::global(cx).read(cx).label()?;
    Some(if clickable {
        Button::new("update")
            .xsmall()
            .primary()
            .label(label)
            .on_click(|_, _, cx| Updater::global(cx).update(cx, |u, cx| u.act(cx)))
            .into_any_element()
    } else {
        div()
            .text_color(cx.theme().muted_foreground)
            .child(label)
            .into_any_element()
    })
}

/// The main window's footer: on the left the summary of the tasks, on the right the running
/// build (a click shows what is new), and next to it the zoom and the update button with what went wrong.
pub fn footer(tasks: Option<String>, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let button = button(cx);
    let error = Updater::global(cx)
        .read(cx)
        .error()
        .filter(|_| button.is_some())
        .map(|e| format!("Update failed: {e}"));
    let build = match build_number() {
        Some(n) => format!("Build {n}"),
        None => "Development build".to_string(),
    };
    div()
        .flex_none()
        .h(zpx(26.))
        .w_full()
        .px_3()
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .bg(theme.title_bar)
        .border_t_1()
        .border_color(theme.border)
        .text_xs()
        .text_color(theme.muted_foreground)
        .children(tasks.map(|t| div().flex_none().child(t)))
        .child(div().flex_1())
        .children(error.map(|e| div().min_w_0().truncate().text_color(theme.danger).child(e)))
        .children(button.map(|b| div().flex_none().child(b)))
        .child(div().flex_none().child(crate::zoom::button()))
        .child(
            Button::new("build")
                .ghost()
                .xsmall()
                .label(build)
                .tooltip("What's new")
                .on_click(|_, window, cx| settings_dialog::open_at(Section::Changelog, window, cx)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn updater(state: State) -> Updater {
        Updater {
            state,
            checking: false,
            error: None,
            source: Source::github(),
            install: None,
            received: Arc::default(),
        }
    }

    fn release(number: u32) -> Release {
        Release {
            number,
            notes: String::new(),
            package: Some(orch_update::Package {
                name: "p".into(),
                url: "u".into(),
                size: 200,
                sha256: "s".into(),
            }),
        }
    }

    #[test]
    fn a_later_check_keeps_the_download_unless_there_is_a_newer_build() {
        let mut u = updater(State::Ready(release(8), "f".into()));
        u.found(Some(release(8)));
        assert_eq!(u.state, State::Ready(release(8), "f".into()));
        u.found(Some(release(9)));
        assert_eq!(u.state, State::Available(release(9)));
        u.found(None);
        assert_eq!(u.state, State::Current);
    }

    #[test]
    fn the_button_names_the_step() {
        let label = |s| updater(s).label();
        assert_eq!(label(State::Current), None);
        let say = |text: &str, on| Some((text.to_string(), on));
        assert_eq!(
            label(State::Available(release(8))),
            say("Update to build 8 & restart", true)
        );
        let manual = Release {
            package: None,
            ..release(8)
        };
        assert_eq!(
            label(State::Available(manual)),
            say("Build 8 available", true)
        );
        let u = updater(State::Downloading(release(8)));
        u.received.store(50, Ordering::Relaxed);
        assert_eq!(u.label(), say("Downloading build 8: 25 %", false));
    }
}
