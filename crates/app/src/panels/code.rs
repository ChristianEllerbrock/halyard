//! Center tab: one project file, read-only, with line numbers and syntax highlighting.

use crate::state::AppModel;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::dock::Panel;
use gpui_kit::gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Window, div,
};
use std::path::PathBuf;

pub struct CodePanel {
    #[allow(dead_code)]
    model: Entity<AppModel>,
    #[allow(dead_code)]
    root: PathBuf,
    /// Relative to `root`, with `/` separators.
    path: String,
    focus_handle: FocusHandle,
}

impl CodePanel {
    /// Show `root/path`. The file is read in the background.
    pub fn new(root: PathBuf, path: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let _ = window;
        Self {
            model: AppModel::global(cx),
            root,
            path,
            focus_handle: cx.focus_handle(),
        }
    }
}

impl gpui_kit::base::dock::Panel for CodePanel {
    fn panel_name(&self) -> &'static str {
        "code"
    }
}

impl Panel for CodePanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tab_name(cx).unwrap_or_default()
    }

    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(self.path.clone().into())
    }
}

impl EventEmitter<PanelEvent> for CodePanel {}

impl Focusable for CodePanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CodePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_3()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child("Not implemented yet.")
    }
}
