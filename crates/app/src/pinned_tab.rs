//! The Board tab stays at the left end of its tab bar while the other tabs scroll under it.
//!
//! The dock has no pinned tabs, so its appearance is wrapped: [`dock_area`] installs the
//! library's skin with one change, a copy of the Board tab drawn over the left end of the bar
//! that holds the Board as its first tab. Unscrolled, the copy covers the real tab exactly.
//!
//! A tab that becomes displayed, or is clicked, could end up under the copy. The bar's scroll
//! position belongs to the library, so it is moved the way a user would: by a scroll event.
//! For that each tab title records where it is ([`record_title`]).

use crate::tab_menu::pinned_title;
use gpui_kit::base::LogicalStyledExt as _;
use gpui_kit::base::ResizeHandleContext;
use gpui_kit::base::dock::{
    AnyDrag, DockArea, DockAreaRenderer, DockContext, DockPlacement, DragPanel, DropIndicator,
    NodeId, PaneNode, PaneRef, PanelId, PanelState, PanelView, TabGroupContext, TabGroupRenderer,
};
use gpui_kit::component::dock::DockSkin;
use gpui_kit::component::tab::Tab;
use gpui_kit::component::{ActiveTheme as _, Selectable as _};
use gpui_kit::gpui::{
    AnyElement, AnyView, App, AppContext as _, Axis, Bounds, Context, Div, Entity, Global,
    InteractiveElement as _, IntoElement, Modifiers, MouseMoveEvent, ParentElement as _, Pixels,
    PlatformInput, Point, Render, ScrollDelta, ScrollEvent, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, TouchPhase, WeakEntity, Window, canvas, div,
    fill, point, prelude::FluentBuilder as _, px, rems, size,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// The `panel_name` of the Board.
const BOARD: &str = "board";

/// What the last frame drew, and what was clicked.
#[derive(Default)]
struct Pins {
    /// Where each tab title is.
    titles: HashMap<PanelId, Bounds<Pixels>>,
    /// The same for the titles on the pinned copies.
    copies: HashMap<PanelId, Bounds<Pixels>>,
    /// A tab that was clicked: the bar may scroll to show it, and leave it under the copy.
    clicked: Option<PanelId>,
}

impl Global for Pins {}

/// A tab's title was clicked.
pub fn clicked(panel: PanelId, cx: &mut App) {
    cx.default_global::<Pins>().clicked = Some(panel);
}

/// Put into a tab title, to know where it is drawn. `copy` for the pinned one.
pub fn record_title(panel: PanelId, copy: bool) -> impl IntoElement {
    canvas(
        move |bounds, _, cx| {
            let pins = cx.default_global::<Pins>();
            let titles = match copy {
                true => &mut pins.copies,
                false => &mut pins.titles,
            };
            titles.insert(panel, bounds);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// `DockSkin::dock_area`, with the Board tab pinned.
pub fn dock_area(
    id: &'static str,
    version: Option<usize>,
    window: &mut Window,
    cx: &mut App,
) -> (Entity<DockArea>, Rc<DockSkin>) {
    let mut skin = None;
    let area = cx.new(|cx| {
        let inner = DockSkin::new(cx);
        skin = Some(inner.clone());
        let pinned = PinnedSkin {
            skin: inner,
            area: cx.weak_entity(),
        };
        DockArea::new(id, version, window, cx).with_renderer(Rc::new(pinned))
    });
    // The closure above runs before `cx.new` returns.
    (area, skin.expect("the dock area was built"))
}

/// The library's skin, handing out [`PinnedTabs`].
struct PinnedSkin {
    skin: Rc<DockSkin>,
    area: WeakEntity<DockArea>,
}

impl DockAreaRenderer for PinnedSkin {
    fn frame(&self, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.skin.frame(window, cx)
    }

    fn split_frame(
        &self,
        node: NodeId,
        axis: Axis,
        window: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        self.skin.split_frame(node, axis, window, cx)
    }

    fn center_frame(&self, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.skin.center_frame(window, cx)
    }

    fn render_split_handle(
        &self,
        handle: &ResizeHandleContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.skin.render_split_handle(handle, window, cx)
    }

    fn closed_dock_extent(&self, placement: DockPlacement) -> Pixels {
        self.skin.closed_dock_extent(placement)
    }

    fn render_dock(
        &self,
        dock: &DockContext,
        content: AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.skin.render_dock(dock, content, window, cx)
    }

    fn build_placeholder(
        &self,
        state: &PanelState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Arc<dyn PanelView>> {
        self.skin.build_placeholder(state, window, cx)
    }

    fn tab_group_renderer(&self) -> Rc<dyn TabGroupRenderer> {
        Rc::new(PinnedTabs {
            tabs: self.skin.tab_group_renderer(),
            skin: self.skin.clone(),
            area: self.area.clone(),
            shown: Cell::new(None),
            changed: Rc::default(),
        })
    }
}

/// One tab group: the library's, plus the pinned copy where it applies.
struct PinnedTabs {
    tabs: Rc<dyn TabGroupRenderer>,
    skin: Rc<DockSkin>,
    area: WeakEntity<DockArea>,
    /// The displayed tab and its index, as last drawn: what makes the library scroll.
    shown: Cell<Option<(PanelId, usize)>>,
    /// The displayed tab changed and has not been looked at since.
    changed: Rc<Cell<bool>>,
}

/// Whether a tab bar pins the Board: `names` are its visible panels in order.
fn pins_board(names: &[&str], in_center: bool, collapsed: bool) -> bool {
    // With one panel the dock draws a title row, which does not scroll.
    in_center && !collapsed && names.len() > 1 && names[0] == BOARD
}

/// How far the tabs must move right so that a tab whose title starts at `title_left` is clear
/// of the copy ending at `pin_right`; `lead` is from a tab's left edge to its title.
fn uncover(title_left: Pixels, lead: Pixels, pin_right: Pixels) -> Option<Pixels> {
    let by = pin_right + lead - title_left;
    (by > px(0.5)).then_some(by)
}

fn contains(node: &PaneNode, wanted: NodeId) -> bool {
    match node.kind() {
        PaneRef::Tabs { .. } => node.id() == wanted,
        PaneRef::Split { children, .. } => children.iter().any(|c| contains(c, wanted)),
    }
}

/// The group whose tab bar has the left dock's button.
fn left_top_group(node: &PaneNode) -> Option<NodeId> {
    match node.kind() {
        PaneRef::Tabs { .. } => Some(node.id()),
        PaneRef::Split { children, .. } => children.first().and_then(left_top_group),
    }
}

impl PinnedTabs {
    /// The copy of the Board tab and what goes with it, over the bar.
    fn overlay(
        &self,
        group: &TabGroupContext,
        board_ix: usize,
        has_button: bool,
        cx: &mut App,
    ) -> AnyElement {
        let board = group.panels()[board_ix].clone();
        let board_id = board.panel_id(cx);
        let active = group.active_panel().map(|panel| panel.panel_id(cx));
        let drag = group
            .is_draggable()
            .then(|| group.drag_panel(board_ix, cx))
            .flatten();
        let droppable = group.is_droppable();

        let tab = Tab::new()
            .child(pinned_title("Board".into(), board.view().entity_id()))
            .selected(active == Some(board_id))
            .on_click({
                let group = group.clone();
                move |_, window, cx| group.select_tab(board_ix, window, cx)
            })
            .when_some(drag, |this, drag| {
                this.on_drag(drag, |drag, offset, _, cx| {
                    cx.stop_propagation();
                    drag.set_drag_offset(offset);
                    drag.set_preview_size(size(px(96.), px(30.)));
                    cx.new(|_| BoardPreview)
                })
            })
            // A drop does what it does on the real tab underneath.
            .when(droppable, |this| {
                this.drag_over::<DragPanel>(|this, _, _, cx| {
                    this.rounded_s(px(0.), cx)
                        .border_s(px(2.), cx)
                        .border_e(px(0.), cx)
                        .border_color(cx.theme().drag_border)
                })
                .on_drop({
                    let group = group.clone();
                    move |drag: &DragPanel, window, cx| {
                        group.drop_panel(drag.clone(), Some(board_ix), true, window, cx);
                    }
                })
                .drag_over::<AnyDrag>(|this, _, _, cx| {
                    this.rounded_s(px(0.), cx)
                        .border_s(px(2.), cx)
                        .border_e(px(0.), cx)
                        .border_color(cx.theme().drag_border)
                })
                .on_drop({
                    let group = group.clone();
                    move |item: &AnyDrag, window, cx| {
                        group.drop_item(item.clone(), None, window, cx);
                    }
                })
            });

        let changed = self.changed.clone();
        let measure = canvas(
            move |pin, window, cx| {
                // Read here: what is drawn later, such as a drag preview, records a title too.
                let pins = cx.default_global::<Pins>();
                let scrolled = matches!(
                    (pins.titles.get(&board_id), pins.copies.get(&board_id)),
                    (Some(real), Some(copy)) if real.left() < copy.left() - px(0.5)
                );
                let Some(active) = active.filter(|id| *id != board_id) else {
                    changed.set(false);
                    return scrolled;
                };
                let clicked = pins.clicked.take_if(|id| *id == active).is_some();
                if (changed.replace(false) || clicked)
                    && let Some(title) = pins.titles.get(&active).copied()
                {
                    // A tab's border and the label's padding.
                    let lead = px(1.) + rems(0.75).to_pixels(window.rem_size());
                    if let Some(by) = uncover(title.left(), lead, pin.right()) {
                        let at = pin.center();
                        window.defer(cx, move |window, cx| scroll_tabs(at, by, window, cx));
                    }
                }
                scrolled
            },
            // Once the bar is scrolled, an edge shows that tabs go on under the copy.
            |pin, scrolled, window, cx| {
                if scrolled {
                    let edge = Bounds::new(
                        point(pin.right() - px(1.), pin.top()),
                        size(px(1.), pin.size.height),
                    );
                    window.paint_quad(fill(edge, cx.theme().border));
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        div()
            .absolute()
            .top_0()
            .left_0()
            .bottom_0()
            .flex()
            // As wide as the library's box for the dock button, and the pixel by which that
            // overlaps the first tab. It takes no clicks: the button is underneath.
            .when(has_button, |this| {
                this.child(
                    div()
                        .flex_none()
                        .ml(px(1.))
                        .px_2()
                        .border_r_1()
                        .border_color(gpui_kit::gpui::transparent_black())
                        .child(div().size_5()),
                )
            })
            .child(
                div()
                    .id("pinned-board")
                    .debug_selector(|| "pinned-board".to_string())
                    .relative()
                    .flex()
                    .items_center()
                    .h_full()
                    // Nothing under it is hovered or clicked; the wheel still scrolls the bar.
                    .block_mouse_except_scroll()
                    .bg(cx.theme().tokens.tab_bar)
                    // The bar's own bottom line, under the tab as there.
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .bottom_0()
                            .size_full()
                            .border_b_1()
                            .border_color(cx.theme().border),
                    )
                    .child(tab)
                    .child(measure),
            )
            .into_any_element()
    }
}

/// Move the tabs of the bar at `at` right by `by`, as a scroll gesture there would.
fn scroll_tabs(at: Point<Pixels>, by: Pixels, window: &mut Window, cx: &mut App) {
    let pointer = window.mouse_position();
    window.dispatch_event(
        PlatformInput::Scroll(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(by, px(0.))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: Default::default(),
        }),
        cx,
    );
    // The window takes the event's position for the pointer's: put that back.
    window.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position: pointer,
            pressed_button: None,
            modifiers: window.modifiers(),
        }),
        cx,
    );
}

/// What follows the pointer while the Board is dragged by its copy, like the dock's own.
struct BoardPreview;

impl Render for BoardPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .cursor_grab()
            .py_1()
            .px_3()
            .w_24()
            .overflow_hidden()
            .whitespace_nowrap()
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius)
            .text_color(cx.theme().tab_foreground)
            .bg(cx.theme().tokens.tab_active)
            .opacity(0.75)
            .child(SharedString::from("Board"))
    }
}

