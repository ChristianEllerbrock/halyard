//! Lane layout for the commit graph: which column each commit sits in and which lines to
//! draw through each row. Pure data, so the History view only paints.
//!
//! Rows are drawn top to bottom. Each row is split at its middle (where the commit's dot
//! sits): `up` edges run from the top of the row to the middle, `down` edges from the middle
//! to the bottom. An edge `from → to` is in lane columns; equal columns are a straight line.

/// A line segment in one half of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    /// Index into the lane palette.
    pub color: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Row {
    /// The column of this row's commit dot.
    pub col: usize,
    pub color: usize,
    /// Top of the row → middle.
    pub up: Vec<Edge>,
    /// Middle → bottom of the row.
    pub down: Vec<Edge>,
    /// Columns this row needs (for its width).
    pub width: usize,
}

/// One lane slot: the commit it is waiting for and its color.
#[derive(Clone)]
struct Lane {
    next: String,
    color: usize,
}

/// Lay out `commits` (id, parent ids; children before parents, as `git log` gives them).
/// Parents missing from the list (history cut off) keep their lane running to the bottom.
pub fn layout<'a>(commits: impl IntoIterator<Item = (&'a str, &'a [String])>) -> Vec<Row> {
    let mut lanes: Vec<Option<Lane>> = Vec::new();
    let mut next_color = 0usize;
    let mut new_color = || {
        let c = next_color;
        next_color += 1;
        c
    };
    let mut rows = Vec::new();

    for (id, parents) in commits {
        let mut row = Row::default();

        // Where does this commit sit? The leftmost lane waiting for it, else a free slot.
        let waiting: Vec<usize> = lanes
            .iter()
            .enumerate()
            .filter(|(_, l)| l.as_ref().is_some_and(|l| l.next == id))
            .map(|(i, _)| i)
            .collect();
        let (col, color) = match waiting.first() {
            Some(&i) => (i, lanes[i].as_ref().expect("waiting lane").color),
            None => {
                let i = free_slot(&mut lanes);
                (i, new_color())
            }
        };
        row.col = col;
        row.color = color;

        // Upper half: lanes waiting for this commit converge on it; others pass through.
        for (i, lane) in lanes.iter().enumerate() {
            let Some(lane) = lane else { continue };
            let to = if lane.next == id { col } else { i };
            row.up.push(Edge {
                from: i,
                to,
                color: lane.color,
            });
        }
        for &i in &waiting {
            lanes[i] = None;
        }

        // Lower half: the first parent continues in this column; other parents join a lane
        // already waiting for them or open a new one.
        if let Some(first) = parents.first() {
            match lane_of(&lanes, first) {
                // A lane to the left already waits for the first parent: bend into it.
                Some(j) if j < col => row.down.push(Edge {
                    from: col,
                    to: j,
                    color: lanes[j].as_ref().expect("lane").color,
                }),
                // A lane to the right waits for it: that lane bends into this column, so
                // the leftmost line (usually the main branch) stays straight.
                Some(j) => {
                    let other = lanes[j].take().expect("lane");
                    row.down.push(Edge {
                        from: j,
                        to: col,
                        color: other.color,
                    });
                    lanes[col] = Some(Lane {
                        next: first.clone(),
                        color,
                    });
                }
                None => {
                    lanes[col] = Some(Lane {
                        next: first.clone(),
                        color,
                    });
                }
            }
        }
        // Lanes opened in this row start at the dot, so they get no straight segment.
        let mut opened = Vec::new();
        for parent in parents.iter().skip(1) {
            let j = match lane_of(&lanes, parent) {
                Some(j) => j,
                None => {
                    let j = free_slot(&mut lanes);
                    opened.push(j);
                    lanes[j] = Some(Lane {
                        next: parent.clone(),
                        color: new_color(),
                    });
                    j
                }
            };
            row.down.push(Edge {
                from: col,
                to: j,
                color: lanes[j].as_ref().expect("lane").color,
            });
        }
        for (i, lane) in lanes.iter().enumerate() {
            let Some(lane) = lane else { continue };
            if i == col && parents.first().is_some_and(|p| *p == lane.next) {
                // the commit's own continuation
                row.down.push(Edge {
                    from: col,
                    to: col,
                    color: lane.color,
                });
            } else if !opened.contains(&i) {
                row.down.push(Edge {
                    from: i,
                    to: i,
                    color: lane.color,
                });
            }
        }
        row.up.sort_by_key(|e| (e.from, e.to));
        row.down.sort_by_key(|e| (e.from, e.to));
        while matches!(lanes.last(), Some(None)) {
            lanes.pop();
        }

        row.width = row
            .up
            .iter()
            .chain(&row.down)
            .flat_map(|e| [e.from, e.to])
            .chain([col])
            .max()
            .map_or(1, |m| m + 1);
        rows.push(row);
    }
    rows
}

fn lane_of(lanes: &[Option<Lane>], id: &str) -> Option<usize> {
    lanes
        .iter()
        .position(|l| l.as_ref().is_some_and(|l| l.next == id))
}

