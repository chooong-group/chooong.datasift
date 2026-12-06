use super::*;
use crate::test_support::TestDir;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;

#[test]
fn csv_pipeline_exports_typed_parquet_and_reject_originals() {
    let directory = TestDir::new();
    let root = directory.path();
    let input = root.join("input.csv");
    let matched = root.join("matched.parquet");
    let rejected = root.join("rejected.ndjson");
    fs::write(&input, "ID,Amount\na,10.500000000000000000000001\n,bad\n").unwrap();
    let mask = serde_json::json!({
        "sheet": null,
        "required": ["ID", "Amount"],
        "types": {"Amount": {"type": "money", "convert": true, "currency": "EUR"}}
    })
    .to_string();
    let stats = export(
        vec![input.to_string_lossy().into_owned()],
        mask,
        matched.to_string_lossy().into_owned(),
        Some(rejected.to_string_lossy().into_owned()),
        1,
    )
    .unwrap();
    let stats: Value = serde_json::from_str(&stats).unwrap();
    assert_eq!(stats["matched"], 1);
    assert_eq!(stats["rejected"], 1);
    let mut reader = ParquetRecordBatchReaderBuilder::try_new(File::open(&matched).unwrap())
        .unwrap()
        .build()
        .unwrap();
    let batch = reader.next().unwrap().unwrap();
    assert_eq!(batch.num_rows(), 1);
    let list = batch
        .column(5)
        .as_any()
        .downcast_ref::<ListArray>()
        .unwrap();
    let cells = list
        .values()
        .as_any()
        .downcast_ref::<StructArray>()
        .unwrap();
    let values = cells
        .column(5)
        .as_any()
        .downcast_ref::<Decimal256Array>()
        .unwrap();
    assert_eq!(
        values.value(1),
        decimal("10.500000000000000000000001").unwrap()
    );
    let rejected: Value = serde_json::from_str(&fs::read_to_string(&rejected).unwrap()).unwrap();
    assert_eq!(rejected["values"]["Amount"], "bad");
    assert_eq!(rejected["reasons"].as_array().unwrap().len(), 2);
}
#[test]
fn concurrent_writer_lock_is_exclusive() {
    let directory = TestDir::new();
    let root = directory.path();
    let path = root.join("output.ndjson");
    let guard = Transaction::new(std::slice::from_ref(&path)).unwrap();
    assert!(Transaction::new(std::slice::from_ref(&path)).is_err());
    drop(guard);
    let second = Transaction::new(std::slice::from_ref(&path)).unwrap();
    drop(second);
}

#[test]
fn encoding_failure_preserves_both_previous_outputs_and_removes_stages() {
    // Parquet keeps rows buffered across batches, so the failure hits an
    // unflushed row group.
    for extension in ["ndjson", "parquet"] {
        let directory = TestDir::new();
        let input = directory.join("input.csv");
        let matched = directory.join(&format!("matched.{extension}"));
        let rejected = directory.join(&format!("rejected.{extension}"));
        // Place the malformed byte after a full decoder buffer so rows have already
        // reached both output streams before the scan fails.
        let mut bytes = b"ID,Amount\na,1\n,bad\n".to_vec();
        for _ in 0..2048 {
            bytes.extend_from_slice(b"a,1\n");
        }
        bytes.extend_from_slice(b"broken,\xff\n");
        fs::write(&input, &bytes).unwrap();
        fs::write(&matched, b"previous matched\n").unwrap();
        fs::write(&rejected, b"previous rejected\n").unwrap();
        let mask = serde_json::json!({"sheet":null,"header":{"anchors":["ID","Amount"]},"required":["ID"],"types":{"Amount":{"type":"integer","convert":true}}}).to_string();
        let error = export(
            vec![input.to_string_lossy().into_owned()],
            mask,
            matched.to_string_lossy().into_owned(),
            Some(rejected.to_string_lossy().into_owned()),
            1,
        )
        .unwrap_err();
        assert!(error.contains("CSV"), "{error}");
        assert_eq!(fs::read(&matched).unwrap(), b"previous matched\n");
        assert_eq!(fs::read(&rejected).unwrap(), b"previous rejected\n");
        assert_eq!(fs::read(&input).unwrap(), bytes);
        let mut names = fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(
            names,
            [
                format!(".matched.{extension}.datasift.lock"),
                format!(".rejected.{extension}.datasift.lock"),
                "input.csv".into(),
                format!("matched.{extension}"),
                format!("rejected.{extension}")
            ]
        );
    }
}

