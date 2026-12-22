//! Which center tabs were displayed last, so that closing one goes back to the tab the user
//! came from. The dock itself displays whichever tab is next to the closed one.

use gpui_kit::base::dock::PanelId;

/// A tab group of the center: its tabs and the displayed one.
pub struct Group {
    pub tabs: Vec<PanelId>,
    pub active: PanelId,
}

#[derive(Default)]
pub struct TabHistory {
    /// Tabs by when they were displayed, the latest last.
    recent: Vec<PanelId>,
    /// The tabs displayed at the last [`TabHistory::update`], one per group.
    displayed: Vec<PanelId>,
}

impl TabHistory {
    /// `tab` is displayed now.
    pub fn note(&mut self, tab: PanelId) {
        self.recent.retain(|t| *t != tab);
        self.recent.push(tab);
    }

    /// The center changed. Returns the tabs to display instead of those the dock chose, where
    /// a displayed tab went away. `hidden` tabs are out of the dock but come back later.
    pub fn update(&mut self, groups: &[Group], hidden: &[PanelId]) -> Vec<PanelId> {
        let held = |t: &PanelId| groups.iter().any(|g| g.tabs.contains(t));
        let closed = self.displayed.iter().any(|t| !held(t));
        self.recent.retain(|t| held(t) || hidden.contains(t));

        let mut corrections = Vec::new();
        let mut displayed = Vec::new();
        for group in groups {
            let mut active = group.active;
            if !self.displayed.contains(&active) {
                let last = self.recent.iter().rfind(|t| group.tabs.contains(t));
                if closed
                    && let Some(last) = last.copied()
                    && last != active
                {
                    corrections.push(last);
                    active = last;
                }
                self.note(active);
            }
            displayed.push(active);
        }
        self.displayed = displayed;
        corrections
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u64) -> PanelId {
        PanelId::from_u64(n)
    }

    fn group(tabs: &[u64], active: u64) -> Group {
        Group {
            tabs: tabs.iter().copied().map(id).collect(),
            active: id(active),
        }
    }

    const BOARD: u64 = 1;
    const GRAPH: u64 = 2;
    const DIFF: u64 = 3;

    #[test]
    fn closing_a_tab_goes_back_to_the_one_before() {
        let mut h = TabHistory::default();
        for active in [GRAPH, BOARD] {
            assert!(h.update(&[group(&[BOARD, GRAPH], active)], &[]).is_empty());
        }
        let open = [group(&[BOARD, GRAPH, DIFF], DIFF)];
        assert!(h.update(&open, &[]).is_empty());
        // The dock displays the neighbor, the Graph.
        let closed = [group(&[BOARD, GRAPH], GRAPH)];
        assert_eq!(h.update(&closed, &[]), [id(BOARD)]);
        // Our own change comes back as an update, too.
        let back = [group(&[BOARD, GRAPH], BOARD)];
        assert!(h.update(&back, &[]).is_empty());
        // Selecting the Graph by hand stays possible.
        assert!(h.update(&closed, &[]).is_empty());
    }

    #[test]
    fn closing_a_tab_in_the_background_changes_nothing() {
        let mut h = TabHistory::default();
        h.update(&[group(&[BOARD, GRAPH, DIFF], DIFF)], &[]);
        h.update(&[group(&[BOARD, GRAPH, DIFF], BOARD)], &[]);
        assert!(h.update(&[group(&[BOARD, GRAPH], BOARD)], &[]).is_empty());
    }

    #[test]
    fn a_tab_selected_on_purpose_wins() {
        let mut h = TabHistory::default();
        h.update(&[group(&[BOARD, GRAPH], BOARD)], &[]);
        h.update(&[group(&[BOARD, GRAPH, DIFF], DIFF)], &[]);
        // Closed and the Graph selected, before the dock reports either.
        h.note(id(GRAPH));
        assert!(h.update(&[group(&[BOARD, GRAPH], GRAPH)], &[]).is_empty());
    }

    #[test]
    fn split_groups_keep_their_own_tabs() {
        let mut h = TabHistory::default();
        h.update(&[group(&[BOARD], BOARD), group(&[GRAPH, 4], 4)], &[]);
        h.update(&[group(&[BOARD], BOARD), group(&[GRAPH, 4], GRAPH)], &[]);
        h.update(
            &[group(&[BOARD], BOARD), group(&[GRAPH, 4, DIFF], DIFF)],
            &[],
        );
        let closed = [group(&[BOARD], BOARD), group(&[GRAPH, 4], 4)];
        assert_eq!(h.update(&closed, &[]), [id(GRAPH)]);
    }

    #[test]
    fn hidden_tabs_are_remembered_and_closed_ones_forgotten() {
        let mut h = TabHistory::default();
        h.update(&[group(&[BOARD, GRAPH], GRAPH)], &[]);
        h.note(id(BOARD));
        h.update(&[group(&[BOARD], BOARD)], &[id(GRAPH)]);
        assert_eq!(h.recent, [id(GRAPH), id(BOARD)]);
        h.update(&[group(&[BOARD], BOARD)], &[]);
        assert_eq!(h.recent, [id(BOARD)]);
    }
}
