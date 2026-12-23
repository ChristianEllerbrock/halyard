//! JSON and CSV files as a table: reading, sorting and writing CSV. The view is
//! `panels/data_table.rs`.

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::HashMap;

/// Whether a file of this name may hold a table ("prices.csv", "data/debt.json").
pub fn may_be_table(path: &str) -> bool {
    matches!(
        extension(path).as_deref(),
        Some("json" | "csv" | "tsv" | "tab")
    )
}

fn extension(path: &str) -> Option<String> {
    let name = path.rsplit('/').next()?;
    Some(name.rsplit_once('.')?.1.to_ascii_lowercase())
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Empty,
    /// The value to sort by, and the text as the file has it.
    Number(f64, String),
    Text(String),
}

impl Cell {
    pub fn text(&self) -> &str {
        match self {
            Cell::Empty => "",
            Cell::Number(_, s) | Cell::Text(s) => s,
        }
    }

    fn from_json(value: Value) -> Self {
        match value {
            Value::Null => Cell::Empty,
            Value::String(s) if s.is_empty() => Cell::Empty,
            Value::String(s) => Cell::Text(s),
            Value::Number(n) => match n.as_f64() {
                Some(f) => Cell::Number(f, n.to_string()),
                None => Cell::Text(n.to_string()),
            },
            // Booleans, and lists or objects inside a record as compact JSON.
            other => Cell::Text(other.to_string()),
        }
    }

    fn from_csv(s: String) -> Self {
        if s.is_empty() {
            Cell::Empty
        } else if let Some(n) = plain_number(&s) {
            Cell::Number(n, s)
        } else {
            Cell::Text(s)
        }
    }
}

/// "12", "-3.5"; not "007" (a key or postcode), "1.234,56" or "1e5".
fn plain_number(s: &str) -> Option<f64> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    let (int, frac) = digits.split_once('.').unwrap_or((digits, "0"));
    let all_digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    let leading_zero = int.len() > 1 && int.starts_with('0');
    (all_digits(int) && all_digits(frac) && !leading_zero)
        .then(|| s.parse().ok())
        .flatten()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub columns: Vec<String>,
    /// Every row has one cell per column.
    pub rows: Vec<Vec<Cell>>,
}

/// A JSON object with its fields in the order of the file.
struct Record(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for Record {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Fields;
        impl<'de> Visitor<'de> for Fields {
            type Value = Record;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Record, A::Error> {
                let mut fields = Vec::new();
                while let Some(field) = map.next_entry()? {
                    fields.push(field);
                }
                Ok(Record(fields))
            }
        }
        d.deserialize_map(Fields)
    }
}

impl Table {
    /// The table in a file, or `None` when it holds none: JSON must be a list of objects,
    /// CSV needs a header line.
    pub fn parse(path: &str, text: &str) -> Option<Self> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        match extension(path)?.as_str() {
            "json" => Self::from_json(text),
            "csv" => Self::from_csv(text, delimiter(text)),
            "tsv" | "tab" => Self::from_csv(text, '\t'),
            _ => None,
        }
    }

    fn from_json(text: &str) -> Option<Self> {
        let records: Vec<Record> = serde_json::from_str(text).ok()?;
        let mut columns = Vec::new();
        let mut index = HashMap::new();
        let mut rows = Vec::new();
        for Record(fields) in records {
            let mut row = vec![Cell::Empty; columns.len()];
            for (name, value) in fields {
                let ix = *index.entry(name.clone()).or_insert_with(|| {
                    columns.push(name);
                    columns.len() - 1
                });
                if ix >= row.len() {
                    row.resize(ix + 1, Cell::Empty);
                }
                row[ix] = Cell::from_json(value);
            }
            rows.push(row);
        }
        Self::filled(columns, rows)
    }

    fn from_csv(text: &str, delimiter: char) -> Option<Self> {
        let mut lines = csv_records(text, delimiter).into_iter();
        let mut columns = lines.next()?;
        let rows: Vec<Vec<Cell>> = lines
            .map(|r| r.into_iter().map(Cell::from_csv).collect())
            .collect();
        // Lines with more cells than the header lose nothing.
        let widest = rows.iter().map(Vec::len).max().unwrap_or(0);
        while columns.len() < widest {
            columns.push(format!("Column {}", columns.len() + 1));
        }
        Self::filled(columns, rows)
    }

    fn filled(columns: Vec<String>, mut rows: Vec<Vec<Cell>>) -> Option<Self> {
        if columns.is_empty() {
            return None;
        }
        for row in &mut rows {
            row.resize(columns.len(), Cell::Empty);
        }
        Some(Self { columns, rows })
    }

    /// Whether every filled cell of a column is a number.
    pub fn is_numeric(&self, col: usize) -> bool {
        let mut filled = self
            .rows
            .iter()
            .map(|r| &r[col])
            .filter(|c| **c != Cell::Empty)
            .peekable();
        filled.peek().is_some() && filled.all(|c| matches!(c, Cell::Number(..)))
    }

    /// The rows' order when sorted by a column. Empty cells come last both ways, and equal
    /// rows keep the file's order.
    pub fn sorted(&self, col: usize, descending: bool) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.rows.len()).collect();
        order.sort_by_cached_key(|&r| SortKey::new(&self.rows[r][col], descending));
        order
    }

    /// The rows in `order` as CSV.
    pub fn to_csv(&self, order: &[usize], format: CsvFormat) -> String {
        // Without the mark Excel reads umlauts wrong.
        let mut out = String::from("\u{feff}");
        let header = self
            .columns
            .iter()
            .map(|c| field(&unformula(c), format))
            .collect::<Vec<_>>();
        push_line(&mut out, header, format);
        for &r in order {
            let cells = self.rows[r]
                .iter()
                .map(|c| match c {
                    Cell::Empty => String::new(),
                    Cell::Number(_, s) if format == CsvFormat::Semicolon => s.replace('.', ","),
                    Cell::Number(_, s) => s.clone(),
                    Cell::Text(s) => field(&unformula(s), format),
                })
                .collect();
            push_line(&mut out, cells, format);
        }
        out
    }
}

