//! The zoom of the whole interface. Text and most spacing follow the theme's font size; the
//! app's own fixed sizes go through [`zpx`]. (gpui has no zoom of its own: the display's
//! scale factor cannot be changed.) Sizes that are stored, such as the Graph's column widths,
//! are kept as they are at 100 %.

use crate::state::AppModel;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Sizable as _, Theme};
use gpui_kit::gpui::{Anchor, App, Global, IntoElement, Pixels, PromptLevel, px};
use std::sync::atomic::{AtomicU32, Ordering};

/// What the settings offer, in percent.
pub const LEVELS: [u32; 4] = [100, 110, 125, 150];
/// Setting: the percentage; unset at 100.
const KEY: &str = "ui.zoom";

/// The current zoom for [`zpx`], which has no context to read a global from.
static PERCENT: AtomicU32 = AtomicU32::new(100);

/// The current zoom, for observers, and the theme's font sizes at 100 %.
pub struct Zoom {
    pub percent: u32,
    font: Pixels,
    mono: Pixels,
}

impl Global for Zoom {}

fn parse(setting: Option<&str>) -> u32 {
    setting
        .and_then(|s| s.parse().ok())
        .filter(|p| LEVELS.contains(p))
        .unwrap_or(100)
}

/// Apply the saved zoom. After the theme is loaded, before a window opens.
pub fn init(cx: &mut App) {
    let percent = parse(AppModel::global(cx).read(cx).setting(KEY).as_deref());
    let theme = Theme::global(cx);
    let (font, mono) = (theme.font_size, theme.mono_font_size);
    apply(
        Zoom {
            percent,
            font,
            mono,
        },
        cx,
    );
}

pub fn percent() -> u32 {
    PERCENT.load(Ordering::Relaxed)
}

pub fn factor() -> f32 {
    percent() as f32 / 100.
}

/// A length given for 100 %, at the current zoom.
pub fn zpx(length: f32) -> Pixels {
    px(length * factor())
}

/// Change the zoom of all windows and save it.
pub fn set(percent: u32, cx: &mut App) -> anyhow::Result<()> {
    let value = (percent != 100).then(|| percent.to_string());
    AppModel::global(cx)
        .read(cx)
        .set_setting(KEY, value.as_deref())?;
    let Zoom { font, mono, .. } = *cx.global::<Zoom>();
    apply(
        Zoom {
            percent,
            font,
            mono,
        },
        cx,
    );
    Ok(())
}

/// The footer's button: shows the zoom, and a menu above it changes it.
pub fn button() -> impl IntoElement {
    Button::new("zoom")
        .ghost()
        .xsmall()
        .icon(IconName::ZoomIn)
        .label(format!("{}%", percent()))
        .tooltip("Zoom")
        .dropdown_menu_with_anchor(Anchor::BottomRight, |menu, _, _| {
            LEVELS.iter().rev().fold(menu, |menu, &level| {
                menu.item(
                    PopupMenuItem::new(format!("{level}%"))
                        .checked(level == percent())
                        .on_click(move |_, window, cx| {
                            if let Err(e) = set(level, cx) {
                                let why = format!("{e:#}");
                                let title = "The zoom was not changed";
                                drop(window.prompt(
                                    PromptLevel::Warning,
                                    title,
                                    Some(&why),
                                    &["OK"],
                                    cx,
                                ));
                            }
                        }),
                )
            })
        })
}

fn apply(zoom: Zoom, cx: &mut App) {
    PERCENT.store(zoom.percent, Ordering::Relaxed);
    let theme = Theme::global_mut(cx);
    theme.font_size = zoom.font * factor();
    theme.mono_font_size = zoom.mono * factor();
    cx.set_global(zoom);
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn only_offered_levels_are_used() {
        assert_eq!(parse(None), 100);
        assert_eq!(parse(Some("125")), 125);
        assert_eq!(parse(Some("5000")), 100);
        assert_eq!(parse(Some("big")), 100);
    }
}
