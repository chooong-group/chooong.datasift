use super::{expand, scan};
use crate::csv_input::CsvReader;
use crate::filter::{Config, CsvConfig};
use crate::test_support::TestDir;
use crate::value::Record;
use crate::Message;
use serde_json::{json, Value};
use std::fs;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::sync_channel;
use std::sync::Arc;

struct ScanResult {
    outcome: Result<(), String>,
    records: Vec<Record>,
    batch_sizes: Vec<usize>,
    statistics: Option<Value>,
}

fn run_scan(paths: &[String], config: &Config, batch_size: usize) -> ScanResult {
    // Drain the real bounded channel concurrently; an undrained channel would
    // hide backpressure bugs by requiring an arbitrary fixture-sized capacity.
    std::thread::scope(|scope| {
        let (sender, receiver) = sync_channel(2);
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker =
            scope.spawn(move || scan(paths, config, batch_size, &sender, &cancelled, true, true));
        let mut records = Vec::new();
        let mut batch_sizes = Vec::new();
        let mut statistics = None;
        for message in receiver {
            match message {
                Message::Ready(_) => (),
                Message::Records(batch) => {
                    batch_sizes.push(batch.len());
                    records.extend(batch);
                }
                Message::Statistics(value) => {
                    assert!(statistics.is_none(), "Statistics must be emitted once");
                    statistics = Some(serde_json::from_str(&value).unwrap());
                }
                _ => panic!("Unexpected message from event scan"),
            }
        }
        ScanResult {
            outcome: worker.join().unwrap(),
            records,
            batch_sizes,
            statistics,
        }
    })
}

#[test]
fn globs_and_explicit_paths_are_sorted_and_deduplicated() {
    let directory = TestDir::new();
    let first = directory.join("a.csv");
    let second = directory.join("b.csv");
    fs::write(&first, b"").unwrap();
    fs::write(&second, b"").unwrap();
    fs::write(directory.join("ignored.txt"), b"").unwrap();
    let inputs = vec![
        second.to_string_lossy().into_owned(),
        directory.join("*.csv").to_string_lossy().into_owned(),
        first.to_string_lossy().into_owned(),
    ];
    assert_eq!(expand(&inputs).unwrap(), vec![first, second]);
}

#[test]
fn empty_inputs_invalid_globs_and_unmatched_globs_are_rejected() {
    let directory = TestDir::new();
    for inputs in [
        vec![],
        vec!["[".into()],
        vec![directory.join("*.csv").to_string_lossy().into_owned()],
    ] {
        assert!(expand(&inputs).is_err(), "{inputs:?}");
    }
}

