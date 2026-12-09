"""Public XLSX/XLSM contract for independent merged header filling."""

from pathlib import Path

import pytest

from chooong.datasift import (
    ColumnBinding,
    DataType,
    FilterMask,
    HeaderConfig,
    RecordKind,
    RejectCode,
    RejectReason,
    RowClass,
    Rules,
    ScanRecord,
    TableExplanation,
    TableSource,
    scan_batches,
)
from tests.fixtures.excel import Sheet, rewrite, worksheet_rows, write_book


def with_merges(document: str, *ranges: str) -> Sheet:
    merges = "".join(f'<mergeCell ref="{bounds}"/>' for bounds in ranges)
    return Sheet(
        "Data", document.replace("</worksheet>", f"<mergeCells>{merges}</mergeCells></worksheet>")
    )


@pytest.mark.parametrize("extension", ["xlsx", "xlsm"])
@pytest.mark.parametrize("batch_size", [1, 1024])
@pytest.mark.parametrize(
    ("global_fill", "left_fill", "right_fill", "second_names"),
    [
        (False, True, False, ("Left B", "D")),
        (False, False, True, ("B", "Right D")),
        (True, None, False, ("Left B", "D")),
        (False, None, True, ("B", "Right D")),
        (True, False, False, ("B", "D")),
    ],
)
def test_independent_source_merge_rules(
    tmp_path: Path,
    extension: str,
    batch_size: int,
    global_fill: bool,
    left_fill: bool | None,
    right_fill: bool,
    second_names: tuple[str, str],
) -> None:
    path = tmp_path / f"split.{extension}"
    write_book(
        path,
        with_merges(
            worksheet_rows(
                [("Left", None, None, "Right"), ("A", "B", None, "C", "D"), (1, 2, None, 3, 4)]
            ),
            "A1:B1",
            "D1:E1",
        ),
    )
    if extension == "xlsm":
        rewrite(
            path,
            "[Content_Types].xml",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
            "application/vnd.ms-excel.sheet.macroEnabled.main+xml",
        )
    header = HeaderConfig(rows=2, merged_fill=global_fill)
    left_header = HeaderConfig(rows=2, merged_fill=global_fill if left_fill is None else left_fill)
    right_header = HeaderConfig(rows=2, merged_fill=right_fill)
    mask = FilterMask(
        sheet=None,
        header=header,
        sources=(
            TableSource(
                name="left",
                header_start_row=1,
                first_column="A",
                last_column="B",
                data_start_row=3,
                rules=None if left_fill is None else Rules(header=left_header),
            ),
            TableSource(
                name="right",
                header_start_row=1,
                first_column="D",
                last_column="E",
                data_start_row=3,
                rules=Rules(header=right_header),
            ),
        ),
    )
    with scan_batches(path, mask, batch_size=batch_size) as scan:
        records = [record for batch in scan for record in batch]
        stats = scan.statistics

    expected_records = []
    expected_tables = []
    for name, first, columns, values, rules in (
        ("left", 0, ("Left A", second_names[0]), (1, 2), left_header),
        ("right", 3, ("Right C", second_names[1]), (3, 4), right_header),
    ):
        bindings = tuple(zip(columns, (first, first + 1), strict=True))
        expected_records.append(
            ScanRecord(
                kind=RecordKind.MATCHED,
                file=str(path),
                sheet="Data",
                table=name,
                row=3,
                values=dict(zip(columns, values, strict=True)),
                source_types=dict.fromkeys(columns, DataType.INTEGER),
            )
        )
        expected_tables.append(
            TableExplanation(
                file=str(path),
                sheet="Data",
                table=name,
                header_row=2,
                bindings=bindings,
                raw_headers=bindings,
                defaults=(),
                types=(),
                type_rules={},
                header=rules,
                data_start_row=3,
                data_end_row=3,
            )
        )
    assert stats is not None
    assert (stats.complete, stats.rows_read, stats.matched, stats.rejected) == (True, 3, 2, 0)
    assert (stats.defaults, stats.conversions, stats.reasons, stats.diagnostics) == (0, 0, {}, ())
    assert stats.row_classes == {RowClass.DATA: 2}
    assert records == expected_records
    assert [list(record.values) for record in records] == [
        list(record.values) for record in expected_records
    ]
    assert stats.tables == tuple(expected_tables)


