//! The Graph tab's table columns, as in GitKraken: which are shown and how wide they are.
//! Commit message fills what is left; the others have a width the user drags. Shared by
//! every Graph tab and kept in the settings table.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Column {
    Refs,
    Graph,
    Message,
    Author,
    Date,
    Sha,
}

impl Column {
    /// Left to right.
    pub const ALL: [Column; 6] = [
        Column::Refs,
        Column::Graph,
        Column::Message,
        Column::Author,
        Column::Date,
        Column::Sha,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Column::Refs => "BRANCH / TAG",
            Column::Graph => "GRAPH",
            Column::Message => "COMMIT MESSAGE",
            Column::Author => "AUTHOR",
            Column::Date => "DATE",
            Column::Sha => "SHA",
        }
    }

    /// For the header menu.
    pub fn label(self) -> &'static str {
        match self {
            Column::Refs => "Branch / Tag",
            Column::Graph => "Graph",
            Column::Message => "Commit message",
            Column::Author => "Author",
            Column::Date => "Date",
            Column::Sha => "SHA",
        }
    }

    fn min(self) -> f32 {
        match self {
            Column::Graph => 24.,
            _ => 48.,
        }
    }
}

/// Settings key.
pub const KEY: &str = "graph.columns";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GraphColumns {
    pub refs: f32,
    /// `None`: as wide as the graph's lanes need.
    pub graph: Option<f32>,
    pub author: f32,
    pub date: f32,
    pub sha: f32,
    pub show_refs: bool,
    pub show_graph: bool,
    pub show_author: bool,
    pub show_date: bool,
    pub show_sha: bool,
}

impl Default for GraphColumns {
    fn default() -> Self {
        Self {
            refs: 180.,
            graph: None,
            author: 120.,
            date: 90.,
            sha: 70.,
            show_refs: true,
            show_graph: true,
            show_author: true,
            show_date: true,
            show_sha: false,
        }
    }
}

impl GraphColumns {
    pub fn from_json(text: Option<&str>) -> Self {
        text.and_then(|t| serde_json::from_str(t).ok())
            .unwrap_or_default()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn shown(&self, c: Column) -> bool {
        match c {
            Column::Refs => self.show_refs,
            Column::Graph => self.show_graph,
            Column::Message => true,
            Column::Author => self.show_author,
            Column::Date => self.show_date,
            Column::Sha => self.show_sha,
        }
    }

    pub fn toggle(&mut self, c: Column) {
        let flag = match c {
            Column::Refs => &mut self.show_refs,
            Column::Graph => &mut self.show_graph,
            Column::Message => return,
            Column::Author => &mut self.show_author,
            Column::Date => &mut self.show_date,
            Column::Sha => &mut self.show_sha,
        };
        *flag = !*flag;
    }

    /// The visible columns, left to right.
    pub fn visible(&self) -> Vec<Column> {
        Column::ALL.into_iter().filter(|c| self.shown(*c)).collect()
    }

    /// A fixed column's width; `auto_graph` is what the lanes need. Message has none.
    pub fn width(&self, c: Column, auto_graph: f32) -> f32 {
        match c {
            Column::Refs => self.refs,
            // Auto: what the lanes need, and room for the title.
            Column::Graph => self.graph.unwrap_or(auto_graph.max(60.)),
            Column::Message => 0.,
            Column::Author => self.author,
            Column::Date => self.date,
            Column::Sha => self.sha,
        }
    }

    fn set_width(&mut self, c: Column, w: f32) {
        let w = w.max(c.min()).round();
        match c {
            Column::Refs => self.refs = w,
            Column::Graph => self.graph = Some(w),
            Column::Message => {}
            Column::Author => self.author = w,
            Column::Date => self.date = w,
            Column::Sha => self.sha = w,
        }
    }

    /// Drag column `c`'s edge to `x`, measured from the table's left; `table` is its width.
    /// Columns left of the message move their right edge, columns right of it their left
    /// edge, so the message column takes up the difference.
    pub fn drag(&mut self, c: Column, x: f32, table: f32, auto_graph: f32) {
        let visible = self.visible();
        let Some(pos) = visible.iter().position(|v| *v == c) else {
            return;
        };
        let msg = visible
            .iter()
            .position(|v| *v == Column::Message)
            .expect("message is always shown");
        if pos < msg {
            let left: f32 = visible[..pos]
                .iter()
                .map(|v| self.width(*v, auto_graph))
                .sum();
            self.set_width(c, x - left);
        } else if pos > msg {
            let right: f32 = visible[pos + 1..]
                .iter()
                .map(|v| self.width(*v, auto_graph))
                .sum();
            self.set_width(c, table - right - x);
        }
    }

    /// Widths back to the defaults, keeping which columns are shown.
    pub fn reset_widths(&mut self) {
        let d = Self::default();
        (self.refs, self.graph, self.author, self.date, self.sha) =
            (d.refs, d.graph, d.author, d.date, d.sha);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_left_and_right_of_the_message() {
        let mut c = GraphColumns::default();
        // Refs starts at 0: its edge at 250 makes it 250 wide.
        c.drag(Column::Refs, 250., 1000., 40.);
        assert_eq!(c.refs, 250.);
        // Graph (auto 40) starts after refs.
        c.drag(Column::Graph, 330., 1000., 40.);
        assert_eq!(c.graph, Some(80.));
        // Author's left edge: right of it is date (90); table 1000 → 1000-90-700 = 210.
        c.drag(Column::Author, 700., 1000., 40.);
        assert_eq!(c.author, 210.);
        // Never below the minimum.
        c.drag(Column::Refs, 3., 1000., 40.);
        assert_eq!(c.refs, 48.);
    }

    #[test]
    fn hidden_columns_take_no_space_and_message_stays() {
        let mut c = GraphColumns::default();
        c.toggle(Column::Refs);
        c.toggle(Column::Message);
        assert_eq!(
            c.visible(),
            vec![Column::Graph, Column::Message, Column::Author, Column::Date]
        );
        c.drag(Column::Graph, 60., 800., 40.);
        assert_eq!(c.graph, Some(60.));
        c.drag(Column::Refs, 500., 800., 40.);
        assert_eq!(c.refs, 180., "hidden: unchanged");
    }

    #[test]
    fn settings_round_trip_and_tolerate_old_or_bad_text() {
        let mut c = GraphColumns::default();
        c.toggle(Column::Sha);
        c.refs = 222.;
        assert_eq!(GraphColumns::from_json(Some(&c.to_json())), c);
        assert_eq!(GraphColumns::from_json(Some("{\"refs\":99}")).refs, 99.);
        assert_eq!(
            GraphColumns::from_json(Some("nonsense")),
            GraphColumns::default()
        );
        c.reset_widths();
        assert_eq!(c.refs, 180.);
        assert!(c.show_sha);
    }
}
