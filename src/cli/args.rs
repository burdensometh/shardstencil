use super::help;
use crate::exchange::{ProfileMode, Sample};
use crate::model::{
    Bound, Code, Fault, Limits, MeasurementRange, Result, RowRange, Scope, Selection, Version,
};
use crate::report::{BoundaryReportFormat, CompareMode, ExportFormat, LocationRequest, SliceMode};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::str::FromStr;

pub(super) enum Operation {
    Help(Option<String>),
    Version,
    Pack {
        input: PathBuf,
        output: PathBuf,
        version: Option<Version>,
    },
    Unpack {
        input: PathBuf,
        output: Option<PathBuf>,
    },
    Sample {
        output: Option<PathBuf>,
        sample: Sample,
    },
    Audit {
        input: PathBuf,
        scope: Scope,
        layout: bool,
        json: bool,
        boundaries: Option<PathBuf>,
    },
    Export {
        input: PathBuf,
        output: Option<PathBuf>,
        selection: Selection,
        format: ExportFormat,
        display: Option<u8>,
        predicate: MeasurementRange,
        boundaries: Option<PathBuf>,
    },
    Statistics {
        input: PathBuf,
        selection: Selection,
        predicate: MeasurementRange,
    },
    Locate {
        input: PathBuf,
        location: LocationRequest,
        detail: bool,
        boundaries: Option<PathBuf>,
    },
    Compare {
        left: PathBuf,
        right: PathBuf,
        mode: CompareMode,
        scope: Scope,
        limit: usize,
    },
    Recover {
        input: PathBuf,
        output: PathBuf,
        boundaries: Option<PathBuf>,
    },
    Boundaries {
        input: PathBuf,
        output: Option<PathBuf>,
    },
    BoundaryVerify {
        input: PathBuf,
        list: PathBuf,
        report: Option<PathBuf>,
        format: BoundaryReportFormat,
        layout: bool,
        export: Option<PathBuf>,
        export_format: ExportFormat,
        recover: Option<PathBuf>,
        selection: Selection,
        predicate: MeasurementRange,
        display: Option<u8>,
    },
    Convert {
        input: PathBuf,
        output: PathBuf,
        version: Version,
        scale: Option<u8>,
    },
    Profile {
        input: PathBuf,
        scope: Scope,
        output: Option<PathBuf>,
    },
    Reprofile {
        input: PathBuf,
        profile: PathBuf,
        output: PathBuf,
        mode: ProfileMode,
    },
    Slice {
        input: PathBuf,
        output: PathBuf,
        selection: Selection,
        mode: SliceMode,
    },
}

pub(super) struct Request {
    pub operation: Operation,
    pub limits: Limits,
    pub meter: bool,
}

enum Kind {
    Switch,
    Value,
}

fn kind(token: &str) -> Option<Kind> {
    match token {
        "meter" | "layout" | "help" | "detail" | "require-channels" => Some(Kind::Switch),
        "file-bytes" | "group-bytes" | "groups" | "max-channels" | "max-rows" | "depth"
        | "work-bytes" | "page-bytes" | "line-bytes" | "group" | "tree" | "rows" | "channels"
        | "format" | "display" | "version" | "extra-rows" | "row" | "channel" | "mode"
        | "report-limit" | "scale" | "min" | "max" | "unit" | "boundaries" | "boundary-list"
        | "manifest" | "report" | "export" | "export-format" | "recover" | "recover-out" => {
            Some(Kind::Value)
        }
        _ => None,
    }
}

struct Arguments {
    flags: BTreeSet<String>,
    values: BTreeMap<String, OsString>,
    paths: Vec<PathBuf>,
}

