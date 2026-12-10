//! The `shardboundaries 1` group boundary list.
//!
//! A boundary list is a line-oriented sidecar saved from a readable archive.
//! It records, for every group directory entry, the exact physical half-open
//! interval and the fields needed to re-verify that group without the archive
//! directory: identity and hierarchy, geometry, byte order, the native body
//! CRC-32 and an FNV-1a digest of the whole extent.
//!
//! The list is an *explicit* recovery aid: ordinary reads never look for it.
//! Every record is only a claim; the scanning phase independently confirms it
//! against the bytes actually present at the declared physical position.

use super::hash::Fnv64;
use crate::archive::Archive;
use crate::exchange::lexer::{Lines, Tokens};
use crate::model::{Code, Fault, Limits, Order, Result, Version};
use crate::wire::Entry;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

pub const BOUNDARY_MAGIC: &str = "shardboundaries 1";

/// One claimed group boundary, in list file order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BoundaryEntry {
    /// 1-based line number of the `group` record in the list file.
    pub line: u64,
    pub id: u32,
    pub parent: Option<u32>,
    pub start: u64,
    pub length: u64,
    pub rows: u32,
    pub channels: u16,
    pub order: Order,
    /// Directory/body CRC-32 recorded by the source archive.
    pub crc: u32,
    /// FNV-1a 64 digest of the complete `[start, start + length)` extent,
    /// when the list carries one.
    pub span_digest: Option<u64>,
}

impl BoundaryEntry {
    pub fn end(self) -> Option<u64> {
        self.start.checked_add(self.length)
    }

    /// Convert to the wire directory-entry shape used by the verifier.
    pub fn as_entry(self) -> Entry {
        Entry {
            id: self.id,
            parent: self.parent,
            start: self.start,
            length: self.length,
            rows: self.rows,
            channels: self.channels,
            order: self.order,
            crc: self.crc,
        }
    }

    /// Canonical textual record (without the leading `group` keyword).
    pub fn record_tokens(&self) -> String {
        let parent = self
            .parent
            .map_or_else(|| "-".to_owned(), |id| id.to_string());
        let digest = self
            .span_digest
            .map(|digest| format!(" {digest:016x}"))
            .unwrap_or_default();
        format!(
            "{} {} {} {} {} {} {} {:08x}{}",
            self.id,
            parent,
            self.start,
            self.length,
            self.rows,
            self.channels,
            self.order.name(),
            self.crc,
            digest
        )
    }
}

/// A list line that could not be interpreted as a record. These lines never
/// name a confirmable group and are reported as list defects.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BoundaryListIssue {
    pub line: u64,
    pub detail: String,
}

/// Parsed boundary list.
#[derive(Clone, Debug, Default)]
pub struct BoundaryList {
    /// Dialect declared by the `archive` header line, if present.
    pub version: Option<Version>,
    /// Source archive size recorded when the list was saved.
    pub file_bytes: Option<u64>,
    /// Number of group records declared by the `archive` header.
    pub declared_groups: Option<u32>,
    pub entries: Vec<BoundaryEntry>,
    pub issues: Vec<BoundaryListIssue>,
    /// Display name of the list file, for reports.
    pub source: Option<String>,
}

impl BoundaryList {
    pub fn load(path: impl AsRef<Path>, limits: Limits) -> Result<Self> {
        let path = path.as_ref();
        let file = File::open(path).map_err(|error| Fault::from(error).at(0))?;
        let mut list = Self::parse(BufReader::new(file), limits)?;
        list.source = Some(path.display().to_string());
        Ok(list)
    }

