//! Data files of collection runs (L-30): one iteration per row of a CSV
//! file or per object of a JSON array, as the Bruno CLI reads them
//! (`--csv-file-path`, `--json-file-path`). Each row's values are
//! variables of its iteration.

use std::path::Path;

use serde_json::{Map, Value};

/// The rows of a data file: CSV (`.csv`, or anything not `.json`) or a
/// JSON array of objects.
pub fn read(path: &Path) -> Result<Vec<Map<String, Value>>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("Could not read the data file {}: {e}", path.display()))?;
    let json = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));
    if json {
        parse_json(&text)
    } else {
        parse_csv(&text)
    }
    .map_err(|e| format!("{}: {e}", path.display()))
}

/// `JSON.parse` of the file: an array of objects.
pub fn parse_json(text: &str) -> Result<Vec<Map<String, Value>>, String> {
    let value: Value =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let Value::Array(rows) = value else {
        return Err("a JSON data file holds an array of objects".into());
    };
    rows.into_iter()
        .enumerate()
        .map(|(i, row)| match row {
            Value::Object(map) => Ok(map),
            _ => Err(format!("item {} is not an object", i + 1)),
        })
        .collect()
}

/// `csv-parse` with `columns: true, skip_empty_lines: true, trim: true`:
/// the first record names the columns; quoted fields may hold commas,
/// line breaks and doubled quotes; spaces around fields go; empty lines
/// are skipped; a record with another number of fields is an error. A BOM
/// is dropped.
pub fn parse_csv(text: &str) -> Result<Vec<Map<String, Value>>, String> {
    let records = records(text.trim_start_matches('\u{feff}'))?;
    let mut records = records.into_iter();
    let Some((_, header)) = records.next() else {
        return Ok(Vec::new());
    };
    let mut rows = Vec::new();
    for (line, record) in records {
        if record.len() != header.len() {
            return Err(format!(
                "Invalid Record Length: columns length is {}, got {} on line {line}",
                header.len(),
                record.len()
            ));
        }
        rows.push(
            header
                .iter()
                .cloned()
                .zip(record.into_iter().map(Value::String))
                .collect(),
        );
    }
    Ok(rows)
}

/// The records of a CSV text and the line each starts on.
fn records(text: &str) -> Result<Vec<(usize, Vec<String>)>, String> {
    let mut out = Vec::new();
    let mut record: Vec<String> = Vec::new();
    let mut field = String::new();
    // The field was quoted: its spaces stay.
    let mut quoted = false;
    let mut in_quotes = false;
    let mut line = 1;
    let mut start = 1;
    let mut chars = text.chars().peekable();
    let finish = |field: &mut String, quoted: &mut bool| -> String {
        let value = if *quoted {
            std::mem::take(field)
        } else {
            std::mem::take(field).trim().to_string()
        };
        *quoted = false;
        value
    };
    while let Some(c) = chars.next() {
        if in_quotes {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => in_quotes = false,
                '\n' => {
                    line += 1;
                    field.push(c);
                }
                c => field.push(c),
            }
            continue;
        }
        match c {
            '"' if field.trim().is_empty() && !quoted => {
                field.clear();
                in_quotes = true;
                quoted = true;
            }
            ',' => record.push(finish(&mut field, &mut quoted)),
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\r' => {
                record.push(finish(&mut field, &mut quoted));
                let empty = record.len() == 1 && record[0].is_empty();
                if !empty {
                    out.push((start, std::mem::take(&mut record)));
                }
                record.clear();
                line += 1;
                start = line;
            }
            c if quoted => {
                if !c.is_whitespace() {
                    return Err(format!(
                        "Invalid Closing Quote: got \"{c}\" at line {line} instead of delimiter"
                    ));
                }
            }
            c => field.push(c),
        }
    }
    if in_quotes {
        return Err(format!(
            "Quote Not Closed: the quote of line {start} is not closed"
        ));
    }
    if !field.is_empty() || quoted || !record.is_empty() {
        record.push(finish(&mut field, &mut quoted));
        let empty = record.len() == 1 && record[0].is_empty();
        if !empty {
            out.push((start, record));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str) -> Vec<Vec<(String, String)>> {
        parse_csv(text)
            .unwrap()
            .into_iter()
            .map(|m| {
                m.into_iter()
                    .map(|(k, v)| (k, v.as_str().unwrap().to_string()))
                    .collect()
            })
            .collect()
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn csv_as_csv_parse_reads_it() {
        // A BOM, spaces around fields, an empty line, CRLF.
        assert_eq!(
            rows("\u{feff}user, age\r\nana , 30\r\n\r\nbob,4\r\n"),
            [
                pairs(&[("user", "ana"), ("age", "30")]),
                pairs(&[("user", "bob"), ("age", "4")])
            ]
        );
        // Quotes: commas, doubled quotes, line breaks, spaces kept.
        assert_eq!(
            rows("a,b\n\"x, y\",\"say \"\"hi\"\"\"\n\" two\nlines \",z"),
            [
                pairs(&[("a", "x, y"), ("b", "say \"hi\"")]),
                pairs(&[("a", " two\nlines "), ("b", "z")])
            ]
        );
        assert!(parse_csv("a,b\n1,2,3\n")
            .unwrap_err()
            .starts_with("Invalid Record Length"));
        assert!(parse_csv("a\n\"open\n")
            .unwrap_err()
            .starts_with("Quote Not Closed"));
        assert!(parse_csv("").unwrap().is_empty());
        assert!(parse_csv("a,b\n").unwrap().is_empty());
    }

    #[test]
    fn json_is_an_array_of_objects() {
        let rows = parse_json("[{\"user\": \"ana\", \"n\": 1}, {\"user\": \"bob\"}]").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["n"], 1);
        assert!(parse_json("{\"a\": 1}").is_err());
        assert!(parse_json("[1]").is_err());
    }
}
