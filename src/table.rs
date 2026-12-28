//! The CSV output of one run, indexed by key.

use std::collections::HashMap;

/// The values of the key columns of a row.
pub type Key = Vec<String>;

/// The cells of a row for some columns; `None` where the column is missing.
pub type Cells<'a> = Vec<Option<&'a str>>;

/// Why an output could not be read as a table.
#[derive(Debug)]
pub enum Invalid {
    /// Two columns share a name.
    DuplicateColumn(String),
    /// Any other defect.
    Malformed(String),
}

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Invalid::DuplicateColumn(name) => {
                write!(f, "column {name:?} appears twice in the output")
            }
            Invalid::Malformed(why) => write!(f, "the output is not usable CSV: {why}"),
        }
    }
}

/// Rows grouped by key. `columns` is `None` when the run printed nothing,
/// which means zero rows and no way to know the columns.
#[derive(Default)]
pub struct Table {
    pub columns: Option<Vec<String>>,
    pub rows: HashMap<Key, Vec<Vec<String>>>,
}

impl Table {
    /// Parses CSV with a header line.
    pub fn parse(csv: &[u8], key: &[String]) -> Result<Table, Invalid> {
        let malformed = |e: csv::Error| Invalid::Malformed(e.to_string());
        if csv.is_empty() {
            return Ok(Table::default());
        }
        let mut reader = csv::Reader::from_reader(csv);
        let columns: Vec<String> = reader
            .headers()
            .map_err(malformed)?
            .iter()
            .map(str::to_owned)
            .collect();
        for (i, name) in columns.iter().enumerate() {
            if columns[..i].contains(name) {
                return Err(Invalid::DuplicateColumn(name.clone()));
            }
        }
        let mut key_at = Vec::new();
        for name in key {
            match columns.iter().position(|c| c == name) {
                Some(i) => key_at.push(i),
                None => return Err(Invalid::Malformed(format!("no key column {name:?}"))),
            }
        }
        let mut rows: HashMap<Key, Vec<Vec<String>>> = HashMap::new();
        for record in reader.records() {
            let row: Vec<String> = record
                .map_err(malformed)?
                .iter()
                .map(str::to_owned)
                .collect();
            let key = key_at.iter().map(|i| row[*i].clone()).collect();
            rows.entry(key).or_default().push(row);
        }
        Ok(Table {
            columns: Some(columns),
            rows,
        })
    }

    /// How many rows have this key.
    pub fn count(&self, key: &Key) -> usize {
        self.rows.get(key).map_or(0, Vec::len)
    }

    /// The rows with this key, cut down to `columns` and sorted, so that two
    /// results are equal when they hold the same rows in any order.
    pub fn select(&self, key: &Key, columns: &[String]) -> Vec<Cells<'_>> {
        let names = self.columns.as_deref().unwrap_or_default();
        let at: Vec<Option<usize>> = columns
            .iter()
            .map(|c| names.iter().position(|n| n == c))
            .collect();
        let mut rows: Vec<Cells> = self
            .rows
            .get(key)
            .into_iter()
            .flatten()
            .map(|row| at.iter().map(|i| i.map(|i| row[i].as_str())).collect())
            .collect();
        rows.sort_unstable();
        rows
    }
}
