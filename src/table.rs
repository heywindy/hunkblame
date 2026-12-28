//! The CSV a run printed, indexed by key.

use std::collections::HashMap;
use std::path::Path;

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

/// Checks that every quote is closed, and writes blank lines of a one-column
/// output as `""`, because the CSV reader skips them although they are rows.
fn prepare(text: Vec<u8>) -> Result<Vec<u8>, String> {
    let (mut quoted, mut header, mut columns) = (false, true, 1);
    let mut before = b'\n';
    let mut blank = Vec::new();
    for (i, byte) in text.iter().enumerate() {
        match byte {
            b'"' if quoted => quoted = false,
            _ if quoted => continue,
            b'\r' => continue,
            b'"' if b"\n,\"".contains(&before) => quoted = true,
            b',' if header => columns += 1,
            b'\n' if before != b'\n' => header = false,
            b'\n' if !header => blank.push(i),
            _ => {}
        }
        before = *byte;
    }
    if quoted {
        return Err("the output is not usable CSV: a quote is never closed".to_owned());
    }
    if columns > 1 || blank.is_empty() {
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

impl Table {
    /// Reads CSV with a header line. An empty file is a table without rows.
    pub fn read(path: &Path, key: &[String]) -> Result<Table, String> {
        let bad = |e: csv::Error| format!("the output is not usable CSV: {e}");
        let text = std::fs::read(path).map_err(|e| format!("cannot read the output: {e}"))?;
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
                let found = columns.join(", ");
                format!("the output has no key column {name:?}, only: {found}")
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
