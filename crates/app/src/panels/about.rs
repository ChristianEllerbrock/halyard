//! The About page of the settings dialog: the app's name, build number and commit, and updates.

use crate::updater::{self, State, Updater};
use crate::zoom::zpx;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::gpui::{
    ClipboardItem, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, StatefulInteractiveElement as _, Styled as _, Window, div,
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
        let heading = div()
            .pt_4()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child("UPDATES");
        let page = div().flex().flex_col().gap_2().text_sm().child(heading);
        if build_number().is_none() {
            return page.child("Development builds do not look for updates.");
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
        page.children(status)
            .children(manual.map(|m| div().text_color(theme.muted_foreground).child(m)))
            .children(error.map(|e| div().text_color(theme.danger).child(e)))
            .child(
                div()
                    .flex()
                    .flex_row()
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
            )
            .child(
                Checkbox::new("auto-check")
                    .checked(Updater::automatic(cx))
                    .label("Look for new builds automatically (asks GitHub every 6 hours)")
                    .on_click(|on: &bool, _, cx| {
                        let on = *on;
                        Updater::global(cx).update(cx, |u, cx| u.set_automatic(on, cx))
                    }),
            )
            .children(notes.filter(|n| !n.is_empty()).map(|n| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_color(theme.muted_foreground).child("What's new"))
                    .child(TextView::markdown("release-notes", n))
            }))
    }
}

impl Render for AboutPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let row = |label: &'static str, value: String| {
            div()
                .flex()
                .gap_2()
                .text_sm()
                .child(div().w(zpx(80.)).flex_none().text_color(muted).child(label))
                .child(div().min_w_0().child(value))
        };
        let number = if NUMBER.is_empty() {
            "development"
        } else {
            NUMBER
        };
        let commit = if COMMIT.is_empty() { "unknown" } else { COMMIT };
        div()
            .id("about")
            .size_full()
            .overflow_y_scroll()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Halyard"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("Orchestrates AI coding agents, each in its own git worktree."),
            )
            .child(row("Build", number.to_string()))
            .child(row("Commit", commit.to_string()))
            .child(row("System", system()))
            .child(
                div().pt_2().flex().child(
                    Button::new("copy-version")
                        .label("Copy build info")
                        .on_click(|_, _, cx| {
                            let text = format!("Halyard {}, {}", version(), system());
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }),
                ),
            )
            .child(self.updates(cx))
    }
}
