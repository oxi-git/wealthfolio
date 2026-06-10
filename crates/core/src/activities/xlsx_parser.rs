//! Spreadsheet (XLS/XLSX/XLSB/ODS) parsing module.
//!
//! Reads the first worksheet of a spreadsheet into stringly-typed rows and
//! reuses the CSV post-processing pipeline (`csv_parser::process_records`), so
//! the downstream import-mapping flow is identical for CSV and spreadsheets.

use std::io::Cursor;

use calamine::{open_workbook_auto_from_rs, Data, Reader};
use chrono::Timelike;

use crate::errors::{Error, ValidationError};
use crate::Result;

use super::csv_parser::{process_records, ParseConfig, ParsedCsvResult};

/// Parses spreadsheet content (XLSX/XLS/XLSB/ODS) with the given configuration.
///
/// # Arguments
/// * `content` - Raw bytes of the spreadsheet file
/// * `config` - Parsing configuration options (delimiter/encoding fields are ignored)
///
/// # Returns
/// A `ParsedCsvResult` containing headers, rows, the config actually used, and any errors.
pub fn parse_xlsx(content: &[u8], config: &ParseConfig) -> Result<ParsedCsvResult> {
    let mut errors = Vec::new();

    let mut workbook = open_workbook_auto_from_rs(Cursor::new(content.to_vec())).map_err(|e| {
        Error::Validation(ValidationError::InvalidInput(format!(
            "Failed to read spreadsheet: {}",
            e
        )))
    })?;

    // Use the first worksheet.
    let range = workbook
        .worksheet_range_at(0)
        .ok_or_else(|| {
            Error::Validation(ValidationError::InvalidInput(
                "Spreadsheet contains no worksheets".to_string(),
            ))
        })?
        .map_err(|e| {
            Error::Validation(ValidationError::InvalidInput(format!(
                "Failed to read worksheet: {}",
                e
            )))
        })?;

    // Convert every cell to its string representation, mirroring the
    // stringly-typed rows produced by the CSV reader.
    let all_records: Vec<Vec<String>> = range
        .rows()
        .map(|row| row.iter().map(cell_to_string).collect())
        .collect();

    let (headers, rows) = process_records(all_records, config, &mut errors)?;
    let row_count = rows.len();

    // Reflect the values actually used, matching `parse_csv`'s detected_config behavior.
    let mut detected_config = config.clone();
    detected_config.has_header_row = Some(config.has_header());
    detected_config.header_row_index = Some(config.header_index());
    detected_config.skip_top_rows = Some(config.top_skip());
    detected_config.skip_bottom_rows = Some(config.bottom_skip());
    detected_config.skip_empty_rows = Some(config.skip_empty());

    Ok(ParsedCsvResult {
        headers,
        rows,
        detected_config,
        errors,
        row_count,
    })
}

/// Converts a calamine cell into the canonical string form used by the import pipeline.
///
/// Dates are rendered ISO-8601 (date-only when the time component is midnight) so the
/// downstream "auto" date detection can parse them; numbers use their shortest
/// round-tripping decimal form (no scientific notation).
fn cell_to_string(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.clone(),
        Data::Float(f) => f.to_string(),
        Data::Int(i) => i.to_string(),
        Data::Bool(b) => b.to_string(),
        Data::DateTime(dt) => match dt.as_datetime() {
            Some(d)
                if d.hour() == 0 && d.minute() == 0 && d.second() == 0 && d.nanosecond() == 0 =>
            {
                d.format("%Y-%m-%d").to_string()
            }
            Some(d) => d.format("%Y-%m-%d %H:%M:%S").to_string(),
            None => dt.as_f64().to_string(),
        },
        Data::DateTimeIso(s) => s.clone(),
        Data::DurationIso(s) => s.clone(),
        Data::Error(e) => format!("{:?}", e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Minimal hand-built fixtures (see crates/core/src/activities/fixtures/).
    // `sample`/`titled` have a date-styled column A (numFmtId 14), a text column B,
    // and a numeric column C; `empty` is a worksheet with no rows.
    const SAMPLE: &[u8] = include_bytes!("fixtures/sample.xlsx");
    const TITLED: &[u8] = include_bytes!("fixtures/titled.xlsx");
    const EMPTY: &[u8] = include_bytes!("fixtures/empty.xlsx");

    #[test]
    fn test_parse_basic_xlsx() {
        let config = ParseConfig::default();
        let result = parse_xlsx(SAMPLE, &config).unwrap();

        assert_eq!(result.headers, vec!["date", "merchant", "amount"]);
        assert_eq!(result.row_count, 2);
        // Date-styled cell renders as an ISO date (time component is midnight).
        assert_eq!(result.rows[0], vec!["2024-01-15", "Caffe Roma", "4.5"]);
        // Whole-number cell renders without a trailing ".0".
        assert_eq!(result.rows[1], vec!["2024-01-16", "Supermarket", "1234"]);
    }

    #[test]
    fn test_xlsx_no_header_row() {
        let config = ParseConfig {
            has_header_row: Some(false),
            ..Default::default()
        };
        let result = parse_xlsx(SAMPLE, &config).unwrap();

        assert_eq!(result.headers, vec!["Column1", "Column2", "Column3"]);
        // The text header row is now treated as data, so all three rows are returned.
        assert_eq!(result.rows.len(), 3);
        assert_eq!(result.rows[0], vec!["date", "merchant", "amount"]);
    }

    #[test]
    fn test_xlsx_skip_top_rows() {
        let config = ParseConfig {
            skip_top_rows: Some(2),
            ..Default::default()
        };
        let result = parse_xlsx(TITLED, &config).unwrap();

        assert_eq!(result.headers, vec!["date", "merchant", "amount"]);
        assert_eq!(result.row_count, 2);
        assert_eq!(result.rows[0], vec!["2024-01-15", "Caffe Roma", "4.5"]);
    }

    #[test]
    fn test_empty_xlsx_error() {
        let config = ParseConfig::default();
        assert!(parse_xlsx(EMPTY, &config).is_err());
    }
}
