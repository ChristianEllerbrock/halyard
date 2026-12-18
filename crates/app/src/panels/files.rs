//! Left dock panel: the selected project's files as a tree (respects .gitignore); a click opens the file in a code tab.

use crate::state::AppModel;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::dock::Panel;
use gpui_kit::gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Window, div,
};

pub struct FilesPanel {
    #[allow(dead_code)]
    model: Entity<AppModel>,
    focus_handle: FocusHandle,
}

impl FilesPanel {
    /// Follows the selected project.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let _ = window;
        Self {
            model: AppModel::global(cx),
            focus_handle: cx.focus_handle(),
        }
    }
}

impl gpui_kit::base::dock::Panel for FilesPanel {
    fn panel_name(&self) -> &'static str {
        "files"
    }
}

impl Panel for FilesPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tab_name(cx).unwrap_or_default()
    }

    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some("Files".into())
    }
}

impl EventEmitter<PanelEvent> for FilesPanel {}

impl Focusable for FilesPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for FilesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_3()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child("Not implemented yet.")
    }
}
