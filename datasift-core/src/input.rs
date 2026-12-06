//! Deterministic file expansion and native streaming CSV adapter.
use crate::{
    engine::{Sink, Statistics},
    filter::{Config, FileErrors},
    value::CellValue,
    Message,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
        Arc,
    },
};

pub fn expand(inputs: &[String]) -> Result<Vec<PathBuf>, String> {
    if inputs.is_empty() {
        return Err("At least one input is required".into());
    }
    let mut files = BTreeSet::new();
    for input in inputs {
        if input.contains(['*', '?', '[']) {
            let mut found = false;
            for path in glob::glob(input).map_err(|_| "Invalid glob pattern")? {
                let path = path.map_err(|_| "Cannot read glob")?;
                files.insert(path);
                found = true;
            }
            if !found {
                return Err("Glob has no matches".into());
            }
        } else {
            files.insert(PathBuf::from(input));
        }
    }
    Ok(files.into_iter().collect())
}
#[allow(clippy::too_many_arguments)]
pub fn scan(
    inputs: &[String],
    config: &Config,
    batch_size: usize,
    sender: &SyncSender<Message>,
    cancelled: &Arc<AtomicBool>,
    events: bool,
    rejects: bool,
) -> Result<(), String> {
    let files = expand(inputs)?;
    let start = std::time::Instant::now();
    let mut stats = Statistics::default();
    if events
        || files.len() > 1
        || (config.source.is_none()
            && config.sources.is_none()
            && config.required_columns.is_empty())
    {
        sender
            .send(Message::Ready(vec![]))
            .map_err(|_| "Consumer closed")?;
    }
    let mut failed = false;
    for path in files {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        let result = match path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("csv") => csv_scan(
                &path, config, batch_size, sender, cancelled, events, rejects, &mut stats,
            ),
            Some("xlsx" | "xlsm") => crate::xlsx::scan(
                &path, config, batch_size, sender, cancelled, events, rejects, &mut stats,
            ),
            _ => Err("File format must be CSV, XLSX or XLSM".into()),
        };
        if let Err(error) = result {
            if config.file_errors == FileErrors::Fail {
                return Err(error);
            }
            failed = true;
            if stats.diagnostics.len() >= 16384 {
                return Err("Too many file errors".into());
            }
            stats.diagnostics.push(serde_json::json!({"code":"FILE_ERROR","file":path.to_string_lossy(),"complete":false}));
        }
    }
    stats.complete = !failed && !stats.schema_errors;
    stats.seconds = start.elapsed().as_secs_f64();
    sender
        .send(Message::Statistics(
            serde_json::to_string(&stats).map_err(|e| e.to_string())?,
        ))
        .map_err(|_| "Consumer closed")?;
    if stats.schema_errors {
        return Err(
            "Schema mismatches; independent tables continued processing (SCHEMA_MISMATCH)".into(),
        );
    }
    if failed {
        return Err("At least one file was not fully processed; see diagnostics".into());
    }
    Ok(())
}
#[allow(clippy::too_many_arguments)]
fn csv_scan(
    path: &Path,
    config: &Config,
    batch_size: usize,
    sender: &SyncSender<Message>,
    cancelled: &Arc<AtomicBool>,
    events: bool,
    rejects: bool,
    stats: &mut Statistics,
) -> Result<(), String> {
    csv_scan_after(
        path, config, batch_size, sender, cancelled, events, rejects, stats, 0,
    )
}
/// `preceding` is the logical record number before the first physical record.
/// Production always passes 0; tests use it to reach u32/u64 boundaries with
/// tiny files while still running the real reader, sink and output records.
#[allow(clippy::too_many_arguments)]
pub(crate) fn csv_scan_after(
    path: &Path,
    config: &Config,
    batch_size: usize,
    sender: &SyncSender<Message>,
    cancelled: &Arc<AtomicBool>,
    events: bool,
    rejects: bool,
    stats: &mut Statistics,
    preceding: u64,
) -> Result<(), String> {
    let mut reader = crate::csv_input::CsvReader::open(path, &config.csv, u64::MAX)?;
    let mut sink = Sink::new(
        config,
        sender,
        cancelled,
        batch_size,
        events,
        rejects,
        path.to_string_lossy().into_owned(),
        "csv".into(),
        false,
        stats,
    );
    if !config.csv.header && config.source.is_none() && config.sources.is_none() {
        return Err("CSV without headers requires explicit source bindings".into());
    }
    sink.initialize()?;
    let mut index = preceding;
    while let Some(record) = reader.next_record()? {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        index = index.checked_add(1).ok_or("Too many CSV rows")?;
        let row = record
            .into_iter()
            .map(|s| {
                if s.is_empty() {
                    CellValue::Empty
                } else {
                    CellValue::Text(s)
                }
            })
            .collect();
        sink.on_row(index, row)?;
    }
    sink.finish()?;
    if !sink.has_headers() {
        sink.diagnostic("NO_SCHEMA", None)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/unit/input.rs"]
mod tests;
