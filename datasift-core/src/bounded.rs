//! Bound parser input before third-party token buffers can grow.
use std::io::{self, BufRead, BufReader, Read};

use quick_xml::{events::Event, Reader};

pub const MAX_CELL_BYTES: usize = 2 * 1024 * 1024;
const MAX_XML_TOKEN_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_PREVIEW_SCAN_BYTES: u64 = 256 * 1024 * 1024;

struct BudgetReader<R> {
    input: BufReader<R>,
    token_left: usize,
    total_left: u64,
}
impl<R: Read> Read for BudgetReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let bytes = self.fill_buf()?;
        let count = bytes.len().min(out.len());
        out[..count].copy_from_slice(&bytes[..count]);
        self.consume(count);
        Ok(count)
    }
}
impl<R: Read> BufRead for BudgetReader<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.token_left == 0 || self.total_left == 0 {
            return Err(io::Error::other("XML token or scan byte limit exceeded"));
        }
        let bytes = self.input.fill_buf()?;
        let count = bytes
            .len()
            .min(self.token_left)
            .min(self.total_left as usize);
        Ok(&bytes[..count])
    }
    fn consume(&mut self, amount: usize) {
        self.token_left -= amount;
        self.total_left -= amount as u64;
        self.input.consume(amount);
    }
}

pub struct XmlReader<R> {
    reader: Reader<BudgetReader<R>>,
}
impl<R: Read> XmlReader<R> {
    pub fn new(input: R, total_limit: u64) -> Self {
        Self {
            reader: Reader::from_reader(BudgetReader {
                input: BufReader::with_capacity(128 * 1024, input),
                token_left: MAX_XML_TOKEN_BYTES,
                total_left: total_limit,
            }),
        }
    }
    pub fn read_event_into<'a>(&mut self, buf: &'a mut Vec<u8>) -> Result<Event<'a>, String> {
        self.reader.get_mut().token_left = MAX_XML_TOKEN_BYTES;
        self.reader.read_event_into(buf).map_err(|e| {
            format!(
                "Invalid XML or resource limit (byte {}): {e}",
                self.reader.error_position()
            )
        })
    }
    pub fn buffer_position(&self) -> u64 {
        self.reader.buffer_position()
    }
}
