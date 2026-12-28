//! The About page of the settings dialog: the app's name, build number and commit, and updates.

use crate::panels::settings_ui as ui;
use crate::updater::{self, State, Updater};
use crate::zoom::zpx;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::gpui::{
    ClipboardItem, Context, IntoElement, ParentElement as _, Render, Styled as _, Window, div,
};

/// Goes up with every release; empty for a development build (see `build.rs`).
const NUMBER: &str = env!("HALYARD_NUMBER");
/// Commit and its date; empty when built without git.
const COMMIT: &str = env!("HALYARD_COMMIT");

/// The running build; `None` for a development build.
pub fn build_number() -> Option<u32> {
    NUMBER.parse().ok()
}

fn build() -> String {
    if NUMBER.is_empty() {
        "development build".to_string()
    } else {
        format!("build {NUMBER}")
    }
}

/// Build and commit in one line, e.g. "build 12 (d97d4ed, 2026-12-21)".
pub fn version() -> String {
    if COMMIT.is_empty() {
        build()
    } else {
        format!("{} ({COMMIT})", build())
    }
}

fn system() -> String {
    let os = match std::env::consts::OS {
        "macos" => "macOS",
        "linux" => "Linux",
        other => other,
    };
    format!("{os}, {}", std::env::consts::ARCH)
}

pub struct AboutPanel;

impl AboutPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        cx.observe(&Updater::global(cx), |_, _, cx| cx.notify())
            .detach();
        Self
    }

    fn updates(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let section = |rows: Vec<_>| ui::section("Updates", None, ui::card(rows, &theme), &theme);
        if build_number().is_none() {
            return section(vec![
                ui::block().child("Development builds do not look for updates."),
            ]);
        }
        let updater = Updater::global(cx);
        let button = updater::button(cx);
        let updater = updater.read(cx);
        let (status, notes) = match updater.state() {
            State::Unknown => (None, None),
            State::Current => (Some("This is the latest build.".to_string()), None),
            State::Available(r)
            | State::Downloading(r)
            | State::Ready(r, _)
            | State::Installing(r, _) => (
                Some(format!("Build {} is available.", r.number)),
                Some(r.notes.clone()),
            ),
        };
        let status = if updater.checking() {
            Some("Looking for a new build\u{2026}".to_string())
        } else {
            status
        };
        // Only matters once there is something to install.
        let manual = updater
            .manual_reason()
            .filter(|_| notes.is_some())
            .map(|why| format!("Install it from the download page: {why}."));
        let error = updater.error().map(|e| format!("Failed: {e}"));
        let (checking, busy) = (updater.checking(), updater.busy());
        let mut rows = vec![
            ui::block()
                .children(status)
                .children(manual.map(|m| div().text_color(theme.muted_foreground).child(m)))
                .children(error.map(|e| ui::error(e, &theme)))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .children(button)
                        .child(
                            Button::new("check-updates")
                                .small()
                                .label("Check now")
                                .disabled(checking || busy)
                                .on_click(|_, _, cx| {
                                    Updater::global(cx).update(cx, |u, cx| u.check(true, cx))
                                }),
                        ),
                ),
            ui::row(
                ui::label(
                    "Look for new builds automatically",
                    Some("Asks GitHub every 6 hours."),
                    &theme,
                ),
                Switch::new("auto-check")
                    .checked(Updater::automatic(cx))
                    .accessibility_label("Look for new builds automatically")
                    .on_click(|on: &bool, _, cx| {
                        let on = *on;
                        Updater::global(cx).update(cx, |u, cx| u.set_automatic(on, cx))
                    }),
            ),
        ];
        if let Some(n) = notes.filter(|n| !n.is_empty()) {
            rows.push(
                ui::block()
                    .gap_1()
                    .child(div().text_color(theme.muted_foreground).child("What's new"))
                    .child(TextView::markdown("release-notes", n)),
            );
        }
        section(rows)
    }
}

impl Render for AboutPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let line = |label: &'static str, value: String| {
            div()
                .flex()
                .gap_2()
                .child(div().w(zpx(80.)).flex_none().text_color(muted).child(label))
                .child(div().min_w_0().child(value))
        };
        let number = if NUMBER.is_empty() {
            "development"
        } else {
            NUMBER
        };
        let commit = if COMMIT.is_empty() { "unknown" } else { COMMIT };
        let info = ui::block()
            .child(line("Build", number.to_string()))
            .child(line("Commit", commit.to_string()))
            .child(line("System", system()));
        let copy = ui::block().items_start().child(
            Button::new("copy-version")
                .small()
                .label("Copy build info")
                .on_click(|_, _, cx| {
                    let text = format!("Halyard {}, {}", version(), system());
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }),
        );
        ui::page("about").child(
            ui::column()
                .child(ui::title(
                    "Halyard",
                    Some("Orchestrates AI coding agents, each in its own git worktree.".into()),
                    &theme,
                ))
                .child(ui::card([info, copy], &theme))
                .child(self.updates(cx)),
        )
    }
}
