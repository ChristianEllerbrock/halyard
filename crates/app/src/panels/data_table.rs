//! A JSON or CSV file as a table with sorting and CSV export, shown inside the file's tab
//! (`code.rs`). The data itself is in `table_data.rs`.

use crate::table_data::{Cell, CsvFormat, Table};
use crate::zoom::zpx;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::table::{
    Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableState,
};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    App, AppContext as _, ClipboardItem, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, PromptLevel, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div,
};
use std::path::PathBuf;

/// Rows looked at to choose a column's width.
const MEASURED_ROWS: usize = 200;

struct Rows {
    table: Table,
    /// The row of the table shown at each position.
    order: Vec<usize>,
}

impl Rows {
    fn cell(&self, row: usize, col: usize) -> Option<&Cell> {
        self.table.rows.get(*self.order.get(row)?)?.get(col)
    }

    /// The width for a column's texts, up to `max` characters of them.
    fn width(&self, col: usize, max: usize) -> Pixels {
        let longest = self
            .table
            .rows
            .iter()
            .take(MEASURED_ROWS)
            .map(|r| r[col].text().chars().take(max).count())
            .max()
            .unwrap_or(0);
        // The header also holds the sort button.
        let chars = longest.max(self.table.columns[col].chars().count().min(max) + 4);
        zpx(chars as f32 * 7. + 20.)
    }
}

impl TableDelegate for Rows {
    fn columns_count(&self, _: &App) -> usize {
        self.table.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.order.len()
    }

    fn column(&self, col: usize, _: &App) -> Column {
        let column = Column::new(
            SharedString::from(col.to_string()),
            SharedString::from(self.table.columns[col].clone()),
        )
        .width(self.width(col, 36))
        .sortable();
        if self.table.is_numeric(col) {
            column.text_right()
        } else {
            column
        }
    }

    fn perform_sort(
        &mut self,
        col: usize,
        sort: ColumnSort,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        self.order = match sort {
            ColumnSort::Default => (0..self.table.rows.len()).collect(),
            ColumnSort::Ascending => self.table.sorted(col, false),
            ColumnSort::Descending => self.table.sorted(col, true),
        };
        cx.notify();
    }

    fn fit_column(
        &mut self,
        col: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> Option<Pixels> {
        Some(self.width(col, 150))
    }

    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let text = self.cell(row, col).map(Cell::text).unwrap_or_default();
        // One line per row; the whole text is shown below the table.
        let line: String = text
            .chars()
            .take(400)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        div().w_full().truncate().child(line)
    }

    fn cell_label(&self, row: usize, col: usize, _: &App) -> Option<SharedString> {
        Some(self.cell(row, col)?.text().to_string().into())
    }
}

pub struct DataTableView {
    state: Entity<TableState<Rows>>,
    /// The file's name without its ending, for the export.
    name: String,
}

impl DataTableView {
    pub fn new(path: &str, table: Table, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let order = (0..table.rows.len()).collect();
        let state = cx.new(|cx| {
            let mut state = TableState::new(Rows { table, order }, window, cx)
                .cell_selectable(true)
                .row_header(false)
                .row_selectable(false)
                .col_selectable(false)
                .col_movable(false);
            state.loop_selection = false;
            state
        });
        cx.subscribe(&state, |_, _, ev: &TableEvent, cx| {
            if matches!(ev, TableEvent::SelectCell(..)) {
                cx.notify();
            }
        })
        .detach();
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let file = path.rsplit('/').next().unwrap_or(path);
        let name = file.rsplit_once('.').map_or(file, |(n, _)| n).to_string();
        Self { state, name }
    }