#[test]
fn export_refuses_input_and_output_aliases_without_changing_bytes() {
    let directory = TestDir::new();
    let input = directory.join("input.csv");
    let output = directory.join("output.ndjson");
    fs::write(&input, b"ID,Amount\na,1\n").unwrap();
    fs::write(&output, b"previous\n").unwrap();
    let input = input.to_string_lossy().into_owned();
    let output = output.to_string_lossy().into_owned();
    for (matched, rejected) in [
        (input.clone(), None),
        (output.clone(), Some(input.clone())),
        (output.clone(), Some(output.clone())),
    ] {
        assert!(export(
            vec![input.clone()],
            r#"{"sheet":null}"#.into(),
            matched,
            rejected,
            1
        )
        .is_err());
        assert_eq!(fs::read(&input).unwrap(), b"ID,Amount\na,1\n");
        assert_eq!(fs::read(&output).unwrap(), b"previous\n");
    }
}

const WORKSHEET: &str = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
<row r="4">
<c r="C4" t="s"><v>0</v></c><c r="D4" t="s"><v>1</v></c>
<c r="G4" t="s"><v>0</v></c><c r="H4" t="s"><v>1</v></c>
</row>
<row r="5">
<c r="C5" t="s"><v>2</v></c><c r="D5"><v>10.500000000000000000000001</v></c>
<c r="G5" t="inlineStr"><is><t>Right</t></is></c><c r="H5"><f>1+1</f><v>12.50</v></c>
</row>
</sheetData></worksheet>"#;

const SHARED_STRINGS: &str = r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<si><t>ID</t></si><si><t>Amount</t></si><si><r><t>A &amp; </t></r><r><t>B</t></r></si>
</sst>"#;

#[test]
fn xlsx_offset_tables_use_relationships_rich_strings_and_exact_cached_numbers() {
    let directory = TestDir::new();
    let input = directory.join("input.xlsx");
    let output = directory.join("matched.ndjson");
    crate::test_support::write_workbook(&input, WORKSHEET, SHARED_STRINGS);
    let mask = serde_json::json!({"sheet":"Data","header":{"anchors":["ID","Amount"]},"types":{"Amount":{"type":"decimal","convert":true}}}).to_string();
    let stats = export(
        vec![input.to_string_lossy().into_owned()],
        mask,
        output.to_string_lossy().into_owned(),
        None,
        1,
    )
    .unwrap();
    let stats: Value = serde_json::from_str(&stats).unwrap();
    assert_eq!(stats["matched"], 2);
    assert_eq!(stats["complete"], true);
    assert_eq!(stats["tables"].as_array().unwrap().len(), 2);
    let records = fs::read_to_string(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        records,
        [
            serde_json::json!({"ID":"A & B","Amount":{"type":"decimal","value":"10.500000000000000000000001"}}),
            serde_json::json!({"ID":"Right","Amount":{"type":"decimal","value":"12.50"}}),
        ]
    );
}

#[test]
fn truncated_xml_and_dtds_fail_without_replacing_previous_output() {
    for (worksheet, strings, expected_error) in [
        (
            WORKSHEET.trim_end_matches("</worksheet>"),
            SHARED_STRINGS,
            "incomplete",
        ),
        (
            WORKSHEET,
            SHARED_STRINGS.trim_end_matches("</sst>"),
            "incomplete",
        ),
        (
            "<!DOCTYPE worksheet [<!ENTITY x 'value'>]><worksheet/>",
            SHARED_STRINGS,
            "DTD",
        ),
    ] {
        let directory = TestDir::new();
        let input = directory.join("input.xlsx");
        let output = directory.join("matched.ndjson");
        crate::test_support::write_workbook(&input, worksheet, strings);
        fs::write(&output, b"previous\n").unwrap();
        let error = export(
            vec![input.to_string_lossy().into_owned()],
            r#"{"sheet":"Data","header":{"anchors":["ID","Amount"]}}"#.into(),
            output.to_string_lossy().into_owned(),
            None,
            1,
        )
        .unwrap_err();
        assert!(error.contains(expected_error), "{error}");
        assert_eq!(fs::read(&output).unwrap(), b"previous\n");
    }
}

