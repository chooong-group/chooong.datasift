"""Public contract checks using real synthetic files."""

from __future__ import annotations

from pathlib import Path

import pytest

from chooong.datasift import (
    ColumnBinding,
    FilterMask,
    RowClass,
    RowPolicy,
    TableSource,
    iter_matching_rows,
    read_preview,
)
from tests.fixtures.csv import CSV_COMPATIBILITY_CASES, CsvCase


def test_encoding_bom_quotes_newlines_and_invalid_encoding(tmp_path: Path) -> None:
    path = tmp_path / "utf16.csv"
    path.write_bytes('A;B\n"Café\nNorth";"a; b"\n'.encode("utf-16"))
    mask = {
        "sheet": None,
        "header": {"anchors": ["A", "B"]},
        "csv": {"encoding": "utf-16le", "delimiter": ";"},
    }
    rows = list(iter_matching_rows(path, mask))
    assert dict(rows[0]) == {"A": "Café\nNorth", "B": "a; b"}
    path.write_bytes(b"A,B\n\xff,1\n")
    with pytest.raises((ValueError, RuntimeError)):
        list(iter_matching_rows(path, {"sheet": None}))


@pytest.mark.parametrize("case", CSV_COMPATIBILITY_CASES, ids=lambda case: case.name)
def test_legacy_csv_contract_for_raw_preview_and_existing_reader(
    tmp_path: Path, case: CsvCase
) -> None:
    path = tmp_path / "compatibility.csv"
    path.write_bytes(case.content)
    width = max((len(row) for row in case.rows or ()), default=1)
    mask = FilterMask(
        sheet=None,
        csv=case.csv,
        source=TableSource(
            data_start_row=1,
            columns=tuple(
                ColumnBinding(name=f"c{index}", column=chr(64 + index))
                for index in range(1, width + 1)
            ),
        ),
        row_policy=RowPolicy(include=(RowClass.DATA, RowClass.EMPTY)),
    )
    if case.rows is None:
        with pytest.raises(ValueError, match="encoding"):
            read_preview(path, csv=case.csv)
        with pytest.raises((ValueError, RuntimeError), match="encoding"):
            list(iter_matching_rows(path, mask))
        return
    preview = read_preview(path, csv=case.csv, row_limit=20, column_limit=width)
    assert [row.number for row in preview.rows] == list(range(1, len(case.rows) + 1))
    assert [[cell.value for cell in row.cells] for row in preview.rows] == [
        list(row) + [None] * (width - len(row)) for row in case.rows
    ]
    assert preview.has_more_rows is False
    assert preview.has_more_columns is False
    assert [dict(row) for row in iter_matching_rows(path, mask)] == [
        {
            f"c{index}": (row[index - 1] or None) if index <= len(row) else None
            for index in range(1, width + 1)
        }
        for row in case.rows
    ]