impl TabGroupRenderer for PinnedTabs {
    fn frame(&self, group: &TabGroupContext, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.tabs.frame(group, window, cx)
    }

    fn content_frame(
        &self,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        self.tabs.content_frame(group, window, cx)
    }

    fn render_tab_bar(
        &self,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let bar = self.tabs.render_tab_bar(group, window, cx);

        let active = group
            .active_panel()
            .map(|panel| (panel.panel_id(cx), group.active_ix()));
        if self.shown.replace(active) != active {
            self.changed.set(true);
        }

        let visible: Vec<(usize, &str)> = group
            .panels()
            .iter()
            .enumerate()
            .filter(|(_, panel)| panel.visible(cx))
            .map(|(ix, panel)| (ix, panel.panel_name(cx)))
            .collect();
        let names: Vec<&str> = visible.iter().map(|(_, name)| *name).collect();
        let Some(area) = self.area.upgrade() else {
            return bar;
        };
        // The area is not being updated while its groups draw.
        let area = area.read(cx);
        let center = area.layout(DockPlacement::Center);
        let in_center = center.is_some_and(|tree| contains(tree.root(), group.node()));
        // The copy sits at the left; a right-to-left bar has its first tab at the right.
        if gpui_kit::base::LayoutDirection::global(cx).is_rtl()
            || !pins_board(&names, in_center, group.is_collapsed())
        {
            return bar;
        }
        let has_button = !group.is_zoomed()
            && self.skin.is_toggle_button_visible()
            && area.is_dock_collapsible(DockPlacement::Left)
            && center.and_then(|tree| left_top_group(tree.root())) == Some(group.node());

        div()
            .flex_none()
            .relative()
            .child(bar)
            .child(self.overlay(group, visible[0].0, has_button, cx))
            .into_any_element()
    }

