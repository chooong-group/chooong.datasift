//! One row pipeline shared by CSV and OOXML adapters.
use crate::filter::{tables_from_row, Config, Expr, HeaderLookup, TableSource};
use crate::rules::{convert, is_type, HeaderConfig, RowClass, Rules, Selection};
use crate::value::{CellValue, Reason, ReasonCode, Record, RecordKind};
use crate::Message;
use serde::Serialize;
use serde_json::{json, Value as Json};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;

#[derive(Default, Serialize)]
pub struct Statistics {
    pub rows_read: u64,
    pub matched: u64,
    pub rejected: u64,
    pub defaults: u64,
    pub conversions: u64,
    pub reasons: BTreeMap<ReasonCode, u64>,
    pub tables: Vec<TableExplanation>,
    pub diagnostics: Vec<Json>,
    pub complete: bool,
    #[serde(skip)]
    pub schema_errors: bool,
    pub seconds: f64,
    #[serde(skip)]
    pub schema: Option<Vec<String>>,
    pub row_classes: BTreeMap<RowClass, u64>,
}

#[derive(Serialize)]
pub struct TableExplanation {
    file: String,
    sheet: String,
    table: String,
    header_row: u64,
    bindings: Vec<(String, usize)>,
    raw_headers: Vec<(String, usize)>,
    defaults: Vec<String>,
    types: Vec<String>,
    type_rules: BTreeMap<String, crate::rules::TypeRule>,
    header: crate::rules::HeaderConfig,
    data_start_row: u64,
    data_end_row: Option<u64>,
}

struct Table<'a> {
    names: Vec<(String, usize)>,
    output: Vec<(String, usize)>,
    predicate: Option<Expr>,
    row_rules: Vec<(crate::rules::RowRule, Option<Expr>)>,
    rules: &'a Rules,
    source: Option<&'a TableSource>,
    header_row: u64,
    repeated: bool,
    order: usize,
    first: usize,
    last: usize,
    name: String,
    schema_reasons: Vec<Reason>,
    explanation: usize,
}

struct BlockedRegion<'a> {
    first: usize,
    last: usize,
    header_row: u64,
    name: String,
    source: Option<&'a TableSource>,
}

