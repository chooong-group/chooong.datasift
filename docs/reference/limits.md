# Limits

## Supported inputs

XLSX/XLSM must be ZIP archives with UTF-8 XML and `xl/workbook.xml`.
CSV supports the [configured encodings and quoting](../guides/csv.md).
XLS, XLSB, encrypted workbooks, formula calculation and writing Excel files are
unsupported. Macros/external links are not executed. Scans use cached formula results only; missing caches are null. Scan iterators do
not synthesize missing worksheet rows. Raw previews additionally expose formula
texts and preserve physical gaps; see [raw preview](../guides/raw-preview.md).

## Enforced bounds

| Resource | Limit |
| --- | --- |
| Batch size | 1–65536 |
| Excel columns / maximum CSV record width | 16384 |
| Excel row number / explicit source row bounds | 1–1048576 |
| CSV logical record counter | u64 (maximum 18446744073709551615) |
| Parquet `row` column | Int64; a CSV record above 9223372036854775807 fails the export instead of wrapping |
| Physical header rows | 1–32 |
| Shared-strings XML | 512 MiB |
| Workbook metadata XML part | 16 MiB |
| Cell text | 2 MiB |
| Streaming XML token | 4 MiB inclusive, enforced before token buffering with one byte of lookahead |
| CSV record / Excel row cell text | 16 MiB |
| Shared-string entries | 1048576 |
| ZIP metadata footer search / ZIP64 extensible data | Confined to the last 16 MiB before library allocation |
| ZIP members | 16384; duplicate names and inconsistent headers rejected |
| ZIP central directory | At most 16 MiB; final extra-field allowance is conservative |
| Preview window | 100000 cells, at most 16384 columns |
| Preview returned text | 8 MiB across values and formula text/ranges |
| Preview worksheet XML / decoded CSV prefix | 256 MiB including skipped input and lookahead |
| Inspection worksheet prefixes | 16 MiB each, 256 MiB total |
| Declared dimension reference | 64 UTF-8 bytes |
| XML nesting | 128 |
| Expression nesting | 64; compilation rejects depth 64 |
| Children in one `all`/`any` | 10000 |
| Regex UTF-8 bytes | 4096 |
| Compiled regex size | 8 MiB |
| Table explanations per scan | 16384 |
| Diagnostics per scan | 16384 |
| Merged ranges per worksheet | 16384 |
| Recovery journal bytes | 16384 |

Exceeding a bound produces an error rather than silently dropping data.
Free-discovery header windows and non-overlapping automatic regions are bounded
by worksheet width. Explicit sources may overlap intentionally.

CSV transcoding has an 8 KiB input buffer. The shared csv-core lexer copies field
fragments through a fixed buffer; field and record limits are checked before
appending fragments. Streaming worksheet/shared-string XML has per-token and
operation byte budgets before buffering; parsed text fields retain their own
2 MiB limits. Workbook/style XML parts are bounded to 16 MiB before parsing.
ZIP central-directory counts/size are checked through zip's lazy iterator before
building its index. The final extra-field allowance can conservatively reject
archives slightly below 16 MiB.

These bounds are not a process RAM/time quota: shared strings, UTF-8 decoding,
metadata, active schemas, eager preview models/serialization and queued batches
also consume memory. Use external process memory/time limits for untrusted files.
Shared-string counts are checked before a push can grow the table beyond its entry
limit. The 512 MiB XML limit does not cap decoded string capacities, allocator
headers or process RSS. Preview's 8 MiB text limit does not cover the shared-string
table or JSON/model overhead. Prefix budgets count consumed decoded/decompressed
bytes, with fixed-buffer read-ahead; they are not wall-clock quotas. See the
[concrete memory risks](../guides/performance.md#shared-string-and-distant-window-risks).

Scans stream full files and have no 256 MiB prefix budget. See
[streaming](../concepts/streaming.md) and [raw previews](../guides/raw-preview.md).

Exports require disk for staged results and one additional complete output set
while verified private snapshots are prepared. Recovery copies stream from file
handles; output files are not loaded into RAM. See [file safety](file-safety.md).

Numeric, currency and temporal ranges are defined in
[data types](../concepts/data-types.md), without implying decimal precision for
unconfigured floating-point values.
