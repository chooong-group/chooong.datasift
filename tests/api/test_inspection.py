"""Public inspection and raw preview contracts using the existing real-file fixtures."""

from dataclasses import FrozenInstanceError
from decimal import Decimal
from pathlib import Path

import pytest

from chooong.datasift import (
    CellKind,
    CsvConfig,
    DimensionStatus,
    FileFormat,
    FormulaKind,
    FormulaMode,
    inspect_file,
    iter_matching_rows,
    read_preview,
)
from tests.fixtures.excel import Sheet, cell, rewrite, worksheet, write_book


def test_inspection_lists_worksheets_in_order_without_discovery_or_row_scan(tmp_path: Path) -> None:
    path = tmp_path / "metadata.XLSM"
    document = (
        '<worksheet><dimension ref="B3:F80"/><sheetData>'
        '<row r="3"><c r="B3"><v>invalid number</v></c></row></sheetData></worksheet>'
    )
    write_book(
        path,
        Sheet("Hidden", document, hidden=True),
        Sheet("Chart", "<chartsheet/>", kind="chartsheet"),
        Sheet("Empty", '<worksheet><dimension ref="A1"/><sheetData/></worksheet>'),
        Sheet("Unknown", worksheet()),
    )
    info = inspect_file(path)
    assert info.format == FileFormat.XLSM
    assert [sheet.name for sheet in info.sheets] == ["Hidden", "Empty", "Unknown"]
    declared, empty, unknown = info.sheets
    assert (declared.rows, declared.columns) == (None, None)
    assert (declared.declared_range, declared.declared_rows, declared.declared_columns) == (
        "B3:F80",
        80,
        6,
    )
    assert declared.dimension_status == DimensionStatus.DECLARED
    assert (empty.rows, empty.columns) == (0, 0)
    assert unknown.dimension_status == DimensionStatus.UNKNOWN
    with pytest.raises(ValueError, match="Invalid Excel number"):
        read_preview(path)
    with pytest.raises(FrozenInstanceError):
        info.sheets = ()


@pytest.mark.parametrize("reference", ["A0:B2", "A1:XFE1", "B2:A1", "A1:A1048577", "nonsense"])
def test_invalid_declared_dimensions_stay_explicit_and_do_not_control_preview(
    tmp_path: Path,
    reference: str,
) -> None:
    path = tmp_path / "dimension.xlsx"
    write_book(
        path,
        Sheet(
            "Data",
            f'<worksheet><dimension ref="{reference}"/>'
            '<sheetData><row r="2"><c r="B2"><v>42</v></c></row>'
            "</sheetData></worksheet>",
        ),
    )
    sheet = inspect_file(path).sheets[0]
    assert sheet.dimension_status == DimensionStatus.INVALID
    assert sheet.declared_range == reference
    assert (sheet.rows, sheet.columns, sheet.declared_rows, sheet.declared_columns) == (
        None,
        None,
        None,
        None,
    )
    assert read_preview(path, start_row=2, start_column=2, row_limit=1, column_limit=1).rows[
        0
    ].cells[0].value == Decimal(42)


def test_sparse_physical_window_preserves_positions_and_reports_unknown_extent(
    tmp_path: Path,
) -> None:
    path = tmp_path / "sparse.xlsx"
    write_book(
        path,
        Sheet(
            "Data",
            worksheet(
                '<row r="3">' + cell("B", 3, " Label ") + cell("D", 3, True) + "</row>",
                '<row r="6">' + cell("A", 6, "later") + "</row>",
            ),
        ),
    )
    preview = read_preview(path, row_limit=4, column_limit=4)
    assert [row.number for row in preview.rows] == [1, 2, 3, 4]
    assert [[cell.value for cell in row.cells] for row in preview.rows] == [
        [None] * 4,
        [None] * 4,
        [None, " Label ", None, True],
        [None] * 4,
    ]
    assert preview.rows[2].cells[3].kind == CellKind.BOOLEAN
    assert preview.has_more_rows is True
    assert preview.has_more_columns is None
    tail = read_preview(path, start_row=5, start_column=2, column_limit=2)
    assert [row.number for row in tail.rows] == [5, 6]
    assert tail.has_more_rows is False
    assert tail.has_more_columns is True  # D3 is outside this window's columns.
    assert read_preview(path, start_row=7).rows == ()


