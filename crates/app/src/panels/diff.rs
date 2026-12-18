//! Center tab: a diff (working changes, a commit, or a task) in the kit's virtualized diff view.

use crate::state::{AppModel, OpenTarget};
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::dock::Panel;
use gpui_kit::gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Window, div,
};

pub struct DiffPanel {
    #[allow(dead_code)]
    model: Entity<AppModel>,
    #[allow(dead_code)]
    target: OpenTarget,
    focus_handle: FocusHandle,
}

impl DiffPanel {
    /// `target` is one of the diff variants of [`OpenTarget`]; the diff loads in the background.
    pub fn new(target: OpenTarget, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let _ = window;
        Self {
            model: AppModel::global(cx),
            target,
            focus_handle: cx.focus_handle(),
        }
    }
}

impl gpui_kit::base::dock::Panel for DiffPanel {
    fn panel_name(&self) -> &'static str {
        "diff"
    }
}

impl Panel for DiffPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tab_name(cx).unwrap_or_default()
    }

    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some("Diff".into())
    }
}

impl EventEmitter<PanelEvent> for DiffPanel {}

impl Focusable for DiffPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DiffPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_3()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child("Not implemented yet.")
    }
}