    fn render_active_panel(
        &self,
        panel: AnyView,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.tabs.render_active_panel(panel, group, window, cx)
    }

    fn render_drop_indicator(
        &self,
        indicator: DropIndicator,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.tabs.render_drop_indicator(indicator, window, cx)
    }

    fn render_empty(
        &self,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.tabs.render_empty(group, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tab_menu::{front_in_center, tab_title};
    use gpui_kit::base::Placement;
    use gpui_kit::base::dock::{Panel as BasePanel, PanelEvent};
    use gpui_kit::component::Theme;
    use gpui_kit::component::dock::{DockLayout, Panel, panel_handle};
    use gpui_kit::gpui::{EventEmitter, FocusHandle, Focusable, TestAppContext, VisualTestContext};

    struct Probe {
        name: &'static str,
        title: SharedString,
        focus: FocusHandle,
    }

    impl BasePanel for Probe {
        fn panel_name(&self) -> &'static str {
            self.name
        }

        fn closable(&self, _: &App) -> bool {
            self.name != BOARD
        }
    }

    impl Panel for Probe {
        fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            tab_title(self.title.clone(), cx.entity_id(), self.name != BOARD)
        }
    }

    impl EventEmitter<PanelEvent> for Probe {}

    impl Focusable for Probe {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus.clone()
        }
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    fn probe(name: &'static str, title: String, cx: &mut App) -> Entity<Probe> {
        cx.new(|cx| Probe {
            name,
            title: title.into(),
            focus: cx.focus_handle(),
        })
    }

