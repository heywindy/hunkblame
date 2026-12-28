//! The CSV a run printed, indexed by key.

use std::collections::HashMap;

/// Most column names that an error lists.
const MAX_NAMES: usize = 10;

/// The values of the key columns of a row.
pub type Key = Vec<String>;

/// Rows grouped by key. `columns` is `None` when the run printed nothing,
/// which means zero rows and no way to know the columns.
#[derive(Default)]
pub struct Table {
    pub columns: Option<Vec<String>>,
    /// Every cell, one after the other, row by row.
    text: String,
    /// Where each cell ends in `text`.
    ends: Vec<usize>,
    /// Row numbers by key.
    rows: HashMap<Key, Vec<usize>>,
}

/// Where the check of a CSV text is.
#[derive(Clone, Copy, PartialEq)]
enum At {
    /// At the start of a cell. Only here does a quote open a quoted cell.
    Start,
    /// In a cell without quotes, or after the closing quote of one with quotes.
    Plain,
    Quoted,
    /// After a quote in a quoted cell: a second one stands for a quote sign,
    /// anything else means that the first one closed the cell.
    Quote,
}

/// Checks that every quote is closed, and writes blank lines of a one-column
/// output as `""`, because the CSV reader skips them although they are rows.
fn prepare(text: Vec<u8>) -> Result<Vec<u8>, String> {
    let (mut at, mut header, mut one_column, mut empty) = (At::Start, true, true, true);
    let mut blank = Vec::new();
    for (i, byte) in text.iter().enumerate() {
        at = match (at, byte) {
            (At::Quoted, b'"') => At::Quote,
            (At::Quoted, _) => At::Quoted,
            (At::Start | At::Quote, b'"') => At::Quoted,
            (_, b',') => {
                one_column &= !header;
                At::Start
            }
            (_, b'\n') if empty => {
                if !header {
                    blank.push(i);
                }
                At::Start
            }
            (_, b'\n') => {
                header = false;
                At::Start
            }
            (_, b'\r') => At::Start,
            _ => At::Plain,
        };
        empty = matches!(byte, b'\n') && at == At::Start || empty && *byte == b'\r';
    }
    if at == At::Quoted {
        return Err("the output is not usable CSV: a quote is never closed".to_owned());
    }
    if !one_column || blank.is_empty() {
        return Ok(text);
    }
    let mut filled = Vec::with_capacity(text.len() + 2 * blank.len());
    let mut done = 0;
    for i in blank {
        filled.extend_from_slice(&text[done..i]);
        filled.extend_from_slice(b"\"\"");
        done = i;
    }
    filled.extend_from_slice(&text[done..]);
    Ok(filled)
}

/// The first names of a list, and how many more there are.
fn listed(names: &[String]) -> String {
    let first = names.iter().take(MAX_NAMES).map(|name| format!("{name:?}"));
    let first = first.collect::<Vec<_>>().join(", ");
    match names.len().saturating_sub(MAX_NAMES) {
        0 => first,
        more => format!("{first} and {more} more"),
    }
}

impl Table {
    /// Reads CSV with a header line. An empty text is a table without rows.
    pub fn parse(text: Vec<u8>, key: &[String]) -> Result<Table, String> {
        let bad = |e: csv::Error| format!("the output is not usable CSV: {e}");
        if text.is_empty() {
            return Ok(Table::default());
        }
        let text = prepare(text)?;
        let mut reader = csv::Reader::from_reader(text.as_slice());
        let columns: Vec<String> = reader
            .headers()
            .map_err(bad)?
            .iter()
            .map(str::to_owned)
            .collect();
        for (i, name) in columns.iter().enumerate() {
            if columns[..i].contains(name) {
                return Err(format!("column {name:?} appears twice in the output"));
            }
        }
        let mut key_at = Vec::new();
        for name in key {
            let at = columns.iter().position(|c| c == name).ok_or_else(|| {
                format!(
                    "the output has no column {name:?}, only {}; its first line has to name the columns",
                    listed(&columns)
                )
            })?;
            key_at.push(at);
        }
        let mut table = Table {
            columns: Some(columns),
            ..Table::default()
        };
        let mut record = csv::StringRecord::new();
        let mut row = 0;
        while reader.read_record(&mut record).map_err(bad)? {
            for cell in &record {
                table.text.push_str(cell);
                table.ends.push(table.text.len());
            }
            let key = key_at.iter().map(|i| record[*i].to_owned()).collect();
            table.rows.entry(key).or_default().push(row);
            row += 1;
        }
        Ok(table)
    }

    /// Every key, in no particular order.
    pub fn keys(&self) -> impl Iterator<Item = &Key> {
        self.rows.keys()
    }

    /// The table cut down to some columns.
    pub fn view(&self, columns: &[String]) -> View<'_> {
        let names = self.columns.as_deref().unwrap_or_default();
        let at = |c| names.iter().position(|n| n == c);
        View {
            table: self,
            at: columns.iter().map(at).collect(),
        }
    }

    /// One cell by row and column number.
    fn cell(&self, row: usize, column: usize) -> &str {
        let i = row * self.columns.as_ref().map_or(0, Vec::len) + column;
        let start = if i == 0 { 0 } else { self.ends[i - 1] };
        &self.text[start..self.ends[i]]
    }
}

