//! Center tab: the project's commit graph across all branches (GitKraken-style).
//! STUB: the implementer replaces this file per the spec.

use crate::state::AppModel;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::dock::Panel;
use gpui_kit::gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Window, div,
};
use orch_core::model::ProjectId;

pub struct HistoryPanel {
    model: Entity<AppModel>,
    project: ProjectId,
    focus_handle: FocusHandle,
}

impl HistoryPanel {
    pub fn new(project: ProjectId, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            model: AppModel::global(cx),
            project,
            focus_handle: cx.focus_handle(),
        }
    }
}

impl gpui_kit::base::dock::Panel for HistoryPanel {
    fn panel_name(&self) -> &'static str {
        "history"
    }
}

impl Panel for HistoryPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tab_name(cx).unwrap_or_default()
    }

    fn tab_name(&self, cx: &App) -> Option<SharedString> {
        let name = self
            .model
            .read(cx)
            .project(self.project)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        Some(format!("History \u{b7} {name}").into())
    }
}

impl EventEmitter<PanelEvent> for HistoryPanel {}

impl Focusable for HistoryPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for HistoryPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child("History")
    }
}