    struct Root(Entity<DockArea>);

    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    /// A dock with the Board and `others` further tabs in a window 500 wide.
    fn dock(
        others: usize,
        cx: &mut TestAppContext,
    ) -> (Entity<DockArea>, Vec<PanelId>, &mut VisualTestContext) {
        cx.update(gpui_kit::component::init);
        let mut ids = Vec::new();
        let mut made = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let (area, _) = dock_area("test", None, window, cx);
            let mut layout = DockLayout::tabs();
            for ix in 0..=others {
                let panel = match ix {
                    0 => probe(BOARD, "Board".into(), cx),
                    _ => probe("probe", format!("A tab with a long name {ix}"), cx),
                };
                ids.push(PanelId::from(panel.entity_id()));
                layout = layout.panel_view(panel_handle(panel), cx);
            }
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
            made = Some(area.clone());
            Root(area)
        });
        cx.simulate_resize(size(px(500.), px(300.)));
        settle(cx);
        (made.unwrap(), ids, cx)
    }

    fn settle(cx: &mut VisualTestContext) {
        for _ in 0..5 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
    }

    fn bounds(cx: &mut VisualTestContext, selector: String) -> Bounds<Pixels> {
        cx.debug_bounds(selector.leak())
            .expect("the element is drawn")
    }

    /// The group holding `panel`.
    fn node_of(area: &DockArea, panel: PanelId) -> NodeId {
        let mut found = None;
        area.layout(DockPlacement::Center)
            .unwrap()
            .root()
            .walk(&mut |node| {
                if let PaneRef::Tabs { panels, .. } = node.kind()
                    && panels.contains(&panel)
                {
                    found = Some(node.id());
                }
            });
        found.unwrap()
    }

    /// What the first pane displays.
    fn active(area: &Entity<DockArea>, cx: &mut VisualTestContext) -> PanelId {
        cx.read(|cx| {
            let tree = area.read(cx).layout(DockPlacement::Center).unwrap();
            let mut shown = None;
            tree.root().walk(&mut |node| {
                if let PaneRef::Tabs { panels, active_ix } = node.kind() {
                    shown.get_or_insert(panels[active_ix]);
                }
            });
            shown.unwrap()
        })
    }

    fn select(area: &Entity<DockArea>, panel: PanelId, cx: &mut VisualTestContext) {
        cx.update(|window, cx| area.update(cx, |a, cx| a.select_panel(panel, window, cx)));
        settle(cx);
    }

    #[test]
    fn pins_only_a_leading_board_in_a_tab_strip_of_the_center() {
        assert!(pins_board(&["board", "thread"], true, false));
        assert!(!pins_board(&["board"], true, false));
        assert!(!pins_board(&["thread", "board"], true, false));
        assert!(!pins_board(&["board", "thread"], false, false));
        assert!(!pins_board(&["board", "thread"], true, true));
        assert!(!pins_board(&[], true, false));
    }

    #[test]
    fn moves_only_a_tab_that_is_under_the_copy() {
        assert_eq!(uncover(px(20.), px(13.), px(70.)), Some(px(63.)));
        assert_eq!(uncover(px(83.), px(13.), px(70.)), None);
        assert_eq!(uncover(px(200.), px(13.), px(70.)), None);
    }

    #[gpui_kit::gpui::test]
    fn the_copy_covers_the_board_tab(cx: &mut TestAppContext) {
        let (_, _, cx) = dock(2, cx);
        let real = bounds(cx, "dock-tab-0".into());
        assert_eq!(bounds(cx, "pinned-board".into()), real);
    }

    #[gpui_kit::gpui::test]
    fn the_copy_sits_after_the_dock_button(cx: &mut TestAppContext) {
        let (area, _, cx) = dock(2, cx);
        cx.update(|window, cx| {
            let side = probe("side", "Side".into(), cx);
            let layout = DockLayout::tabs().panel_view(panel_handle(side), cx);
            area.update(cx, |a, cx| {
                a.set_dock(DockPlacement::Left, layout, window, cx)
            });
        });
        settle(cx);
        let real = bounds(cx, "dock-tab-0".into());
        let copy = bounds(cx, "pinned-board".into());
        // The copy has no left border of its own: that pixel is the button box's line.
        assert_eq!(copy.left(), real.left() + px(1.));
        assert_eq!(copy.right(), real.right());
        assert!(bounds(cx, "dock-toggle-Left".into()).right() < copy.left());
    }

    #[gpui_kit::gpui::test]
    fn the_copy_selects_the_board_and_stays_while_the_bar_scrolls(cx: &mut TestAppContext) {
        let (area, ids, cx) = dock(8, cx);
        let start = bounds(cx, "pinned-board".into());
        select(&area, ids[8], cx);
        assert_eq!(bounds(cx, "pinned-board".into()), start);
        assert!(bounds(cx, "dock-tab-0".into()).right() < start.left());

        cx.simulate_click(start.center(), Modifiers::default());
        settle(cx);
        assert_eq!(active(&area, cx), ids[0]);
    }

    #[gpui_kit::gpui::test]
    fn a_displayed_tab_is_never_left_under_the_copy(cx: &mut TestAppContext) {
        let (area, ids, cx) = dock(8, cx);
        let pin = bounds(cx, "pinned-board".into());
        select(&area, ids[8], cx);
        // From the far right back to the left: the library puts the tab at the bar's start.
        for ix in [3, 1, 6, 2] {
            select(&area, ids[ix], cx);
            let tab = bounds(cx, format!("dock-tab-{ix}"));
            assert!(
                tab.left() >= pin.right() - px(0.5),
                "tab {ix} starts at {:?}, under the copy to {:?}",
                tab.left(),
                pin.right()
            );
        }
    }

    #[gpui_kit::gpui::test]
    fn a_click_on_a_half_covered_tab_uncovers_it(cx: &mut TestAppContext) {
        let (area, ids, cx) = dock(8, cx);
        let pin = bounds(cx, "pinned-board".into());
        select(&area, ids[8], cx);
        select(&area, ids[1], cx);
        select(&area, ids[2], cx);
        // Scroll a little, so that tab 1 is partly under the copy; click what shows of it.
        let tab = bounds(cx, "dock-tab-1".into());
        let by = pin.right() - tab.center().x;
        cx.update(|window, cx| scroll_tabs(pin.center(), by, window, cx));
        settle(cx);
        let tab = bounds(cx, "dock-tab-1".into());
        assert!(tab.left() < pin.right() && tab.right() > pin.right() + px(10.));
        cx.simulate_click(
            point(pin.right() + px(5.), tab.center().y),
            Modifiers::default(),
        );
        settle(cx);
        assert_eq!(active(&area, cx), ids[1]);
        assert!(bounds(cx, "dock-tab-1".into()).left() >= pin.right() - px(0.5));
    }

    #[gpui_kit::gpui::test]
    fn the_title_takes_clicks_on_the_tabs_padding(cx: &mut TestAppContext) {
        let (area, ids, cx) = dock(2, cx);
        // Without a leading Board nothing is pinned, and nothing takes the record away.
        cx.update(|window, cx| {
            area.update(cx, |a, cx| {
                let target = gpui_kit::base::dock::InsertTarget::Tabs {
                    node: node_of(a, ids[0]),
                    ix: Some(2),
                    activate: true,
                };
                a.move_panel(ids[0], target, window, cx);
            });
        });
        settle(cx);
        // The Board is last and in front; click just inside its tab's edges.
        let tab = bounds(cx, "dock-tab-2".into());
        for x in [tab.left() + px(2.), tab.right() - px(2.)] {
            cx.update(|_, cx| cx.default_global::<Pins>().clicked = None);
            cx.simulate_click(point(x, tab.center().y), Modifiers::default());
            assert_eq!(cx.read(|cx| cx.global::<Pins>().clicked), Some(ids[0]));
        }
    }

    /// A pane with one tab draws a title row instead of a tab strip.
    #[gpui_kit::gpui::test]
    fn a_lone_title_takes_clicks_left_and_right_of_its_letters(cx: &mut TestAppContext) {
        let (_, ids, cx) = dock(0, cx);
        cx.simulate_click(point(px(300.), px(15.)), Modifiers::default());
        assert_eq!(cx.read(|cx| cx.global::<Pins>().clicked), Some(ids[0]));
    }

    /// The zoom scales the theme's font, and with it the tabs.
    #[gpui_kit::gpui::test]
    fn the_copy_fits_at_every_zoom(cx: &mut TestAppContext) {
        let (_, _, cx) = dock(8, cx);
        let font = cx.read(|cx| cx.global::<Theme>().font_size);
        for percent in crate::zoom::LEVELS {
            cx.update(|_, cx| {
                cx.global_mut::<Theme>().font_size = font * (percent as f32 / 100.);
            });
            settle(cx);
            let real = bounds(cx, "dock-tab-0".into());
            assert_eq!(bounds(cx, "pinned-board".into()), real, "at {percent} %");
        }
    }

    /// Two elements with the same id path panic once the accessibility tree is built.
    #[gpui_kit::gpui::test]
    fn the_copy_has_ids_of_its_own(cx: &mut TestAppContext) {
        let (area, ids, cx) = dock(8, cx);
        cx.simulate_accessibility_activation();
        settle(cx);
        select(&area, ids[8], cx);
        select(&area, ids[0], cx);
        assert!(cx.debug_bounds("pinned-board").is_some());
        assert!(cx.update(|window, _| window.is_a11y_active()));
    }

    #[gpui_kit::gpui::test]
    fn only_a_tab_in_front_of_its_pane_is_reported_again(cx: &mut TestAppContext) {
        let (area, ids, cx) = dock(2, cx);
        let front = |ix: usize, cx: &mut VisualTestContext| {
            cx.read(|cx| front_in_center(area.read(cx), ids[ix]).is_some())
        };
        assert!(front(0, cx));
        assert!(!front(1, cx));

        // Side by side, each pane has one in front.
        cx.update(|window, cx| {
            area.update(cx, |a, cx| {
                let node = node_of(a, ids[0]);
                a.split_at(node, ids[2], Placement::Right, window, cx);
            });
        });
        settle(cx);
        assert!(front(0, cx) && front(2, cx));
        assert!(!front(1, cx));
    }

    #[gpui_kit::gpui::test]
    fn no_copy_once_the_board_is_not_first(cx: &mut TestAppContext) {
        let (area, ids, cx) = dock(2, cx);
        cx.update(|window, cx| {
            area.update(cx, |a, cx| {
                let target = gpui_kit::base::dock::InsertTarget::Tabs {
                    node: node_of(a, ids[0]),
                    ix: Some(2),
                    activate: true,
                };
                a.move_panel(ids[0], target, window, cx);
            });
        });
        settle(cx);
        let board = bounds(cx, "dock-tab-2".into());
        assert!(board.left() > px(0.), "the board moved to the end");
        assert!(cx.debug_bounds("pinned-board").is_none());
    }
}