#[test]
fn csv_quoting_multiline_cells_and_final_batch_preserve_record_order() {
    let directory = TestDir::new();
    let input = directory.join("input.csv");
    fs::write(
        &input,
        "ID,Note\na,\"first, second\"\nb,\"line one\nline two\"\nc,\"say \"\"hello\"\"\"\n",
    )
    .unwrap();
    let config = Config::parse(r#"{"sheet":null,"header":{"anchors":["ID","Note"]}}"#).unwrap();
    let paths = vec![input.to_string_lossy().into_owned()];
    for batch_size in [1, 2, 1024] {
        let result = run_scan(&paths, &config, batch_size);
        result.outcome.unwrap();
        assert!(result
            .batch_sizes
            .iter()
            .all(|size| *size > 0 && *size <= batch_size));
        assert_eq!(
            result.records.iter().map(|r| r.row).collect::<Vec<_>>(),
            [2, 3, 4]
        );
        assert_eq!(
            result
                .records
                .iter()
                .map(|r| r.values["Note"].clone())
                .collect::<Vec<_>>(),
            [
                json!("first, second"),
                json!("line one\nline two"),
                json!("say \"hello\"")
            ]
        );
        let statistics = result.statistics.unwrap();
        assert_eq!(statistics["matched"], 3);
        assert_eq!(statistics["rejected"], 0);
        assert_eq!(statistics["complete"], true);
    }
}

#[test]
fn continue_policy_yields_valid_files_but_reports_incomplete_scan() {
    let directory = TestDir::new();
    let invalid = directory.join("00.unsupported");
    let valid = directory.join("10.csv");
    fs::write(&valid, "ID,Amount\na,1\n").unwrap();
    let paths = vec![
        valid.to_string_lossy().into_owned(),
        invalid.to_string_lossy().into_owned(),
    ];
    let config = Config::parse(
        r#"{"sheet":null,"header":{"anchors":["ID","Amount"]},"file_errors":"continue"}"#,
    )
    .unwrap();
    let result = run_scan(&paths, &config, 1);
    assert!(result.outcome.is_err());
    assert_eq!(result.records.len(), 1);
    assert_eq!(result.records[0].file, valid.to_string_lossy());
    assert_eq!(result.records[0].values["ID"], "a");
    let stats = result.statistics.unwrap();
    assert_eq!(stats["complete"], false);
    assert_eq!(stats["matched"], 1);
    assert_eq!(stats["diagnostics"].as_array().unwrap().len(), 1);
    assert_eq!(stats["diagnostics"][0]["code"], "FILE_ERROR");
    assert_eq!(
        stats["diagnostics"][0]["file"],
        invalid.to_string_lossy().as_ref()
    );
}

#[test]
fn default_failure_policy_stops_before_later_files() {
    let directory = TestDir::new();
    let valid = directory.join("10.csv");
    fs::write(&valid, "ID,Amount\na,1\n").unwrap();
    let paths = vec![
        directory
            .join("00.unsupported")
            .to_string_lossy()
            .into_owned(),
        valid.to_string_lossy().into_owned(),
    ];
    let config = Config::parse(r#"{"sheet":null,"header":{"anchors":["ID","Amount"]}}"#).unwrap();
    let result = run_scan(&paths, &config, 1);
    assert!(result.outcome.is_err());
    assert!(result.records.is_empty());
    assert!(result.statistics.is_none());
}

#[test]
fn cancelled_scan_does_not_open_inputs_or_emit_records() {
    let (sender, receiver) = sync_channel(2);
    let config = Config::parse(r#"{"sheet":null}"#).unwrap();
    scan(
        &["missing.csv".into()],
        &config,
        1,
        &sender,
        &Arc::new(AtomicBool::new(true)),
        true,
        true,
    )
    .unwrap();
    drop(sender);
    let messages = receiver.into_iter().collect::<Vec<_>>();
    assert!(matches!(messages.as_slice(), [Message::Ready(_)]));
}

type CsvRecords = Vec<Vec<String>>;
type CsvOutcome = Result<CsvRecords, (CsvRecords, String)>;

/// Reads to the end or the first error; an error keeps the records yielded before it.
fn read_csv(bytes: &[u8], config: &str, byte_limit: u64) -> CsvOutcome {
    let directory = TestDir::new();
    let path = directory.join("input.csv");
    fs::write(&path, bytes).unwrap();
    let config: CsvConfig = serde_json::from_str(config).unwrap();
    let mut reader = CsvReader::open(&path, &config, byte_limit).unwrap();
    let mut records = Vec::new();
    loop {
        match reader.next_record() {
            Ok(Some(record)) => records.push(record),
            Ok(None) => return Ok(records),
            Err(error) => return Err((records, error)),
        }
    }
}

fn csv_records(records: &[&[&str]]) -> CsvRecords {
    records
        .iter()
        .map(|record| record.iter().map(|field| field.to_string()).collect())
        .collect()
}

fn utf16(text: &str, to_bytes: fn(u16) -> [u8; 2]) -> Vec<u8> {
    text.encode_utf16().flat_map(to_bytes).collect()
}

#[test]
fn csv_reader_preserves_field_semantics_across_edge_cases() {
    let long = "q".repeat(20_000);
    let quoted_long = format!("a,\"{long}\"\"\n{long}\"\nz,\n");
    let quoted_value = format!("{long}\"\n{long}");
    let cases: Vec<(Vec<u8>, &str, CsvRecords)> = vec![
        (b"".to_vec(), "{}", csv_records(&[])),
        (b"A,B\n".to_vec(), "{}", csv_records(&[&["A", "B"]])),
        (
            b"A\n1\n\n2".to_vec(),
            "{}",
            csv_records(&[&["A"], &["1"], &["2"]]),
        ),
        (b",,\n".to_vec(), "{}", csv_records(&[&["", "", ""]])),
        (
            b"a,b\r\nc,d\re,f\n".to_vec(),
            "{}",
            csv_records(&[&["a", "b"], &["c", "d"], &["e", "f"]]),
        ),
        (
            b"x;\"a;\"\"b\"\"\r\nc\"\n".to_vec(),
            r#"{"delimiter":";"}"#,
            csv_records(&[&["x", "a;\"b\"\r\nc"]]),
        ),
        (
            quoted_long.into_bytes(),
            "{}",
            csv_records(&[&["a", &quoted_value], &["z", ""]]),
        ),
        (
            [&b"\xef\xbb\xbf"[..], "Zoë,日本\n".as_bytes()].concat(),
            "{}",
            csv_records(&[&["Zoë", "日本"]]),
        ),
        (
            b"Caf\xe9,\x80\n".to_vec(),
            r#"{"encoding":"windows-1252"}"#,
            csv_records(&[&["Café", "€"]]),
        ),
        (
            [&[0xff, 0xfe][..], &utf16("Ä,b\n", u16::to_le_bytes)].concat(),
            r#"{"encoding":"utf-16le"}"#,
            csv_records(&[&["Ä", "b"]]),
        ),
        (
            utf16("x,\"y\nz\"\n", u16::to_be_bytes),
            r#"{"encoding":"utf-16be"}"#,
            csv_records(&[&["x", "y\nz"]]),
        ),
        (
            b"a,\"open\n".to_vec(),
            "{}",
            csv_records(&[&["a", "open\n"]]),
        ),
    ];
    for (bytes, config, expected) in cases {
        assert_eq!(
            read_csv(&bytes, config, u64::MAX),
            Ok(expected),
            "{config} {bytes:?}"
        );
    }
}

/// Documented bounded read-ahead (8 KiB transcoding buffer) with generous slack, so
/// the test does not depend on exact buffer sizes.
const MAX_WITHHELD_VALID_BYTES: usize = 64 * 1024;

#[test]
fn csv_reader_rejects_invalid_encodings_before_yielding_the_invalid_record() {
    let streamed_records = 64 * 1024;
    let cases: Vec<(Vec<u8>, &str, usize, usize)> = vec![
        (b"a,b\n\xff,c\n".to_vec(), "{}", 1, 0),
        (
            [&b"a,b\n".repeat(streamed_records)[..], b"\xff,c\n"].concat(),
            "{}",
            streamed_records,
            streamed_records - MAX_WITHHELD_VALID_BYTES / b"a,b\n".len(),
        ),
        (
            [&[0xff, 0xfe][..], &utf16("a,b\n", u16::to_le_bytes), b"A"].concat(),
            r#"{"encoding":"utf-16le"}"#,
            1,
            0,
        ),
    ];
    for (bytes, config, valid_records, min_records) in cases {
        let (records, error) = read_csv(&bytes, config, u64::MAX).unwrap_err();
        assert_eq!(error, "Corrupt CSV record: Invalid CSV encoding");
        // Valid records are streamed before a late encoding error, but the invalid one never is.
        assert!(
            (min_records..=valid_records).contains(&records.len()),
            "{config}: {}",
            records.len()
        );
        assert!(records.iter().all(|record| record == &["a", "b"]));
    }
}

#[test]
fn csv_reader_enforces_size_limits_and_reports_error_positions() {
    let at_limit = format!("{}\n", ",".repeat(16_383));
    assert_eq!(
        read_csv(at_limit.as_bytes(), "{}", u64::MAX),
        Ok(vec![vec![String::new(); 16_384]])
    );
    let over = format!("a\n{}\n", ",".repeat(16_384));
    assert_eq!(
        read_csv(over.as_bytes(), "{}", u64::MAX),
        Err((csv_records(&[&["a"]]), "CSV exceeds 16384 columns".into()))
    );
    let cell = "c".repeat(2 * 1024 * 1024);
    assert_eq!(
        read_csv(format!("{cell}\n").as_bytes(), "{}", u64::MAX),
        Ok(vec![vec![cell.clone()]])
    );
    assert_eq!(
        read_csv(format!("a\n{cell}c\n").as_bytes(), "{}", u64::MAX),
        Err((csv_records(&[&["a"]]), "CSV cell exceeds 2 MiB".into()))
    );
    let record = format!("{}\n", vec!["r".repeat(1024 * 1024); 17].join(","));
    assert_eq!(
        read_csv(record.as_bytes(), "{}", u64::MAX),
        Err((Vec::new(), "CSV record exceeds 16 MiB".into()))
    );
    assert_eq!(
        read_csv(b"a,b\nc,d\n", "{}", 6),
        Err((
            csv_records(&[&["a", "b"]]),
            "CSV scan byte limit exceeded".into()
        ))
    );
}

const LIMIT_ERROR: &str = "CSV scan byte limit exceeded";
const ENCODING_ERROR: &str = "Corrupt CSV record: Invalid CSV encoding";

fn limit_error(records: &[&[&str]]) -> CsvOutcome {
    Err((csv_records(records), LIMIT_ERROR.into()))
}

#[test]
fn csv_reader_accepts_input_ending_exactly_at_the_byte_limit() {
    let utf16le = r#"{"encoding":"utf-16le"}"#;
    let cases: Vec<(Vec<u8>, &str, u64, CsvOutcome)> = vec![
        (b"a,b\n".to_vec(), "{}", 4, Ok(csv_records(&[&["a", "b"]]))),
        (b"a,b".to_vec(), "{}", 3, Ok(csv_records(&[&["a", "b"]]))),
        (b"a,b\n".to_vec(), "{}", 5, Ok(csv_records(&[&["a", "b"]]))),
        (b"a,b\n".to_vec(), "{}", 3, limit_error(&[])),
        (b"a,b".to_vec(), "{}", 2, limit_error(&[])),
        (b"".to_vec(), "{}", 0, Ok(Vec::new())),
        (b"a".to_vec(), "{}", 0, limit_error(&[])),
        (
            b"a,\"b,c\"".to_vec(),
            "{}",
            7,
            Ok(csv_records(&[&["a", "b,c"]])),
        ),
        (
            b"a,\"x\ny\"\n".to_vec(),
            "{}",
            8,
            Ok(csv_records(&[&["a", "x\ny"]])),
        ),
        (
            b"a,\"x\ny\"".to_vec(),
            "{}",
            7,
            Ok(csv_records(&[&["a", "x\ny"]])),
        ),
        (
            b"a,b\nc,d\ne,f".to_vec(),
            "{}",
            11,
            Ok(csv_records(&[&["a", "b"], &["c", "d"], &["e", "f"]])),
        ),
        (
            b"a,b\nc,d\ne,f\n".to_vec(),
            "{}",
            12,
            Ok(csv_records(&[&["a", "b"], &["c", "d"], &["e", "f"]])),
        ),
        (
            b"a,b\nc,d\ne,f".to_vec(),
            "{}",
            9,
            limit_error(&[&["a", "b"], &["c", "d"]]),
        ),
        (
            b"a,b\nc,d\ne,f\n".to_vec(),
            "{}",
            11,
            limit_error(&[&["a", "b"], &["c", "d"]]),
        ),
        // The limit counts decoded bytes: BOMs are removed, UTF-16 is counted as UTF-8.
        (
            b"\xef\xbb\xbfa,b\n".to_vec(),
            "{}",
            4,
            Ok(csv_records(&[&["a", "b"]])),
        ),
        (b"\xef\xbb\xbf".to_vec(), "{}", 0, Ok(Vec::new())),
        (b"\xef\xbb\xbfa,b\n".to_vec(), "{}", 3, limit_error(&[])),
        (
            [&[0xff, 0xfe][..], &utf16("Ä,b", u16::to_le_bytes)].concat(),
            utf16le,
            4,
            Ok(csv_records(&[&["Ä", "b"]])),
        ),
        (
            [&[0xff, 0xfe][..], &utf16("Ä,b", u16::to_le_bytes)].concat(),
            utf16le,
            3,
            limit_error(&[]),
        ),
        (
            utf16("x,\"y\nz\"\n", u16::to_be_bytes),
            r#"{"encoding":"utf-16be"}"#,
            8,
            Ok(csv_records(&[&["x", "y\nz"]])),
        ),
    ];
    for (bytes, config, limit, expected) in cases {
        assert_eq!(
            read_csv(&bytes, config, limit),
            expected,
            "{config} {bytes:?} limit {limit}"
        );
    }
}

#[test]
fn csv_reader_reports_trailing_invalid_encoding_instead_of_eof_at_the_byte_limit() {
    for (bytes, config, limit) in [
        (b"a,b\n\xc3".to_vec(), "{}", 4),
        (b"a,b\n\xc3".to_vec(), "{}", 5),
        (
            [&[0xff, 0xfe][..], &utf16("a,b\n", u16::to_le_bytes), b"A"].concat(),
            r#"{"encoding":"utf-16le"}"#,
            4,
        ),
        (
            [&utf16("a,b\n", u16::to_be_bytes)[..], &[0xd8, 0x00]].concat(),
            r#"{"encoding":"utf-16be"}"#,
            4,
        ),
    ] {
        assert_eq!(
            read_csv(&bytes, config, limit),
            Err((csv_records(&[&["a", "b"]]), ENCODING_ERROR.into())),
            "{config} {bytes:?} limit {limit}"
        );
    }
}

#[test]
fn csv_reader_byte_limit_is_exact_across_internal_buffer_boundaries() {
    // Lengths straddle multiples of the documented 8 KiB buffers without
    // depending on the exact read-ahead of any layer.
    let record = "abcdef,g";
    for length in [8191, 8192, 8193, 16_383, 16_384, 16_385, 65_537] {
        let text: String = format!("{record}\n")
            .repeat(length / (record.len() + 1) + 1)
            .chars()
            .take(length)
            .collect();
        let lines: Vec<&str> = text.split('\n').filter(|line| !line.is_empty()).collect();
        let expected: CsvRecords = lines
            .iter()
            .map(|line| line.split(',').map(str::to_string).collect())
            .collect();
        let limit = length as u64;
        assert_eq!(
            read_csv(text.as_bytes(), "{}", limit),
            Ok(expected.clone()),
            "length {length}"
        );
        // One byte too few must never yield a truncated final record.
        let (records, error) = read_csv(text.as_bytes(), "{}", limit - 1).unwrap_err();
        assert_eq!(error, LIMIT_ERROR, "length {length}");
        assert_eq!(records, expected[..expected.len() - 1], "length {length}");
    }
}
