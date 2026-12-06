# File inspection and raw preview

`inspect_file` lists worksheets; `read_preview` reads a bounded physical window.
Both parse files in Rust without table discovery, masks, header normalization,
validation rules, filtering or projection. They accept one local `str | Path`,
not globs or multiple inputs. Supported suffixes are XLSX, XLSM and CSV,
case-insensitively. Macros, external links and formulas are never executed.

## Inspect worksheets

```python
from chooong.datasift import inspect_file

info = inspect_file("report.xlsx")
for sheet in info.sheets:
    print(sheet.name, sheet.rows, sheet.columns)
    print(sheet.declared_range, sheet.dimension_status)
```

Excel worksheets, including hidden and empty sheets, retain workbook order.
Chartsheets are excluded. `rows` and `columns` are verified extents only when
available without reading data: an explicitly empty `<sheetData/>` or an empty
worksheet document gives `0, 0`. Otherwise both are `None`, including an empty
`<sheetData></sheetData>` whose contents are deliberately not scanned.

`declared_range` retains the worksheet's `dimension ref` attribute. Syntactically
valid bounds give `declared_rows` and `declared_columns`: the maximum 1-based row
and column indices, not the number of populated cells or the size of the rectangle
starting at its first address. These declarations are **unverified** and may be
stale, too small or too large. `dimension_status` is `DimensionStatus.DECLARED`,
`UNKNOWN` when absent, or `INVALID` when malformed/out of bounds. Invalid
bounds stay `None` and do not determine preview coordinates or stopping behavior.
An oversized dimension reference raises a resource-limit error.

CSV has one synthetic worksheet named `csv`; all its extents are `None`.
Inspection opens the file and validates `CsvConfig`, without decoding records or
counting lines. It cannot certify CSV encoding/content. Excel inspection reads
workbook relationships and bounded worksheet prefixes up to `sheetData`; it does
not load shared strings or scan cells. It cannot certify unread worksheet tails.

## Read physical coordinates

This example creates its own CSV input and preserves its first record:

```python
from pathlib import Path

from chooong.datasift import CellKind, CsvConfig, inspect_file, read_preview

Path("preview.csv").write_text(
    ' Label ;Value\n"north\nsouth";001.2300\n;\n', encoding="utf-8",
)
csv = CsvConfig(delimiter=";", header=False)
assert inspect_file("preview.csv", csv=csv).sheets[0].rows is None
preview = read_preview(
    "preview.csv", csv=csv,
    start_row=1, start_column=1, row_limit=3, column_limit=2,
)
assert [row.number for row in preview.rows] == [1, 2, 3]
assert [[cell.value for cell in row.cells] for row in preview.rows] == [
    [" Label ", "Value"], ["north\nsouth", "001.2300"], ["", ""],
]
assert preview.rows[1].cells[1].kind == CellKind.TEXT
assert preview.has_more_rows is False
```

All coordinates are positive **1-based** indices. `start_row` and `start_column`
are inclusive. The requested last coordinates are `start + limit - 1`.
`row_limit` and `column_limit` must be positive integers; booleans are rejected.
`sheet=None` selects the first Excel worksheet, or CSV's `csv` sheet. Explicit
Excel names must match exactly; CSV accepts only `None` or `"csv"`.

Each `PreviewRow.number` is the physical Excel row or logical CSV record number.
Excel missing leading/intermediate rows are synthesized inside the requested
window when a later physical row proves their existence. Columns are padded to
`column_limit` with `CellKind.EMPTY`/`None`. Each cell at index `i` corresponds to
`start_column + i`. A missing Excel cell and an explicitly empty untyped cell have
empty values; a stored empty string remains text `""`. Merged cells are not filled.
Hidden rows/columns are included.

At EOF, rows stop at the last stored Excel row or CSV record. No trailing Excel
rows are invented from unverified dimensions. A window starting beyond that
extent returns `rows=()`; an empty file/sheet also returns no rows. Syntactically
valid empty windows are not errors. Invalid coordinates, overflow and excessive
window sizes raise `ValueError` before reading file contents.

CSV uses configured encoding, delimiter and quote through the existing `CsvConfig`;
`header` is ignored for previews. Every logical record, including the first, is
returned unchanged. Multiline quoted fields count as one record. As in the scan
API, entirely blank CSV lines are ignored by the native CSV lexer; `""` and delimiter
records retain explicit empty fields. Uneven records are padded, never normalized.

