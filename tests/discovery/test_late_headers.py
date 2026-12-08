"""Later named XLSX headers retain full schemas without decoding unbound data."""

from __future__ import annotations

import csv
from dataclasses import dataclass
from enum import StrEnum
from pathlib import Path
from xml.etree import ElementTree
from xml.sax.saxutils import escape
from zipfile import ZIP_DEFLATED, ZipFile

import pytest

from chooong.datasift import (
    AllOf,
    DataType,
    EmptyCondition,
    FilterMask,
    HeaderConfig,
    NumericCondition,
    Operator,
    RecordKind,
    RejectCode,
    RejectReason,
    RowClass,
    RowPolicy,
    ScanRecord,
    TableExplanation,
    TypeRule,
    iter_matching_batches,
    scan_batches,
)
from tests.fixtures.excel import Sheet, cell, rewrite, worksheet, worksheet_rows, write_book

type InputCell = str | int | float | bool | None
LABELS = ("Tag", "ID", "Amount", "Note")


class Storage(StrEnum):
    CSV = "csv"
    INLINE = "inline"
    SHARED = "shared"


class Layout(StrEnum):
    RIGHT = "right"
    LEFT = "left"
    NEIGHBOR = "neighbor"


class Projection(StrEnum):
    ALL = "all"
    STAR = "star"
    SELECT = "select"
    RULES = "rules"
    PREDICATE = "predicate"


@dataclass(frozen=True, slots=True)
class ExpectedRow:
    row: int
    table: str
    tag: str
    identifier: str
    amount: int
    note: str


def _shared_headers(path: Path) -> None:
    with ZipFile(path) as book:
        parts = {name: book.read(name) for name in book.namelist()}
    document = ElementTree.fromstring(parts["xl/worksheets/part-17.xml"])
    strings: list[str] = []
    for element in document.findall("{*}sheetData/{*}row/{*}c"):
        if element.get("t") != "inlineStr":
            continue
        inline = element.find("{*}is")
        assert inline is not None
        text = "".join(inline.itertext())
        element.remove(inline)
        element.set("t", "s")
        ElementTree.SubElement(element, "v").text = str(len(strings))
        strings.append(text)
    parts["xl/worksheets/part-17.xml"] = ElementTree.tostring(document)
    parts["xl/sharedStrings.xml"] = (
        "<sst>" + "".join(f"<si><t>{escape(s)}</t></si>" for s in strings) + "</sst>"
    ).encode()
    with ZipFile(path, "w", compression=ZIP_DEFLATED) as book:
        for name, content in parts.items():
            book.writestr(name, content)


def _input(tmp_path: Path, storage: Storage, layout: Layout) -> Path:
    first = 5 if layout == Layout.LEFT else 0
    later = 0 if layout == Layout.LEFT else 5
    header: tuple[InputCell, ...] = (None,) * first + LABELS
    data: tuple[InputCell, ...] = (None,) * first + ("old", "a", 1, "first")
    rows: list[tuple[InputCell, ...]] = [header, data]
    if layout == Layout.NEIGHBOR:
        rows.extend(
            [
                ("left2", "c", 3, "third", None, *LABELS),
                ("left3", "d", 4, "fourth", None, "new", "b", 2, "second"),
            ]
        )
    else:
        rows.extend([(None,) * 9, (None,) * later + LABELS])
        rows.append((None,) * later + ("new", "b", 2, "second"))
    path = tmp_path / ("layout.csv" if storage == Storage.CSV else "layout.xlsx")
    if storage == Storage.CSV:
        with path.open("w", encoding="utf-8", newline="") as output:
            csv.writer(output).writerows(rows)
    else:
        write_book(path, Sheet("Data", worksheet_rows(rows)))
        if storage == Storage.SHARED:
            _shared_headers(path)
    return path


def _mask(projection: Projection) -> FilterMask:
    header = HeaderConfig(anchors=("ID", "Amount"))
    match projection:
        case Projection.STAR:
            return FilterMask(sheet=None, header=header, select=("*",))
        case Projection.SELECT:
            return FilterMask(sheet=None, header=header, select=("Note", "Tag"))
        case Projection.RULES:
            return FilterMask(
                sheet=None,
                header=header,
                select=("*",),
                required=("Tag", "Note"),
                types={"Amount": TypeRule(type=DataType.INTEGER, convert=True)},
                where=NumericCondition(column="Amount", op=Operator.GT, value=0),
            )
        case Projection.PREDICATE:
            return FilterMask(
                sheet=None,
                select=("*",),
                where=AllOf(
                    conditions=(
                        EmptyCondition(column="ID", op=Operator.NOT_EMPTY),
                        EmptyCondition(column="Amount", op=Operator.NOT_EMPTY),
                    )
                ),
            )
        case Projection.ALL:
            return FilterMask(sheet=None, header=header)


