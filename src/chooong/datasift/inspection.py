"""Typed file metadata and physical previews; all file parsing stays in Rust."""

from dataclasses import dataclass
from decimal import Decimal, InvalidOperation
from enum import StrEnum
from pathlib import Path

from pydantic import TypeAdapter

from chooong.datasift import rust
from chooong.datasift.models import CsvConfig


class FileFormat(StrEnum):
    XLSX = "xlsx"
    XLSM = "xlsm"
    CSV = "csv"


class DimensionStatus(StrEnum):
    UNKNOWN = "unknown"
    DECLARED = "declared"
    INVALID = "invalid"


class CellKind(StrEnum):
    EMPTY = "empty"
    TEXT = "text"
    NUMBER = "number"
    BOOLEAN = "boolean"
    ERROR = "error"
    DATE = "date"


class FormulaMode(StrEnum):
    CACHED = "cached"
    TEXT = "text"
    BOTH = "both"


class FormulaKind(StrEnum):
    NORMAL = "normal"
    SHARED = "shared"
    ARRAY = "array"
    DATA_TABLE = "dataTable"


@dataclass(frozen=True, slots=True)
class SheetInfo:
    name: str
    rows: int | None
    columns: int | None
    declared_range: str | None
    declared_rows: int | None
    declared_columns: int | None
    dimension_status: DimensionStatus


@dataclass(frozen=True, slots=True)
class FileInfo:
    format: FileFormat
    sheets: tuple[SheetInfo, ...]


@dataclass(frozen=True, slots=True)
class PreviewFormula:
    text: str | None
    kind: FormulaKind
    reference: str | None
    shared_index: int | None


@dataclass(frozen=True, slots=True)
class PreviewCell:
    kind: CellKind
    value: str | Decimal | bool | None
    formula: PreviewFormula | None
    style_index: int | None


@dataclass(frozen=True, slots=True)
class PreviewRow:
    number: int
    cells: tuple[PreviewCell, ...]


@dataclass(frozen=True, slots=True)
class Preview:
    sheet: str
    start_row: int
    start_column: int
    column_count: int
    rows: tuple[PreviewRow, ...]
    has_more_rows: bool | None
    has_more_columns: bool | None
    date1904: bool | None


@dataclass(frozen=True, slots=True)
class _NativeCell:
    kind: CellKind
    value: str | bool | None
    formula: PreviewFormula | None
    style_index: int | None

    def to_cell(self) -> PreviewCell:
        value: str | Decimal | bool | None = self.value
        if self.kind == CellKind.NUMBER and value is not None:
            if not isinstance(value, str):
                raise ValueError("Invalid native numeric preview value")
            try:
                value = Decimal(value)
            except InvalidOperation as error:
                raise ValueError("Excel number exceeds Decimal representation limits") from error
        return PreviewCell(self.kind, value, self.formula, self.style_index)


@dataclass(frozen=True, slots=True)
class _NativeRow:
    number: int
    cells: tuple[_NativeCell, ...]


@dataclass(frozen=True, slots=True)
class _NativePreview:
    sheet: str
    start_row: int
    start_column: int
    column_count: int
    rows: tuple[_NativeRow, ...]
    has_more_rows: bool | None
    has_more_columns: bool | None
    date1904: bool | None

    def to_preview(self) -> Preview:
        return Preview(
            sheet=self.sheet,
            start_row=self.start_row,
            start_column=self.start_column,
            column_count=self.column_count,
            rows=tuple(
                PreviewRow(row.number, tuple(cell.to_cell() for cell in row.cells))
                for row in self.rows
            ),
            has_more_rows=self.has_more_rows,
            has_more_columns=self.has_more_columns,
            date1904=self.date1904,
        )


@dataclass(frozen=True, slots=True)
class _PreviewRequest:
    sheet: str | None
    start_row: int
    start_column: int
    row_limit: int
    column_limit: int
    formulas: FormulaMode
    csv: CsvConfig


_FILE_ADAPTER = TypeAdapter(FileInfo)
_PREVIEW_ADAPTER = TypeAdapter(_NativePreview)
_REQUEST_ADAPTER = TypeAdapter(_PreviewRequest)


def _csv_config(csv: CsvConfig | None) -> CsvConfig:
    if csv is None:
        return CsvConfig()
    return CsvConfig.model_validate_json(csv.model_dump_json())


def inspect_file(path: str | Path, *, csv: CsvConfig | None = None) -> FileInfo:
    """List worksheets without discovery or counting rows; dimensions stay unverified."""
    config = _csv_config(csv)
    return _FILE_ADAPTER.validate_json(rust.inspect_file(str(path), config.model_dump_json()))


def read_preview(  # noqa: PLR0913 - explicit public window coordinates and format options
    path: str | Path,
    *,
    sheet: str | None = None,
    start_row: int = 1,
    start_column: int = 1,
    row_limit: int = 25,
    column_limit: int = 20,
    formulas: FormulaMode = FormulaMode.CACHED,
    csv: CsvConfig | None = None,
) -> Preview:
    """Read a bounded physical window with positive, inclusive 1-based coordinates."""
    for number in (start_row, start_column, row_limit, column_limit):
        if isinstance(number, bool) or not isinstance(number, int):
            raise ValueError("Preview coordinates and limits must be integers")
    if sheet is not None and (not isinstance(sheet, str) or not sheet):
        raise ValueError("sheet must be a nonempty worksheet name or None")
    request = _PreviewRequest(
        sheet,
        start_row,
        start_column,
        row_limit,
        column_limit,
        FormulaMode(formulas),
        _csv_config(csv),
    )
    data = rust.read_preview(str(path), _REQUEST_ADAPTER.dump_json(request).decode("utf-8"))
    return _PREVIEW_ADAPTER.validate_json(data).to_preview()