impl Arguments {
    fn parse(input: impl Iterator<Item = OsString>) -> Result<Self> {
        let mut options = Self {
            flags: BTreeSet::new(),
            values: BTreeMap::new(),
            paths: Vec::new(),
        };
        let mut input = input.peekable();
        let mut positional_only = false;
        while let Some(value) = input.next() {
            if !positional_only && value == "--" {
                positional_only = true;
                continue;
            }
            let option = if positional_only {
                None
            } else {
                value.to_str().and_then(|value| value.strip_prefix("--"))
            };
            if let Some(option) = option {
                let class =
                    kind(option).ok_or_else(|| usage(format!("unknown option --{option}")))?;
                match class {
                    Kind::Switch => {
                        if !options.flags.insert(option.to_owned()) {
                            return Err(usage(format!("repeated switch --{option}")));
                        }
                    }
                    Kind::Value => {
                        if input
                            .peek()
                            .and_then(|value| value.to_str())
                            .is_some_and(|value| value.starts_with("--"))
                        {
                            return Err(usage(format!("missing value for --{option}")));
                        }
                        let argument = input
                            .next()
                            .ok_or_else(|| usage(format!("missing value for --{option}")))?;
                        if options.values.insert(option.to_owned(), argument).is_some() {
                            return Err(usage(format!("repeated option --{option}")));
                        }
                    }
                }
            } else {
                options.paths.push(PathBuf::from(value));
            }
        }
        Ok(options)
    }

    fn take(&mut self, name: &str) -> Result<Option<String>> {
        self.values
            .remove(name)
            .map(|value| {
                value
                    .into_string()
                    .map_err(|_| usage(format!("--{name} requires a UTF-8 value")))
            })
            .transpose()
    }

    fn number<T: FromStr>(&mut self, name: &str) -> Result<Option<T>> {
        self.take(name)?
            .map(|value| {
                number(&value)
                    .ok_or_else(|| usage(format!("invalid integer for --{name}: {value}")))
            })
            .transpose()
    }

    fn required_number<T: FromStr>(&mut self, name: &str) -> Result<T> {
        self.number(name)?
            .ok_or_else(|| usage(format!("missing required option --{name}")))
    }

    fn version(&mut self) -> Result<Option<Version>> {
        self.take("version")?
            .map(|version| match version.as_str() {
                "1" => Ok(Version::V1),
                "2" => Ok(Version::V2),
                _ => Err(usage("--version must be 1 or 2")),
            })
            .transpose()
    }

    fn digit_places(&mut self, name: &str) -> Result<Option<u8>> {
        let value = self.number(name)?;
        if value.is_some_and(|places| places > 18) {
            Err(usage(format!("--{name} must be between 0 and 18")))
        } else {
            Ok(value)
        }
    }

    fn scope(&mut self) -> Result<Scope> {
        match (self.number("group")?, self.number("tree")?) {
            (Some(0), _) | (_, Some(0)) => Err(usage("group id must be positive")),
            (Some(_), Some(_)) => Err(usage("--group and --tree are mutually exclusive")),
            (Some(id), None) => Ok(Scope::Group(id)),
            (None, Some(id)) => Ok(Scope::Subtree(id)),
            (None, None) => Ok(Scope::All),
        }
    }

    fn selection(&mut self) -> Result<Selection> {
        let scope = self.scope()?;
        let rows = self
            .take("rows")?
            .map_or(Ok(RowRange::default()), |value| parse_range(&value))?;
        let channels = self
            .take("channels")?
            .map_or(Ok(BTreeSet::new()), |value| parse_channels(&value))?;
        let require_channels = self.flags.remove("require-channels");
        if require_channels && channels.is_empty() {
            return Err(usage("--require-channels needs a --channels list"));
        }
        Ok(Selection {
            scope,
            rows,
            channels,
            require_channels,
        })
    }

    fn measurement_range(&mut self) -> Result<MeasurementRange> {
        let lower = self
            .take("min")?
            .map(|literal| literal.parse().map(Bound::Included))
            .transpose()?;
        let upper = self
            .take("max")?
            .map(|literal| literal.parse().map(Bound::Excluded))
            .transpose()?;
        MeasurementRange::new(lower, upper, self.number("unit")?)
    }

