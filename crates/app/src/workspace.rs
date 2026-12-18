//! The main window: a dock area with projects (left), board/threads (center),
//! inspector (right) and terminals (bottom). See docs/ui-design.md.

use crate::panels::{PlaceholderPanel, TerminalPanel};
use gpui_kit::base::dock::{DockArea, DockLayout, DockPlacement};
use gpui_kit::component::dock::{DockSkin, panel_handle};
use gpui_kit::gpui::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Window,
    div, px,
};

pub struct Workspace {
    dock: Entity<DockArea>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let dock = cx.new(|cx| {
            DockArea::new("orchestrator", Some(1), window, cx).with_renderer(DockSkin::new(cx))
        });
        let projects = cx.new(|cx| PlaceholderPanel::new("projects", "Projects", cx));
        let board = cx.new(|cx| PlaceholderPanel::new("board", "Board", cx));
        let inspector = cx.new(|cx| PlaceholderPanel::new("inspector", "Inspector", cx));
        let terminals =
            cx.new(|cx| TerminalPanel::shell("Shell", std::env::current_dir().ok(), cx));

        dock.update(cx, |area, cx| {
            area.set_center(
                DockLayout::tabs().panel_view(panel_handle(board), cx),
                window,
                cx,
            );
            area.set_dock(
                DockPlacement::Left,
                DockLayout::tabs().panel_view(panel_handle(projects), cx),
                window,
                cx,
            );
            area.set_dock(
                DockPlacement::Right,
                DockLayout::tabs().panel_view(panel_handle(inspector), cx),
                window,
                cx,
            );
            area.set_dock(
                DockPlacement::Bottom,
                DockLayout::tabs().panel_view(panel_handle(terminals), cx),
                window,
                cx,
            );
            area.set_dock_size(DockPlacement::Left, px(260.), window, cx);
            area.set_dock_size(DockPlacement::Right, px(320.), window, cx);
            area.set_dock_size(DockPlacement::Bottom, px(240.), window, cx);
        });
        Self { dock }
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.dock.clone())
    }
}
