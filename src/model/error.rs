use std::fmt;
use std::io;

pub type Result<T> = std::result::Result<T, Fault>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Code {
    Io,
    Truncated,
    FileHeader,
    Directory,
    GroupHeader,
    Layout,
    Integrity,
    Budget,
    WorkBudget,
    WordRange,
    Scale,
    Calibration,
    Hierarchy,
    TextSyntax,
    Selection,
    Projection,
    Conflict,
    Publication,
}

impl Code {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Io => "io",
            Self::Truncated => "truncated",
            Self::FileHeader => "file-header",
            Self::Directory => "directory",
            Self::GroupHeader => "group-header",
            Self::Layout => "layout",
            Self::Integrity => "integrity",
            Self::Budget => "budget",
            Self::WorkBudget => "work-budget",
            Self::WordRange => "word-range",
            Self::Scale => "scale",
            Self::Calibration => "calibration",
            Self::Hierarchy => "hierarchy",
            Self::TextSyntax => "text-syntax",
            Self::Selection => "selection",
            Self::Projection => "projection",
            Self::Conflict => "conflict",
            Self::Publication => "publication",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fault {
    pub code: Code,
    pub offset: Option<u64>,
    pub group: Option<u32>,
    pub line: Option<u64>,
    pub detail: String,
}

impl Fault {
    pub fn new(code: Code, detail: impl Into<String>) -> Self {
        Self {
            code,
            offset: None,
            group: None,
            line: None,
            detail: detail.into(),
        }
    }

    pub fn at(mut self, offset: u64) -> Self {
        self.offset.get_or_insert(offset);
        self
    }

    pub fn in_group(mut self, group: u32) -> Self {
        self.group.get_or_insert(group);
        self
    }

    pub fn on_line(mut self, line: u64) -> Self {
        self.line.get_or_insert(line);
        self
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}", self.code.name())?;
        if let Some(group) = self.group {
            write!(out, " group={group}")?;
        }
        if let Some(offset) = self.offset {
            write!(out, " offset={offset}")?;
        }
        if let Some(line) = self.line {
            write!(out, " line={line}")?;
        }
        write!(out, ": {}", self.detail)
    }
}

impl std::error::Error for Fault {}

impl From<io::Error> for Fault {
    fn from(error: io::Error) -> Self {
        let code = if error.kind() == io::ErrorKind::UnexpectedEof {
            Code::Truncated
        } else {
            Code::Io
        };
        Self::new(code, error.to_string())
    }
}