def _expected_rows(layout: Layout) -> tuple[ExpectedRow, ...]:
    first = ExpectedRow(2, "table-1-1", "old", "a", 1, "first")
    if layout == Layout.NEIGHBOR:
        return (
            first,
            ExpectedRow(3, "table-1-1", "left2", "c", 3, "third"),
            ExpectedRow(4, "table-1-1", "left3", "d", 4, "fourth"),
            ExpectedRow(4, "table-3-1", "new", "b", 2, "second"),
        )
    return (first, ExpectedRow(5, "table-4-1", "new", "b", 2, "second"))


def _record(path: Path, storage: Storage, projection: Projection, row: ExpectedRow) -> ScanRecord:
    amount = (
        str(row.amount) if storage == Storage.CSV and projection != Projection.RULES else row.amount
    )
    return ScanRecord(
        kind=RecordKind.MATCHED,
        file=str(path),
        sheet="csv" if storage == Storage.CSV else "Data",
        table=row.table,
        row=row.row,
        values=(
            {"Note": row.note, "Tag": row.tag}
            if projection == Projection.SELECT
            else {"Tag": row.tag, "ID": row.identifier, "Amount": amount, "Note": row.note}
        ),
        source_types={
            "Tag": DataType.STRING,
            "ID": DataType.STRING,
            "Amount": DataType.STRING if storage == Storage.CSV else DataType.INTEGER,
            "Note": DataType.STRING,
        },
    )


def _explanations(
    path: Path, storage: Storage, layout: Layout, mask: FilterMask
) -> tuple[TableExplanation, ...]:
    first = 5 if layout == Layout.LEFT else 0
    later = 0 if layout == Layout.LEFT else 5
    last = 4 if layout == Layout.NEIGHBOR else 5
    header = 3 if layout == Layout.NEIGHBOR else 4
    return tuple(
        TableExplanation(
            file=str(path),
            sheet="csv" if storage == Storage.CSV else "Data",
            table=f"table-{number}-1",
            header_row=number,
            bindings=tuple((name, offset + i) for i, name in enumerate(LABELS)),
            raw_headers=tuple((name, offset + i) for i, name in enumerate(LABELS)),
            defaults=(),
            types=tuple(mask.types),
            type_rules=mask.types,
            header=mask.header,
            data_start_row=number + 1,
            data_end_row=last,
        )
        for number, offset in ((1, first), (header, later))
    )


@pytest.mark.parametrize("storage", list(Storage))
@pytest.mark.parametrize("layout", list(Layout))
@pytest.mark.parametrize("projection", list(Projection))
@pytest.mark.parametrize("batch_size", [1, 1024])
def test_later_headers_preserve_complete_records_and_schemas(
    tmp_path: Path, storage: Storage, layout: Layout, projection: Projection, batch_size: int
) -> None:
    path = _input(tmp_path, storage, layout)
    original = path.read_bytes()
    mask = _mask(projection)
    expected = [_record(path, storage, projection, row) for row in _expected_rows(layout)]
    with scan_batches(path, mask, batch_size=batch_size) as scan:
        records = [record for batch in scan for record in batch]
        statistics = scan.statistics
    assert statistics is not None
    assert statistics.complete
    assert statistics.diagnostics == ()
    assert (statistics.matched, statistics.rejected) == (len(expected), 0)
    assert records == expected
    assert statistics.tables == _explanations(path, storage, layout, mask)
    with iter_matching_batches(path, mask, batch_size=batch_size) as scan:
        assert [dict(row) for batch in scan for row in batch] == [r.values for r in expected]
        assert scan.statistics is not None
        assert scan.statistics.complete
        assert scan.statistics.diagnostics == ()
        assert scan.statistics.tables == statistics.tables
    assert path.read_bytes() == original


