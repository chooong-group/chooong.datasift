//! Bound parser input before third-party token buffers can grow.
use std::io::{self, BufRead, BufReader, Read};

use quick_xml::{events::Event, Reader};

pub const MAX_CELL_BYTES: usize = 2 * 1024 * 1024;
const MAX_XML_TOKEN_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_PREVIEW_SCAN_BYTES: u64 = 256 * 1024 * 1024;

struct BudgetReader<R> {
    input: BufReader<R>,
    /// Input bytes consumed so far; never exceeds `total_limit`.
    consumed: u64,
    total_limit: u64,
    /// Input bytes consumed by the current event and the offset where it started.
    token_used: usize,
    token_start: u64,
}
impl<R> BudgetReader<R> {
    fn check_token(&self) -> io::Result<()> {
        if self.token_used > MAX_XML_TOKEN_BYTES {
            return Err(io::Error::other(format!(
                "XML token starting at input byte {} exceeds {MAX_XML_TOKEN_BYTES} bytes",
                self.token_start
            )));
        }
        Ok(())
    }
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
        self.check_token()?;
        let total_left = self.total_limit - self.consumed;
        let token_room = MAX_XML_TOKEN_BYTES + 1 - self.token_used;
        let total_limit = self.total_limit;
        // With the total budget spent this only probes for EOF; no byte is exposed.
        let bytes = self.input.fill_buf()?;
        if total_left == 0 && !bytes.is_empty() {
            return Err(io::Error::other(format!(
                "XML input exceeds the scan byte limit of {total_limit} bytes"
            )));
        }
        // quick-xml must see the `<`, `&` or EOF that ends text of exactly the token
        // limit, so one byte past the limit stays visible. Consuming it fails the token.
        let count = bytes
            .len()
            .min(token_room)
            .min(usize::try_from(total_left).unwrap_or(usize::MAX));
        Ok(&bytes[..count])
    }
    fn consume(&mut self, amount: usize) {
        self.token_used += amount;
        self.consumed += amount as u64;
        self.input.consume(amount);
    }
}

pub struct XmlReader<R> {
    reader: Reader<BudgetReader<R>>,
    error: Option<String>,
}
impl<R: Read> XmlReader<R> {
    pub fn new(input: R, total_limit: u64) -> Self {
        Self {
            reader: Reader::from_reader(BudgetReader {
                input: BufReader::with_capacity(128 * 1024, input),
                consumed: 0,
                total_limit,
                token_used: 0,
                token_start: 0,
            }),
            error: None,
        }
    }
    pub fn read_event_into<'a>(&mut self, buf: &'a mut Vec<u8>) -> Result<Event<'a>, String> {
        // quick-xml reports Eof after I/O errors; never resume past a failure.
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        let budget = self.reader.get_mut();
        budget.token_used = 0;
        budget.token_start = budget.consumed;
        let result = self.reader.read_event_into(buf);
        let result = match (self.reader.get_ref().check_token(), result) {
            // A tag can end on the lookahead byte past the token limit.
            (Err(e), _) => Err(format!("Invalid XML or resource limit: {e}")),
            (Ok(()), Ok(event)) => Ok(event),
            // quick-xml keeps no error position for I/O errors.
            (Ok(()), Err(quick_xml::Error::Io(e))) => {
                Err(format!("Invalid XML or resource limit: {e}"))
            }
            (Ok(()), Err(e)) => Err(format!(
                "Invalid XML or resource limit (byte {}): {e}",
                self.reader.error_position()
            )),
        };
        if let Err(error) = &result {
            self.error = Some(error.clone());
        }
        result
    }
    pub fn buffer_position(&self) -> u64 {
        self.reader.buffer_position()
    }
}

#[cfg(test)]
#[path = "../tests/unit/bounded.rs"]
mod tests;
