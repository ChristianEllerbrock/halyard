//! The About page of the settings window: the app's name, build number and commit.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::Button;
use gpui_kit::gpui::{
    ClipboardItem, Context, FontWeight, IntoElement, ParentElement as _, Render, Styled as _,
    Window, div, px,
};

/// Goes up with every release; empty for a development build (see `build.rs`).
const NUMBER: &str = env!("HALYARD_NUMBER");
/// Commit and its date; empty when built without git.
const COMMIT: &str = env!("HALYARD_COMMIT");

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

impl Render for AboutPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let row = |label: &'static str, value: String| {
            div()
                .flex()
                .gap_2()
                .text_sm()
                .child(div().w(px(80.)).flex_none().text_color(muted).child(label))
                .child(div().min_w_0().child(value))
        };
        let number = if NUMBER.is_empty() {
            "development"
        } else {
            NUMBER
        };
        let commit = if COMMIT.is_empty() { "unknown" } else { COMMIT };
        div()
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
    }
}
