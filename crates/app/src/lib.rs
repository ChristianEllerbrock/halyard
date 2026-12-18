//! GPUI user interface.

mod panels;
pub mod state;
mod workspace;

use gpui_kit::gpui::{
    App, AppContext as _, Bounds, TaskExt as _, WindowBounds, WindowOptions, px, size,
};
pub use workspace::Workspace;

/// Open the main window and run the app until it quits. `open` is a
/// repository to add (if new) and select, as in `orchestrator .`.
pub fn run(open: Option<std::path::PathBuf>) {
    gpui_kit::application().run(|cx: &mut App| {
        gpui_kit::init(cx);
        gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, None, cx);
        panels::init_terminal(cx);
        let model = match state::AppModel::init(cx) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("orchestrator: could not start: {e:#}");
                cx.quit();
                return;
            }
        };
        if let Some(path) = open
            && let Err(e) = model.update(cx, |m, cx| m.add_project(&path, cx))
        {
            eprintln!("orchestrator: could not open {}: {e:#}", path.display());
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
