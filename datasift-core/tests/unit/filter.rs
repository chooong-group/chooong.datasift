use super::*;

fn heads() -> HashMap<String, usize> {
    [
        ("Customer".into(), 0),
        ("Revenue".into(), 1),
        ("Status".into(), 2),
    ]
    .into_iter()
    .collect()
}

#[test]
fn header_indices_are_one_based_and_ignore_empty_columns() {
    let mut row = vec![CellValue::Empty];
    row.extend((0..12).map(|_| CellValue::Text("Revenue".into())));
    let (names, lookup) =
        headers_from_row(&row, &(1..=12).map(|i| format!("Revenue_{i}")).collect()).unwrap();
    assert_eq!(names[0], ("Revenue_1".into(), 1));
    assert_eq!(names[11], ("Revenue_12".into(), 12));
    assert_eq!(lookup["Revenue_10"], 10);
    assert!(!lookup.contains_key("Revenue"));
}

#[test]
fn sheet_null_is_explicit_and_missing_sheet_is_rejected() {
    assert!(Config::parse(r#"{"where":{"column":"x","op":"eq","value":1}}"#).is_err());
    let config =
        Config::parse(r#"{"sheet":null,"where":{"column":"x","op":"eq","value":1}}"#).unwrap();
    assert!(config.sheet.is_none());
    assert!(config.required_columns.contains("x"));
}

#[test]
fn nested_logic() {
    let json = serde_json::json!({"all": [
        {"column":"Customer", "op":"starts_with", "value":"ABC"},
        {"column":"Revenue", "op":"gte", "value":1000},
        {"not": {"column":"Status", "op":"eq", "value":"Inactive"}}
    ]});
    let compiled = Expr::compile(&json, &heads()).unwrap();
    assert!(compiled.matches(&[
        CellValue::Text("ABC Ltd".into()),
        CellValue::Integer(1000),
        CellValue::Text("Active".into())
    ]));
    assert!(!compiled.matches(&[
        CellValue::Text("ABC Ltd".into()),
        CellValue::Integer(999),
        CellValue::Text("Active".into())
    ]));
}

#[test]
fn no_implicit_number_conversion() {
    let rule = serde_json::json!({"column":"Revenue", "op":"eq", "value":1});
    let expr = Expr::compile(&rule, &heads()).unwrap();
    assert!(!expr.matches(&[CellValue::Empty, CellValue::Bool(true)]));
    assert!(!expr.matches(&[CellValue::Empty, CellValue::Text("1".into())]));
    assert!(expr.matches(&[CellValue::Empty, CellValue::Float(1.0)]));
}

#[test]
fn invalid_json_is_rejected() {
    assert!(Expr::compile(&serde_json::json!({"any":[]}), &heads()).is_err());
    assert!(Expr::compile(
        &serde_json::json!({"column":"no", "op":"eq", "value":1}),
        &heads()
    )
    .is_err());
    assert!(Expr::compile(
        &serde_json::json!({"column":"Customer", "op":"regex", "value":"("}),
        &heads()
    )
    .is_err());
    assert!(Expr::compile(
        &serde_json::json!({"column":"Revenue", "op":"gte", "value":"1000"}),
        &heads()
    )
    .is_err());
}

#[test]
fn invalid_configuration_is_rejected_before_scanning() {
    for (name, configuration) in [
        (
            "unknown field",
            serde_json::json!({"sheet":null,"typo":true}),
        ),
        ("empty sheet", serde_json::json!({"sheet":"  "})),
        (
            "empty sources",
            serde_json::json!({"sheet":null,"sources":[]}),
        ),
        (
            "invalid encoding",
            serde_json::json!({"sheet":null,"csv":{"encoding":"invalid-encoding"}}),
        ),
        (
            "identical delimiter and quote",
            serde_json::json!({"sheet":null,"csv":{"delimiter":",","quote":","}}),
        ),
        (
            "multibyte delimiter",
            serde_json::json!({"sheet":null,"csv":{"delimiter":"€"}}),
        ),
        (
            "empty selection",
            serde_json::json!({"sheet":null,"select":[]}),
        ),
        (
            "invalid projection regex",
            serde_json::json!({"sheet":null,"select":[{"pattern":"("}]}),
        ),
        (
            "invalid header depth",
            serde_json::json!({"sheet":null,"header":{"rows":33}}),
        ),
        (
            "unknown currency",
            serde_json::json!({"sheet":null,"types":{"Amount":{"type":"money","currency":"ZZZ"}}}),
        ),
        (
            "unsupported locale",
            serde_json::json!({"sheet":null,"types":{"Amount":{"type":"decimal","locale":"xx-XX"}}}),
        ),
        (
            "currency on nonmoney rule",
            serde_json::json!({"sheet":null,"types":{"Amount":{"type":"decimal","currency":"EUR"}}}),
        ),
        (
            "unconditional row rule",
            serde_json::json!({"sheet":null,"row_policy":{"rules":[{"classification":"comment"}]}}),
        ),
    ] {
        assert!(Config::parse(&configuration.to_string()).is_err(), "{name}");
    }
}

#[test]
fn source_bindings_reject_collisions_and_invalid_ranges() {
    for (name, source) in [
        (
            "duplicate name",
            serde_json::json!({"columns":[{"name":"ID","column":"A"},{"name":"ID","column":"B"}],"data_start_row":2}),
        ),
        (
            "reversed range",
            serde_json::json!({"columns":[{"name":"ID","column":"A"}],"data_start_row":4,"data_end_row":3}),
        ),
        (
            "skip outside range",
            serde_json::json!({"columns":[{"name":"ID","column":"A"}],"data_start_row":2,"data_end_row":4,"skip_rows":[5]}),
        ),
        (
            "header overlaps data",
            serde_json::json!({"first_column":"A","last_column":"B","header_start_row":2,"data_start_row":2}),
        ),
    ] {
        let configuration = serde_json::json!({"sheet":null,"source":source});
        assert!(Config::parse(&configuration.to_string()).is_err(), "{name}");
    }
}

#[test]
fn column_bindings_accept_only_the_excel_column_domain() {
    for (column, expected) in [("A", 0), ("Z", 25), ("AA", 26), ("XFD", 16383)] {
        assert_eq!(column_index(column).unwrap(), expected);
    }
    for column in ["", "a", "A1", "XFE", "AAAA", "Ä", " A"] {
        assert!(column_index(column).is_err(), "{column:?}");
    }
}

#[test]
fn explicit_source_can_bind_distinct_output_names_to_one_physical_column() {
    let config = Config::parse(r#"{"sheet":null,"source":{"columns":[{"name":"ID","column":"C"},{"name":"OriginalID","column":"C"}],"data_start_row":2}}"#).unwrap();
    let (headers, lookup) = config.source.unwrap().headers().unwrap();
    assert_eq!(headers, [("ID".into(), 2), ("OriginalID".into(), 2)]);
    assert_eq!(lookup["ID"], 2);
    assert_eq!(lookup["OriginalID"], 2);
}

fn evaluate(rule: serde_json::Value, cell: CellValue) -> (bool, usize) {
    let heads = [("c".to_string(), 0)].into_iter().collect();
    let expr = Expr::compile(&rule, &heads).unwrap();
    let row = [cell];
    (expr.matches(&row), expr.invalid_currencies(&row).len())
}

#[test]
fn prepared_numbers_keep_integer_exactness() {
    let rule = |op: &str, raw: &str| {
        let value: serde_json::Value = serde_json::from_str(raw).unwrap();
        serde_json::json!({"column":"c","op":op,"value":value})
    };
    for (op, raw, cell, expected) in [
        ("eq", "9007199254740992.0", 9_007_199_254_740_992, true),
        ("eq", "9007199254740993.0", 9_007_199_254_740_993, false),
        (
            "in",
            "[9007199254740993.0, 1]",
            9_007_199_254_740_993,
            false,
        ),
        ("eq", "9007199254740993", 9_007_199_254_740_993, true),
        ("eq", "9223372036854775807", i64::MAX, true),
        ("eq", "-9223372036854775808", i64::MIN, true),
        ("gt", "9223372036854775806", i64::MAX, true),
        ("gte", "9223372036854775808", i64::MAX, true),
        ("lt", "-9223372036854775807", i64::MIN, true),
        ("gt", "1e400", 1, false),
    ] {
        let rule = rule(op, raw);
        assert_eq!(
            evaluate(rule.clone(), CellValue::Integer(cell)).0,
            expected,
            "{rule}"
        );
    }
    let rule = rule("eq", "0.1");
    assert!(evaluate(rule.clone(), CellValue::Float(0.1)).0);
    assert!(!evaluate(rule, CellValue::Float(-0.1)).0);
}

#[test]
fn prepared_exact_values_compare_by_value_type_and_currency() {
    let precise = rust_decimal::Decimal::from_str_exact("1234.560000000000000000000001").unwrap();
    let decimal = |v: &str| serde_json::json!({"type":"decimal","value":v});
    let money = |a: &str, c: &str| serde_json::json!({"type":"money","amount":a,"currency":c});
    let eur = CellValue::Money {
        amount: rust_decimal::Decimal::new(100, 2),
        currency: "EUR".into(),
    };
    for (rule, cell, expected) in [
        (
            serde_json::json!({"column":"c","op":"gt","value":decimal("1234.56")}),
            CellValue::Decimal(precise),
            (true, 0),
        ),
        (
            serde_json::json!({"column":"c","op":"eq","value":decimal("1.00")}),
            CellValue::Decimal(rust_decimal::Decimal::ONE),
            (true, 0),
        ),
        (
            serde_json::json!({"column":"c","op":"lt","value":1.5}),
            CellValue::NumberText("1.25".into()),
            (true, 0),
        ),
        (
            serde_json::json!({"column":"c","op":"eq","value":"1"}),
            CellValue::Decimal(rust_decimal::Decimal::ONE),
            (false, 0),
        ),
        (
            serde_json::json!({"column":"c","op":"eq","value":money("1","EUR")}),
            eur.clone(),
            (true, 0),
        ),
        (
            serde_json::json!({"column":"c","op":"gte","value":money("1","USD")}),
            eur.clone(),
            (false, 1),
        ),
        (
            serde_json::json!({"column":"c","op":"in","value":[null, 1, money("1","USD"), money("1.0","EUR")]}),
            eur.clone(),
            (true, 1),
        ),
        (
            serde_json::json!({"column":"c","op":"eq","value":1}),
            eur,
            (false, 0),
        ),
    ] {
        assert_eq!(evaluate(rule.clone(), cell), expected, "{rule}");
    }
}

#[test]
fn prepared_dates_respect_type_and_offset() {
    let zoned =
        |s: &str| CellValue::ZonedDateTime(chrono::DateTime::parse_from_rfc3339(s).unwrap());
    let value = |tag: &str, v: &str| serde_json::json!({"type":tag,"value":v});
    let date = chrono::NaiveDate::from_ymd_opt(2021, 6, 1).unwrap();
    for (op, constant, cell, expected) in [
        (
            "eq",
            value("datetime", "2021-06-01T00:00:00Z"),
            zoned("2021-06-01T02:00:00+02:00"),
            true,
        ),
        (
            "eq",
            value("datetime", "2021-06-01T00:00:00"),
            zoned("2021-06-01T00:00:00Z"),
            false,
        ),
        (
            "gte",
            value("date", "2021-06-01"),
            CellValue::Date(date),
            true,
        ),
        (
            "gte",
            value("date", "2021-06-01"),
            CellValue::DateTime(date.and_hms_opt(1, 0, 0).unwrap()),
            false,
        ),
        (
            "lt",
            value("datetime", "2021-06-01T00:00:01"),
            CellValue::IsoDate("2021-06-01T00:00:00".into()),
            true,
        ),
        (
            "eq",
            value("date", "2021-06-01"),
            CellValue::IsoDate("2021-06-01".into()),
            true,
        ),
        (
            "ne",
            value("date", "2021-06-01"),
            CellValue::IsoDate("2021-02-30".into()),
            true,
        ),
    ] {
        let rule = serde_json::json!({"column":"c","op":op,"value":constant});
        assert_eq!(evaluate(rule.clone(), cell).0, expected, "{rule}");
    }
}

#[test]
fn currency_reasons_cover_branches_skipped_by_short_circuiting() {
    let usd = serde_json::json!({"column":"c","op":"gte","value":{"type":"money","amount":"1","currency":"USD"}});
    let cell = CellValue::Money {
        amount: rust_decimal::Decimal::ONE,
        currency: "EUR".into(),
    };
    for (rule, expected) in [
        (
            serde_json::json!({"any":[{"column":"c","op":"not_empty"}, usd, {"not": usd}]}),
            (true, 2),
        ),
        (
            serde_json::json!({"all":[{"column":"c","op":"is_empty"}, usd]}),
            (false, 1),
        ),
    ] {
        assert_eq!(evaluate(rule.clone(), cell.clone()), expected, "{rule}");
    }
}
