//! The About page of the settings window: the app's name, version and build.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::Button;
use gpui_kit::gpui::{
    ClipboardItem, Context, FontWeight, IntoElement, ParentElement as _, Render, Styled as _,
    Window, div, px,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Commit and its date (see `build.rs`); empty when built without git.
const BUILD: &str = env!("HALYARD_BUILD");

/// Version and build in one line, e.g. "0.1.0 (d97d4ed, 2026-12-21)".
pub fn version() -> String {
    if BUILD.is_empty() {
        VERSION.to_string()
    } else {
        format!("{VERSION} ({BUILD})")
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
        let build = if BUILD.is_empty() { "unknown" } else { BUILD };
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
            .child(row("Version", VERSION.to_string()))
            .child(row("Build", build.to_string()))
            .child(row("System", system()))
            .child(
                div().pt_2().flex().child(
                    Button::new("copy-version")
                        .label("Copy version info")
                        .on_click(|_, _, cx| {
                            let text = format!("Halyard {}, {}", version(), system());
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }),
                ),
            )
    }
}
