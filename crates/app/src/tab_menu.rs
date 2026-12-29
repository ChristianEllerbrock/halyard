//! The right-click menu of center tabs: Close, Close others, Close to the left/right,
//! Close all. The dock's tab bar has no menu hook, so a panel draws its tab title with
//! [`tab_title`]; the workspace carries out the command it sends.
//!
//! The title also takes the clicks on its tab, which the dock keeps to itself when the tab is
//! already in front (see [`front_in_center`]).

use crate::pinned_tab;
use crate::state::GlobalModel;
use gpui_kit::base::dock::{DockArea, DockPlacement, PaneRef, PanelId, PanelView};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::gpui::{
    App, ElementId, EntityId, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};
use std::sync::Arc;

/// Which tabs of the clicked tab's group to close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseTabs {
    This,
    Others,
    Left,
    Right,
    All,
}

impl CloseTabs {
    /// The tabs to close, given the group's tabs in order and the clicked one. Tabs that may
    /// not be closed (the Board) are filtered out later.
    pub fn select(self, tabs: &[PanelId], clicked: PanelId) -> Vec<PanelId> {
        let Some(ix) = tabs.iter().position(|t| *t == clicked) else {
            return Vec::new();
        };
        match self {
            CloseTabs::This => vec![clicked],
            CloseTabs::Others => tabs.iter().copied().filter(|t| *t != clicked).collect(),
            CloseTabs::Left => tabs[..ix].to_vec(),
            CloseTabs::Right => tabs[ix + 1..].to_vec(),
            CloseTabs::All => tabs.to_vec(),
        }
    }
}

/// The center panel `panel`, if it is the tab in front of its pane: then a click on it changes
/// nothing in the dock, and the workspace has it report its view again. `None` for a tab
/// behind another (selecting it reports it anyway) and for one in a side or bottom dock.
pub fn front_in_center(area: &DockArea, panel: PanelId) -> Option<Arc<dyn PanelView>> {
    let mut front = false;
    area.layout(DockPlacement::Center)?
        .root()
        .walk(&mut |node| {
            if let PaneRef::Tabs { panels, active_ix } = node.kind() {
                front |= panels.get(active_ix) == Some(&panel);
            }
        });
    front.then(|| area.panel(panel).cloned()).flatten()
}

/// A center tab's title, with the close menu on right-click. `panel` is the panel entity.
pub fn tab_title(name: SharedString, panel: EntityId, closable: bool) -> impl IntoElement {
    title(name, panel, closable, false)
}

/// The title on the pinned copy of the Board tab (see `pinned_tab`).
pub fn pinned_title(name: SharedString, panel: EntityId) -> impl IntoElement {
    title(name, panel, false, true)
}

fn title(name: SharedString, panel: EntityId, closable: bool, copy: bool) -> impl IntoElement {
    let panel = PanelId::from(panel);
    // Reaches past the letters over the tab's padding: the tab's label box clips it, so it
    // takes the clicks on exactly that box.
    let reach = px(-400.);
    let click_area = div()
        .id(ElementId::Name(format!("tab-click-{panel:?}").into()))
        .debug_selector(move || format!("tab-click-{}", panel.as_u64()))
        .absolute()
        .top(reach)
        .bottom(reach)
        .left(reach)
        .right(reach)
        // The event goes on to the tab, which selects it.
        .on_click(move |_, _, cx| clicked(panel, cx));
    div()
        .id(ElementId::Name(format!("tab-title-{panel:?}").into()))
        .child(pinned_tab::record_title(panel, copy))
        .child(name)
        .child(click_area)
        .context_menu(move |menu, _, _| {
            let item = |label: &'static str, which: CloseTabs| {
                PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    if let Some(model) = model(cx) {
                        model.update(cx, |m, cx| m.close_tabs(panel, which, cx));
                    }
                })
            };
            menu.item(item("Close", CloseTabs::This).disabled(!closable))
                .item(item("Close others", CloseTabs::Others))
                .separator()
                .item(item("Close to the left", CloseTabs::Left))
                .item(item("Close to the right", CloseTabs::Right))
                .separator()
                .item(item("Close all", CloseTabs::All))
        })
}

fn model(cx: &App) -> Option<gpui_kit::gpui::Entity<crate::state::AppModel>> {
    cx.try_global::<GlobalModel>().map(|model| model.0.clone())
}

fn clicked(panel: PanelId, cx: &mut App) {
    pinned_tab::clicked(panel, cx);
    if let Some(model) = model(cx) {
        model.update(cx, |m, cx| m.click_tab(panel, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(n: &[u64]) -> Vec<PanelId> {
        n.iter().map(|i| PanelId::from_u64(*i)).collect()
    }

    #[test]
    fn selects_the_tabs_around_the_clicked_one() {
        let tabs = ids(&[1, 2, 3, 4]);
        let c = PanelId::from_u64(2);
        assert_eq!(CloseTabs::This.select(&tabs, c), ids(&[2]));
        assert_eq!(CloseTabs::Others.select(&tabs, c), ids(&[1, 3, 4]));
        assert_eq!(CloseTabs::Left.select(&tabs, c), ids(&[1]));
        assert_eq!(CloseTabs::Right.select(&tabs, c), ids(&[3, 4]));
        assert_eq!(CloseTabs::All.select(&tabs, c), tabs);
        assert!(
            CloseTabs::All
                .select(&tabs, PanelId::from_u64(9))
                .is_empty()
        );
    }
}
