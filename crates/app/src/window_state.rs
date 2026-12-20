//! The main window's size, position and state (normal, maximized, full screen), saved in
//! the settings table so the window reopens where it was left.

use gpui_kit::gpui::{Bounds, Pixels, WindowBounds, point, px, size};
use serde::{Deserialize, Serialize};

/// Settings key of the main window's geometry.
pub const KEY: &str = "window.main";

/// Smallest window we reopen at, so a saved sliver cannot come back unusable.
const MIN_W: f32 = 640.;
const MIN_H: f32 = 400.;
/// How much of the title bar must lie on a display for the saved place to be used.
const TITLE_H: f32 = 40.;
const MIN_VISIBLE_W: f32 = 120.;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Windowed,
    Maximized,
    Fullscreen,
}

/// The window as saved: its normal (restore) frame and its mode.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SavedWindow {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    #[serde(default)]
    pub mode: Mode,
}

impl SavedWindow {
    pub fn from_bounds(b: WindowBounds) -> Self {
        let (mode, r) = match b {
            WindowBounds::Windowed(r) => (Mode::Windowed, r),
            WindowBounds::Maximized(r) => (Mode::Maximized, r),
            WindowBounds::Fullscreen(r) => (Mode::Fullscreen, r),
        };
        Self {
            x: f32::from(r.origin.x),
            y: f32::from(r.origin.y),
            w: f32::from(r.size.width),
            h: f32::from(r.size.height),
            mode,
        }
    }

    pub fn to_json(self) -> String {
        serde_json::to_string(&self).unwrap_or_default()
    }

    /// `None` for missing or unreadable text.
    pub fn from_json(text: Option<&str>) -> Option<Self> {
        serde_json::from_str(text?).ok()
    }

    /// Where to reopen, given the displays' bounds now. `None` when the saved title bar
    /// lies on no display (a monitor was unplugged): the caller then centers the window.
    /// The size is kept within the display it reopens on.
    pub fn restore(&self, displays: &[Bounds<Pixels>]) -> Option<WindowBounds> {
        if !(self.w.is_finite() && self.h.is_finite() && self.x.is_finite() && self.y.is_finite()) {
            return None;
        }
        // Grown to the minimum first, so a saved sliver is judged at the size it reopens at.
        let (sw, sh) = (self.w.max(MIN_W), self.h.max(MIN_H));
        let display = displays.iter().copied().find(|d| {
            let (dx, dy) = (f32::from(d.origin.x), f32::from(d.origin.y));
            let (dw, dh) = (f32::from(d.size.width), f32::from(d.size.height));
            let left = self.x.max(dx);
            let right = (self.x + sw).min(dx + dw);
            let top = self.y.max(dy);
            let bottom = (self.y + TITLE_H).min(dy + dh);
            right - left >= MIN_VISIBLE_W && bottom > top
        })?;
        let (dx, dy) = (f32::from(display.origin.x), f32::from(display.origin.y));
        let (dw, dh) = (
            f32::from(display.size.width),
            f32::from(display.size.height),
        );
        let w = sw.min(dw);
        let h = sh.min(dh);
        // Pull it fully onto the display if it hung over an edge.
        let x = self.x.clamp(dx, dx + dw - w);
        let y = self.y.clamp(dy, dy + dh - h);
        let r = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        Some(match self.mode {
            Mode::Windowed => WindowBounds::Windowed(r),
            Mode::Maximized => WindowBounds::Maximized(r),
            Mode::Fullscreen => WindowBounds::Fullscreen(r),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn saved(x: f32, y: f32, w: f32, h: f32, mode: Mode) -> SavedWindow {
        SavedWindow { x, y, w, h, mode }
    }

    #[test]
    fn round_trips_through_json_and_tolerates_bad_text() {
        let s = SavedWindow::from_bounds(WindowBounds::Maximized(rect(10., 20., 1200., 800.)));
        assert_eq!(s.mode, Mode::Maximized);
        assert_eq!(SavedWindow::from_json(Some(&s.to_json())), Some(s));
        assert_eq!(SavedWindow::from_json(Some("not json")), None);
        assert_eq!(SavedWindow::from_json(None), None);
        // Older text without a mode reads as a normal window.
        let old = SavedWindow::from_json(Some(r#"{"x":1,"y":2,"w":900,"h":700}"#)).unwrap();
        assert_eq!(old.mode, Mode::Windowed);
    }

    #[test]
    fn reopens_where_it_was_on_a_display_that_is_still_there() {
        let displays = [rect(0., 0., 1512., 982.), rect(1512., 0., 2560., 1440.)];
        let s = saved(1700., 100., 1400., 900., Mode::Windowed);
        assert_eq!(
            s.restore(&displays),
            Some(WindowBounds::Windowed(rect(1700., 100., 1400., 900.)))
        );
        let m = saved(100., 50., 1000., 700., Mode::Fullscreen);
        assert!(matches!(
            m.restore(&displays),
            Some(WindowBounds::Fullscreen(_))
        ));
    }

    #[test]
    fn a_window_on_an_unplugged_display_is_not_restored() {
        let displays = [rect(0., 0., 1512., 982.)];
        assert_eq!(
            saved(2000., 100., 1400., 900., Mode::Windowed).restore(&displays),
            None
        );
        // Title bar above the screen top: not reachable.
        assert_eq!(
            saved(100., -300., 800., 200., Mode::Windowed).restore(&displays),
            None
        );
    }

    #[test]
    fn size_is_kept_within_bounds_and_pulled_onto_the_display() {
        let displays = [rect(0., 0., 1512., 982.)];
        // Too big for the display, and hanging over the right edge.
        let r = saved(1000., 100., 3000., 2000., Mode::Windowed).restore(&displays);
        assert_eq!(r, Some(WindowBounds::Windowed(rect(0., 0., 1512., 982.))));
        // Too small: grown to the minimum.
        let r = saved(100., 100., 100., 50., Mode::Windowed).restore(&displays);
        assert_eq!(
            r,
            Some(WindowBounds::Windowed(rect(100., 100., 640., 400.)))
        );
    }
}
