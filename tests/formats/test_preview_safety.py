"""Hostile-prefix limits and streaming behavior at the public API boundary."""

from pathlib import Path
from zipfile import ZipFile

import pytest

from chooong.datasift import CsvConfig, inspect_file, read_preview
from tests.fixtures.excel import Sheet, cell, rewrite, worksheet, write_book


@pytest.mark.parametrize("extension", ["xlsx", "csv"])
def test_limits_apply_to_skipped_cells_and_rows(tmp_path: Path, extension: str) -> None:
    path = tmp_path / f"large.{extension}"
    large = "x" * (2 * 1024 * 1024 + 1)
    if extension == "csv":
        path.write_text(large + ",a\nb,c\n")
    else:
        write_book(
            path,
            Sheet(
                "Data",
                worksheet(
                    '<row r="1">' + cell("A", 1, large) + "</row>",
                    '<row r="2">' + cell("B", 2, "b") + "</row>",
                ),
            ),
        )
    with pytest.raises(ValueError, match="2 MiB"):
        read_preview(path, start_row=2, start_column=2, row_limit=1, column_limit=1)


@pytest.mark.parametrize("extension", ["xlsx", "csv"])
def test_total_preview_text_is_bounded(tmp_path: Path, extension: str) -> None:
    path = tmp_path / f"output.{extension}"
    text = "x" * (1024 * 1024)
    if extension == "csv":
        path.write_text((text + "\n") * 9)
    else:
        write_book(
            path,
            Sheet(
                "Data",
                worksheet(
                    *(f'<row r="{row}">' + cell("A", row, text) + "</row>" for row in range(1, 10))
                ),
            ),
        )
    with pytest.raises(ValueError, match="Preview exceeds 8 MiB"):
        read_preview(path, row_limit=9, column_limit=1)


def test_xml_tokens_are_bounded_before_materializing_comments(tmp_path: Path) -> None:
    path = tmp_path / "token.xlsx"
    write_book(
        path,
        Sheet("Data", "<worksheet><!--" + "x" * (5 * 1024 * 1024) + "--><sheetData/></worksheet>"),
    )
    for function in (inspect_file, read_preview):
        with pytest.raises(ValueError, match="limit"):
            function(path)


@pytest.mark.parametrize(
    "document",
    [
        "<wrong/>",
        "<worksheet/><worksheet/>",
        '<worksheet><row r="1"><c r="A1"/></row></worksheet>',
        "<worksheet><sheetData/><sheetData/></worksheet>",
        '<worksheet><sheetData><row r="1" r="2"/></sheetData></worksheet>',
        '<!DOCTYPE worksheet [<!ENTITY x "evil">]><worksheet><sheetData/></worksheet>',
        '<worksheet><sheetData><row r="2"/><row r="1"/></sheetData></worksheet>',
        '<worksheet><sheetData><row r="1"><c r="B2"/></row></sheetData></worksheet>',
        '<worksheet><sheetData><row r="1"><c r="XFE1"/></row></sheetData></worksheet>',
        '<worksheet><sheetData><row r="1"><c r="A1"/><c r="A1"/></row></sheetData></worksheet>',
        '<worksheet><sheetData><row r="1"><c r="A1"><v>5</v></c></row>',
    ],
)
def test_manipulated_xml_is_rejected_when_consumed(tmp_path: Path, document: str) -> None:
    path = tmp_path / "invalid.xlsx"
    write_book(path, Sheet("Data", document))
    with pytest.raises(ValueError, match="XML|row|column|cell|DTD|Excel|sheetData"):
        read_preview(path, row_limit=10, column_limit=1)


def test_zip_relationships_and_duplicate_members_are_rejected(tmp_path: Path) -> None:
    path = tmp_path / "zip.xlsx"
    write_book(path, Sheet("Data", worksheet()))
    rewrite(path, "xl/_rels/workbook.xml.rels", "worksheets/part-17.xml", "../../outside.xml")
    with pytest.raises(ValueError, match="escape"):
        inspect_file(path)
    write_book(path, Sheet("Data", worksheet()))
    with ZipFile(path, "a") as archive, pytest.warns(UserWarning, match="Duplicate"):
        archive.writestr("xl/workbook.xml", "<workbook/>")
    with pytest.raises(ValueError, match="Duplicate"):
        read_preview(path)


def test_preview_stops_after_lookahead_and_inspection_does_not_read_shared_strings(
    tmp_path: Path,
) -> None:
    path = tmp_path / "prefix.xlsx"
    write_book(
        path,
        Sheet(
            "Data",
            '<worksheet><sheetData><row r="1">'
            + cell("A", 1, "first")
            + '</row><row r="2">BROKEN TAIL',
        ),
    )
    assert read_preview(path, row_limit=1, column_limit=1).has_more_rows is True
    with pytest.raises(ValueError, match="XML|row|column|cell|DTD|Excel|sheetData"):
        read_preview(path, row_limit=2, column_limit=1)
    rewrite(path, "xl/sharedStrings.xml", "<sst", "<!DOCTYPE sst><sst")
    assert inspect_file(path).sheets[0].name == "Data"
    with pytest.raises(ValueError, match="DTD"):
        read_preview(path, row_limit=1, column_limit=1)


def test_csv_width_encoding_and_revalidated_config(tmp_path: Path) -> None:
    path = tmp_path / "invalid.csv"
    path.write_text("," * 16384 + "\na\n")
    with pytest.raises(ValueError, match="16384"):
        read_preview(path, start_row=2, row_limit=1, column_limit=1)
    path.write_bytes(b"a,b\n\xff,c\n")
    with pytest.raises(ValueError, match="encoding"):
        read_preview(path)
    for function in (inspect_file, read_preview):
        with pytest.raises(ValueError, match="delimiter/quote"):
            function(path, csv=CsvConfig(delimiter='"'))
        with pytest.raises(ValueError, match="delimiter"):
            function(path, csv=CsvConfig.model_construct(delimiter=""))


@pytest.mark.parametrize("extension", ["xlsx", "csv"])
def test_record_limit_applies_to_many_small_skipped_cells(tmp_path: Path, extension: str) -> None:
    path = tmp_path / f"record.{extension}"
    field = "x" * (1024 * 1024)
    if extension == "csv":
        path.write_text(",".join([field] * 17) + "\nnext\n")
    else:
        cells = "".join(cell(chr(65 + col), 1, field) for col in range(17))
        write_book(path, Sheet("Data", worksheet('<row r="1">' + cells + "</row>")))
    with pytest.raises(ValueError, match="16 MiB"):
        read_preview(path, start_row=2, row_limit=1, column_limit=1)