    /// "Export as CSV", in the order shown.
    pub fn export_button(view: &Entity<Self>) -> impl IntoElement + use<> {
        let view = view.clone();
        Button::new("table-export")
            .ghost()
            .xsmall()
            .icon(IconName::ArrowDownToLine)
            .label("Export as CSV")
            .tooltip("Save the rows as they are sorted now")
            .dropdown_menu(move |menu, _, _| {
                [
                    ("With commas (Numbers, Google Sheets)", CsvFormat::Comma),
                    ("With semicolons (Excel in German)", CsvFormat::Semicolon),
                ]
                .into_iter()
                .fold(menu, |menu, (label, format)| {
                    let view = view.clone();
                    menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        view.update(cx, |v, cx| v.export(format, window, cx));
                    }))
                })
            })
    }

    fn export(&self, format: CsvFormat, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.state.read(cx).delegate();
        let csv = rows.table.to_csv(&rows.order, format);
        let home = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let downloads = home.join("Downloads");
        let dir = if downloads.is_dir() { downloads } else { home };
        let rx = cx.prompt_for_new_path(&dir, Some(&format!("{}.csv", self.name)));
        cx.spawn_in(window, async move |_, cx| {
            let result = match rx.await {
                Ok(Ok(Some(path))) => cx
                    .background_executor()
                    .spawn(async move { std::fs::write(path, csv) })
                    .await
                    .map_err(|e| e.to_string()),
                Ok(Err(e)) => Err(format!("{e:#}")),
                // Cancelled.
                _ => return,
            };
            if let Err(why) = result {
                let _ = cx.update(|window, cx| {
                    drop(window.prompt(
                        PromptLevel::Warning,
                        "The table was not exported",
                        Some(&why),
                        &["OK"],
                        cx,
                    ));
                });
            }
        })
        .detach();
    }
}

/// A web address that may be opened from a cell.
fn web_address(text: &str) -> Option<&str> {
    let text = text.trim();
    let web = text.starts_with("https://") || text.starts_with("http://");
    (web && !text.contains(char::is_whitespace)).then_some(text)
}

impl Render for DataTableView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let rows = state.delegate();
        let selected = state.selected_cell().and_then(|(row, col)| {
            let text = rows.cell(row, col)?.text().to_string();
            Some((row, col, rows.table.columns[col].clone(), text))
        });
        let count = match rows.order.len() {
            1 => "1 row".to_string(),
            n => format!("{n} rows"),
        };
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_2()
            .h(zpx(28.))
            .text_xs()
            .text_color(theme.muted_foreground);
        let below = match selected {
            None => bar
                .child(count)
                .child("Click a cell to read all of its text")
                .into_any_element(),
            Some((row, col, column, text)) => {
                let address = web_address(&text).map(str::to_string);
                let copied = text.clone();
                div()
                    .flex()
                    .flex_col()
                    .child(
                        bar.child(count)
                            .child(format!("Row {} · {column}", row + 1))
                            .child(div().flex_1())
                            .when_some(address, |d, address| {
                                d.child(
                                    Button::new("cell-open")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::ExternalLink)
                                        .label("Open in browser")
                                        .on_click(move |_, _, cx| cx.open_url(&address)),
                                )
                            })
                            .when(!text.is_empty(), |d| {
                                d.child(
                                    Button::new("cell-copy")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Copy)
                                        .label("Copy")
                                        .on_click(move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copied.clone(),
                                            ));
                                        }),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id(("cell-text", row * rows.table.columns.len() + col))
                            .max_h(zpx(140.))
                            .overflow_y_scroll()
                            .px_2()
                            .pb_2()
                            .text_sm()
                            .text_color(theme.foreground)
                            .child(if text.is_empty() {
                                "(empty)".to_string()
                            } else {
                                text
                            }),
                    )
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div().flex_1().min_h_0().text_xs().child(
                    DataTable::new(&self.state)
                        .with_size(Size::Size(zpx(26.)))
                        .bordered(false),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(below),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::web_address;

    #[test]
    fn only_whole_web_addresses_can_be_opened() {
        assert_eq!(web_address(" https://a.de/x "), Some("https://a.de/x"));
        for s in ["file:///etc/passwd", "see https://a.de", "https://a b", ""] {
            assert_eq!(web_address(s), None, "{s}");
        }
    }
}