def test_raw_types_precision_date_serials_and_formula_modes(tmp_path: Path) -> None:
    path = tmp_path / "values.xlsx"
    write_book(
        path,
        Sheet(
            "Data",
            worksheet(
                '<row r="1">'
                '<c r="A1"><v>123456789012345678901234567890.1234567890123456789</v></c>'
                '<c r="B1" s="7"><v>45678.125</v></c>'
                '<c r="C1" t="d"><v>2026-12-06T12:34:56.123456789</v></c>'
                '<c r="D1" t="e"><v>#DIV/0!</v></c>'
                '<c r="E1"><f>SUM(A1:B1)&amp;"x"</f><v>12.50</v></c>'
                '<c r="F1"><f t="shared" si="3"/></c>'
                '<c r="G1" t="inlineStr"><is><t></t></is></c>'
                "</row>",
            ),
        ),
    )
    rewrite(path, "xl/workbook.xml", "<sheets>", '<workbookPr date1904="true"/><sheets>')
    preview = read_preview(path, formulas=FormulaMode.BOTH, column_limit=7)
    values = preview.rows[0].cells
    assert preview.date1904 is True
    assert values[0].value == Decimal("123456789012345678901234567890.1234567890123456789")
    assert values[1].value == Decimal("45678.125")
    assert values[1].style_index == 7
    assert values[2].kind == CellKind.DATE
    assert values[2].value == "2026-12-06T12:34:56.123456789"
    assert (values[3].kind, values[3].value) == (CellKind.ERROR, "#DIV/0!")
    assert values[4].value == Decimal("12.50")
    assert values[4].formula.text == 'SUM(A1:B1)&"x"'
    assert values[5].value is None
    assert values[5].formula.kind == FormulaKind.SHARED
    assert values[5].formula.shared_index == 3
    assert values[5].formula.text is None
    assert (values[6].kind, values[6].value) == (CellKind.TEXT, "")
    cached = read_preview(path, column_limit=7).rows[0].cells[4]
    assert cached.value == Decimal("12.50")
    assert cached.formula.text is None
    text = read_preview(path, formulas=FormulaMode.TEXT, column_limit=7).rows[0].cells
    assert text[0].value == values[0].value
    assert text[4].value is None
    assert text[4].formula.text == values[4].formula.text


def test_shared_strings_rich_text_and_empty_worksheet(tmp_path: Path) -> None:
    path = tmp_path / "shared.xlsx"
    write_book(
        path,
        Sheet("Empty", "<worksheet/>"),
        Sheet(
            "Strings",
            worksheet(
                '<row r="2">' + cell("C", 2, 0, "shared") + "</row>",
            ),
        ),
    )
    assert read_preview(path).rows == ()
    preview = read_preview(path, sheet="Strings", column_limit=3)
    assert preview.rows[1].cells[2].value == "Customer"
    assert preview.has_more_rows is False
    assert preview.has_more_columns is False
    with pytest.raises(ValueError, match="does not exist"):
        read_preview(path, sheet="Missing")


