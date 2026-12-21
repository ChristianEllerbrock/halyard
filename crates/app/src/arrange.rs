//! Where the threads go when the board opens a whole lane side by side.

/// More threads than this stay tabs: smaller panes would not be readable.
pub const MAX_PANES: usize = 6;

/// How to place a pane next to one that is there already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Beside {
    RightOf(usize),
    Below(usize),
}

/// The splits that turn one pane (number 0) into `count` panes, in the order to make them; the
/// n-th split makes pane n + 1. Up to three panes sit in a row, more in two rows, read from left
/// to right and then down.
pub fn splits(count: usize) -> Vec<Beside> {
    let count = count.min(MAX_PANES);
    let columns = if count <= 3 { count } else { count.div_ceil(2) };
    (1..count)
        .map(|pane| {
            if pane < columns {
                Beside::RightOf(pane - 1)
            } else {
                Beside::Below(pane - columns)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::Beside::{Below, RightOf};
    use super::*;

    #[test]
    fn panes_fill_a_row_then_two() {
        assert_eq!(splits(0), []);
        assert_eq!(splits(1), []);
        assert_eq!(splits(3), [RightOf(0), RightOf(1)]);
        assert_eq!(splits(4), [RightOf(0), Below(0), Below(1)]);
        assert_eq!(splits(5), [RightOf(0), RightOf(1), Below(0), Below(1)]);
        assert_eq!(splits(9).len(), MAX_PANES - 1);
    }
}
