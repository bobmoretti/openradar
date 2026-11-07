use std::io::{self, BufRead};

/// Reads logical ACMI lines: a line ending in an unescaped backslash continues on the next one
/// (multi-line text values). The joined line keeps the `\` + line break, which
/// [`crate::unescape`] turns into a line break.
pub struct Lines<R> {
    reader: R,
    buf: Vec<u8>,
    text: String,
    line_number: u64,
}

impl<R: BufRead> Lines<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            buf: Vec::with_capacity(256),
            text: String::with_capacity(256),
            line_number: 0,
        }
    }

    /// Physical line number of the end of the last line returned (1-based).
    pub fn line_number(&self) -> u64 {
        self.line_number
    }

    /// The next logical line without its line break, or `None` at end of input. Invalid UTF-8 is
    /// replaced rather than failing the stream.
    pub fn next_line(&mut self) -> io::Result<Option<&str>> {
        self.buf.clear();
        loop {
            let start = self.buf.len();
            if self.reader.read_until(b'\n', &mut self.buf)? == 0 {
                if self.buf.is_empty() {
                    return Ok(None);
                }
                break;
            }
            self.line_number += 1;
            while matches!(self.buf.last(), Some(b'\n' | b'\r')) {
                self.buf.pop();
            }
            let trailing = self.buf[start..].iter().rev().take_while(|&&b| b == b'\\').count();
            if trailing % 2 == 1 {
                self.buf.push(b'\n');
                continue;
            }
            break;
        }
        self.text.clear();
        match std::str::from_utf8(&self.buf) {
            Ok(s) => self.text.push_str(s),
            Err(_) => self.text.push_str(&String::from_utf8_lossy(&self.buf)),
        }
        Ok(Some(&self.text))
    }
}
