use crate::model::{Code, Fault, Result};
use std::io::BufRead;
use std::str::FromStr;

pub(super) struct Lines<R> {
    reader: R,
    buffer: Vec<u8>,
    maximum: usize,
    number: u64,
    read: u64,
    max_read: u64,
}

impl<R: BufRead> Lines<R> {
    pub fn new(reader: R, maximum: usize, max_read: u64) -> Self {
        Self {
            reader,
            buffer: Vec::new(),
            maximum,
            number: 0,
            read: 0,
            max_read,
        }
    }

    pub const fn number(&self) -> u64 {
        self.number
    }

    pub const fn bytes(&self) -> u64 {
        self.read
    }

    pub fn advance(&mut self) -> Result<Option<&str>> {
        self.buffer.clear();
        let number = self.number + 1;
        loop {
            let pending = self.reader.fill_buf()?;
            if pending.is_empty() {
                if self.buffer.is_empty() {
                    return Ok(None);
                }
                break;
            }
            let newline = pending.iter().position(|&byte| byte == b'\n');
            let count = newline.map_or(pending.len(), |index| index + 1);
            if self.buffer.len() + count > self.maximum {
                return Err(
                    Fault::new(Code::Budget, "text line exceeds byte limit").on_line(number)
                );
            }
            if self.read.saturating_add(count as u64) > self.max_read {
                return Err(
                    Fault::new(Code::WorkBudget, "text import exceeds byte limit").on_line(number),
                );
            }
            self.buffer.extend_from_slice(&pending[..count]);
            self.reader.consume(count);
            self.read += count as u64;
            if newline.is_some() {
                break;
            }
        }
        self.number = number;
        let line = std::str::from_utf8(&self.buffer)
            .map_err(|_| Fault::new(Code::TextSyntax, "input line is not UTF-8").on_line(number))?;
        let body = line.split_once('#').map_or(line, |(head, _)| head);
        Ok(Some(
            body.trim_matches(|value: char| value.is_ascii_whitespace()),
        ))
    }
}

pub(super) struct Tokens<'a> {
    rest: std::str::SplitAsciiWhitespace<'a>,
}

impl<'a> Tokens<'a> {
    pub fn new(line: &'a str) -> Self {
        Self {
            rest: line.split_ascii_whitespace(),
        }
    }

    pub fn token(&mut self, label: &str) -> Result<&'a str> {
        self.rest
            .next()
            .ok_or_else(|| Fault::new(Code::TextSyntax, format!("missing {label}")))
    }

    /// Consume and return the next token if the line still has one. Used for
    /// optional trailing fields such as a channel's byte-order selector.
    pub fn optional_token(&mut self) -> Option<&'a str> {
        self.rest.next()
    }

    pub fn number<T>(&mut self, label: &str) -> Result<T>
    where
        T: FromStr,
    {
        let value = self.token(label)?;
        value
            .parse()
            .map_err(|_| Fault::new(Code::TextSyntax, format!("invalid {label}: {value}")))
    }

    pub fn finish(mut self) -> Result<()> {
        if let Some(extra) = self.rest.next() {
            return Err(Fault::new(
                Code::TextSyntax,
                format!("unexpected extra token: {extra}"),
            ));
        }
        Ok(())
    }
}