@pytest.mark.parametrize("batch_size", [1, 1024])
def test_overlapping_sources_keep_merged_headers_separate_from_data(
    tmp_path: Path, batch_size: int
) -> None:
    path = tmp_path / "overlap.xlsx"
    write_book(
        path,
        with_merges(
            worksheet_rows(
                [
                    ("  Ａ  ", None, None, None, "Outside"),
                    (),
                    (" C ", " D ", "Plain"),
                    (7, None, "kept"),
                ]
            ),
            "A1:B2",
            "E1:F2",
            "A4:B4",
        ),
    )
    filled_header = HeaderConfig(
        rows=3,
        merged_fill=True,
        unicode="NFKC",
        trim=True,
        lowercase=True,
        collapse_whitespace=True,
        aliases={"a a c": "First", "a a d": "Second", "Second": "Wrong"},
    )
    raw_header = HeaderConfig(rows=3)
    mask = FilterMask(
        sheet=None,
        sources=(
            TableSource(
                name="filled",
                rules=Rules(header=filled_header),
                first_column="A",
                last_column="C",
                header_start_row=1,
                data_start_row=4,
            ),
            TableSource(
                name="raw",
                rules=Rules(header=raw_header, required=(" D ",)),
                first_column="A",
                last_column="C",
                header_start_row=1,
                data_start_row=4,
            ),
            TableSource(
                name="bound",
                columns=(ColumnBinding(name="right", column="B"),),
                data_start_row=4,
            ),
        ),
    )
    with scan_batches(path, mask, batch_size=batch_size) as scan:
        records = [record for batch in scan for record in batch]
        stats = scan.statistics

    assert records == [
        ScanRecord(
            kind=RecordKind.MATCHED,
            file=str(path),
            sheet="Data",
            table="filled",
            row=4,
            values={"First": 7, "Second": None, "plain": "kept"},
            source_types={
                "First": DataType.INTEGER,
                "Second": DataType.NULL,
                "plain": DataType.STRING,
            },
        ),
        ScanRecord(
            kind=RecordKind.REJECTED,
            file=str(path),
            sheet="Data",
            table="raw",
            row=4,
            values={"  Ａ    C ": 7, " D ": None, "Plain": "kept"},
            source_types={
                "  Ａ    C ": DataType.INTEGER,
                " D ": DataType.NULL,
                "Plain": DataType.STRING,
            },
            reasons=(RejectReason(code=RejectCode.REQUIRED_MISSING, column=" D "),),
        ),
        ScanRecord(
            kind=RecordKind.MATCHED,
            file=str(path),
            sheet="Data",
            table="bound",
            row=4,
            values={"right": None},
            source_types={"right": DataType.NULL},
        ),
    ]
    assert [list(record.values) for record in records] == [
        ["First", "Second", "plain"],
        ["  Ａ    C ", " D ", "Plain"],
        ["right"],
    ]
    assert stats is not None
    assert (stats.complete, stats.rows_read, stats.matched, stats.rejected) == (True, 4, 2, 1)
    assert (stats.defaults, stats.conversions, stats.diagnostics) == (0, 0, ())
    assert stats.reasons == {RejectCode.REQUIRED_MISSING: 1}
    assert stats.row_classes == {RowClass.DATA: 3}
    assert stats.tables == (
        TableExplanation(
            file=str(path),
            sheet="Data",
            table="bound",
            header_row=0,
            bindings=(("right", 1),),
            raw_headers=(),
            header=HeaderConfig(),
            defaults=(),
            types=(),
            type_rules={},
            data_start_row=4,
            data_end_row=4,
        ),
        TableExplanation(
            file=str(path),
            sheet="Data",
            table="filled",
            header_row=3,
            bindings=(("First", 0), ("Second", 1), ("plain", 2)),
            raw_headers=(("  Ａ     Ａ    C ", 0), ("  Ａ     Ａ    D ", 1), ("Plain", 2)),
            header=filled_header,
            defaults=(),
            types=(),
            type_rules={},
            data_start_row=4,
            data_end_row=4,
        ),
        TableExplanation(
            file=str(path),
            sheet="Data",
            table="raw",
            header_row=3,
            bindings=(("  Ａ    C ", 0), (" D ", 1), ("Plain", 2)),
            raw_headers=(("  Ａ    C ", 0), (" D ", 1), ("Plain", 2)),
            header=raw_header,
            defaults=(),
            types=(),
            type_rules={},
            data_start_row=4,
            data_end_row=4,
        ),
    )
