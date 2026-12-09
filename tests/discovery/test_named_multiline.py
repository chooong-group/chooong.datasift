"""Public named discovery across the initial multiline header window."""

from __future__ import annotations

import csv
from pathlib import Path

import pytest

from chooong.datasift import FilterMask, RecordKind, scan_batches
from tests.fixtures.excel import Sheet, worksheet_rows, write_book
from tests.fixtures.results import partial_scan


def write_input(path: Path, rows: list[tuple[str | int | None, ...]]) -> None:
    if path.suffix == ".csv":
        with path.open("w", encoding="utf-8", newline="") as stream:
            csv.writer(stream).writerows(rows)
    else:
        write_book(path, Sheet("Data", worksheet_rows(rows)))


@pytest.mark.parametrize("extension", ["csv", "xlsx"])
@pytest.mark.parametrize("batch_size", [1, 1024])
@pytest.mark.parametrize("variant", ["aliases", "plain", "unicode_chain", "indexed"])
def test_initial_multiline_named_schema(
    tmp_path: Path, extension: str, batch_size: int, variant: str
) -> None:
    path = tmp_path / f"joined.{extension}"
    first, second = ("Account", "Revenue"), ("ID", "EUR")
    raw, names = ("Account ID", "Revenue EUR"), ("id", "amount")
    options: dict[str, object] = {"aliases": dict(zip(raw, names, strict=True))}
    if variant == "plain":
        names = raw
        options = {}
    elif variant == "unicode_chain":
        first, second = ("  Ａ   ", " Revenue "), ("  B  ", " EUR ")
        raw = ("  Ａ      B  ", " Revenue   EUR ")
        names = ("X", "amount")
        options = {
            "unicode": "NFKC",
            "trim": True,
            "lowercase": True,
            "collapse_whitespace": True,
            "aliases": {"a b": "X", "x": "Y", "A": "unused", "revenue eur": "amount"},
        }
    elif variant == "indexed":
        first, second = ("Account", "Account"), ("ID", "ID")
        raw, names = ("Account ID", "Account ID"), ("id_1", "id_2")
        options = {"aliases": {"Account ID": "id", "id": "wrong"}}
    # Start with a failed two-row window and keep the physical column offset.
    write_input(
        path, [("Preamble",), (None, *first), (None, *second), (None, "a", 1), (None, "b", 2)]
    )
    mask = FilterMask.model_validate(
        {"sheet": None, "header": {"rows": 2, "anchors": names, **options}}
    )
    with scan_batches(path, mask, batch_size=batch_size) as scan:
        records = [record for batch in scan for record in batch]
        stats = scan.statistics
    assert [(r.kind, r.row, list(r.values.items())) for r in records] == [
        (
            RecordKind.MATCHED,
            row,
            [(names[0], data), (names[1], str(n) if extension == "csv" else n)],
        )
        for row, data, n in [(4, "a", 1), (5, "b", 2)]
    ]
    assert stats is not None
    assert (stats.complete, stats.rows_read, stats.matched, stats.rejected) == (True, 5, 2, 0)
    assert stats.diagnostics == ()
    (table,) = stats.tables
    assert (table.header_row, table.data_start_row, table.data_end_row) == (3, 4, 5)
    assert table.bindings == tuple(zip(names, (1, 2), strict=True))
    assert table.raw_headers == tuple(zip(raw, (1, 2), strict=True))


@pytest.mark.parametrize("extension", ["csv", "xlsx"])
@pytest.mark.parametrize("batch_size", [1, 1024])
def test_multiline_alias_collision_isolated_from_neighbor(
    tmp_path: Path, extension: str, batch_size: int
) -> None:
    path = tmp_path / f"collision.{extension}"
    write_input(
        path,
        [
            ("Account", "Customer", "Revenue", None, "Account", "Revenue"),
            ("ID", "Key", "EUR", None, "ID", "EUR"),
            ("a", "b", 1, None, "c", 2),
        ],
    )
    records, stats = partial_scan(
        path,
        {
            "sheet": None,
            "header": {
                "rows": 2,
                "anchors": ["id", "amount"],
                "aliases": {"Account ID": "id", "Customer Key": "id", "Revenue EUR": "amount"},
            },
        },
        batch_size,
    )
    assert [(r.kind, r.row, r.values) for r in records] == [
        (RecordKind.REJECTED, 3, {"A": "a", "B": "b", "C": "1" if extension == "csv" else 1}),
        (RecordKind.MATCHED, 3, {"id": "c", "amount": "2" if extension == "csv" else 2}),
    ]
    assert (stats.complete, stats.rows_read, stats.matched, stats.rejected) == (False, 3, 1, 1)
    assert [d.code for d in stats.diagnostics] == ["SCHEMA_MISMATCH"]
    (table,) = stats.tables
    assert table.bindings == (("id", 4), ("amount", 5))
    assert table.raw_headers == (("Account ID", 4), ("Revenue EUR", 5))


@pytest.mark.parametrize("batch_size", [1, 1024])
def test_initial_multiline_and_later_xlsx_candidate_resolve_aliases_once(
    tmp_path: Path, batch_size: int
) -> None:
    path = tmp_path / "later.xlsx"
    write_input(
        path,
        [
            ("A", "Revenue"),
            ("B", "EUR"),
            ("first", 1),
            ("second", 2, None, "A B", "Revenue EUR", "Note"),
            (None, None, None, "third", 3, "kept"),
        ],
    )
    mask = {
        "sheet": None,
        "header": {
            "rows": 2,
            "anchors": ["X", "amount"],
            "aliases": {"A B": "X", "X": "Y", "Revenue EUR": "amount"},
        },
    }
    with scan_batches(path, mask, batch_size=batch_size) as scan:
        records = [record for batch in scan for record in batch]
        stats = scan.statistics
    assert [(r.kind, r.row, list(r.values.items())) for r in records] == [
        (RecordKind.MATCHED, 3, [("X", "first"), ("amount", 1)]),
        (RecordKind.MATCHED, 4, [("X", "second"), ("amount", 2)]),
        (RecordKind.MATCHED, 5, [("X", "third"), ("amount", 3), ("Note", "kept")]),
    ]
    assert stats is not None
    assert (stats.complete, stats.rows_read, stats.matched, stats.rejected) == (True, 5, 3, 0)
    assert stats.diagnostics == ()
    first, later = stats.tables
    assert (first.header_row, later.header_row) == (2, 4)
    assert first.bindings == (("X", 0), ("amount", 1))
    assert first.raw_headers == (("A B", 0), ("Revenue EUR", 1))
    assert later.bindings == (("X", 3), ("amount", 4), ("Note", 5))
    assert later.raw_headers == (("A B", 3), ("Revenue EUR", 4), ("Note", 5))