    fn audit_json(&mut self) -> Result<bool> {
        match self.take("format")?.as_deref() {
            None | Some("text") => Ok(false),
            Some("jsonl") => Ok(true),
            _ => Err(usage("audit --format must be text or jsonl")),
        }
    }

    /// The explicit group-boundary list path, accepted under the primary
    /// `--boundaries` name and two aliases.
    fn boundary_list(&mut self) -> Result<Option<PathBuf>> {
        Ok(self
            .take("boundaries")?
            .or(self.take("boundary-list")?)
            .or(self.take("manifest")?)
            .map(PathBuf::from))
    }

    fn output_format(&mut self) -> Result<ExportFormat> {
        match self.take("format")?.as_deref() {
            None | Some("csv") => Ok(ExportFormat::Csv),
            Some("jsonl") => Ok(ExportFormat::JsonLines),
            _ => Err(usage("--format must be csv or jsonl")),
        }
    }

    fn limits(&mut self) -> Result<Limits> {
        let defaults = Limits::default();
        Limits {
            file_bytes: self.number("file-bytes")?.unwrap_or(defaults.file_bytes),
            group_bytes: self.number("group-bytes")?.unwrap_or(defaults.group_bytes),
            groups: self.number("groups")?.unwrap_or(defaults.groups),
            channels: self.number("max-channels")?.unwrap_or(defaults.channels),
            rows: self.number("max-rows")?.unwrap_or(defaults.rows),
            depth: self.number("depth")?.unwrap_or(defaults.depth),
            work_bytes: self.number("work-bytes")?.unwrap_or(defaults.work_bytes),
            page_bytes: self.number("page-bytes")?.unwrap_or(defaults.page_bytes),
            text_line_bytes: self
                .number("line-bytes")?
                .unwrap_or(defaults.text_line_bytes),
        }
        .validate()
    }

    fn paths(&mut self, minimum: usize, maximum: usize) -> Result<std::vec::IntoIter<PathBuf>> {
        if !(minimum..=maximum).contains(&self.paths.len()) {
            return Err(usage(format!(
                "expected {minimum}..={maximum} path arguments"
            )));
        }
        Ok(std::mem::take(&mut self.paths).into_iter())
    }

    fn one(&mut self) -> Result<PathBuf> {
        Ok(self.paths(1, 1)?.next().expect("validated arity"))
    }

    fn pair(&mut self) -> Result<(PathBuf, PathBuf)> {
        let mut paths = self.paths(2, 2)?;
        Ok((
            paths.next().expect("validated arity"),
            paths.next().expect("validated arity"),
        ))
    }

    fn maybe_pair(&mut self) -> Result<(PathBuf, Option<PathBuf>)> {
        let mut paths = self.paths(1, 2)?;
        Ok((paths.next().expect("validated arity"), paths.next()))
    }

    fn finish(self, command: &str) -> Result<()> {
        if let Some(flag) = self.flags.into_iter().next() {
            return Err(usage(format!("{command} does not use --{flag}")));
        }
        if let Some((option, _)) = self.values.into_iter().next() {
            return Err(usage(format!("{command} does not use --{option}")));
        }
        Ok(())
    }
}

impl Request {
    pub fn parse(input: impl IntoIterator<Item = OsString>) -> Result<Self> {
        let mut input = input.into_iter();
        let verb = input.next().unwrap_or_else(|| OsString::from("help"));
        let verb = verb
            .to_str()
            .ok_or_else(|| usage("command must be UTF-8"))?;
        if matches!(verb, "help" | "--help" | "-h") {
            let topic = input
                .next()
                .map(OsString::into_string)
                .transpose()
                .map_err(|_| usage("help topic must be UTF-8"))?;
            if input.next().is_some() || topic.as_deref().is_some_and(|topic| !help::known(topic)) {
                return Err(usage("expected a known command name after help"));
            }
            return Ok(Self {
                operation: Operation::Help(topic),
                limits: Limits::default(),
                meter: false,
            });
        }
        if matches!(verb, "version" | "--version" | "-V") {
            if input.next().is_some() {
                return Err(usage("version takes no arguments"));
            }
            return Ok(Self {
                operation: Operation::Version,
                limits: Limits::default(),
                meter: false,
            });
        }
        if !help::known(verb) {
            return Err(usage(format!("unknown command {verb}")));
        }
        let mut options = Arguments::parse(input)?;
        if options.flags.remove("help") {
            return Ok(Self {
                operation: Operation::Help(Some(verb.to_owned())),
                limits: Limits::default(),
                meter: false,
            });
        }
        let meter = options.flags.remove("meter");
        let limits = options.limits()?;
        let operation = Self::operation(verb, &mut options)?;
        options.finish(verb)?;
        Ok(Self {
            operation,
            limits,
            meter,
        })
    }