def test_csv_logical_records_exact_text_and_configuration(tmp_path: Path) -> None:
    path = tmp_path / "input.csv"
    path.write_bytes(' A ;B;C\r\n"line1\nline2";"a;b";001.2300\r\n;;\r\nlast\r\n'.encode("utf-16"))
    config = CsvConfig(encoding="utf-16le", delimiter=";", header=False)
    info = inspect_file(path, csv=config)
    assert info.format == FileFormat.CSV
    assert info.sheets[0].name == "csv"
    assert (info.sheets[0].rows, info.sheets[0].columns) == (None, None)
    preview = read_preview(
        path, csv=config, start_row=2, start_column=2, row_limit=2, column_limit=3
    )
    assert [row.number for row in preview.rows] == [2, 3]
    assert [[cell.value for cell in row.cells] for row in preview.rows] == [
        ["a;b", "001.2300", None],
        ["", "", None],
    ]
    assert preview.has_more_rows is True
    assert preview.has_more_columns is None
    assert preview.date1904 is None
    complete = read_preview(path, csv=config, sheet="csv", column_limit=3)
    assert complete.rows[0].cells[0].value == " A "
    assert complete.rows[1].cells[0].value == "line1\nline2"
    assert complete.has_more_rows is False
    assert complete.has_more_columns is False
    with pytest.raises(ValueError, match="CSV worksheet"):
        read_preview(path, sheet="Sheet1")


@pytest.mark.parametrize("content", ["", "\n\r\n", '""'])
def test_empty_csv_and_explicit_empty_field(tmp_path: Path, content: str) -> None:
    path = tmp_path / "empty.csv"
    path.write_text(content)
    preview = read_preview(path, row_limit=1, column_limit=1)
    assert preview.has_more_rows is False
    assert len(preview.rows) == (1 if content == '""' else 0)
    if preview.rows:
        assert preview.rows[0].cells[0].value == ""


@pytest.mark.parametrize(
    ("start_row", "row_limit", "start_column", "column_limit"),
    [
        (0, 1, 1, 1),
        (1, 0, 1, 1),
        (-1, 1, 1, 1),
        (1, 1, 0, 1),
        (1, 1, 1, 0),
        (1, 1, 16384, 2),
        (1, 1000, 1, 101),
        (2**32, 1, 1, 1),
        (2**32 - 1, 2, 1, 1),
        (True, 1, 1, 1),
        (1.5, 1, 1, 1),
    ],
)
def test_invalid_windows_fail_before_file_io(
    tmp_path: Path,
    start_row: int,
    row_limit: int,
    start_column: int,
    column_limit: int,
) -> None:
    with pytest.raises(ValueError, match="window|request|integers"):
        read_preview(
            tmp_path / "missing.csv",
            start_row=start_row,
            row_limit=row_limit,
            start_column=start_column,
            column_limit=column_limit,
        )


def test_empty_sheet_name_excel_bounds_missing_files_and_unsupported_formats(
    tmp_path: Path,
) -> None:
    with pytest.raises(ValueError, match="sheet"):
        read_preview(tmp_path / "data.xlsx", sheet="")
    with pytest.raises(ValueError, match="row 1048576"):
        read_preview(tmp_path / "data.xlsx", start_row=1048576, row_limit=2, column_limit=1)
    for function in (inspect_file, read_preview):
        with pytest.raises(ValueError, match="format"):
            function(tmp_path / "input.xls")
        with pytest.raises(ValueError, match="Cannot"):
            function(tmp_path / "missing.csv")


def test_maximum_csv_coordinate_does_not_overflow_and_empty_cells_stay_compatible(
    tmp_path: Path,
) -> None:
    csv_path = tmp_path / "empty.csv"
    csv_path.write_text("")
    assert read_preview(csv_path, start_row=2**32 - 1, row_limit=1, column_limit=1).rows == ()
    path = tmp_path / "empty.xlsx"
    write_book(path, Sheet("Data", worksheet('<row r="2"><c r="A2" t="inlineStr"/></row>')))
    preview = read_preview(path, start_row=2, row_limit=1, column_limit=1)
    assert (preview.rows[0].cells[0].kind, preview.rows[0].cells[0].value) == (CellKind.EMPTY, None)
    mask = {
        "sheet": "Data",
        "source": {
            "columns": [{"name": "Value", "column": "A"}],
            "data_start_row": 2,
        },
    }
    assert [dict(row) for row in iter_matching_rows(path, mask)] == [{"Value": None}]


