use super::*;
use crate::test_support::TestDir;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;

#[test]
fn parquet_roundtrip_preserves_exact_and_temporal_values() {
    let directory = TestDir::new();
    let path = directory.join("exact.parquet");
    let record = Record {
        kind: RecordKind::Matched,
        file: "synthetic.csv".into(),
        sheet: "csv".into(),
        table: "one".into(),
        row: 2,
        values: serde_json::from_value(serde_json::json!({
            "amount": {"type": "money", "amount": "1234.560000000000000000000001", "currency": "EUR"},
            "date": {"type": "date", "value": "2026-11-01"},
            "time": {"type": "datetime", "value": "2026-11-01T12:00:01.123456789"}
        })).unwrap(),
        reasons: vec![],
        source_types: Default::default(),
    };
    let mut writer = Writer::new(&path, true, false).unwrap();
    writer.write(&[record]).unwrap();
    writer.finish().unwrap();
    let mut reader = ParquetRecordBatchReaderBuilder::try_new(File::open(&path).unwrap())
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
    let values = list
        .values()
        .as_any()
        .downcast_ref::<StructArray>()
        .unwrap();
    let decimal_values = values
        .column(5)
        .as_any()
        .downcast_ref::<Decimal256Array>()
        .unwrap();
    assert_eq!(
        decimal_values.value(0),
        decimal("1234.560000000000000000000001").unwrap()
    );
    let remainder = values
        .column(9)
        .as_any()
        .downcast_ref::<Int32Array>()
        .unwrap();
    assert_eq!(remainder.value(2), 789);
}

#[test]
fn parquet_row_groups_span_batches_and_respect_byte_budget() {
    let directory = TestDir::new();
    let path = directory.join("groups.parquet");
    let record = |row: u32, text: String| Record {
        kind: RecordKind::Matched,
        file: "synthetic.csv".into(),
        sheet: "csv".into(),
        table: "one".into(),
        row,
        values: serde_json::from_value(serde_json::json!({ "text": text })).unwrap(),
        reasons: vec![],
        source_types: Default::default(),
    };
    let mut writer = Writer::new(&path, true, false).unwrap();
    for batch in 0..4 {
        let small: Vec<_> = (0..8)
            .map(|i| record(batch * 8 + i, format!("small-{}", batch * 8 + i)))
            .collect();
        writer.write(&small).unwrap();
    }
    let large: Vec<_> = (32..96)
        .map(|row| record(row, format!("{row:08}").repeat(128 * 1024)))
        .collect();
    for chunk in large.chunks(16) {
        writer.write(chunk).unwrap();
    }
    writer.finish().unwrap();

    let builder = ParquetRecordBatchReaderBuilder::try_new(File::open(&path).unwrap()).unwrap();
    let groups = builder.metadata().row_groups().to_vec();
    assert!(groups[0].num_rows() > 8, "small batches share a row group");
    assert!(
        groups.len() > 1,
        "large values are split by the byte budget"
    );
    // The writer extrapolates from the average row size, so a group may exceed
    // the budget by at most about one row.
    assert!(groups
        .iter()
        .all(|group| group.total_byte_size() as usize <= ROW_GROUP_BYTES + 2 * 1024 * 1024));
    let mut row = 0;
    for batch in builder.build().unwrap() {
        let batch = batch.unwrap();
        let rows = batch
            .column(4)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        let texts = batch
            .column(5)
            .as_any()
            .downcast_ref::<ListArray>()
            .unwrap()
            .values()
            .as_any()
            .downcast_ref::<StructArray>()
            .unwrap()
            .column(1)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .clone();
        for index in 0..batch.num_rows() {
            assert_eq!(rows.value(index), row);
            let expected = if row < 32 {
                format!("small-{row}")
            } else {
                format!("{row:08}").repeat(128 * 1024)
            };
            assert_eq!(texts.value(index), expected);
            row += 1;
        }
    }
    assert_eq!(row, 96);
}