pub struct Sink<'a> {
    pub config: &'a Config,
    pub sender: &'a SyncSender<Message>,
    pub cancelled: &'a Arc<AtomicBool>,
    pub batch_size: usize,
    pub events: bool,
    pub rejects: bool,
    pub file: String,
    pub sheet: String,
    pub date1904: bool,
    pub stats: &'a mut Statistics,
    pub styles: Vec<String>,
    pub merges: Vec<crate::value::Merge>,
    merge_values: HashMap<(u32, usize), CellValue>,
    headers: Option<Vec<(String, usize)>>,
    tables: Vec<Table<'a>>,
    buffer: Vec<Vec<CellValue>>,
    records: Vec<Record>,
    header_buffer: Vec<Vec<CellValue>>,
    discovery: crate::discovery::Discovery,
    blocked: Vec<BlockedRegion<'a>>,
    pending_sources: Vec<(&'a TableSource, Vec<Vec<CellValue>>)>,
    /// Original cells displaced while one table's effective values occupy the row.
    /// Reused per table; at most one entry per column binding.
    displaced: Vec<(usize, CellValue)>,
}
impl<'a> Sink<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: &'a Config,
        sender: &'a SyncSender<Message>,
        cancelled: &'a Arc<AtomicBool>,
        batch_size: usize,
        events: bool,
        rejects: bool,
        file: String,
        sheet: String,
        date1904: bool,
        stats: &'a mut Statistics,
    ) -> Self {
        Self {
            styles: Vec::new(),
            merges: Vec::new(),
            merge_values: HashMap::new(),
            config,
            sender,
            cancelled,
            batch_size,
            events,
            rejects,
            file,
            sheet,
            date1904,
            stats,
            headers: None,
            tables: Vec::new(),
            buffer: Vec::with_capacity(batch_size),
            records: Vec::with_capacity(batch_size),
            header_buffer: Vec::new(),
            pending_sources: Vec::new(),
            discovery: Default::default(),
            blocked: Vec::new(),
            displaced: Vec::new(),
        }
    }
    pub fn has_headers(&self) -> bool {
        self.headers.is_some()
    }
    pub fn initialize(&mut self) -> Result<(), String> {
        let sources: Vec<_> = self
            .config
            .sources
            .as_ref()
            .map(|s| s.iter().collect())
            .unwrap_or_else(|| self.config.source.iter().collect());
        for (index, source) in sources.into_iter().enumerate() {
            if source.sheet.as_ref().is_none_or(|s| s == &self.sheet) {
                if source.explicit() {
                    self.prepare(source.headers()?, 0, Some(source), index, &[])?;
                } else {
                    self.pending_sources.push((source, Vec::new()));
                }
            }
        }
        Ok(())
    }
    fn prepare(
        &mut self,
        (names, lookup): HeaderLookup,
        number: u64,
        source: Option<&'a TableSource>,
        index: usize,
        raw: &[CellValue],
    ) -> Result<(), String> {
        let rules = source
            .and_then(|s| s.rules.as_ref())
            .unwrap_or(&self.config.rules);
        let mut reasons = Vec::new();
        let mut schema: Vec<_> = lookup.keys().cloned().collect();
        schema.sort();
        if self.config.schema_policy == crate::filter::SchemaPolicy::Strict
            && self.stats.schema.as_ref().is_some_and(|s| s != &schema)
        {
            reasons.push(Reason {
                code: ReasonCode::SchemaMismatch,
                column: None,
            });
        }
        self.stats.schema.get_or_insert(schema);
        let mut missing = HashSet::new();
        for name in rules
            .required
            .iter()
            .chain(rules.defaults.keys())
            .chain(rules.types.keys())
        {
            if !lookup.contains_key(name) && missing.insert(name.clone()) {
                reasons.push(Reason {
                    code: ReasonCode::SchemaMismatch,
                    column: Some(name.clone()),
                });
            }
        }
        let predicate = if let Some(p) = &rules.predicate {
            match Expr::compile(p, &lookup) {
                Ok(p) => Some(p),
                Err(_) => {
                    reasons.push(Reason {
                        code: ReasonCode::SchemaMismatch,
                        column: None,
                    });
                    None
                }
            }
        } else {
            None
        };
        let mut output = Vec::new();
        if let Some(select) = &rules.select {
            for selection in select {
                let selected: Vec<_> = match selection {
                    Selection::Name(name) if name == "*" => names.clone(),
                    Selection::Name(name) => {
                        if let Some(index) = lookup.get(name) {
                            vec![(name.clone(), *index)]
                        } else {
                            reasons.push(Reason {
                                code: ReasonCode::SchemaMismatch,
                                column: Some(name.clone()),
                            });
                            vec![]
                        }
                    }
                    Selection::Pattern { pattern } => {
                        let re = crate::filter::compile_regex(pattern)?;
                        let found: Vec<_> = names
                            .iter()
                            .filter(|(n, _)| re.is_match(n))
                            .cloned()
                            .collect();
                        if found.is_empty() {
                            reasons.push(Reason {
                                code: ReasonCode::SchemaMismatch,
                                column: None,
                            });
                        }
                        found
                    }
                };
                for binding in selected {
                    if !output.iter().any(|(n, _)| n == &binding.0) {
                        output.push(binding);
                    }
                }
            }
        } else if let Some(predicate) = &rules.predicate {
            // Compatibility: absent select returns only filter fields.
            let mut columns = HashSet::new();
            fn collect(j: &Json, c: &mut HashSet<String>) {
                match j {
                    Json::Object(o) => {
                        if let Some(n) = o.get("column").and_then(Json::as_str) {
                            c.insert(n.to_owned());
                        }
                        for v in o.values() {
                            collect(v, c);
                        }
                    }
                    Json::Array(a) => {
                        for v in a {
                            collect(v, c);
                        }
                    }
                    _ => (),
                }
            }
            collect(predicate, &mut columns);
            output = names
                .iter()
                .filter(|(n, _)| columns.contains(n))
                .cloned()
                .collect();
        } else {
            output = names.clone();
        }
        let first = names
            .iter()
            .map(|(_, i)| *i)
            .min()
            .ok_or("Empty table schema")?;
        let last = names
            .iter()
            .map(|(_, i)| *i)
            .max()
            .ok_or("Empty table schema")?;
        let repeated = self.tables.iter().any(|t| t.names == names);
        if source.is_none() {
            self.tables.retain(|t| t.last < first || t.first > last);
            self.blocked.retain(|t| t.last < first || t.first > last);
        }
        let name = source
            .and_then(|s| s.name.clone())
            .unwrap_or_else(|| format!("table-{}-{}", number, index + 1));
        // Explain metadata is bounded independently of input length.
        if self.stats.tables.len() >= 16384 {
            return Err("Too many tables (maximum 16384)".into());
        }
        let explanation = self.stats.tables.len();
        self.stats.tables.push(TableExplanation {
            file: self.file.clone(),
            sheet: self.sheet.clone(),
            table: name.clone(),
            header_row: number,
            bindings: names.clone(),
            raw_headers: names
                .iter()
                .filter_map(|(_, i)| match raw.get(*i) {
                    Some(CellValue::Text(s)) => Some((s.clone(), *i)),
                    _ => None,
                })
                .collect(),
            defaults: rules.defaults.keys().cloned().collect(),
            types: rules.types.keys().cloned().collect(),
            type_rules: rules.types.clone(),
            header: rules.header.clone(),
            data_start_row: match source {
                Some(source) => u64::from(source.data_start_row),
                None => number.checked_add(1).ok_or("Too many CSV rows")?,
            },
            data_end_row: source.and_then(|s| s.data_end_row).map(u64::from),
        });
        if !reasons.is_empty() {
            self.stats.schema_errors = true;
            self.diagnostic("SCHEMA_MISMATCH", Some(name.clone()))?;
        }
        let mut row_rules = Vec::new();
        for rule in &rules.row_policy.rules {
            let predicate = if let Some(p) = &rule.predicate {
                match Expr::compile(p, &lookup) {
                    Ok(p) => Some(p),
                    Err(_) => {
                        reasons.push(Reason {
                            code: ReasonCode::SchemaMismatch,
                            column: None,
                        });
                        self.stats.schema_errors = true;
                        self.diagnostic("SCHEMA_MISMATCH", Some(name.clone()))?;
                        None
                    }
                }
            } else {
                None
            };
            row_rules.push((rule.clone(), predicate));
        }
        if self.headers.is_none() {
            self.use_headers(
                output
                    .iter()
                    .enumerate()
                    .map(|(i, (n, _))| (n.clone(), i))
                    .collect(),
            )?;
        }
        self.tables.push(Table {
            names,
            output,
            predicate,
            row_rules,
            rules,
            source,
            header_row: number,
            repeated,
            order: source
                .and_then(|s| {
                    self.config.sources.as_ref().and_then(|sources| {
                        sources
                            .iter()
                            .position(|candidate| std::ptr::eq(candidate, s))
                    })
                })
                .unwrap_or(index),
            first,
            last,
            name,
            schema_reasons: reasons,
            explanation,
        });
        if source.is_none() {
            self.tables.sort_by_key(|t| t.first);
        } else {
            self.tables.sort_by_key(|t| t.order);
        }
        Ok(())
    }
    pub fn diagnostic(&mut self, code: &str, table: Option<String>) -> Result<(), String> {
        if self.stats.diagnostics.len() >= 16384 {
            return Err("Too many diagnostics".into());
        }
        self.stats
            .diagnostics
            .push(json!({"code":code,"file":self.file,"sheet":self.sheet,"table":table}));
        Ok(())
    }
    fn use_headers(&mut self, headers: Vec<(String, usize)>) -> Result<(), String> {
        if self.headers.as_ref() != Some(&headers) {
            self.flush()?;
            self.sender
                .send(Message::Ready(headers.clone()))
                .map_err(|_| "Consumer closed")?;
            self.headers = Some(headers);
        }
        Ok(())
    }
    pub fn selects_cell(&self, row: u64, col: usize) -> bool {
        if self.free_discovery() {
            return true;
        }
        if !self.pending_sources.is_empty() {
            return true;
        }
        if self.tables.is_empty() {
            return self.config.source.is_none() && self.config.sources.is_none();
        }
        self.blocked.iter().any(|b| {
            b.first <= col && col <= b.last && b.source.is_none_or(|s| s.contains_row(row))
        }) || self.tables.iter().any(|t| {
            t.source.is_none_or(|s| s.contains_row(row)) && t.names.iter().any(|(_, i)| *i == col)
        })
    }
    pub(crate) fn needs_exact_numbers(&self) -> bool {
        !self.config.rules.types.is_empty() || self.tables.iter().any(|t| !t.rules.types.is_empty())
    }
    pub(crate) fn expands_named_headers(&self) -> bool {
        let rules = &self.config.rules;
        self.config.source.is_none()
            && self.config.sources.is_none()
            && !self.config.required_columns.is_empty()
            && (rules.select.is_some()
                || !rules.types.is_empty()
                || !rules.required.is_empty()
                || !rules.defaults.is_empty()
                || !rules.header.anchors.is_empty())
    }
    fn named_header_candidate(&self, row: &[CellValue]) -> bool {
        let normalized = normalize_header_row(row, &self.config.rules.header);
        // Preserve labels for malformed indexed schemas too: discover() isolates
        // their invalid regions without hiding complete independent neighbors.
        tables_from_row(&normalized, &self.config.required_columns)
            .map_or(true, |groups| !groups.is_empty())
    }
    fn discover(&mut self, number: u64, row: &[CellValue]) -> Result<(), String> {
        let h = &self.config.rules.header;
        if !self.config.required_columns.is_empty() && !self.tables.is_empty() && !row.iter().any(|v|matches!(v,CellValue::Text(s) if self.config.header_labels.contains(s) || ((h.trim||h.lowercase||h.unicode.is_some()||h.collapse_whitespace||!h.aliases.is_empty()) && self.config.header_labels.contains(&h.normalize(s))))){return Ok(());}
        let row = if h.rows > 1 && self.tables.is_empty() {
            self.header_buffer.push(row.to_vec());
            if self.header_buffer.len() < h.rows {
                return Ok(());
            }
            let width = self.header_buffer.iter().map(Vec::len).max().unwrap_or(0);
            let joined = (0..width)
                .map(|i| {
                    let label = self
                        .header_buffer
                        .iter()
                        .filter_map(|r| match r.get(i) {
                            Some(CellValue::Text(s)) if !s.is_empty() => Some(s.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    if label.is_empty() {
                        CellValue::Empty
                    } else {
                        CellValue::Text(label)
                    }
                })
                .collect::<Vec<_>>();
            self.header_buffer.remove(0);
            Cow::Owned(joined)
        } else {
            Cow::Borrowed(row)
        };
        // Apply aliases to the complete label. Keep its original spelling and
        // physical position separate from the canonical name used for binding.
        let canonical = normalize_header_row(&row, h);
        let mut normalized = Cow::Borrowed(canonical.as_slice());
        let required = &self.config.required_columns;
        if h.trim
            || h.lowercase
            || h.unicode.is_some()
            || h.collapse_whitespace
            || !h.aliases.is_empty()
        {
            let mut start = 0;
            while start < row.len() {
                if !matches!(&row[start],CellValue::Text(s) if !s.trim().is_empty()) {
                    start += 1;
                    continue;
                }
                let mut end = start + 1;
                while end < row.len()
                    && matches!(&row[end],CellValue::Text(s) if !s.trim().is_empty())
                {
                    end += 1;
                }
                let mut originals = HashMap::new();
                let mut collision = false;
                for (raw, name) in row[start..end].iter().zip(&canonical[start..end]) {
                    if let (CellValue::Text(raw), CellValue::Text(name)) = (raw, name) {
                        if required.contains(name)
                            && originals
                                .insert(name, raw)
                                .is_some_and(|previous| previous != raw)
                        {
                            collision = true;
                        }
                    }
                }
                if collision {
                    self.quarantine(number, start, end - 1)?;
                    for cell in &mut normalized.to_mut()[start..end] {
                        *cell = CellValue::Empty;
                    }
                }
                start = end;
            }
        }
        let groups = match tables_from_row(&normalized, required) {
            Ok(groups) => groups,
            Err(_) => {
                // A malformed indexed schema must not hide an independent neighboring region.
                let mut valid = Vec::new();
                let mut first = 0;
                while first < normalized.len() {
                    if normalized[first].empty() {
                        first += 1;
                        continue;
                    }
                    let mut end = first + 1;
                    while end < normalized.len() && !normalized[end].empty() {
                        end += 1;
                    }
                    match tables_from_row(&normalized[first..end], required) {
                        Ok(groups) => {
                            for (names, _) in groups {
                                let names: Vec<_> = names
                                    .into_iter()
                                    .map(|(name, index)| (name, index + first))
                                    .collect();
                                let lookup = names.iter().cloned().collect();
                                valid.push((names, lookup));
                            }
                        }
                        Err(_) => self.quarantine(number, first, end - 1)?,
                    }
                    first = end;
                }
                valid
            }
        };
        'groups: for (index, (mut names, mut lookup)) in groups.into_iter().enumerate() {
            if h.trim
                || h.lowercase
                || h.unicode.is_some()
                || h.collapse_whitespace
                || !h.aliases.is_empty()
            {
                let mut originals = HashMap::new();
                for (_, position) in &names {
                    if let (CellValue::Text(raw), CellValue::Text(name)) =
                        (&row[*position], &canonical[*position])
                    {
                        if originals
                            .insert(name, raw)
                            .is_some_and(|previous| previous != raw)
                        {
                            let first = names.iter().map(|(_, i)| *i).min().unwrap_or(0);
                            let last = names.iter().map(|(_, i)| *i).max().unwrap_or(first);
                            self.quarantine(number, first, last)?;
                            continue 'groups;
                        }
                    }
                }
            }
            // Full projection with an anchored schema includes contiguous neighboring labels.
            if self.expands_named_headers() {
                let mut first = names.iter().map(|(_, i)| *i).min().unwrap_or(0);
                while first > 0
                    && matches!(&normalized[first-1],CellValue::Text(s) if !s.trim().is_empty() && !required.contains(s))
                {
                    first -= 1;
                }
                let mut end = names.iter().map(|(_, i)| *i).max().unwrap_or(first) + 1;
                while end < normalized.len()
                    && matches!(&normalized[end],CellValue::Text(s) if !s.trim().is_empty() && !required.contains(s))
                {
                    end += 1;
                }
                let mut labels = HashMap::new();
                let collision =
                    row[first..end]
                        .iter()
                        .zip(&canonical[first..end])
                        .any(|(raw, name)| match (raw, name) {
                            (CellValue::Text(raw), CellValue::Text(name)) => {
                                labels.insert(name, raw).is_some_and(|prior| prior != raw)
                            }
                            _ => false,
                        });
                if collision {
                    self.quarantine(number, first, end - 1)?;
                    continue;
                }
                let all = match all_headers(&normalized[first..end]) {
                    Ok(all) => all,
                    Err(_) => {
                        self.quarantine(number, first, end - 1)?;
                        continue;
                    }
                };
                names = all.0.into_iter().map(|(n, i)| (n, i + first)).collect();
                lookup = names.iter().cloned().collect();
            }
            self.prepare((names, lookup), number, None, index, &row)?;
        }
        Ok(())
    }
    pub fn on_row(&mut self, number: u64, row: Vec<CellValue>) -> Result<(), String> {
        self.on_row_with_header_labels(number, row, &[])
    }
    pub(crate) fn on_row_with_header_labels(
        &mut self,
        number: u64,
        mut row: Vec<CellValue>,
        labels: &[(usize, &str)],
    ) -> Result<(), String> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        self.stats.rows_read += 1;
        let mut header_row = std::borrow::Cow::Borrowed(&row);
        if !self.merges.is_empty() {
            for merge in &self.merges {
                // Merges are XLSX-only and bounded to u32 worksheet rows.
                if u64::from(merge.first_row) == number {
                    if let Some(value) = header_row.get(merge.first_col) {
                        self.merge_values
                            .insert((merge.first_row, merge.first_col), value.clone());
                    }
                }
                if u64::from(merge.first_row) <= number && number <= u64::from(merge.last_row) {
                    if let Some(value) = self.merge_values.get(&(merge.first_row, merge.first_col))
                    {
                        let row = header_row.to_mut();
                        row.resize(row.len().max(merge.last_col + 1), CellValue::Empty);
                        for cell in &mut row[merge.first_col..=merge.last_col] {
                            if cell.empty() {
                                *cell = value.clone();
                            }
                        }
                    }
                }
            }
        }
        let promote_labels = !labels.is_empty() && self.named_header_candidate(&header_row);
        if promote_labels {
            // Resolve extra labels only after the selected cells establish a
            // complete header. Ordinary data rows stay selectively decoded.
            let header_row = header_row.to_mut();
            for &(col, label) in labels {
                if header_row.len() <= col {
                    header_row.resize(col + 1, CellValue::Empty);
                }
                header_row[col] = CellValue::Text(label.to_owned());
            }
        }
        let mut prepared = Vec::new();
        let mut invalid = Vec::new();
        for (index, (source, buffer)) in self.pending_sources.iter_mut().enumerate() {
            let header = &source.rules.as_ref().unwrap_or(&self.config.rules).header;
            let rows = source.header_rows(self.config.rules.header.rows);
            if u64::from(rows.start) <= number && number < u64::from(rows.end) {
                // Share the filled view, but buffer the original for sources that opt out.
                let cells = if header.merged_fill {
                    &*header_row
                } else {
                    &row
                };
                buffer.push(cells.to_vec());
            }
            if number.checked_add(1) == Some(u64::from(rows.end)) {
                let (first, last) = source.column_bounds()?;
                let width = buffer.iter().map(Vec::len).max().unwrap_or(0).min(last + 1);
                let mut joined = vec![CellValue::Empty; first.min(width)];
                let mut original = joined.clone();
                let mut normalized_labels = HashMap::new();
                let mut collision = false;
                for col in first..width {
                    let label = buffer
                        .iter()
                        .filter_map(|r| match r.get(col) {
                            Some(CellValue::Text(s)) if !s.is_empty() => Some(s.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    let normalized = header.normalize(&label);
                    if !normalized.is_empty()
                        && normalized_labels
                            .insert(normalized.clone(), label.clone())
                            .is_some_and(|previous| previous != label)
                    {
                        collision = true;
                    }
                    original.push(CellValue::Text(label));
                    joined.push(CellValue::Text(normalized));
                }
                match all_headers(&joined) {
                    Ok(lookup) if !collision && !lookup.0.is_empty() => {
                        prepared.push((index, *source, lookup, original))
                    }
                    _ => invalid.push((index, *source, first, width.saturating_sub(1))),
                }
            }
        }
        let mut removed: Vec<_> = prepared
            .iter()
            .map(|(i, _, _, _)| *i)
            .chain(invalid.iter().map(|(i, _, _, _)| *i))
            .collect();
        removed.sort_unstable();
        removed.dedup();
        for index in removed.into_iter().rev() {
            self.pending_sources.remove(index);
        }
        for (_, source, first, last) in invalid {
            self.quarantine(number, first, last)?;
            self.blocked.last_mut().expect("quarantined source").source = Some(source);
        }
        for (index, source, lookup, original) in prepared {
            self.prepare(lookup, number, Some(source), index, &original)?;
        }
        if self.config.source.is_none() && self.config.sources.is_none() {
            if self.free_discovery() {
                let events = self
                    .discovery
                    .observe(number, &header_row, &self.config.rules.header);
                self.discovery_events(events)?;
            } else {
                self.discover(number, &header_row)?;
            }
        }
        if promote_labels {
            // RowPolicy may explicitly include structural rows. Keep their raw
            // labels too, without copying merge-filled values into data/rejects.
            let header_row = header_row.into_owned();
            row.resize(row.len().max(header_row.len()), CellValue::Empty);
            for &(col, _) in labels {
                row[col] = header_row[col].clone();
            }
        }
        self.reject_blocked(number, &row)?;
        for index in 0..self.tables.len() {
            let table = &self.tables[index];
            if table.source.is_some_and(|s| !s.contains_row(number)) {
                continue;
            }
            self.stats.tables[table.explanation].data_end_row = Some(number);
            let mut class = if table.header_row == number {
                if table.repeated {
                    RowClass::RepeatedHeader
                } else {
                    RowClass::Header
                }
            } else if table.source.is_none()
                && table
                    .names
                    .iter()
                    .all(|(_, i)| row.get(*i).is_none_or(CellValue::empty))
            {
                RowClass::Empty
            } else {
                RowClass::Data
            };
            for (rule, predicate) in &table.row_rules {
                // Configured rule rows are u32; larger CSV records can never match them.
                if (rule.rows.is_empty()
                    || u32::try_from(number).is_ok_and(|n| rule.rows.contains(&n)))
                    && predicate.as_ref().is_none_or(|p| p.matches(&row))
                {
                    class = rule.classification;
                    break;
                }
            }
            *self.stats.row_classes.entry(class).or_default() += 1;
            if !table.rules.row_policy.include.contains(&class)
                || table.rules.row_policy.exclude.contains(&class)
            {
                continue;
            }
            // Effective values replace only the changed cells of the owned row; the
            // displaced originals are restored before rejects, source types or the
            // next table read the row.
            let transform = !table.rules.defaults.is_empty() || !table.rules.types.is_empty();
            let original_len = row.len();
            let mut reasons = table.schema_reasons.clone();
            if transform {
                self.displaced.clear();
                for (name, pos) in &table.names {
                    if row.len() <= *pos {
                        row.resize(*pos + 1, CellValue::Empty);
                    }
                    let cell = &row[*pos];
                    let mut replacement = None;
                    if cell.empty() {
                        if let Some(default) = table.rules.defaults.get(name) {
                            replacement = Some(CellValue::from_json(default)?);
                            self.stats.defaults += 1;
                        }
                    }
                    if let Some(rule) = table.rules.types.get(name) {
                        let current = replacement.as_ref().unwrap_or(cell);
                        match convert(current, rule, self.date1904) {
                            Ok(converted) => {
                                if &converted != current {
                                    self.stats.conversions += 1;
                                }
                                replacement = Some(converted);
                            }
                            Err(_) => reasons.push(Reason {
                                code: if rule.convert {
                                    ReasonCode::ConversionFailed
                                } else {
                                    ReasonCode::TypeMismatch
                                },
                                column: Some(name.clone()),
                            }),
                        }
                        let current = replacement.as_ref().unwrap_or(cell);
                        if !current.empty()
                            && !is_type(current, rule.target)
                            && !reasons.iter().any(|r| r.column.as_ref() == Some(name))
                        {
                            reasons.push(Reason {
                                code: ReasonCode::TypeMismatch,
                                column: Some(name.clone()),
                            });
                        }
                    } else if let CellValue::NumberText(raw) | CellValue::StyledNumber { raw, .. } =
                        replacement.as_ref().unwrap_or(cell)
                    {
                        replacement = Some(CellValue::number(raw)?);
                    }
                    if replacement.as_ref().unwrap_or(cell).empty()
                        && table.rules.required.contains(name)
                    {
                        reasons.push(Reason {
                            code: ReasonCode::RequiredMissing,
                            column: Some(name.clone()),
                        });
                    }
                    if let Some(value) = replacement {
                        let original = std::mem::replace(&mut row[*pos], value);
                        self.displaced.push((*pos, original));
                    }
                }
            } else {
                for (name, pos) in &table.names {
                    if row.get(*pos).is_none_or(CellValue::empty)
                        && table.rules.required.contains(name)
                    {
                        reasons.push(Reason {
                            code: ReasonCode::RequiredMissing,
                            column: Some(name.clone()),
                        });
                    }
                }
            }
            if let Some(predicate) = &table.predicate {
                reasons.extend(predicate.invalid_currencies(&row));
            }
            if table.predicate.as_ref().is_some_and(|p| !p.matches(&row)) {
                reasons.push(Reason {
                    code: ReasonCode::FilterNotMatched,
                    column: None,
                });
            }
            let matched = reasons.is_empty();
            if matched {
                self.stats.matched += 1;
            } else {
                self.stats.rejected += 1;
                for reason in &reasons {
                    *self.stats.reasons.entry(reason.code).or_default() += 1;
                }
            }
            let matched_values = (matched && self.events).then(|| {
                table
                    .output
                    .iter()
                    .map(|(n, i)| (n.clone(), row.get(*i).unwrap_or(&CellValue::Empty).json()))
                    .collect()
            });
            let matched_cells = (matched && !self.events).then(|| {
                table
                    .output
                    .iter()
                    .map(|(_, i)| row.get(*i).cloned().unwrap_or(CellValue::Empty))
                    .collect::<Vec<_>>()
            });
            // Reverse order restores the original when one column has several bindings.
            if transform {
                for (pos, original) in self.displaced.drain(..).rev() {
                    row[pos] = original;
                }
                row.truncate(original_len);
            }
            if self.events {
                if matched || self.rejects {
                    let values = matched_values.unwrap_or_else(|| {
                        table
                            .names
                            .iter()
                            .map(|(n, i)| {
                                (n.clone(), row.get(*i).unwrap_or(&CellValue::Empty).json())
                            })
                            .collect()
                    });
                    self.records.push(Record {
                        kind: if matched {
                            RecordKind::Matched
                        } else {
                            RecordKind::Rejected
                        },
                        file: self.file.clone(),
                        sheet: self.sheet.clone(),
                        table: table.name.clone(),
                        row: number,
                        values,
                        source_types: table
                            .names
                            .iter()
                            .map(|(name, i)| {
                                (
                                    name.clone(),
                                    row.get(*i)
                                        .unwrap_or(&CellValue::Empty)
                                        .source_type()
                                        .to_owned(),
                                )
                            })
                            .collect(),
                        reasons,
                    });
                    if self.records.len() >= self.batch_size {
                        self.flush()?;
                    }
                }
            } else if let Some(values) = matched_cells {
                let headers = table
                    .output
                    .iter()
                    .enumerate()
                    .map(|(i, (n, _))| (n.clone(), i))
                    .collect();
                self.use_headers(headers)?;
                self.buffer.push(values);
                if self.buffer.len() >= self.batch_size {
                    self.flush()?;
                }
            }
        }
        Ok(())
    }
    pub fn free_discovery(&self) -> bool {
        self.config.source.is_none()
            && self.config.sources.is_none()
            && self.config.required_columns.is_empty()
    }
    fn quarantine(&mut self, number: u64, first: usize, last: usize) -> Result<(), String> {
        self.stats.schema_errors = true;
        if self.headers.is_none() {
            self.use_headers(vec![])?;
        }
        self.tables
            .retain(|t| t.source.is_some() || t.last < first || t.first > last);
        self.blocked.retain(|t| t.last < first || t.first > last);
        let name = format!("invalid-{number}-{}", first + 1);
        self.diagnostic("SCHEMA_MISMATCH", Some(name.clone()))?;
        self.blocked.push(BlockedRegion {
            first,
            last,
            header_row: number,
            name,
            source: None,
        });
        Ok(())
    }
    fn reject_blocked(&mut self, number: u64, row: &[CellValue]) -> Result<(), String> {
        for index in 0..self.blocked.len() {
            let region = &self.blocked[index];
            if region.source.is_some_and(|s| !s.contains_row(number))
                || number <= region.header_row
                || (region.first..=region.last).all(|i| row.get(i).is_none_or(CellValue::empty))
            {
                continue;
            }
            self.stats.rejected += 1;
            *self
                .stats
                .reasons
                .entry(ReasonCode::SchemaMismatch)
                .or_default() += 1;
            if self.events && self.rejects {
                let bindings: Vec<_> = (region.first..=region.last)
                    .map(|i| (column_name(i), row.get(i).unwrap_or(&CellValue::Empty)))
                    .collect();
                self.records.push(Record {
                    kind: RecordKind::Rejected,
                    file: self.file.clone(),
                    sheet: self.sheet.clone(),
                    table: region.name.clone(),
                    row: number,
                    values: bindings
                        .iter()
                        .map(|(n, v)| (n.clone(), v.json()))
                        .collect(),
                    source_types: bindings
                        .iter()
                        .map(|(n, v)| (n.clone(), v.source_type().to_owned()))
                        .collect(),
                    reasons: vec![Reason {
                        code: ReasonCode::SchemaMismatch,
                        column: None,
                    }],
                });
                if self.records.len() >= self.batch_size {
                    self.flush()?;
                }
            }
        }
        Ok(())
    }
    fn discovery_events(&mut self, events: Vec<crate::discovery::Event>) -> Result<(), String> {
        for event in events {
            match event {
                crate::discovery::Event::Close { first, last } => {
                    self.tables.retain(|t| t.last < first || t.first > last);
                    self.blocked.retain(|t| t.last < first || t.first > last);
                }
                crate::discovery::Event::Header {
                    number,
                    first,
                    raw,
                    repeated,
                } => {
                    let mut original = vec![CellValue::Empty; first];
                    original.extend(raw);
                    let h = &self.config.rules.header;
                    let mut seen = HashMap::new();
                    let mut collision = false;
                    let normalized: Vec<_> = original
                        .iter()
                        .map(|c| match c {
                            CellValue::Text(s) => {
                                let n = h.normalize(s);
                                if seen
                                    .insert(n.clone(), s)
                                    .is_some_and(|previous| previous != s)
                                {
                                    collision = true;
                                }
                                CellValue::Text(n)
                            }
                            _ => c.clone(),
                        })
                        .collect();
                    match all_headers(&normalized) {
                        Ok(lookup) if !collision && !lookup.0.is_empty() => {
                            self.prepare(lookup, number, None, first, &original)?;
                            if !repeated {
                                *self.stats.row_classes.entry(RowClass::Header).or_default() +=
                                    h.rows as u64;
                            }
                        }
                        _ => self.quarantine(number, first, original.len().saturating_sub(1))?,
                    }
                }
                crate::discovery::Event::Ambiguous {
                    first,
                    last,
                    start,
                    pending,
                } => {
                    self.quarantine(start, first, last)?;
                    self.diagnostic("AMBIGUOUS_HEADER", None)?;
                    for (number, cells) in pending {
                        let mut physical = vec![CellValue::Empty; first];
                        physical.extend(cells);
                        self.blocked
                            .last_mut()
                            .expect("quarantined region")
                            .header_row = start.saturating_sub(1);
                        self.reject_blocked(number, &physical)?;
                    }
                }
            }
        }
        Ok(())
    }
    pub fn finish(&mut self) -> Result<(), String> {
        if self.free_discovery() {
            let events = self.discovery.finish();
            self.discovery_events(events)?;
        }
        if !self.pending_sources.is_empty() {
            if self.headers.is_none() {
                self.use_headers(vec![])?;
            }
            self.stats.schema_errors = true;
            self.diagnostic("SCHEMA_MISMATCH", None)?;
        }
        self.flush()
    }
    pub fn flush(&mut self) -> Result<(), String> {
        if !self.buffer.is_empty() {
            self.sender
                .send(Message::Batch(std::mem::take(&mut self.buffer)))
                .map_err(|_| "Consumer closed")?;
        }
        if !self.records.is_empty() {
            self.sender
                .send(Message::Records(std::mem::take(&mut self.records)))
                .map_err(|_| "Consumer closed")?;
        }
        Ok(())
    }
}

fn normalize_header_row(row: &[CellValue], header: &HeaderConfig) -> Vec<CellValue> {
    row.iter()
        .map(|cell| match cell {
            CellValue::Text(label) => CellValue::Text(header.normalize(label)),
            _ => cell.clone(),
        })
        .collect()
}

fn all_headers(row: &[CellValue]) -> Result<HeaderLookup, String> {
    let mut counts = HashMap::new();
    for cell in row {
        if let CellValue::Text(s) = cell {
            if !s.trim().is_empty() {
                *counts.entry(s.clone()).or_insert(0_usize) += 1;
            }
        }
    }
    let mut occurrences = HashMap::new();
    let mut names = Vec::new();
    let mut lookup = HashMap::new();
    for (i, cell) in row.iter().enumerate() {
        if let CellValue::Text(s) = cell {
            if s.trim().is_empty() {
                continue;
            }
            let occurrence = occurrences.entry(s.clone()).or_insert(0_usize);
            *occurrence += 1;
            let name = if counts[s] > 1 {
                format!("{s}_{occurrence}")
            } else {
                s.clone()
            };
            if lookup.insert(name.clone(), i).is_some() {
                return Err("Header is not unique after indexing".into());
            }
            names.push((name, i));
        }
    }
    Ok((names, lookup))
}

fn column_name(mut index: usize) -> String {
    let mut name = Vec::new();
    loop {
        name.push(b'A' + (index % 26) as u8);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    name.reverse();
    String::from_utf8(name).expect("ASCII column")
}