struct SortKey {
    rank: u8,
    number: f64,
    text: String,
    descending: bool,
}

impl SortKey {
    fn new(cell: &Cell, descending: bool) -> Self {
        let (rank, number, text) = match cell {
            Cell::Number(n, _) => (0, *n, String::new()),
            Cell::Text(s) => (1, 0., s.to_lowercase()),
            Cell::Empty => (2, 0., String::new()),
        };
        Self {
            rank,
            number,
            text,
            descending,
        }
    }
}

impl Ord for SortKey {
    fn cmp(&self, other: &Self) -> Ordering {
        let values = self
            .rank
            .cmp(&other.rank)
            .then(self.number.total_cmp(&other.number))
            .then_with(|| self.text.cmp(&other.text));
        // Empty cells stay at the end.
        if self.descending && self.rank < 2 && other.rank < 2 {
            values.reverse()
        } else {
            values
        }
    }
}

impl PartialOrd for SortKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for SortKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for SortKey {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CsvFormat {
    /// "a,b" and 1.5
    Comma,
    /// "a;b" and 1,5: what Excel reads in German and many other languages.
    Semicolon,
}

fn push_line(out: &mut String, cells: Vec<String>, format: CsvFormat) {
    let delimiter = match format {
        CsvFormat::Comma => ",",
        CsvFormat::Semicolon => ";",
    };
    out.push_str(&cells.join(delimiter));
    out.push_str("\r\n");
}

fn field(s: &str, format: CsvFormat) -> String {
    let delimiter = match format {
        CsvFormat::Comma => ',',
        CsvFormat::Semicolon => ';',
    };
    if s.contains([delimiter, '"', '\n', '\r']) || s.trim() != s {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Texts come from web sites, and a spreadsheet runs one that starts like a formula. A
/// leading apostrophe makes it a text; "+49 8333" and "- 5 %" are left as they are.
fn unformula(s: &str) -> String {
    let risky = match s.trim_start().chars().next() {
        Some('=' | '@') => true,
        Some('+' | '-') => s.contains(['(', '|', '!']),
        _ => false,
    };
    if risky {
        format!("'{s}")
    } else {
        s.to_string()
    }
}

/// The delimiter that is most frequent in the header line, outside quotes.
fn delimiter(text: &str) -> char {
    let mut counts = [(',', 0), (';', 0), ('\t', 0)];
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            '\n' if !quoted => break,
            _ if !quoted => {
                if let Some(n) = counts.iter_mut().find(|(d, _)| *d == c) {
                    n.1 += 1;
                }
            }
            _ => {}
        }
    }
    let mut best = counts[0];
    for c in counts {
        if c.1 > best.1 {
            best = c;
        }
    }
    best.0
}

/// The lines of a CSV text; empty lines are left out.
fn csv_records(text: &str, delimiter: char) -> Vec<Vec<String>> {
    let mut records = Vec::new();
    let mut record = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            _ if quoted => cell.push(c),
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => {
                record.push(std::mem::take(&mut cell));
                records.push(std::mem::take(&mut record));
            }
            _ if c == delimiter => record.push(std::mem::take(&mut cell)),
            _ => cell.push(c),
        }
    }
    if !cell.is_empty() || !record.is_empty() {
        record.push(cell);
        records.push(record);
    }
    records.retain(|r| r.iter().any(|c| !c.is_empty()));
    records
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(t: &Table) -> Vec<Vec<&str>> {
        t.rows
            .iter()
            .map(|r| r.iter().map(Cell::text).collect())
            .collect()
    }

    #[test]
    fn json_records_keep_the_order_of_their_fields() {
        let t = Table::parse(
            "data/debt.json",
            r#"[{"subject": "Town", "value": 5665000, "checked": true},
                {"subject": "Town", "value": null, "note": "missing", "more": [1, 2]}]"#,
        )
        .unwrap();
        assert_eq!(t.columns, ["subject", "value", "checked", "note", "more"]);
        assert_eq!(
            texts(&t),
            [
                ["Town", "5665000", "true", "", ""],
                ["Town", "", "", "missing", "[1,2]"]
            ]
        );
        assert!(t.is_numeric(1));
        assert!(!t.is_numeric(0));
    }

    #[test]
    fn other_json_is_no_table() {
        for text in [r#"{"name": "x"}"#, "[]", "[1, 2]", "[{}]", "not json"] {
            assert_eq!(Table::parse("a.json", text), None, "{text}");
        }
        assert_eq!(Table::parse("a.rs", "a,b\n1,2"), None);
        assert!(may_be_table("x/A.CSV"));
        assert!(!may_be_table("json"));
    }

    #[test]
    fn csv_with_quotes_line_breaks_and_either_delimiter() {
        let t = Table::parse(
            "a.csv",
            "\u{feff}name,\"a;b;c\"\r\n\"Doe, \"\"J\"\"\",\"two\nlines\"\r\n\r\nx,1,extra",
        )
        .unwrap();
        assert_eq!(t.columns, ["name", "a;b;c", "Column 3"]);
        assert_eq!(
            texts(&t),
            [["Doe, \"J\"", "two\nlines", ""], ["x", "1", "extra"]]
        );
        let t = Table::parse("a.csv", "ort;wert\nBabenhausen;1,5\n").unwrap();
        assert_eq!(texts(&t), [["Babenhausen", "1,5"]]);
        let t = Table::parse("a.tsv", "a\tb\n1\t2").unwrap();
        assert_eq!(texts(&t), [["1", "2"]]);
        assert_eq!(Table::parse("a.csv", ""), None);
    }

    #[test]
    fn keys_with_leading_zeros_are_texts() {
        assert_eq!(plain_number("-3.5"), Some(-3.5));
        assert_eq!(plain_number("0.5"), Some(0.5));
        for s in ["007", "1.234,56", "1e5", "-", "5.", "NaN", "+4"] {
            assert_eq!(plain_number(s), None, "{s}");
        }
    }

    #[test]
    fn sorting_is_by_value_with_empty_cells_last() {
        let t = Table::parse("a.csv", "n,x\n10,b\n9,B\n,a\nold,c").unwrap();
        assert_eq!(t.sorted(0, false), [1, 0, 3, 2]);
        assert_eq!(t.sorted(0, true), [3, 0, 1, 2]);
        // Case does not matter, and equal rows stay as they are in the file.
        assert_eq!(t.sorted(1, false), [2, 0, 1, 3]);
        assert_eq!(t.sorted(1, true), [3, 0, 1, 2]);
    }

    #[test]
    fn csv_can_be_read_back() {
        let t = Table::parse(
            "a.json",
            r#"[{"a": "x, \"y\"\nz", "b": 1.5}, {"a": " ü;", "b": null}]"#,
        )
        .unwrap();
        let csv = t.to_csv(&[1, 0], CsvFormat::Comma);
        assert_eq!(
            csv,
            "\u{feff}a,b\r\n\" ü;\",\r\n\"x, \"\"y\"\"\nz\",1.5\r\n"
        );
        let back = Table::parse("a.csv", &csv).unwrap();
        assert_eq!(back.rows, [t.rows[1].clone(), t.rows[0].clone()]);
        assert_eq!(
            t.to_csv(&[0], CsvFormat::Semicolon),
            "\u{feff}a;b\r\n\"x, \"\"y\"\"\nz\";1,5\r\n"
        );
    }

    #[test]
    fn texts_from_the_web_do_not_become_formulas() {
        for s in [
            "=HYPERLINK(\"http://x\")",
            "@SUM(A1)",
            "-2+cmd|' /C calc'!A0",
        ] {
            assert_eq!(unformula(s), format!("'{s}"));
        }
        for s in ["+49 8333 9400", "- 5 %", "Babenhausen", ""] {
            assert_eq!(unformula(s), s);
        }
    }
}
