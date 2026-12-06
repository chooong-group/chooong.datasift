# Performance and resource use

Rust performs parsing, discovery, conversion, filtering, projection and native
export. Matching iterators transfer only matched values into Python; event
iterators also transfer rejected records and source metadata. Throughput depends
on input format, worksheet shared strings, rule complexity, output and consumer
speed. There is no universal rows-per-second guarantee.

## Choose the processing path

| Need | API / guide | Tradeoff |
| --- | --- | --- |
| List worksheets/dimension declarations | [File inspection](raw-preview.md#inspect-worksheets) | Bounded metadata prefixes; does not count records or load shared strings |
| Read physical raw cells | [Raw preview](raw-preview.md) | Retains a bounded window; scans skipped records and loads Excel shared strings |
| Write NDJSON or Parquet | [Native export](exporting.md) | Avoids Python-side record serialization; needs disk for staged output |
| Transform matches in Python | [Batch processing](batch-processing.md) | Larger batches reduce crossings but retain more rows at once |
| Inspect originals and rejections | [Table inspection](table-inspection.md) | Event envelopes carry more data than matching rows |
| Stop after a sample | [Iterator cleanup](batch-processing.md#stop-early-and-close) | Saves further work but does not certify complete input |

Start with the default `batch_size=1024`; supported values are 1–65536. Measure
your own workload before changing it. Reducing batch size does not cap total
RAM: workbook metadata, shared strings, active schemas and parser allocations
remain. Backpressure limits queued messages when the consumer is slow, not the
size of a parser token. See [streaming](../concepts/streaming.md) and
[enforced limits](../reference/limits.md).

Use the [benchmark procedure](../development/benchmarks.md) for reproducible
throughput, memory, scalability and export workloads. That page defines how to
run measurements; its workloads are not performance promises for user files.
`Statistics.seconds` includes worker backpressure and is not isolated CPU time.

## Inspection and raw preview costs

Each inspection/preview opens its own file; repeated calls repeat metadata work.
Excel uses a bounded lazy central-directory preflight and the existing ZIP index,
workbook relationships and worksheet event parser. Inspection reads at most 16 MiB
per worksheet header/256 MiB total, stopping before cell data. Preview additionally
loads the shared-string table (512 MiB XML/1048576 strings maximum), even when the
window contains no shared-string cells. Styles are not interpreted by raw previews.

Neither API uses a row-offset index. A window near the end costs a sequential
parse of the skipped prefix, up to 256 MiB of worksheet XML or decoded CSV input;
exceeding that budget raises instead of continuing a hidden complete scan.
Lookahead reads one Excel row start or one complete CSV record. Parser checks
still apply to skipped rows/columns. Memory includes a bounded current record/token,
shared strings, ZIP/workbook metadata, at most 100000 preview cells, 8 MiB of returned
text, serialization and Python models. It is not proportional to total worksheet
row count. No fixed latency or RSS guarantee is implied by these format limits.
