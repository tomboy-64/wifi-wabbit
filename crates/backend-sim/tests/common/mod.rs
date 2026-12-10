//! Shared by the CSV tests: read a recorded table by column *name*, never by position.

#![allow(dead_code)] // every test file uses a part of it

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

pub type Row = HashMap<String, String>;

pub fn wait_for<T>(timeout: Duration, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let t0 = Instant::now();
    while t0.elapsed() < timeout {
        if let Some(v) = f() {
            return Some(v);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// Minimal RFC 4180 reader: quoted fields, doubled quotes, LF line ends.
fn parse(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut field) = (Vec::new(), Vec::new(), String::new());
    let (mut quoted, mut chars) = (false, text.chars().peekable());
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            (true, '"') => quoted = false,
            (true, _) => field.push(c),
            (false, '"') => quoted = true,
            (false, ',') => row.push(std::mem::take(&mut field)),
            (false, '\n') => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            (false, _) => field.push(c),
        }
    }
    rows
}

/// All rows of all files `*_<table>.csv` in `dir` (oldest file first), each by column name.
/// Returns the header of the first file as well. Only complete lines are read, so a file that
/// is being written to can be read at any time. Every row must have as many fields as its header.
pub fn read_table(dir: &Path, table: &str) -> (Vec<String>, Vec<Row>) {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .map(|d| d.filter_map(Result::ok).map(|e| e.path()).collect())
        .unwrap_or_default();
    files.retain(|p| {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with(&format!("_{table}.csv")))
    });
    files.sort();
    let (mut first_header, mut out) = (Vec::new(), Vec::new());
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap_or_default();
        let complete = &text[..text.rfind('\n').map_or(0, |i| i + 1)];
        let mut rows = parse(complete).into_iter();
        let Some(header) = rows.next() else { continue };
        for r in rows {
            assert_eq!(r.len(), header.len(), "{}: {r:?}", f.display());
            out.push(header.iter().cloned().zip(r).collect());
        }
        if first_header.is_empty() {
            first_header = header;
        }
    }
    (first_header, out)
}
