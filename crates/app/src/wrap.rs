//! Whether files and diffs break long lines at the edge of the tab. One choice for all of
//! them, kept across restarts; on unless switched off.

use crate::state::AppModel;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Selectable as _, Sizable as _};
use gpui_kit::gpui::{App, IntoElement, PromptLevel};

/// Settings key; "false" when off, else unset.
pub const KEY: &str = "view.wrap_lines";

pub fn parse(setting: Option<&str>) -> bool {
    setting != Some("false")
}

/// The header button that switches it, highlighted while on.
pub fn button(cx: &App) -> impl IntoElement + use<> {
    let on = AppModel::global(cx).read(cx).wrap_lines();
    Button::new("wrap-lines")
        .ghost()
        .xsmall()
        .icon(IconName::TextWrap)
        .selected(on)
        .tooltip(if on {
            "Long lines are wrapped. Click to keep them on one line"
        } else {
            "Wrap long lines"
        })
        .on_click(move |_, window, cx| {
            let result = AppModel::global(cx).update(cx, |m, _| m.set_wrap_lines(!on));
            if let Err(e) = result {
                let why = format!("{e:#}");
                let title = "The setting was not saved";
                drop(window.prompt(PromptLevel::Warning, title, Some(&why), &["OK"], cx));
            }
            // Every open file and diff follows.
            cx.refresh_windows();
        })
}

#[cfg(test)]
mod tests {
    #[test]
    fn lines_wrap_unless_switched_off() {
        assert!(super::parse(None));
        assert!(super::parse(Some("true")));
        assert!(!super::parse(Some("false")));
    }
}
