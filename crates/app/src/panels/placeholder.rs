//! A titled empty panel, used until the real panel exists.

use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::dock::Panel;
use gpui_kit::gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Window, div,
};

pub struct PlaceholderPanel {
    name: &'static str,
    title: SharedString,
    focus_handle: FocusHandle,
}

impl PlaceholderPanel {
    pub fn new(name: &'static str, title: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            name,
            title: title.into(),
            focus_handle: cx.focus_handle(),
        }
    }
}

impl gpui_kit::base::dock::Panel for PlaceholderPanel {
    fn panel_name(&self) -> &'static str {
        self.name
    }
}

impl Panel for PlaceholderPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(self.title.clone())
    }
}

impl EventEmitter<PanelEvent> for PlaceholderPanel {}

impl Focusable for PlaceholderPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PlaceholderPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p_4().child(self.title.clone())
    }
}