@pytest.mark.parametrize("storage", [Storage.INLINE, Storage.SHARED])
@pytest.mark.parametrize("batch_size", [1, 1024])
def test_included_late_header_has_original_labels(
    tmp_path: Path, storage: Storage, batch_size: int
) -> None:
    path = _input(tmp_path, storage, Layout.RIGHT)
    mask = _mask(Projection.ALL).model_copy(
        update={"row_policy": RowPolicy(include=(RowClass.HEADER, RowClass.DATA))}
    )
    with scan_batches(path, mask, batch_size=batch_size) as scan:
        records = [r for batch in scan for r in batch]
        statistics = scan.statistics
    assert [r.values for r in records] == [
        dict(zip(LABELS, LABELS, strict=True)),
        {"Tag": "old", "ID": "a", "Amount": 1, "Note": "first"},
        dict(zip(LABELS, LABELS, strict=True)),
        {"Tag": "new", "ID": "b", "Amount": 2, "Note": "second"},
    ]
    assert statistics is not None
    assert statistics.complete
    assert statistics.diagnostics == ()
    assert statistics.tables == _explanations(path, storage, Layout.RIGHT, mask)


@pytest.mark.parametrize("storage", [Storage.INLINE, Storage.SHARED])
@pytest.mark.parametrize("batch_size", [1, 1024])
def test_corrupt_unbound_shared_index_beside_complete_late_header_is_ignored(
    tmp_path: Path, storage: Storage, batch_size: int
) -> None:
    path = _input(tmp_path, storage, Layout.RIGHT)
    # Unknown references remain outside the schema even on a genuine header row.
    # ElementTree adds a namespace prefix in the shared-string variant.
    with ZipFile(path) as book:
        document = book.read("xl/worksheets/part-17.xml").decode()
    root = ElementTree.fromstring(document)
    for row in root.findall("{*}sheetData/{*}row"):
        number = row.get("r")
        if number in {"4", "5"}:
            broken = ElementTree.SubElement(row, "c", {"r": f"J{number}", "t": "s"})
            ElementTree.SubElement(broken, "v").text = "999999"
    rewrite(path, "xl/worksheets/part-17.xml", document, ElementTree.tostring(root).decode())
    mask = _mask(Projection.ALL)
    with scan_batches(path, mask, batch_size=batch_size) as scan:
        records = [r for batch in scan for r in batch]
        statistics = scan.statistics
    assert records == [
        _record(path, storage, Projection.ALL, row) for row in _expected_rows(Layout.RIGHT)
    ]
    assert statistics is not None
    assert statistics.complete
    assert statistics.diagnostics == ()
    assert statistics.tables == _explanations(path, storage, Layout.RIGHT, mask)


@pytest.mark.parametrize("storage", list(Storage))
@pytest.mark.parametrize("batch_size", [1, 1024])
def test_late_nonanchor_validation_preserves_reject_originals(
    tmp_path: Path, storage: Storage, batch_size: int
) -> None:
    path = _input(tmp_path, storage, Layout.RIGHT)
    rows: list[tuple[InputCell, ...]] = [
        LABELS,
        ("1", "a", 1, "first"),
        (None,) * 9,
        (None,) * 5 + LABELS,
        (None,) * 5 + ("2", "b", 2, "second"),
        (None,) * 5 + ("bad", "c", 3, None),
    ]
    if storage == Storage.CSV:
        with path.open("w", encoding="utf-8", newline="") as output:
            csv.writer(output).writerows(rows)
    else:
        write_book(path, Sheet("Data", worksheet_rows(rows)))
        if storage == Storage.SHARED:
            _shared_headers(path)
    mask = FilterMask(
        sheet=None,
        header=HeaderConfig(anchors=("ID", "Amount")),
        select=("*",),
        required=("Note",),
        types={"Tag": TypeRule(type=DataType.INTEGER, convert=True)},
        where=NumericCondition(column="Tag", op=Operator.GT, value=0),
    )
    expected: list[ScanRecord] = []
    for row, table, tag, identifier, amount, note in (
        (2, "table-1-1", 1, "a", 1, "first"),
        (5, "table-4-1", 2, "b", 2, "second"),
    ):
        expected.append(
            ScanRecord(
                kind=RecordKind.MATCHED,
                file=str(path),
                sheet="csv" if storage == Storage.CSV else "Data",
                table=table,
                row=row,
                values={
                    "Tag": tag,
                    "ID": identifier,
                    "Amount": str(amount) if storage == Storage.CSV else amount,
                    "Note": note,
                },
                source_types={
                    "Tag": DataType.STRING,
                    "ID": DataType.STRING,
                    "Amount": DataType.STRING if storage == Storage.CSV else DataType.INTEGER,
                    "Note": DataType.STRING,
                },
            )
        )
    expected.append(
        ScanRecord(
            kind=RecordKind.REJECTED,
            file=str(path),
            sheet="csv" if storage == Storage.CSV else "Data",
            table="table-4-1",
            row=6,
            values={
                "Tag": "bad",
                "ID": "c",
                "Amount": "3" if storage == Storage.CSV else 3,
                "Note": None,
            },
            source_types={
                "Tag": DataType.STRING,
                "ID": DataType.STRING,
                "Amount": DataType.STRING if storage == Storage.CSV else DataType.INTEGER,
                "Note": DataType.NULL,
            },
            reasons=(
                RejectReason(code=RejectCode.CONVERSION_FAILED, column="Tag"),
                RejectReason(code=RejectCode.REQUIRED_MISSING, column="Note"),
                RejectReason(code=RejectCode.FILTER_NOT_MATCHED),
            ),
        )
    )
    with scan_batches(path, mask, batch_size=batch_size) as scan:
        records = [r for batch in scan for r in batch]
        statistics = scan.statistics
    assert records == expected
    assert statistics is not None
    assert statistics.complete
    assert statistics.diagnostics == ()
    assert statistics.tables == tuple(
        table.model_copy(update={"data_end_row": 6})
        for table in _explanations(path, storage, Layout.RIGHT, mask)
    )
    assert (statistics.matched, statistics.rejected, statistics.conversions) == (2, 1, 2)


