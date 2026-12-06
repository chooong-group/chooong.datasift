"""Hostile-prefix limits and streaming behavior at the public API boundary."""

import struct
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


@pytest.mark.parametrize("extension_bytes", [0, 32 * 1024 * 1024])
def test_zip64_footer_is_bounded_before_library_allocation(
    tmp_path: Path,
    extension_bytes: int,
) -> None:
    path = tmp_path / "zip64.xlsx"
    write_book(path, Sheet("Data", worksheet()))
    original = path.read_bytes()
    footer = struct.unpack("<4s4H2LH", original[-22:])
    entry_count, directory_size, directory_offset = footer[4:7]
    zip64_offset = len(original) - 22
    record_size = 44 + extension_bytes
    with path.open("wb") as output:
        output.write(original[:-22])
        output.write(
            struct.pack(
                "<4sQHHIIQQQQ",
                b"PK\x06\x06",
                record_size,
                45,
                45,
                0,
                0,
                entry_count,
                entry_count,
                directory_size,
                directory_offset,
            )
        )
        # Sparse extension: the regression must not itself allocate or write it.
        output.seek(zip64_offset + 12 + record_size)
        output.write(struct.pack("<4sIQI", b"PK\x06\x07", 0, zip64_offset, 1))
        output.write(
            struct.pack("<4s4H2LH", b"PK\x05\x06", 0, 0, 65535, 65535, 0xFFFFFFFF, 0xFFFFFFFF, 0)
        )
    if extension_bytes:
        with pytest.raises(ValueError, match="footer.*limit"):
            inspect_file(path)
    else:
        assert inspect_file(path).sheets[0].name == "Data"


@pytest.mark.parametrize("extra_entry", ["", "<si/>", "<si><t>overflow</t></si>"])
def test_shared_string_entry_limit_includes_empty_and_unused_entries(
    tmp_path: Path,
    extra_entry: str,
) -> None:
    path = tmp_path / "strings.xlsx"
    write_book(
        path,
        Sheet(
            "Data",
            worksheet(
                '<row r="1"><c r="A1" t="s"><v>1048575</v></c></row>',
            ),
        ),
    )
    with ZipFile(path) as archive:
        original = archive.read("xl/sharedStrings.xml").decode()
    document = "<sst>" + "<si/>" * 1048575 + "<si><t>last</t></si>" + extra_entry + "</sst>"
    rewrite(path, "xl/sharedStrings.xml", original, document)
    if extra_entry:
        # Inspection does not load the table; preview rejects even an unused extra entry.
        assert inspect_file(path).sheets[0].name == "Data"
        with pytest.raises(ValueError, match="1048576 entries"):
            read_preview(path, row_limit=1, column_limit=1)
    else:
        assert read_preview(path, row_limit=1, column_limit=1).rows[0].cells[0].value == "last"


def test_shared_string_text_limit_is_enforced_even_for_an_unused_string(tmp_path: Path) -> None:
    path = tmp_path / "unused-string.xlsx"
    write_book(path, Sheet("Data", worksheet('<row r="1">' + cell("A", 1, "inline") + "</row>")))
    with ZipFile(path) as archive:
        original = archive.read("xl/sharedStrings.xml").decode()
    rewrite(
        path,
        "xl/sharedStrings.xml",
        original,
        "<sst><si><t>" + "x" * (2 * 1024 * 1024 + 1) + "</t></si></sst>",
    )
    with pytest.raises(ValueError, match="2 MiB"):
        read_preview(path, row_limit=1, column_limit=1)


def test_declared_shared_string_counts_do_not_drive_allocation(tmp_path: Path) -> None:
    path = tmp_path / "declared-count.xlsx"
    write_book(path, Sheet("Data", worksheet('<row r="1">' + cell("A", 1, 0, "shared") + "</row>")))
    rewrite(
        path,
        "xl/sharedStrings.xml",
        "<sst ",
        '<sst count="18446744073709551615" uniqueCount="18446744073709551615" ',
    )
    assert read_preview(path, row_limit=1, column_limit=1).rows[0].cells[0].value == "Customer"


def test_far_preview_windows_retain_only_requested_physical_rows(tmp_path: Path) -> None:
    path = tmp_path / "far.xlsx"
    write_book(
        path,
        Sheet(
            "Data",
            worksheet(
                '<row r="1048576">' + cell("B", 1048576, "last") + "</row>",
            ),
        ),
    )
    preview = read_preview(path, start_row=1048575, start_column=2, row_limit=2, column_limit=1)
    assert [(row.number, row.cells[0].value) for row in preview.rows] == [
        (1048575, None),
        (1048576, "last"),
    ]
    assert preview.has_more_rows is False
    csv = tmp_path / "far.csv"
    with csv.open("w", encoding="utf-8") as output:
        for number in range(100000):
            output.write(f"{number},value\n")
    result = read_preview(csv, start_row=100000, row_limit=1, column_limit=2)
    assert len(result.rows) == 1
    assert [cell.value for cell in result.rows[0].cells] == ["99999", "value"]
    assert result.has_more_rows is False
