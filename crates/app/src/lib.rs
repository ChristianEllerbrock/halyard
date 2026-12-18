//! GPUI user interface.

mod panels;
pub mod state;
mod workspace;

use gpui_kit::gpui::{
    App, AppContext as _, Bounds, TaskExt as _, WindowBounds, WindowOptions, px, size,
};
pub use workspace::Workspace;

/// Open the main window and run the app until it quits.
pub fn run() {
    gpui_kit::application().run(|cx: &mut App| {
        gpui_kit::init(cx);
        if let Err(e) = state::AppModel::init(cx) {
            eprintln!("orchestrator: could not start: {e:#}");
            cx.quit();
            return;
        }
        let bounds = Bounds::centered(None, size(px(1400.), px(900.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| {
            cx.new(|cx| Workspace::new(window, cx))
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