    fn operation(verb: &str, options: &mut Arguments) -> Result<Operation> {
        let operation = match verb {
            "pack" => {
                let (input, output) = options.pair()?;
                Operation::Pack {
                    input,
                    output: required_file(output)?,
                    version: options.version()?,
                }
            }
            "unpack" => {
                let (input, output) = options.maybe_pair()?;
                Operation::Unpack {
                    input,
                    output: optional_file(output),
                }
            }
            "sample" => {
                let output = options.paths(0, 1)?.next();
                let version = options.version()?.unwrap_or(Version::V2);
                let extra_rows = options.number("extra-rows")?.unwrap_or(0);
                Operation::Sample {
                    output: optional_file(output),
                    sample: Sample {
                        version,
                        extra_rows,
                    },
                }
            }
            "audit" => Operation::Audit {
                input: options.one()?,
                scope: options.scope()?,
                layout: options.flags.remove("layout"),
                json: options.audit_json()?,
                boundaries: options.boundary_list()?,
            },
            "export" => {
                let (input, output) = options.maybe_pair()?;
                Operation::Export {
                    input,
                    output: optional_file(output),
                    selection: options.selection()?,
                    format: options.output_format()?,
                    display: options.digit_places("display")?,
                    predicate: options.measurement_range()?,
                    boundaries: options.boundary_list()?,
                }
            }
            "stats" => Operation::Statistics {
                input: options.one()?,
                selection: options.selection()?,
                predicate: options.measurement_range()?,
            },
            "locate" => Operation::Locate {
                input: options.one()?,
                detail: options.flags.remove("detail"),
                location: LocationRequest {
                    group: options.required_number("group")?,
                    row: options.required_number("row")?,
                    channel: options.required_number("channel")?,
                },
                boundaries: options.boundary_list()?,
            },
            "compare" => {
                let (left, right) = options.pair()?;
                let mode = match options.take("mode")?.as_deref() {
                    None | Some("measurement") => CompareMode::Measurement,
                    Some("representation") => CompareMode::Representation,
                    _ => return Err(usage("--mode must be measurement or representation")),
                };
                let limit = options.number("report-limit")?.unwrap_or(50);
                Operation::Compare {
                    left,
                    right,
                    mode,
                    scope: options.scope()?,
                    limit,
                }
            }
            "recover" => {
                let (input, output) = options.pair()?;
                Operation::Recover {
                    input,
                    output: required_file(output)?,
                    boundaries: options.boundary_list()?,
                }
            }
            "boundaries" | "boundary-list" | "manifest" => {
                let mut paths = options.paths(1, 2)?;
                let input = paths.next().expect("validated arity");
                let output = optional_file(paths.next());
                Operation::Boundaries { input, output }
            }
            "verify-boundaries" | "verify_boundaries" | "boundary-verify"
            | "verify-boundary" | "repair" | "salvage" => {
                let list = options
                    .boundary_list()?
                    .ok_or_else(|| usage("verify-boundaries requires --boundaries LIST"))?;
                let format = match options.take("format")?.as_deref() {
                    None | Some("text") => BoundaryReportFormat::Text,
                    Some("jsonl") => BoundaryReportFormat::Jsonl,
                    _ => return Err(usage("--format must be text or jsonl")),
                };
                let export_format = match options.take("export-format")?.as_deref() {
                    None | Some("jsonl") => ExportFormat::JsonLines,
                    Some("csv") => ExportFormat::Csv,
                    _ => return Err(usage("--export-format must be csv or jsonl")),
                };
                Operation::BoundaryVerify {
                    input: options.one()?,
                    list,
                    report: options.take("report")?.map(PathBuf::from),
                    format,
                    layout: options.flags.remove("layout"),
                    export: options.take("export")?.map(PathBuf::from),
                    export_format,
                    recover: options
                        .take("recover-out")?
                        .or(options.take("recover")?)
                        .map(PathBuf::from),
                    selection: options.selection()?,
                    predicate: options.measurement_range()?,
                    display: options.digit_places("display")?,
                }
            }
            "convert" => {
                let (input, output) = options.pair()?;
                let version = options
                    .version()?
                    .ok_or_else(|| usage("convert requires --version"))?;
                Operation::Convert {
                    input,
                    output: required_file(output)?,
                    version,
                    scale: options.digit_places("scale")?,
                }
            }
            "profile" => {
                let (input, output) = options.maybe_pair()?;
                Operation::Profile {
                    input,
                    scope: options.scope()?,
                    output: optional_file(output),
                }
            }
            "reprofile" => {
                let mut paths = options.paths(3, 3)?;
                let input = paths.next().expect("validated arity");
                let profile = paths.next().expect("validated arity");
                let output = required_file(paths.next().expect("validated arity"))?;
                let mode = match options.take("mode")?.as_deref() {
                    None | Some("measurement") => ProfileMode::PreserveMeasurements,
                    Some("raw") => ProfileMode::PreserveWords,
                    _ => return Err(usage("--mode must be measurement or raw")),
                };
                Operation::Reprofile {
                    input,
                    profile,
                    output,
                    mode,
                }
            }
            "slice" => {
                let (input, output) = options.pair()?;
                let mode = match options.take("mode")?.as_deref() {
                    None | Some("ancestry") => SliceMode::KeepAncestors,
                    Some("standalone") => SliceMode::Standalone,
                    _ => return Err(usage("--mode must be ancestry or standalone")),
                };
                Operation::Slice {
                    input,
                    output: required_file(output)?,
                    selection: options.selection()?,
                    mode,
                }
            }
            _ => return Err(usage(format!("unknown command {verb}"))),
        };
        Ok(operation)
    }
}