## Raw values and formulas

```python
from chooong.datasift import FormulaMode, read_preview

preview = read_preview(
    "report.xlsx", sheet="Orders", start_row=1, start_column=1,
    row_limit=25, column_limit=20, formulas=FormulaMode.BOTH,
)
for row in preview.rows:
    for cell in row.cells:
        if cell.formula is not None:
            print(row.number, cell.formula.text, cell.value)
```

`PreviewCell.kind` is `CellKind.EMPTY`, `TEXT`, `NUMBER`, `BOOLEAN`, `ERROR` or
`DATE`. Excel numbers become Python `Decimal` directly from the original numeric
lexeme, without rounding through a float; this is representation decoding, not a
business conversion. Booleans remain `bool`. Errors retain their error text.
OOXML `t="d"` dates retain their ISO text, including subsecond precision. Numeric
date/currency cells remain numbers: no number-format interpretation or conversion
into Python dates/money occurs. `style_index` retains the Excel style reference
(`0` when omitted); `Preview.date1904` reports the workbook date system. Style
formatting and displayed values are not computed. CSV values are always strings;
its missing padding cells alone are `None` and its `date1904`/style indices are `None`.

| `formulas` | Formula cell `value` | `formula.text` |
| --- | --- | --- |
| `FormulaMode.CACHED` (default) | Cached native value, or `None` when absent | `None` |
| `FormulaMode.TEXT` | `None`; non-formula cells retain their values | Stored formula text, if available |
| `FormulaMode.BOTH` | Cached native value, or `None` when absent | Stored formula text, if available |

`kind` describes the stored cached type, not the Python type of `value` and not
whether the cache is valid. In `TEXT` mode, a numeric formula can therefore have
`kind=CellKind.NUMBER` and `value=None`, even if the suppressed cache is malformed.
Its cache is not decoded, converted or validated. Non-formula cells still decode
normally; `CACHED` and `BOTH` still reject invalid numeric/boolean caches or invalid
shared-string indices when the cell is selected. XML structure, encoding and parser
size/depth limits apply in every mode, including to suppressed caches.

A missing value element yields `CellKind.EMPTY` in all modes. An explicitly empty
string cache (`t="str"` with `<v/>`) retains `CellKind.TEXT`; an empty numeric,
boolean or shared-string-index cache has `CellKind.EMPTY`. The type metadata does
not imply that a non-null `value` is available. These rules preserve the existing
model and enum; no separate formula cell kind is introduced.

`formula` is present for formula cells in every mode. Its text is the raw OOXML
formula without adding `=`. `PreviewFormula.kind` is `FormulaKind.NORMAL`,
`SHARED`, `ARRAY` or `DATA_TABLE`; `reference` and `shared_index` retain the OOXML
`ref`/`si` attributes. Shared-formula followers may have no stored text and return
`None`: formulas are not expanded, translated or evaluated. Missing caches remain
`None`; caches can be stale and are not recalculated or validated against formulas.

## Extent flags and bounded work

`has_more_rows=True` means a stored row/record beyond the requested last row was
observed. `False` means EOF was reached. It does not count remaining rows.
Excel reads the next row's start tag; CSV parses one additional complete logical
record. These lookahead inputs still undergo the applicable parsing limits.

`has_more_columns=True` means a physical cell/CSV field beyond the requested last
column was seen anywhere in the consumed prefix, including skipped rows.
`False` is returned only after EOF when no wider row was observed.
Otherwise it is `None`: later rows may be wider. These flags describe file extent,
not whether a value passes a filter. Unknown flags must not be treated as false.

Neither API fully materializes worksheets or CSV files. A preview is an eager,
immutable bounded result, not a lazy iterator: the Rust parser streams the skipped
prefix and window, then closes its handles before returning. It releases the GIL
while parsing. Python signals can be delivered after the native call returns;
there is no separate preview cancellation handle.

Preview windows are limited to 100000 cells and 8 MiB of returned text, plus the
shared parser bounds in [limits](../reference/limits.md). Seeking to a distant
row still scans preceding XML/CSV records, up to 256 MiB of decompressed/decoded
input. Shared strings are loaded separately (up to 512 MiB/1048576 entries), even
for a small or distant Excel preview. Inspection skips them entirely. XLSM macros
are not inspected. A successful preview certifies only the consumed prefix;
malformed data or a bad CRC in an unread tail may remain undetected. See
[performance](performance.md) and [errors](../reference/errors.md).
