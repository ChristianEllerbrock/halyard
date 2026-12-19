//! The right-click menu of center tabs: Close, Close others, Close to the left/right,
//! Close all. The dock's tab bar has no menu hook, so a panel draws its tab title with
//! [`tab_title`]; the workspace carries out the command it sends.

use crate::state::AppModel;
use gpui_kit::base::dock::PanelId;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::gpui::{
    ElementId, EntityId, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    div,
};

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

/// A center tab's title, with the close menu on right-click. `panel` is the panel entity.
pub fn tab_title(name: SharedString, panel: EntityId, closable: bool) -> impl IntoElement {
    let panel = PanelId::from(panel);
    div()
        .id(ElementId::Name(format!("tab-title-{panel:?}").into()))
        .child(name)
        .context_menu(move |menu, _, _| {
            let item = |label: &'static str, which: CloseTabs| {
                PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    AppModel::global(cx).update(cx, |m, cx| m.close_tabs(panel, which, cx));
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