    /// Parse a list from a buffered reader. The magic header is mandatory;
    /// individual malformed `group` lines become issues instead of aborting
    /// the whole salvage, so healthy records stay independently usable.
    pub fn parse(input: impl BufRead, limits: Limits) -> Result<Self> {
        limits.validate()?;
        let mut lines = Lines::new(input, limits.text_line_bytes, limits.work_bytes);
        let mut list = BoundaryList::default();
        let mut header_seen = false;
        let mut archive_seen = false;
        loop {
            let line_number = lines.number() + 1;
            let Some(text) = lines.advance()? else {
                break;
            };
            if text.is_empty() {
                continue;
            }
            if !header_seen {
                if text != BOUNDARY_MAGIC {
                    return Err(Fault::new(
                        Code::TextSyntax,
                        format!("expected {BOUNDARY_MAGIC} as the first list line"),
                    )
                    .on_line(line_number));
                }
                header_seen = true;
                continue;
            }
            let mut tokens = Tokens::new(text);
            let keyword = match tokens.token("list command") {
                Ok(keyword) => keyword,
                Err(fault) => {
                    list.issues.push(BoundaryListIssue {
                        line: line_number,
                        detail: fault.detail,
                    });
                    continue;
                }
            };
            match keyword {
                "archive" => {
                    if archive_seen {
                        list.issues.push(BoundaryListIssue {
                            line: line_number,
                            detail: "repeated archive header line".to_owned(),
                        });
                        continue;
                    }
                    match parse_archive(tokens) {
                        Ok(facts) => {
                            list.version = Some(facts.0);
                            list.file_bytes = Some(facts.1);
                            list.declared_groups = Some(facts.2);
                            archive_seen = true;
                        }
                        Err(fault) => list.issues.push(BoundaryListIssue {
                            line: line_number,
                            detail: fault.detail,
                        }),
                    }
                }
                "group" => match parse_group(tokens, line_number) {
                    Ok(entry) => {
                        Limits::bound(
                            "boundary groups",
                            list.entries.len() as u64 + 1,
                            u64::from(limits.groups),
                        )
                        .map_err(|fault| fault.on_line(line_number))?;
                        list.entries.push(entry);
                    }
                    Err(fault) => list.issues.push(BoundaryListIssue {
                        line: line_number,
                        detail: fault.detail,
                    }),
                },
                other => list.issues.push(BoundaryListIssue {
                    line: line_number,
                    detail: format!("unknown boundary list command {other}"),
                }),
            }
        }
        if !header_seen {
            return Err(Fault::new(
                Code::TextSyntax,
                format!("missing {BOUNDARY_MAGIC} header"),
            ));
        }
        Ok(list)
    }

    /// Write the canonical list document.
    pub fn write(&self, mut output: impl Write) -> Result<()> {
        writeln!(output, "{BOUNDARY_MAGIC}")?;
        let version = self.version.unwrap_or(Version::V2).number();
        let bytes = self.file_bytes.unwrap_or(0);
        let count = self.declared_groups.unwrap_or_else(|| self.entries.len() as u32);
        writeln!(output, "archive {version} {bytes} {count}")?;
        for entry in &self.entries {
            writeln!(output, "group {}", entry.record_tokens())?;
        }
        output.flush()?;
        Ok(())
    }

    /// Save a boundary list from a readable, trusted archive. Every directory
    /// group is fully verified first and each complete physical extent is
    /// fingerprinted so the list is bound to the archive's measurement bytes.
    pub fn from_archive<R: std::io::Read + std::io::Seek>(
        archive: &mut Archive<R>,
    ) -> Result<Self> {
        let mut entries = Vec::new();
        for recorded in archive.directory().entries().to_vec() {
            // Full header/layout/body verification before the list claims it.
            let reader = archive.group(recorded.id)?;
            let verified = reader.metadata();
            let entry = verified.entry;
            let length = usize::try_from(entry.length)
                .map_err(|_| Fault::new(Code::Budget, "group extent too large to fingerprint"))?;
            let mut extent = vec![0u8; length];
            archive
                .physical_input()
                .read_at(entry.start, &mut extent)?;
            let digest = Fnv64::digest(&extent);
            entries.push(BoundaryEntry {
                line: 0,
                id: entry.id,
                parent: entry.parent,
                start: entry.start,
                length: entry.length,
                rows: entry.rows,
                channels: entry.channels,
                order: entry.order,
                crc: entry.crc,
                span_digest: Some(digest),
            });
        }
        Ok(Self {
            version: Some(archive.version()),
            file_bytes: Some(archive.file_size()),
            declared_groups: Some(entries.len() as u32),
            entries,
            issues: Vec::new(),
            source: None,
        })
    }
}