fn number<T: FromStr>(value: &str) -> Option<T> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn parse_range(raw: &str) -> Result<RowRange> {
    let (start, stop) = raw
        .split_once(':')
        .ok_or_else(|| usage("--rows requires start:stop"))?;
    let start = if start.is_empty() {
        0
    } else {
        number(start).ok_or_else(|| usage("invalid row start"))?
    };
    let stop = if stop.is_empty() {
        None
    } else {
        Some(number(stop).ok_or_else(|| usage("invalid row stop"))?)
    };
    RowRange::new(start, stop)
}

fn parse_channels(raw: &str) -> Result<BTreeSet<u32>> {
    let mut selected = BTreeSet::new();
    for id in raw.split(',') {
        let id = number(id)
            .filter(|id| *id != 0)
            .ok_or_else(|| usage("invalid channel id"))?;
        if !selected.insert(id) {
            return Err(usage(format!("repeated channel {id}")));
        }
    }
    Ok(selected)
}

fn required_file(output: PathBuf) -> Result<PathBuf> {
    if output.as_os_str() == OsStr::new("-") {
        return Err(usage("archive output must be a new file path"));
    }
    Ok(output)
}

fn optional_file(path: Option<PathBuf>) -> Option<PathBuf> {
    path.filter(|path| path.as_os_str() != OsStr::new("-"))
}

fn usage(message: impl Into<String>) -> Fault {
    Fault::new(Code::Selection, message)
}