/// A table cut down to some columns. A cell is `None` where the table lacks
/// the column.
pub struct View<'a> {
    table: &'a Table,
    at: Vec<Option<usize>>,
}

impl<'a> View<'a> {
    /// The numbers of the rows with this key.
    fn numbers(&self, key: &Key) -> &'a [usize] {
        self.table.rows.get(key).map_or(&[], Vec::as_slice)
    }

    /// The cells of one row.
    fn row(&self, number: usize) -> Vec<Option<&'a str>> {
        let table = self.table;
        let cell = |at: &Option<usize>| at.map(|column| table.cell(number, column));
        self.at.iter().map(cell).collect()
    }

    /// How many rows have this key.
    pub fn count(&self, key: &Key) -> usize {
        self.numbers(key).len()
    }

    /// The rows with this key, sorted, so that two results are equal when they
    /// hold the same rows in any order.
    pub fn rows(&self, key: &Key) -> Vec<Vec<Option<&'a str>>> {
        let numbers = self.numbers(key).iter();
        let mut rows: Vec<Vec<Option<&str>>> = numbers.map(|n| self.row(*n)).collect();
        rows.sort_unstable();
        rows
    }

    /// The cell in one column when the key has exactly one row.
    pub fn cell(&self, key: &Key, column: usize) -> Option<&'a str> {
        match self.numbers(key) {
            [row] => self.at[column].map(|at| self.table.cell(*row, at)),
            _ => None,
        }
    }

    /// Whether both hold the same rows at this key.
    pub fn same(&self, other: &View, key: &Key) -> bool {
        self.count(key) == other.count(key) && self.rows(key) == other.rows(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows of a CSV text whose key is its first column, or the error.
    fn rows(text: &str) -> Result<Vec<Vec<String>>, String> {
        let name = text.trim_start().split([',', '\r', '\n']).next().unwrap();
        let table = Table::parse(text.into(), &[name.to_owned()])?;
        let columns = table.columns.as_ref().unwrap().len();
        let count = table.ends.len() / columns;
        let row = |row| {
            (0..columns)
                .map(|c| table.cell(row, c).to_owned())
                .collect()
        };
        Ok((0..count).map(row).collect())
    }

    #[test]
    fn quotes_open_a_cell_only_at_its_start() {
        assert_eq!(rows("id,v\n1,5\"\"\n").unwrap(), [["1", "5\"\""]]);
        assert_eq!(rows("id,v\n1,5\" wide\n").unwrap(), [["1", "5\" wide"]]);
        assert_eq!(rows("id,v\n1,\"a\"\"b\"\n").unwrap(), [["1", "a\"b"]]);
        assert_eq!(rows("id,v\n1,\"\"\"\"\n").unwrap(), [["1", "\""]]);
        assert_eq!(rows("id,v\n1,\"\"\n").unwrap(), [["1", ""]]);
        assert_eq!(rows("id,v\n1,\"a\nb\"\n").unwrap(), [["1", "a\nb"]]);
        for open in ["1,\"", "1,\"\"\"", "1,\"a\"\"", "\"1,2"] {
            let error = rows(&format!("id,v\n{open}\n")).unwrap_err();
            assert!(error.contains("a quote is never closed"), "{open}: {error}");
        }
    }

    #[test]
    fn blank_lines_are_rows_of_a_one_column_output_only() {
        assert_eq!(
            rows("id\na\"\"\n\nb\"\n").unwrap(),
            [["a\"\""], [""], ["b\""]]
        );
        assert_eq!(rows("\nid\n\n\n").unwrap(), [[""], [""]]);
        assert_eq!(rows("id\r\n\r\na\r\n").unwrap(), [[""], ["a"]]);
        assert_eq!(rows("id\n\"a\n\nb\"\n").unwrap(), [["a\n\nb"]]);
        assert_eq!(rows("id,v\n1,2\n\n").unwrap(), [["1", "2"]]);
    }

    #[test]
    fn a_missing_key_column_lists_at_most_ten_others() {
        let error = |header: &str| Table::parse(header.into(), &["order_id".to_owned()]).err();
        assert_eq!(
            error("id,customer,total\n").unwrap(),
            "the output has no column \"order_id\", only \"id\", \"customer\", \"total\"; \
             its first line has to name the columns"
        );
        let header: Vec<String> = (0..200).map(|i| format!("c{i}")).collect();
        let error = error(&(header.join(",") + "\n")).unwrap();
        assert!(
            error.contains("\"c8\", \"c9\" and 190 more; its"),
            "{error}"
        );
    }

    #[test]
    fn a_lone_carriage_return_ends_a_row() {
        assert_eq!(rows("id\na\r\"b\n\nc\"").unwrap(), [["a"], ["b\n\nc"]]);
    }
}