struct OffsetScan {
    outcome: Result<(), String>,
    records: Vec<Record>,
    statistics: Value,
}

/// Runs the real CSV reader, discovery, filters and record construction as if
/// `preceding` records had already been read, so tiny files reach u32/u64 bounds.
fn scan_csv_after(input: &Path, mask: &str, preceding: u64) -> OffsetScan {
    let config = Config::parse(mask).unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut stats = crate::engine::Statistics::default();
    let (sender, receiver) = sync_channel(2);
    let (outcome, records) = std::thread::scope(|scope| {
        let (config, cancelled, stats) = (&config, &cancelled, &mut stats);
        let worker = scope.spawn(move || {
            crate::input::csv_scan_after(
                input, config, 1, &sender, cancelled, true, true, stats, preceding,
            )
        });
        let mut records = Vec::new();
        for message in receiver {
            match message {
                Message::Ready(_) => (),
                Message::Records(batch) => records.extend(batch),
                _ => panic!("Unexpected message from event scan"),
            }
        }
        (worker.join().unwrap(), records)
    });
    OffsetScan {
        outcome,
        records,
        statistics: serde_json::to_value(&stats).unwrap(),
    }
}

fn parquet_rows(path: &Path) -> Vec<i64> {
    ParquetRecordBatchReaderBuilder::try_new(File::open(path).unwrap())
        .unwrap()
        .build()
        .unwrap()
        .flat_map(|batch| {
            let batch = batch.unwrap();
            let rows = batch
                .column(4)
                .as_any()
                .downcast_ref::<Int64Array>()
                .unwrap()
                .clone();
            (0..batch.num_rows())
                .map(|i| rows.value(i))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn ndjson(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn csv_positions_above_u32_max_reach_filters_tables_and_both_export_formats() {
    let directory = TestDir::new();
    let input = directory.join("input.csv");
    fs::write(&input, "ID,Amount\na,1\nb,2\nc,x\nd,3\nID,Amount\ne,4\n").unwrap();
    // Rule rows 1 and 2 are what 2^32 + 1 and 2^32 + 2 would wrap to as u32.
    let mask = r#"{"sheet":null,"where":{"column":"Amount","op":"gte","value":2},
        "types":{"Amount":{"type":"integer","convert":true}},
        "row_policy":{"rules":[{"classification":"comment","rows":[1,2]}]}}"#;
    let max = u64::from(u32::MAX);
    let scan = scan_csv_after(&input, mask, max - 2);
    scan.outcome.unwrap();
    let rows: Vec<_> = scan
        .records
        .iter()
        .map(|r| (r.row, r.kind, r.table.as_str()))
        .collect();
    let first = "table-4294967294-1";
    let second = "table-4294967299-1";
    assert_eq!(
        rows,
        [
            (max, RecordKind::Rejected, first),
            (max + 1, RecordKind::Matched, first),
            (max + 2, RecordKind::Rejected, first),
            (max + 3, RecordKind::Matched, first),
            (max + 5, RecordKind::Matched, second),
        ]
    );
    assert_eq!(scan.records[2].values["Amount"], "x");
    assert_eq!(scan.records[3].values["Amount"], 3);
    let stats = &scan.statistics;
    assert_eq!(stats["rows_read"], 7);
    assert_eq!(stats["row_classes"]["comment"], Value::Null);
    let tables = stats["tables"].as_array().unwrap();
    assert_eq!(tables.len(), 2);
    for (table, header, start, end) in [
        (&tables[0], max - 1, max, max + 3),
        (&tables[1], max + 4, max + 5, max + 5),
    ] {
        assert_eq!(table["header_row"].as_u64(), Some(header));
        assert_eq!(table["data_start_row"].as_u64(), Some(start));
        assert_eq!(table["data_end_row"].as_u64(), Some(end));
    }

    let (matched, rejected): (Vec<_>, Vec<_>) = scan
        .records
        .into_iter()
        .partition(|r| r.kind == RecordKind::Matched);
    for (records, rejected_mode) in [(&matched, false), (&rejected, true)] {
        let path = directory.join(&format!("{rejected_mode}.parquet"));
        let mut writer = Writer::new(&path, true, rejected_mode).unwrap();
        writer.write(records).unwrap();
        writer.finish().unwrap();
        let expected: Vec<_> = records
            .iter()
            .map(|r| i64::try_from(r.row).unwrap())
            .collect();
        assert_eq!(parquet_rows(&path), expected);
    }
    let path = directory.join("rejected.ndjson");
    let mut writer = Writer::new(&path, false, true).unwrap();
    writer.write(&rejected).unwrap();
    writer.finish().unwrap();
    let lines = ndjson(&path);
    assert_eq!(lines[0]["row"].as_u64(), Some(max));
    assert_eq!(lines[1]["row"].as_u64(), Some(max + 2));
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains(r#""row":4294967297,"#));
}

#[test]
fn ambiguous_header_diagnostics_keep_positions_across_u32_max() {
    let directory = TestDir::new();
    let input = directory.join("input.csv");
    fs::write(&input, "Name,Country\nAlice,DE\nBob,AT\n").unwrap();
    let max = u64::from(u32::MAX);
    // The two-row header candidate starts at u32::MAX and continues past it.
    let scan = scan_csv_after(&input, r#"{"sheet":null,"header":{"rows":2}}"#, max - 1);
    scan.outcome.unwrap();
    let diagnostics = scan.statistics["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics[0]["code"], "SCHEMA_MISMATCH");
    assert_eq!(diagnostics[0]["table"], "invalid-4294967295-1");
    assert_eq!(diagnostics[1]["code"], "AMBIGUOUS_HEADER");
    assert_eq!(
        scan.records
            .iter()
            .map(|r| (r.row, r.kind, r.table.as_str()))
            .collect::<Vec<_>>(),
        [max, max + 1, max + 2].map(|row| (row, RecordKind::Rejected, "invalid-4294967295-1"))
    );
    let path = directory.join("rejected.ndjson");
    let mut writer = Writer::new(&path, false, true).unwrap();
    writer.write(&scan.records).unwrap();
    writer.finish().unwrap();
    let lines = ndjson(&path);
    assert_eq!(lines[2]["row"].as_u64(), Some(max + 2));
    assert_eq!(lines[2]["reasons"][0]["code"], "SCHEMA_MISMATCH");

    // A candidate starting past u32::MAX must not alias "invalid-0-1".
    let scan = scan_csv_after(&input, r#"{"sheet":null,"header":{"rows":2}}"#, max);
    scan.outcome.unwrap();
    assert_eq!(
        scan.statistics["diagnostics"][0]["table"],
        "invalid-4294967296-1"
    );
    assert_eq!(scan.records[0].row, max + 1);
}

#[test]
fn csv_position_overflow_at_u64_max_and_parquet_int64_limit_fail_without_wrapping() {
    let directory = TestDir::new();
    let input = directory.join("input.csv");
    let mask = r#"{"sheet":null,"header":{"anchors":["ID","Amount"]}}"#;
    fs::write(&input, "ID,Amount\na,1\nb,2\n").unwrap();
    let scan = scan_csv_after(&input, mask, u64::MAX - 2);
    assert_eq!(scan.outcome.unwrap_err(), "Too many CSV rows");
    assert_eq!(scan.records.len(), 1);
    assert_eq!(scan.records[0].row, u64::MAX);
    assert_eq!(
        scan.statistics["tables"][0]["data_start_row"].as_u64(),
        Some(u64::MAX)
    );
    let path = directory.join("matched.ndjson");
    let mut writer = Writer::new(&path, false, true).unwrap();
    writer.write(&scan.records).unwrap();
    writer.finish().unwrap();
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains(r#""row":18446744073709551615,"#));
    let mut writer = Writer::new(&directory.join("max.parquet"), true, false).unwrap();
    assert_eq!(
        writer.write(&scan.records).unwrap_err(),
        "Row position exceeds Parquet Int64 range"
    );

    // A header on the last position has no representable data start.
    fs::write(&input, "ID,Amount\n").unwrap();
    let scan = scan_csv_after(&input, mask, u64::MAX - 1);
    assert_eq!(scan.outcome.unwrap_err(), "Too many CSV rows");

    // The largest Int64 position is still exported exactly.
    fs::write(&input, "ID,Amount\na,1\n").unwrap();
    let mut record = scan_csv_after(&input, mask, 0).records.pop().unwrap();
    record.row = u64::try_from(i64::MAX).unwrap();
    let path = directory.join("int64.parquet");
    let mut writer = Writer::new(&path, true, false).unwrap();
    writer.write(&[record]).unwrap();
    writer.finish().unwrap();
    assert_eq!(parquet_rows(&path), [i64::MAX]);
}

#[test]
fn explicit_source_bounds_do_not_alias_csv_positions_above_u32_max() {
    let directory = TestDir::new();
    let input = directory.join("input.csv");
    fs::write(&input, "a\nb\nc\n").unwrap();
    let max = u64::from(u32::MAX);
    // 2^32 + 1 and 2^32 + 2 would wrap to the skipped/bounded rows 1 and 2.
    let source = |bounds: &str| {
        format!(
            r#"{{"sheet":null,"csv":{{"header":false}},
            "source":{{"columns":[{{"name":"ID","column":"A"}}],{bounds}}}}}"#
        )
    };
    let rows = |mask: String| {
        let scan = scan_csv_after(&input, &mask, max);
        scan.outcome.unwrap();
        scan.records.iter().map(|r| r.row).collect::<Vec<_>>()
    };
    assert_eq!(
        rows(source(r#""data_start_row":1,"skip_rows":[1,2]"#)),
        [max + 1, max + 2, max + 3]
    );
    assert!(rows(source(r#""data_start_row":1,"data_end_row":2"#)).is_empty());
}

#[test]
fn xlsx_rows_stay_bounded_by_the_worksheet_limit_despite_u64_sink_positions() {
    let directory = TestDir::new();
    let input = directory.join("input.xlsx");
    let output = directory.join("matched.parquet");
    let mask = r#"{"sheet":"Data","header":{"anchors":["ID","Amount"]}}"#;
    let cell = |reference: &str, text: &str| {
        format!(r#"<c r="{reference}" t="inlineStr"><is><t>{text}</t></is></c>"#)
    };
    let header = format!(
        r#"<row r="1048575">{}{}</row>"#,
        cell("A1048575", "ID"),
        cell("B1048575", "Amount")
    );
    let last = format!(
        r#"<row r="1048576">{}{}</row>"#,
        cell("A1048576", "a"),
        cell("B1048576", "1")
    );
    let worksheet = |rows: &str| format!("<worksheet><sheetData>{rows}</sheetData></worksheet>");
    crate::test_support::write_workbook(&input, &worksheet(&format!("{header}{last}")), "<sst/>");
    let run = |output: &Path| {
        export(
            vec![input.to_string_lossy().into_owned()],
            mask.into(),
            output.to_string_lossy().into_owned(),
            Some(
                directory
                    .join("rejected.ndjson")
                    .to_string_lossy()
                    .into_owned(),
            ),
            1,
        )
    };
    run(&output).unwrap();
    fs::remove_file(directory.join("rejected.ndjson")).unwrap();
    assert_eq!(parquet_rows(&output), [1_048_576]);
    for beyond in [
        format!(r#"<row r="1048577">{}</row>"#, cell("A1048577", "b")),
        format!("<row>{}</row>", cell("A1048577", "b")),
    ] {
        crate::test_support::write_workbook(
            &input,
            &worksheet(&format!("{header}{last}{beyond}")),
            "<sst/>",
        );
        let error = run(&directory.join("beyond.ndjson")).unwrap_err();
        assert!(error.contains("Excel row"), "{error}");
        assert!(!directory.join("beyond.ndjson").exists());
    }
}

#[test]
fn failed_conversion_rejects_keep_original_values_and_source_types() {
    let directory = TestDir::new();
    let input = directory.join("input.csv");
    fs::write(&input, "ID,Amount,Qty,Note\na,12,7,x\nb,13,bad,\n").unwrap();
    // Amount converts and Note receives a default before Qty fails in the same row.
    let mask = r#"{"sheet":null,"header":{"anchors":["ID","Amount","Qty","Note"]},
        "types":{"Amount":{"type":"integer","convert":true},"Qty":{"type":"integer","convert":true}},
        "defaults":{"Note":"n/a"}}"#;
    let scan = scan_csv_after(&input, mask, 0);
    scan.outcome.unwrap();
    let records: Vec<_> = scan
        .records
        .iter()
        .map(|r| serde_json::to_value(r).unwrap())
        .collect();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0]["kind"], "matched");
    assert_eq!(
        records[0]["values"],
        serde_json::json!({"ID":"a","Amount":12,"Qty":7,"Note":"x"})
    );
    assert_eq!(records[0]["source_types"]["Amount"], "string");
    assert_eq!(records[1]["kind"], "rejected");
    assert_eq!(
        records[1]["values"],
        serde_json::json!({"ID":"b","Amount":"13","Qty":"bad","Note":null})
    );
    assert_eq!(
        records[1]["source_types"],
        serde_json::json!({"ID":"string","Amount":"string","Qty":"string","Note":"null"})
    );
    assert_eq!(
        records[1]["reasons"],
        serde_json::json!([{"code":"CONVERSION_FAILED","column":"Qty"}])
    );
    assert_eq!(scan.statistics["defaults"], 1);
    assert_eq!(scan.statistics["conversions"], 3);
}

#[test]
fn tables_sharing_a_row_transform_it_independently() {
    let directory = TestDir::new();
    let input = directory.join("input.csv");
    fs::write(&input, "A,B\n12,\n7,y\n").unwrap();
    // `Num` and `Copy` bind the same column, so `Copy` validates the converted value.
    let mask = r#"{"sheet":null,"sources":[
        {"name":"typed","data_start_row":2,
         "columns":[{"name":"Num","column":"A"},{"name":"Copy","column":"A"},{"name":"Fill","column":"B"}],
         "rules":{"types":{"Num":{"type":"integer","convert":true},"Copy":{"type":"integer"}},
                  "defaults":{"Fill":"zero"}}},
        {"name":"raw","data_start_row":2,
         "columns":[{"name":"Raw","column":"A"},{"name":"Fill","column":"B"}],
         "rules":{"select":["Raw","Fill"],"where":{"column":"Raw","op":"eq","value":"12"}}},
        {"name":"strict","data_start_row":2,"columns":[{"name":"Num","column":"A"}],
         "rules":{"types":{"Num":{"type":"integer"}},"defaults":{"Num":0}}}]}"#;
    let scan = scan_csv_after(&input, mask, 0);
    scan.outcome.unwrap();
    let records: Vec<_> = scan
        .records
        .iter()
        .map(|r| {
            let r = serde_json::to_value(r).unwrap();
            (
                r["table"].as_str().unwrap().to_owned(),
                r["row"].as_u64().unwrap(),
                r["kind"].as_str().unwrap().to_owned(),
                r["values"].clone(),
                r["source_types"].clone(),
            )
        })
        .collect();
    let expected = [
        (
            "typed",
            2,
            "matched",
            serde_json::json!({"Num":12,"Copy":12,"Fill":"zero"}),
        ),
        (
            "raw",
            2,
            "matched",
            serde_json::json!({"Raw":"12","Fill":null}),
        ),
        ("strict", 2, "rejected", serde_json::json!({"Num":"12"})),
        (
            "typed",
            3,
            "matched",
            serde_json::json!({"Num":7,"Copy":7,"Fill":"y"}),
        ),
        (
            "raw",
            3,
            "rejected",
            serde_json::json!({"Raw":"7","Fill":"y"}),
        ),
        ("strict", 3, "rejected", serde_json::json!({"Num":"7"})),
    ];
    assert_eq!(records.len(), expected.len());
    for (actual, (table, row, kind, values)) in records.iter().zip(expected) {
        assert_eq!(
            (actual.0.as_str(), actual.1, actual.2.as_str()),
            (table, row, kind)
        );
        assert_eq!(actual.3, values, "{table} row {row}");
        assert!(actual
            .4
            .as_object()
            .unwrap()
            .values()
            .all(|t| t != "integer"));
    }
    assert_eq!(scan.statistics["defaults"], 1);
    assert_eq!(scan.statistics["reasons"]["TYPE_MISMATCH"], 2);
    assert_eq!(scan.statistics["reasons"]["FILTER_NOT_MATCHED"], 1);
}
