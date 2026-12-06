use super::*;

#[test]
fn cell_column_parser() {
    assert_eq!(column_from_cell_reference("A1").unwrap(), 0);
    assert_eq!(column_from_cell_reference("Z1").unwrap(), 25);
    assert_eq!(column_from_cell_reference("AA20").unwrap(), 26);
    assert_eq!(column_from_cell_reference("XFD1048576").unwrap(), 16_383);
    assert!(column_from_cell_reference("XFE1").is_err());
    assert!(column_from_cell_reference("A").is_err());
}

#[test]
fn references_and_paths() {
    let mut text = String::from("A");
    append_reference(&mut text, "amp").unwrap();
    append_reference(&mut text, "#x20AC").unwrap();
    assert_eq!(text, "A&€");
    assert_eq!(
        safe_target("xl/", "worksheets/sheet1.xml").unwrap(),
        "xl/worksheets/sheet1.xml"
    );
    assert_eq!(
        safe_target("xl/", "/xl/worksheets/sheet1.xml").unwrap(),
        "xl/worksheets/sheet1.xml"
    );
    assert!(safe_target("xl/", "../../secret.xml").is_err());
}

#[test]
fn number_and_date_caches() {
    assert_eq!(
        finish_cell("n", "123", "", &[]).unwrap(),
        CellValue::Integer(123)
    );
    assert_eq!(
        finish_cell("n", "1.25", "", &[]).unwrap(),
        CellValue::Float(1.25)
    );
    assert_eq!(
        finish_cell("b", "1", "", &[]).unwrap(),
        CellValue::Bool(true)
    );
    assert_eq!(
        finish_cell("d", "2026-10-31", "", &[]).unwrap(),
        CellValue::IsoDate("2026-10-31".into())
    );
}

#[test]
fn xml_attributes_preserve_unicode_whitespace_and_references() {
    let element =
        BytesStart::from_content("sheet name=\"Été\tA\nB &amp; C&#13;D\" r:id=\"rId1\"", 5);
    assert_eq!(
        attribute(&element, "name").unwrap().as_deref(),
        Some("Été\tA\nB & C\rD")
    );
    assert_eq!(
        attribute(&element, "r:id").unwrap().as_deref(),
        Some("rId1")
    );
    assert_eq!(xml_tag("x:sheet"), "sheet");
    let invalid = BytesStart::from_content("sheet name=\"&unknown;\"", 5);
    assert!(attribute(&invalid, "name").is_err());
}

#[test]
fn xml_rejects_unknown_references_and_non_utf8_declarations() {
    for reference in ["unknown", "#x110000", "#xD800", "#invalid"] {
        assert!(append_reference(&mut String::new(), reference).is_err());
    }
    for encoding in ["UTF-8", "utf8"] {
        let declaration = quick_xml::events::BytesDecl::new("1.0", Some(encoding), None);
        assert!(validate_declaration(&declaration).is_ok());
    }
    let declaration = quick_xml::events::BytesDecl::new("1.0", Some("UTF-16"), None);
    assert!(validate_declaration(&declaration).is_err());
}

#[test]
fn worksheet_byte_budget_applies_before_a_distant_window() {
    struct DistantWindow;
    impl WorksheetVisitor for DistantWindow {
        fn begin_row(&mut self, _row: u32) -> Result<bool, String> {
            Ok(true)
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
            Ok(())
        }
    }
    let directory = crate::test_support::TestDir::new();
    let path = directory.join("budget.xlsx");
    let document = format!("<worksheet><sheetData><row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><is><t>{}</t></is></c></row></sheetData></worksheet>", "x".repeat(4096));
    crate::test_support::write_workbook(&path, &document, "<sst/>");
    let mut archive = open_archive(&path).unwrap();
    let error = scan_worksheet(
        &mut archive,
        "xl/worksheets/offset.xml",
        &[],
        &mut DistantWindow,
        1024,
    )
    .unwrap_err();
    assert!(error.contains("limit"), "{error}");
}

#[test]
fn shared_string_limit_rejects_before_reserving_more_storage() {
    let mut strings = vec![String::new(); 1_048_576];
    let capacity = strings.capacity();
    let error = push_shared_string(&mut strings, "overflow".into()).unwrap_err();
    assert!(error.contains("1048576 entries"));
    assert_eq!(strings.len(), 1_048_576);
    assert_eq!(strings.capacity(), capacity);
}