fn parse_archive(mut tokens: Tokens<'_>) -> Result<(Version, u64, u32)> {
    let version = match tokens.number::<u8>("archive version")? {
        1 => Version::V1,
        2 => Version::V2,
        value => {
            return Err(Fault::new(
                Code::TextSyntax,
                format!("archive version must be 1 or 2, got {value}"),
            ))
        }
    };
    let file_bytes = tokens.number::<u64>("archive byte count")?;
    let groups = tokens.number::<u32>("archive group count")?;
    tokens.finish()?;
    Ok((version, file_bytes, groups))
}

fn parse_group(mut tokens: Tokens<'_>, line: u64) -> Result<BoundaryEntry> {
    let id = tokens.number::<u32>("group id")?;
    if id == 0 {
        return Err(Fault::new(Code::Hierarchy, "boundary group id must be positive").on_line(line));
    }
    let parent = match tokens.token("parent id or '-'")? {
        "-" => None,
        raw => {
            let value = parse_decimal_u32(raw, "parent id")?;
            (value != 0).then_some(value)
        }
    };
    let start = tokens.number::<u64>("group start")?;
    let length = tokens.number::<u64>("group length")?;
    let rows = tokens.number::<u32>("row count")?;
    let channels = tokens.number::<u16>("channel count")?;
    let order = parse_order_token(tokens.token("byte order")?)?;
    let crc = parse_hex_u32(tokens.token("body CRC")?)?;
    let span_digest = match tokens.next_optional() {
        Some(raw) => Some(parse_hex_u64(raw, "span digest")?),
        None => None,
    };
    tokens.finish()?;
    Ok(BoundaryEntry {
        line,
        id,
        parent,
        start,
        length,
        rows,
        channels,
        order,
        crc,
        span_digest,
    })
}

fn parse_order_token(value: &str) -> Result<Order> {
    match value {
        "le" => Ok(Order::Little),
        "be" => Ok(Order::Big),
        _ => Err(Fault::new(Code::TextSyntax, "boundary order must be le or be")),
    }
}

fn parse_decimal_u32(raw: &str, label: &str) -> Result<u32> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Fault::new(Code::TextSyntax, format!("invalid {label}: {raw}")));
    }
    raw.parse()
        .map_err(|_| Fault::new(Code::TextSyntax, format!("invalid {label}: {raw}")))
}

fn parse_hex_u32(raw: &str) -> Result<u32> {
    let digits = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")).unwrap_or(raw);
    if digits.is_empty() || digits.len() > 8 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Fault::new(
            Code::TextSyntax,
            format!("invalid CRC-32 hexadecimal value: {raw}"),
        ));
    }
    u32::from_str_radix(digits, 16)
        .map_err(|_| Fault::new(Code::TextSyntax, format!("invalid CRC-32: {raw}")))
}

fn parse_hex_u64(raw: &str, label: &str) -> Result<u64> {
    let digits = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")).unwrap_or(raw);
    if digits.is_empty() || digits.len() > 16 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Fault::new(
            Code::TextSyntax,
            format!("invalid {label} hexadecimal value: {raw}"),
        ));
    }
    u64::from_str_radix(digits, 16)
        .map_err(|_| Fault::new(Code::TextSyntax, format!("invalid {label}: {raw}")))
}

/// Small extension so the parser can consume an optional trailing token while
/// `Tokens::finish` still rejects genuinely extra tokens.
trait OptionalToken {
    fn next_optional(&mut self) -> Option<&str>;
}

impl<'a> OptionalToken for Tokens<'a> {
    fn next_optional(&mut self) -> Option<&'a str> {
        self.token("optional digest").ok()
    }
}
