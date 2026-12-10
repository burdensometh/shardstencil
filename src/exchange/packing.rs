use super::lexer::{Lines, Tokens};
use super::profile::{parse_channel, parse_order};
use crate::archive::ArchiveWriter;
use crate::model::{Channel, Code, Fault, Group, Layout, Limits, Order, Result, Version, Word};
use std::io::{BufRead, Seek, Write};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImportSummary {
    pub version: Version,
    pub groups: u32,
    pub rows: u64,
    pub text_bytes: u64,
}

struct Declared {
    id: u32,
    parent: Option<u32>,
    order: Order,
    channels: Vec<Channel>,
}

impl Declared {
    fn parse(mut tokens: Tokens<'_>) -> Result<Self> {
        let id = tokens.number("group id")?;
        let parent = match tokens.token("parent id or '-'")? {
            "-" => None,
            value => Some(
                value
                    .parse()
                    .map_err(|_| Fault::new(Code::TextSyntax, "invalid parent id"))?,
            ),
        };
        let order = parse_order(tokens.token("byte order")?)?;
        tokens.finish()?;
        Ok(Self {
            id,
            parent,
            order,
            channels: Vec::new(),
        })
    }

    fn channel(&mut self, mut tokens: Tokens<'_>, limit: u16) -> Result<()> {
        Limits::bound("channels", self.channels.len() as u64 + 1, u64::from(limit))?;
        let channel = parse_channel(&mut tokens)?;
        tokens.finish()?;
        if self
            .channels
            .iter()
            .any(|existing| existing.id == channel.id)
        {
            return Err(Fault::new(
                Code::Layout,
                format!("duplicate channel {}", channel.id),
            ));
        }
        self.channels.push(channel);
        Ok(())
    }

    fn group(self) -> Result<Group> {
        Group::new(
            self.id,
            self.parent,
            self.order,
            Layout::new(self.channels)?,
        )
    }
}

enum TextState {
    Between,
    Declarations(Declared),
    Rows { id: u32, columns: usize },
}

struct Parser<W> {
    writer: ArchiveWriter<W>,
    state: TextState,
    groups: u32,
    rows: u64,
    max_channels: u16,
}

impl<W: Write + Seek> Parser<W> {
    fn line(&mut self, text: &str) -> Result<()> {
        let mut tokens = Tokens::new(text);
        let keyword = tokens.token("command")?;
        let id = match &self.state {
            TextState::Declarations(declaration) => Some(declaration.id),
            TextState::Rows { id, .. } => Some(*id),
            TextState::Between => None,
        };
        let result = self.command(keyword, tokens);
        result.map_err(|fault| match id {
            Some(id) => fault.in_group(id),
            None => fault,
        })
    }

    fn command(&mut self, keyword: &str, mut tokens: Tokens<'_>) -> Result<()> {
        match (&mut self.state, keyword) {
            (TextState::Between, "group") => {
                self.state = TextState::Declarations(Declared::parse(tokens)?);
            }
            (TextState::Declarations(declaration), "channel") => {
                declaration.channel(tokens, self.max_channels)?;
            }
            (TextState::Declarations(_), "data") => {
                tokens.finish()?;
                let TextState::Declarations(declaration) =
                    std::mem::replace(&mut self.state, TextState::Between)
                else {
                    unreachable!();
                };
                let id = declaration.id;
                let columns = declaration.channels.len();
                let group = declaration.group().map_err(|fault| fault.in_group(id))?;
                self.writer.begin(group)?;
                self.state = TextState::Rows { id, columns };
            }
            (TextState::Rows { columns, .. }, "row") => {
                let mut words = Vec::with_capacity(*columns);
                for _ in 0..*columns {
                    words.push(Word::new(tokens.number("raw word")?)?);
                }
                tokens.finish()?;
                self.writer.row(&words)?;
                self.rows += 1;
            }
            (TextState::Rows { .. }, "end") => {
                tokens.finish()?;
                self.writer.end()?;
                self.groups += 1;
                self.state = TextState::Between;
            }
            _ => {
                let expected = match self.state {
                    TextState::Between => "group",
                    TextState::Declarations(_) => "channel or data",
                    TextState::Rows { .. } => "row or end",
                };
                return Err(Fault::new(
                    Code::TextSyntax,
                    format!("unexpected {keyword}; expected {expected}"),
                ));
            }
        }
        Ok(())
    }

    fn finish(self, version: Version, text_bytes: u64) -> Result<ImportSummary> {
        if !matches!(self.state, TextState::Between) {
            return Err(Fault::new(Code::TextSyntax, "input ended inside a group"));
        }
        self.writer.finish()?;
        Ok(ImportSummary {
            version,
            groups: self.groups,
            rows: self.rows,
            text_bytes,
        })
    }
}

pub fn pack(
    input: impl BufRead,
    output: impl Write + Seek,
    required_version: Option<Version>,
    limits: Limits,
) -> Result<ImportSummary> {
    pack_inner(input, output, required_version, limits, None)
}

/// Pack shardtext into a paged archive with independently checksummed pages of
/// roughly `page_size` payload bytes.
pub fn pack_paged(
    input: impl BufRead,
    output: impl Write + Seek,
    required_version: Option<Version>,
    limits: Limits,
    page_size: usize,
) -> Result<ImportSummary> {
    pack_inner(input, output, required_version, limits, Some(page_size))
}

fn pack_inner(
    input: impl BufRead,
    output: impl Write + Seek,
    required_version: Option<Version>,
    limits: Limits,
    page_size: Option<usize>,
) -> Result<ImportSummary> {
    limits.validate()?;
    let mut lines = Lines::new(input, limits.text_line_bytes, limits.work_bytes);
    let version = loop {
        let number = lines.number() + 1;
        match lines.advance()? {
            Some("") => {}
            Some("shardtext 1") => break Version::V1,
            Some("shardtext 2") => break Version::V2,
            _ => {
                return Err(
                    Fault::new(Code::TextSyntax, "expected shardtext 1 or shardtext 2")
                        .on_line(number),
                )
            }
        }
    };
    if required_version.is_some_and(|required| required != version) {
        return Err(Fault::new(
            Code::Conflict,
            "input text version differs from the required version",
        )
        .on_line(lines.number()));
    }
    let writer = match page_size {
        Some(page_size) => ArchiveWriter::new_paged(output, version, limits, page_size)?,
        None => ArchiveWriter::new(output, version, limits)?,
    };
    let mut parser = Parser {
        writer,
        state: TextState::Between,
        groups: 0,
        rows: 0,
        max_channels: limits.channels,
    };
    loop {
        let number = lines.number() + 1;
        let Some(text) = lines.advance()? else {
            return parser
                .finish(version, lines.bytes())
                .map_err(|fault| fault.on_line(number));
        };
        if !text.is_empty() {
            parser.line(text).map_err(|fault| fault.on_line(number))?;
        }
    }
}