@pytest.mark.parametrize("batch_size", [1, 1024])
def test_unbound_corruption_and_partial_headers_stay_unselected(
    tmp_path: Path, batch_size: int
) -> None:
    path = tmp_path / "sparse.xlsx"
    write_book(
        path,
        Sheet(
            "Data",
            worksheet(
                '<row r="1">' + cell("A", 1, "ID") + cell("B", 1, "Amount") + "</row>",
                '<row r="2">'
                + cell("A", 2, "a")
                + cell("B", 2, 1)
                + '<c r="D2" t="s"><v>999999</v></c>'
                + cell("F", 2, "unbound data")
                + cell("G", 2, "ID")
                + '<c r="H2"><v>not a number</v></c>'
                + '<c r="XFD2" t="s"><v>invalid index</v></c></row>',
                '<row r="3">'
                + cell("A", 3, "b")
                + cell("B", 3, 2)
                + '<c r="XFD3" t="b"><v>not a boolean</v></c></row>',
            ),
        ),
    )
    mask = FilterMask(sheet=None, header=HeaderConfig(anchors=("ID", "Amount")), select=("*",))
    with scan_batches(path, mask, batch_size=batch_size) as scan:
        records = [r for batch in scan for r in batch]
        statistics = scan.statistics
    assert [r.values for r in records] == [{"ID": "a", "Amount": 1}, {"ID": "b", "Amount": 2}]
    assert [r.row for r in records] == [2, 3]
    assert statistics is not None
    assert statistics.complete
    assert statistics.diagnostics == ()
    assert [t.bindings for t in statistics.tables] == [(("ID", 0), ("Amount", 1))]
    assert [t.raw_headers for t in statistics.tables] == [(("ID", 0), ("Amount", 1))]


@pytest.mark.parametrize("limit", ["cell", "row"])
def test_unbound_header_candidates_keep_parser_limits(tmp_path: Path, limit: str) -> None:
    path = _input(tmp_path, Storage.INLINE, Layout.RIGHT)
    oversized = (
        cell("D", 2, "x" * (2 * 1024 * 1024 + 1))
        if limit == "cell"
        else "".join(cell(chr(68 + col), 2, "x" * (1024 * 1024)) for col in range(17))
    )
    # Keep the first bound table small; oversized cells are all outside its schema.
    write_book(
        path,
        Sheet(
            "Data",
            worksheet(
                '<row r="1">' + cell("A", 1, "ID") + cell("B", 1, "Amount") + "</row>",
                '<row r="2">' + cell("A", 2, "a") + cell("B", 2, 1) + oversized + "</row>",
            ),
        ),
    )
    with (
        pytest.raises((ValueError, RuntimeError), match="2 MiB|16 MiB"),
        iter_matching_batches(path, _mask(Projection.ALL)) as scan,
    ):
        list(scan)