def test_missing_formula_cache_is_distinct_from_cached_empty_text(tmp_path: Path) -> None:
    path = tmp_path / "caches.xlsx"
    write_book(
        path,
        Sheet(
            "Data",
            worksheet(
                '<row r="1"><c r="A1" t="str"><f>"text"</f></c>'
                '<c r="B1" t="str"><f>""</f><v/></c>'
                '<c r="C1" t="str"><f>"text"</f><v>text</v></c>'
                '<c r="D1" t="e"><f>1/0</f></c></row>',
            ),
        ),
    )
    preview = read_preview(path, formulas=FormulaMode.BOTH, row_limit=1, column_limit=4)
    cells = preview.rows[0].cells
    assert [cell.value for cell in cells] == [None, "", "text", None]
    assert [cell.kind for cell in cells] == [
        CellKind.EMPTY,
        CellKind.TEXT,
        CellKind.TEXT,
        CellKind.EMPTY,
    ]
    assert [cell.formula.text for cell in cells] == ['"text"', '""', '"text"', "1/0"]


@pytest.mark.parametrize("cache", ["not-a-number", "NaN", "1e10000"])
def test_text_only_formulas_do_not_decode_invalid_numeric_caches(
    tmp_path: Path,
    cache: str,
) -> None:
    path = tmp_path / "invalid-cache.xlsx"
    write_book(
        path,
        Sheet(
            "Data",
            worksheet(
                f'<row r="1"><c r="A1"><f>1+2</f><v>{cache}</v></c></row>',
            ),
        ),
    )
    cell = (
        read_preview(path, formulas=FormulaMode.TEXT, row_limit=1, column_limit=1).rows[0].cells[0]
    )
    assert (cell.kind, cell.value, cell.formula.text) == (CellKind.NUMBER, None, "1+2")
    for mode in (FormulaMode.CACHED, FormulaMode.BOTH):
        with pytest.raises(ValueError, match="Invalid Excel number|Nonfinite Excel number"):
            read_preview(path, formulas=mode, row_limit=1, column_limit=1)
    # Text mode only suppresses caches on formula cells.
    rewrite(path, "xl/worksheets/part-17.xml", "<f>1+2</f>", "")
    with pytest.raises(ValueError, match="Invalid Excel number|Nonfinite Excel number"):
        read_preview(path, formulas=FormulaMode.TEXT, row_limit=1, column_limit=1)


def test_text_only_formula_kinds_describe_stored_caches_without_validation(tmp_path: Path) -> None:
    path = tmp_path / "kinds.xlsx"
    write_book(
        path,
        Sheet(
            "Data",
            worksheet(
                '<row r="1"><c r="A1" t="b"><f>TRUE()</f><v>not-bool</v></c>'
                '<c r="B1" t="str"><f>""</f><v/></c>'
                '<c r="C1" t="s"><f>"a"</f><v>999999</v></c>'
                '<c r="D1" t="e"><f>1/0</f><v>#DIV/0!</v></c>'
                '<c r="E1" t="d"><f>NOW()</f><v>2026-12-06</v></c>'
                '<c r="F1"><f>1</f><v/></c>'
                '<c r="G1" t="str"><f>"missing"</f></c></row>',
            ),
        ),
    )
    cells = read_preview(path, formulas=FormulaMode.TEXT, column_limit=7).rows[0].cells
    assert [cell.kind for cell in cells] == [
        CellKind.BOOLEAN,
        CellKind.TEXT,
        CellKind.TEXT,
        CellKind.ERROR,
        CellKind.DATE,
        CellKind.EMPTY,
        CellKind.EMPTY,
    ]
    assert all(cell.value is None and cell.formula is not None for cell in cells)


def test_text_only_formula_mode_still_enforces_cache_text_limits(tmp_path: Path) -> None:
    path = tmp_path / "oversized-cache.xlsx"
    write_book(
        path,
        Sheet(
            "Data",
            worksheet(
                '<row r="1"><c r="A1"><f>1</f><v>' + "9" * (2 * 1024 * 1024 + 1) + "</v></c></row>",
            ),
        ),
    )
    with pytest.raises(ValueError, match="2 MiB"):
        read_preview(path, formulas=FormulaMode.TEXT, row_limit=1, column_limit=1)
