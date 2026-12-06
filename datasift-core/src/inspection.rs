//! Discovery-independent inspection and bounded physical windows over shared adapters.
use std::fs::File;
use std::path::Path;

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use serde::{Deserialize, Serialize};

use crate::bounded::MAX_PREVIEW_SCAN_BYTES;
use crate::csv_input::CsvReader;
use crate::filter::{column_index, CsvConfig};
use crate::value::CellValue;
use crate::xlsx::{self, Formula, RawCell, WorksheetVisitor};

const MAX_PREVIEW_CELLS: u32 = 100_000;
const MAX_PREVIEW_TEXT: usize = 8 * 1024 * 1024;

#[derive(Serialize)]
pub struct FileInfo {
    format: String,
    sheets: Vec<SheetInfo>,
}
#[derive(Serialize)]
pub struct SheetInfo {
    name: String,
    rows: Option<u32>,
    columns: Option<usize>,
    declared_range: Option<String>,
    declared_rows: Option<u32>,
    declared_columns: Option<usize>,
    dimension_status: &'static str,
}
impl SheetInfo {
    fn new(name: String) -> Self {
        Self {
            name,
            rows: None,
            columns: None,
            declared_range: None,
            declared_rows: None,
            declared_columns: None,
            dimension_status: "unknown",
        }
    }
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum FormulaMode {
    Cached,
    Text,
    Both,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    sheet: Option<String>,
    start_row: u32,
    start_column: u32,
    row_limit: u32,
    column_limit: u32,
    formulas: FormulaMode,
    csv: CsvConfig,
}
impl Request {
    fn parse(json: &str) -> Result<Self, String> {
        let request: Self =
            serde_json::from_str(json).map_err(|e| format!("Invalid preview request: {e}"))?;
        let last_row = request
            .start_row
            .checked_add(request.row_limit.saturating_sub(1));
        let last_col = request
            .start_column
            .checked_add(request.column_limit.saturating_sub(1));
        if request.start_row == 0
            || request.start_column == 0
            || request.row_limit == 0
            || request.column_limit == 0
            || last_row.is_none()
            || last_col.is_none_or(|c| c > 16_384)
            || request
                .row_limit
                .checked_mul(request.column_limit)
                .is_none_or(|n| n > MAX_PREVIEW_CELLS)
        {
            return Err("Invalid preview window: positive 1-based coordinates, at most 16384 columns and 100000 cells required".into());
        }
        request.csv.validate()?;
        Ok(request)
    }
    fn end_row(&self) -> u32 {
        self.start_row + (self.row_limit - 1)
    }
    fn end_column(&self) -> usize {
        (self.start_column + (self.column_limit - 1)) as usize
    }
}

#[derive(Clone, Serialize)]
struct PreviewCell {
    kind: &'static str,
    value: Option<Scalar>,
    formula: Option<PreviewFormula>,
    style_index: Option<usize>,
}
#[derive(Clone, Serialize)]
#[serde(untagged)]
enum Scalar {
    Text(String),
    Bool(bool),
}
#[derive(Clone, Serialize)]
struct PreviewFormula {
    text: Option<String>,
    kind: String,
    reference: Option<String>,
    shared_index: Option<u32>,
}
impl PreviewCell {
    fn empty() -> Self {
        Self {
            kind: "empty",
            value: None,
            formula: None,
            style_index: None,
        }
    }
    fn text(value: String) -> Self {
        Self {
            kind: "text",
            value: Some(Scalar::Text(value)),
            ..Self::empty()
        }
    }
    fn from_excel(
        cell: RawCell<'_>,
        strings: &[String],
        mode: FormulaMode,
    ) -> Result<Self, String> {
        if cell.empty {
            return Ok(Self {
                style_index: Some(cell.style),
                ..Self::empty()
            });
        }
        let raw = cell.value.trim();
        let (kind, value) = if !cell.has_value {
            ("empty", None)
        } else if cell.formula.is_some() && mode == FormulaMode::Text {
            // Preserve stored type metadata without decoding a suppressed cache.
            let kind = match cell.kind {
                "" | "n" | "s" | "b" if raw.is_empty() => "empty",
                "" | "n" => "number",
                "s" | "str" | "inlineStr" => "text",
                "b" => "boolean",
                "e" => "error",
                "d" => "date",
                other => return Err(format!("Unsupported Excel cell type {other:?}")),
            };
            (kind, None)
        } else {
            match cell.kind {
                "" | "n" if raw.is_empty() => ("empty", None),
                "" | "n" => {
                    // Use existing numeric validation, but retain the untouched lexeme for Decimal.
                    xlsx::finish_cell(cell.kind, cell.value, cell.inline, strings)?;
                    ("number", Some(Scalar::Text(raw.to_owned())))
                }
                "inlineStr" => ("text", Some(Scalar::Text(cell.inline.to_owned()))),
                "str" => ("text", Some(Scalar::Text(cell.value.to_owned()))),
                "e" => ("error", Some(Scalar::Text(cell.value.to_owned()))),
                "d" => ("date", Some(Scalar::Text(cell.value.to_owned()))),
                _ => match xlsx::finish_cell(cell.kind, cell.value, cell.inline, strings)? {
                    CellValue::Text(s) => ("text", Some(Scalar::Text(s))),
                    CellValue::Bool(b) => ("boolean", Some(Scalar::Bool(b))),
                    CellValue::Empty => ("empty", None),
                    _ => return Err("Unsupported raw Excel value".into()),
                },
            }
        };
        Ok(Self {
            kind,
            value,
            formula: cell.formula.map(|f: &Formula| PreviewFormula {
                text: if mode == FormulaMode::Cached || f.text.is_empty() {
                    None
                } else {
                    Some(f.text.clone())
                },
                kind: f.kind.clone(),
                reference: f.reference.clone(),
                shared_index: f.shared_index,
            }),
            style_index: Some(cell.style),
        })
    }
    fn text_bytes(&self) -> usize {
        self.value.as_ref().map_or(0, |v| match v {
            Scalar::Text(s) => s.len(),
            Scalar::Bool(_) => 0,
        }) + self.formula.as_ref().map_or(0, |f| {
            f.text.as_ref().map_or(0, String::len) + f.reference.as_ref().map_or(0, String::len)
        })
    }
}
#[derive(Serialize)]
struct PreviewRow {
    number: u32,
    cells: Vec<PreviewCell>,
}
#[derive(Serialize)]
struct Preview {
    sheet: String,
    start_row: u32,
    start_column: u32,
    column_count: u32,
    rows: Vec<PreviewRow>,
    has_more_rows: Option<bool>,
    has_more_columns: Option<bool>,
    date1904: Option<bool>,
}
struct Window<'a> {
    request: &'a Request,
    result: Preview,
    text_bytes: usize,
}
impl<'a> Window<'a> {
    fn new(request: &'a Request, sheet: String, date1904: Option<bool>) -> Self {
        Self {
            request,
            text_bytes: 0,
            result: Preview {
                sheet,
                start_row: request.start_row,
                start_column: request.start_column,
                column_count: request.column_limit,
                rows: Vec::new(),
                has_more_rows: None,
                has_more_columns: None,
                date1904,
            },
        }
    }
    fn fill_to(&mut self, number: u32) {
        let first = self.request.start_row;
        let last = number.min(self.request.end_row());
        if last < first {
            return;
        }
        while self.result.rows.len() < (last - first + 1) as usize {
            self.result.rows.push(PreviewRow {
                number: first + self.result.rows.len() as u32,
                cells: vec![PreviewCell::empty(); self.request.column_limit as usize],
            });
        }
    }
    fn put(&mut self, row: u32, col: usize, cell: PreviewCell) -> Result<(), String> {
        self.text_bytes = self.text_bytes.saturating_add(cell.text_bytes());
        if self.text_bytes > MAX_PREVIEW_TEXT {
            return Err("Preview exceeds 8 MiB of text".into());
        }
        self.result.rows[(row - self.request.start_row) as usize].cells
            [col + 1 - self.request.start_column as usize] = cell;
        Ok(())
    }
}
impl WorksheetVisitor for Window<'_> {
    fn begin_row(&mut self, row: u32) -> Result<bool, String> {
        self.fill_to(row);
        if row > self.request.end_row() {
            self.result.has_more_rows = Some(true);
            return Ok(false);
        }
        Ok(true)
    }
    fn cell(
        &mut self,
        row: u32,
        col: usize,
        cell: RawCell<'_>,
        strings: &[String],
    ) -> Result<(), String> {
        if col >= self.request.end_column() {
            self.result.has_more_columns = Some(true);
        }
        if row < self.request.start_row
            || col + 1 < self.request.start_column as usize
            || col >= self.request.end_column()
        {
            return Ok(());
        }
        self.put(
            row,
            col,
            PreviewCell::from_excel(cell, strings, self.request.formulas)?,
        )
    }
    fn end_row(&mut self, _row: u32) -> Result<(), String> {
        Ok(())
    }
    fn finish(&mut self) -> Result<(), String> {
        self.result.has_more_rows = Some(false);
        if self.result.has_more_columns.is_none() {
            self.result.has_more_columns = Some(false);
        }
        Ok(())
    }
}
struct Metadata {
    info: SheetInfo,
}
impl WorksheetVisitor for Metadata {
    fn dimension(&mut self, reference: Option<&str>) -> Result<(), String> {
        if self.info.dimension_status != "unknown" {
            return Err("Duplicate Excel dimension".into());
        }
        if reference.is_some_and(|s| s.len() > 64) {
            return Err("Excel dimension reference exceeds 64 bytes".into());
        }
        self.info.dimension_status = "invalid";
        self.info.declared_range = reference.map(str::to_owned);
        if let Some((rows, columns)) = reference.and_then(dimension) {
            self.info.declared_rows = Some(rows);
            self.info.declared_columns = Some(columns);
            self.info.dimension_status = "declared";
        }
        Ok(())
    }
    fn sheet_data(&mut self, empty: bool) -> bool {
        if empty {
            self.info.rows = Some(0);
            self.info.columns = Some(0);
        }
        false
    }
    fn begin_row(&mut self, _row: u32) -> Result<bool, String> {
        Ok(false)
    }
    fn cell(
        &mut self,
        _row: u32,
        _col: usize,
        _cell: RawCell<'_>,
        _strings: &[String],
    ) -> Result<(), String> {
        Ok(())
    }
    fn end_row(&mut self, _row: u32) -> Result<(), String> {
        Ok(())
    }
    fn finish(&mut self) -> Result<(), String> {
        self.info.rows = Some(0);
        self.info.columns = Some(0);
        Ok(())
    }
}
fn dimension(reference: &str) -> Option<(u32, usize)> {
    fn address(s: &str) -> Option<(u32, usize)> {
        let letters = s.bytes().take_while(u8::is_ascii_uppercase).count();
        let col = column_index(&s[..letters]).ok()? + 1;
        if !s[letters..].bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let row: u32 = s[letters..].parse().ok()?;
        (1..=1_048_576).contains(&row).then_some((row, col))
    }
    let (first, last) = reference.split_once(':').unwrap_or((reference, reference));
    let a = address(first)?;
    let b = address(last)?;
    (a.0 <= b.0 && a.1 <= b.1).then_some(b)
}
fn file_format(path: &Path) -> Result<String, String> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
    {
        Some(format) if matches!(format.as_str(), "csv" | "xlsx" | "xlsm") => Ok(format),
        _ => Err("File format must be CSV, XLSX or XLSM".into()),
    }
}
fn inspect(path: &Path, csv: &CsvConfig) -> Result<FileInfo, String> {
    csv.validate()?;
    let format = file_format(path)?;
    let mut sheets = Vec::new();
    if format == "csv" {
        // Opening validates availability without counting records or inferring a schema.
        File::open(path).map_err(|e| format!("Cannot read CSV: {e}"))?;
        sheets.push(SheetInfo::new("csv".into()));
    } else {
        let mut archive = xlsx::open_archive(path)?;
        let paths = xlsx::workbook_paths(&mut archive, None)?;
        let mut bytes_left = MAX_PREVIEW_SCAN_BYTES;
        for worksheet in paths.worksheets {
            let mut metadata = Metadata {
                info: SheetInfo::new(paths.names[&worksheet].clone()),
            };
            let used = xlsx::scan_worksheet(
                &mut archive,
                &worksheet,
                &[],
                &mut metadata,
                bytes_left.min(16 * 1024 * 1024),
            )?;
            bytes_left = bytes_left
                .checked_sub(used)
                .ok_or("Inspection byte limit exceeded")?;
            sheets.push(metadata.info);
        }
    }
    Ok(FileInfo { format, sheets })
}
fn preview(path: &Path, request: &Request) -> Result<Preview, String> {
    let format = file_format(path)?;
    if format == "csv" {
        if request.sheet.as_deref().is_some_and(|s| s != "csv") {
            return Err("CSV worksheet must be 'csv' or None".into());
        }
        let mut window = Window::new(request, "csv".into(), None);
        let mut reader = CsvReader::open(path, &request.csv, MAX_PREVIEW_SCAN_BYTES)?;
        let mut row = 0_u32;
        while let Some(record) = reader.next_record()? {
            row = row.checked_add(1).ok_or("Too many CSV rows")?;
            if !window.begin_row(row)? {
                return Ok(window.result);
            }
            for (col, value) in record.into_iter().enumerate() {
                if col >= request.end_column() {
                    window.result.has_more_columns = Some(true);
                }
                if row >= request.start_row
                    && col + 1 >= request.start_column as usize
                    && col < request.end_column()
                {
                    window.put(row, col, PreviewCell::text(value))?;
                }
            }
        }
        window.finish()?;
        return Ok(window.result);
    }
    if request.end_row() > 1_048_576 {
        return Err("Excel preview exceeds row 1048576".into());
    }
    let mut archive = xlsx::open_archive(path)?;
    let paths = xlsx::workbook_paths(&mut archive, request.sheet.as_deref())?;
    let worksheet = paths
        .worksheets
        .first()
        .ok_or("Workbook has no worksheets")?;
    let strings = xlsx::load_shared_strings(&mut archive, paths.shared_strings.as_deref())?;
    let mut window = Window::new(
        request,
        paths.names[worksheet].clone(),
        Some(paths.date1904),
    );
    xlsx::scan_worksheet(
        &mut archive,
        worksheet,
        &strings,
        &mut window,
        MAX_PREVIEW_SCAN_BYTES,
    )?;
    Ok(window.result)
}

#[pyfunction]
pub fn inspect_file(py: Python<'_>, path: String, csv_json: String) -> PyResult<String> {
    let csv: CsvConfig =
        serde_json::from_str(&csv_json).map_err(|e| PyValueError::new_err(e.to_string()))?;
    let result = py
        .detach(|| inspect(Path::new(&path), &csv))
        .map_err(PyValueError::new_err)?;
    serde_json::to_string(&result).map_err(|e| PyValueError::new_err(e.to_string()))
}
#[pyfunction]
pub fn read_preview(py: Python<'_>, path: String, request_json: String) -> PyResult<String> {
    let request = Request::parse(&request_json).map_err(PyValueError::new_err)?;
    let result = py
        .detach(|| preview(Path::new(&path), &request))
        .map_err(PyValueError::new_err)?;
    serde_json::to_string(&result).map_err(|e| PyValueError::new_err(e.to_string()))
}
