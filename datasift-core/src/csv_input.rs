//! The same csv-core lexer used by csv, with bounded field and record buffers.
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use csv_core::{ReadFieldResult, ReaderBuilder};

use crate::bounded::MAX_CELL_BYTES;
use crate::encoding::StrictDecoder;
use crate::filter::CsvConfig;

const MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;

pub struct CsvReader {
    input: BufReader<StrictDecoder<File>>,
    parser: csv_core::Reader,
    output: Box<[u8; 8192]>,
    bytes_left: u64,
}
impl CsvReader {
    pub fn open(path: &Path, config: &CsvConfig, byte_limit: u64) -> Result<Self, String> {
        config.validate()?;
        let file = File::open(path).map_err(|e| format!("Cannot read CSV: {e}"))?;
        let encoding = encoding_rs::Encoding::for_label(config.encoding.as_bytes())
            .ok_or("Unknown CSV encoding")?;
        Ok(Self {
            input: BufReader::new(StrictDecoder::new(file, encoding)),
            parser: ReaderBuilder::new()
                .delimiter(config.delimiter.as_bytes()[0])
                .quote(config.quote.as_bytes()[0])
                .build(),
            output: Box::new([0_u8; 8192]),
            bytes_left: byte_limit,
        })
    }

    pub fn next_record(&mut self) -> Result<Option<Vec<String>>, String> {
        let mut fields = Vec::new();
        let mut field = Vec::new();
        let mut record_bytes = 0_usize;
        loop {
            let input = self
                .input
                .fill_buf()
                .map_err(|e| format!("Corrupt CSV record: {e}"))?;
            // Only further decoded data exceeds an exhausted budget; at EOF
            // csv-core still needs the empty input to finish the last record.
            if self.bytes_left == 0 && !input.is_empty() {
                return Err("CSV scan byte limit exceeded".into());
            }
            let count = input.len().min(self.bytes_left as usize);
            let (result, read, written) = self
                .parser
                .read_field(&input[..count], &mut self.output[..]);
            self.input.consume(read);
            self.bytes_left -= read as u64;
            record_bytes = record_bytes
                .checked_add(read)
                .ok_or("CSV record is too large")?;
            if record_bytes > MAX_RECORD_BYTES {
                return Err("CSV record exceeds 16 MiB".into());
            }
            if field.len() + written > MAX_CELL_BYTES {
                return Err("CSV cell exceeds 2 MiB".into());
            }
            field.extend_from_slice(&self.output[..written]);
            match result {
                ReadFieldResult::Field { record_end } => {
                    if fields.len() == 16_384 {
                        return Err("CSV exceeds 16384 columns".into());
                    }
                    fields.push(
                        String::from_utf8(std::mem::take(&mut field))
                            .map_err(|_| "Invalid CSV encoding")?,
                    );
                    if record_end {
                        return Ok(Some(fields));
                    }
                }
                ReadFieldResult::End => return Ok(None),
                ReadFieldResult::InputEmpty | ReadFieldResult::OutputFull => (),
            }
        }
    }
}