fn free_slot(lanes: &mut Vec<Option<Lane>>) -> usize {
    match lanes.iter().position(Option::is_none) {
        Some(i) => i,
        None => {
            lanes.push(None);
            lanes.len() - 1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(spec: &[(&str, &[&str])]) -> Vec<Row> {
        let owned: Vec<(String, Vec<String>)> = spec
            .iter()
            .map(|(id, ps)| (id.to_string(), ps.iter().map(|p| p.to_string()).collect()))
            .collect();
        let rows = layout(owned.iter().map(|(id, ps)| (id.as_str(), ps.as_slice())));
        assert_continuous(&rows);
        rows
    }

    /// Lines must connect: what leaves a row's bottom enters the next row's top, and every
    /// row's dot is reached by its up edges' targets or starts a lane.
    fn assert_continuous(rows: &[Row]) {
        for (r, pair) in rows.windows(2).enumerate() {
            // Positions match; a line bending into another lane may end in it (a join).
            let mut bottom: Vec<_> = pair[0].down.iter().map(|e| e.to).collect();
            let mut top: Vec<_> = pair[1].up.iter().map(|e| e.from).collect();
            bottom.sort();
            bottom.dedup();
            top.sort();
            assert_eq!(
                bottom,
                top,
                "rows {r}/{}: {:?} vs {:?}",
                r + 1,
                pair[0],
                pair[1]
            );
            for t in &pair[1].up {
                assert!(
                    pair[0]
                        .down
                        .iter()
                        .any(|b| b.to == t.from && b.color == t.color),
                    "row {}: {t:?} has no line above it",
                    r + 1
                );
            }
        }
        for row in rows {
            for e in &row.up {
                assert!(e.to == e.from || e.to == row.col, "{row:?}");
            }
            for e in &row.down {
                assert!(
                    e.to == e.from || e.from == row.col || e.to == row.col,
                    "{row:?}"
                );
            }
        }
    }

    #[test]
    fn complex_history_stays_connected() {
        // Several tips, an octopus merge, a criss-cross and a cut-off parent.
        let rows = run(&[
            ("t1", &["m2"]),
            ("t2", &["x"]),
            ("m2", &["m1", "y", "z"]),
            ("y", &["x"]),
            ("m1", &["b", "x"]),
            ("z", &["b"]),
            ("x", &["b"]),
            ("b", &["a"]),
            ("c", &["a"]),
            ("a", &["gone"]),
        ]);
        assert_continuous(&rows);
        assert!(rows.iter().all(|r| r.width <= 4), "{rows:?}");
    }

    fn e(from: usize, to: usize, color: usize) -> Edge {
        Edge { from, to, color }
    }

    #[test]
    fn linear_history_is_one_straight_lane() {
        let rows = run(&[("c", &["b"]), ("b", &["a"]), ("a", &[])]);
        assert!(
            rows.iter()
                .all(|r| r.col == 0 && r.color == 0 && r.width == 1)
        );
        assert_eq!(rows[0].up, vec![]);
        assert_eq!(rows[0].down, vec![e(0, 0, 0)]);
        assert_eq!(rows[1].up, vec![e(0, 0, 0)]);
        assert_eq!(rows[2].down, vec![], "root commit ends the lane");
    }

    #[test]
    fn branch_and_merge() {
        // m merges f into main; f and b both have parent a.
        //   m        col 0
        //   | \
        //   |  f     col 1
        //   b  |     col 0
        //   | /
        //   a        col 0
        let rows = run(&[("m", &["b", "f"]), ("f", &["a"]), ("b", &["a"]), ("a", &[])]);
        assert_eq!(rows[0].col, 0);
        assert_eq!(rows[0].down, vec![e(0, 0, 0), e(0, 1, 1)]);
        assert_eq!((rows[1].col, rows[1].color), (1, 1));
        assert_eq!(rows[1].up, vec![e(0, 0, 0), e(1, 1, 1)]);
        // f's parent a is not yet waited for: f's lane continues to a
        assert_eq!(rows[1].down, vec![e(0, 0, 0), e(1, 1, 1)]);
        assert_eq!(rows[2].col, 0);
        // b's parent a is already awaited by lane 1: that lane bends into b's column
        assert_eq!(rows[2].down, vec![e(0, 0, 0), e(1, 0, 1)]);
        // a stays on the main line
        assert_eq!(rows[3].col, 0);
        assert_eq!(rows[3].up, vec![e(0, 0, 0)]);
    }

    #[test]
    fn two_branch_tips_side_by_side() {
        // x and y are both tips with parent a (no merge yet).
        let rows = run(&[("x", &["a"]), ("y", &["a"]), ("a", &[])]);
        assert_eq!((rows[0].col, rows[1].col), (0, 1));
        assert_ne!(rows[0].color, rows[1].color);
        // y bends into the lane to its left that already waits for a
        assert_eq!(rows[1].down, vec![e(0, 0, 0), e(1, 0, 0)]);
        assert_eq!(rows[2].col, 0);
        assert_eq!(rows[2].up, vec![e(0, 0, 0)]);
        assert_eq!(rows[1].width, 2);
    }

    #[test]
    fn freed_lanes_are_reused_and_trimmed() {
        // After the side branch ends, a later new tip reuses column 1.
        let rows = run(&[
            ("m", &["b", "f"]),
            ("f", &["a"]),
            ("b", &["a"]),
            ("a", &["z"]),
            ("z", &[]),
        ]);
        assert_eq!(rows[3].col, 0);
        assert_eq!(rows[3].width, 1, "lane 1 was freed and trimmed");
        assert_eq!(rows[4].col, 0);
        assert_eq!(rows[4].up, vec![e(0, 0, 0)]);
    }

    #[test]
    fn missing_parent_keeps_lane_open() {
        let rows = run(&[("c", &["outside"])]);
        assert_eq!(rows[0].down, vec![e(0, 0, 0)]);
    }
}
