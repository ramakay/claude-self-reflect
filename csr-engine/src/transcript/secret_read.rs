//! Scrub a kept transcript line before its text is cut into previews. The
//! original frame and its source positions stay as they were.

use std::io::{self, BufRead, Read};

pub(super) struct Reader<R> {
    input: R,
    line: Vec<u8>,
    at: usize,
}

impl<R> Reader<R> {
    pub(super) fn new(input: R) -> Self {
        Self {
            input,
            line: Vec::new(),
            at: 0,
        }
    }
}

impl<R: BufRead> BufRead for Reader<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.at == self.line.len() {
            self.line.clear();
            self.at = 0;
            self.input.read_until(b'\n', &mut self.line)?;
            if let std::borrow::Cow::Owned(clean) = crate::mirror::scrub_line(&self.line) {
                self.line = clean;
            }
        }
        Ok(&self.line[self.at..])
    }

    fn consume(&mut self, amt: usize) {
        self.at = self.at.saturating_add(amt).min(self.line.len());
    }
}

impl<R: BufRead> Read for Reader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let available = self.fill_buf()?;
        let count = buf.len().min(available.len());
        buf[..count].copy_from_slice(&available[..count]);
        self.consume(count);
        Ok(count)
    }
}
