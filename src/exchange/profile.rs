use super::lexer::{Lines, Tokens};
use crate::model::{Calibration, Channel, Code, Fault, Group, Limits, Order, Result, Width, Word};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Write};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum ReservedEdit {
    /// The line omitted the token: inherit the source declaration so a
    /// re-measurement keeps its failure identity.
    #[default]
    Unspecified,
    Clear,
    Set(Word),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ProfileMode {
    #[default]
    PreserveMeasurements,
    PreserveWords,
}

#[derive(Debug, Default)]
pub struct ProfilePlan {
    edits: BTreeMap<u32, GroupEdit>,
}

#[derive(Debug, Default)]
struct GroupEdit {
    order: Option<(Order, u64)>,
    channels: BTreeMap<u32, (Channel, ReservedEdit, u64)>,
}

pub struct AppliedProfile {
    pub source: Group,
    pub target: Group,
    mode: ProfileMode,
}

impl ProfilePlan {
    pub fn parse(input: impl BufRead, limits: Limits) -> Result<Self> {
        limits.validate()?;
        let mut lines = Lines::new(input, limits.text_line_bytes, limits.work_bytes);
        let mut plan = Self::default();
        let mut header = false;
        loop {
            let line = lines.number() + 1;
            let Some(text) = lines.advance()? else {
                break;
            };
            if text.is_empty() {
                continue;
            }
            if !header {
                if text != "shardprofile 1" {
                    return Err(
                        Fault::new(Code::TextSyntax, "expected shardprofile 1").on_line(line)
                    );
                }
                header = true;
            } else {
                plan.command(Tokens::new(text), line, limits)
                    .map_err(|fault| fault.on_line(line))?;
            }
        }
        if !header {
            return Err(Fault::new(
                Code::TextSyntax,
                "missing shardprofile 1 header",
            ));
        }
        Ok(plan)
    }

    fn command(&mut self, mut tokens: Tokens<'_>, line: u64, limits: Limits) -> Result<()> {
        let command = tokens.token("group or channel")?;
        let group = tokens.number("group id")?;
        if group == 0 {
            return Err(Fault::new(
                Code::Hierarchy,
                "profile group id must be positive",
            ));
        }
        if !self.edits.contains_key(&group) {
            Limits::bound(
                "profile groups",
                self.edits.len() as u64 + 1,
                u64::from(limits.groups),
            )?;
        }
        let edit = self.edits.entry(group).or_default();
        match command {
            "group" => {
                if edit.order.is_some() {
                    return Err(
                        Fault::new(Code::Conflict, "repeated profile group order").in_group(group)
                    );
                }
                let order = parse_order(tokens.token("byte order")?)?;
                tokens.finish()?;
                edit.order = Some((order, line));
            }
            "channel" => {
                let (channel, reserved) = parse_channel_edit(&mut tokens)?;
                tokens.finish()?;
                Limits::bound(
                    "profile channels",
                    edit.channels.len() as u64 + 1,
                    u64::from(limits.channels),
                )?;
                if edit
                    .channels
                    .insert(channel.id, (channel, reserved, line))
                    .is_some()
                {
                    return Err(
                        Fault::new(Code::Conflict, "repeated profile channel").in_group(group)
                    );
                }
            }
            _ => {
                return Err(Fault::new(
                    Code::TextSyntax,
                    format!("unknown profile command {command}"),
                ))
            }
        }
        Ok(())
    }

    pub fn check_groups(&self, groups: impl IntoIterator<Item = u32>) -> Result<()> {
        let known: BTreeSet<_> = groups.into_iter().collect();
        for (&id, edit) in &self.edits {
            if !known.contains(&id) {
                let line = edit
                    .order
                    .map(|(_, line)| line)
                    .into_iter()
                    .chain(edit.channels.values().map(|(_, _, line)| *line))
                    .min()
                    .expect("edit source line");
                return Err(
                    Fault::new(Code::Selection, "profile group is absent in source")
                        .in_group(id)
                        .on_line(line),
                );
            }
        }
        Ok(())
    }

    pub fn apply(&self, source: &Group, mode: ProfileMode) -> Result<AppliedProfile> {
        let Some(edit) = self.edits.get(&source.id) else {
            return Ok(AppliedProfile {
                source: source.clone(),
                target: source.clone(),
                mode,
            });
        };
        let mut channels = source.layout.channels().to_vec();
        for (&id, &(mut channel, reserved, line)) in &edit.channels {
            let column = source.layout.column(id).ok_or_else(|| {
                Fault::new(
                    Code::Selection,
                    format!("profile channel {id} is absent in source"),
                )
                .in_group(source.id)
                .on_line(line)
            })?;
            if mode == ProfileMode::PreserveMeasurements && channels[column].unit != channel.unit {
                return Err(Fault::new(
                    Code::Scale,
                    format!("cannot carry measurement across unit codes on channel {id}"),
                )
                .in_group(source.id)
                .on_line(line));
            }
            channel.reserved = match reserved {
                ReservedEdit::Unspecified => channels[column].reserved,
                ReservedEdit::Clear => None,
                ReservedEdit::Set(word) => Some(word),
            };
            channels[column] = channel;
        }
        let order = edit.order.map_or(source.order, |(order, _)| order);
        let layout = crate::model::Layout::new(channels)?;
        let target = Group::new(source.id, source.parent, order, layout)?;
        Ok(AppliedProfile {
            source: source.clone(),
            target,
            mode,
        })
    }

    pub fn write_group(mut output: impl Write, group: &Group) -> Result<()> {
        writeln!(output, "group {} {}", group.id, group.order.name())?;
        for channel in group.layout.channels() {
            write!(
                output,
                "channel {} {} {} {} {} {} {}",
                group.id,
                channel.id,
                channel.word_type(),
                channel.calibration.gain(),
                channel.calibration.bias(),
                channel.calibration.places(),
                channel.unit
            )?;
            if let Some(reserved) = channel.reserved {
                write!(output, " {}", reserved.value())?;
            }
            writeln!(output)?;
        }
        Ok(())
    }
}

impl AppliedProfile {
    pub fn word(&self, column: usize, raw: Word) -> Result<Word> {
        self.word_at(column, raw, None)
    }

    pub fn word_at(&self, column: usize, raw: Word, offset: Option<u64>) -> Result<Word> {
        let source = self.source.layout.channels().get(column).ok_or_else(|| {
            Fault::new(Code::Layout, "column outside source profile").in_group(self.source.id)
        })?;
        let target = self.target.layout.channels()[column];
        // A failure code carries no measurement, so it keeps its identity
        // instead of being pushed through the calibration inverse below.
        if source.invalid(raw) {
            return self.carry_invalid(*source, target, raw);
        }
        let replaced = if self.mode == ProfileMode::PreserveWords
            || target.calibration == source.calibration
        {
            raw
        } else {
            target
                .calibration
                .inverse_exact(source.calibration.apply(raw))
                .map_err(|fault| {
                    Fault::new(
                        fault.code,
                        format!("channel {}: {}", source.id, fault.detail),
                    )
                    .in_group(self.source.id)
                })?
        };
        // A real measurement must never become indistinguishable from a
        // failure, so a target code that collides with it rejects the edit.
        if target.invalid(replaced) {
            let fault = Fault::new(
                Code::Reserved,
                format!(
                    "channel {}: real measurement raw {} encodes to target reserved code {}",
                    source.id,
                    raw.value(),
                    replaced.value()
                ),
            )
            .in_group(self.source.id);
            return Err(match offset {
                Some(offset) => fault.at(offset),
                None => fault,
            });
        }
        target
            .validate_word(replaced)
            .map_err(|fault| fault.in_group(self.source.id))?;
        Ok(replaced)
    }

    fn carry_invalid(
        &self,
        source: crate::model::Channel,
        target: crate::model::Channel,
        raw: Word,
    ) -> Result<Word> {
        let width_error = |fault: Fault| {
            Fault::new(
                fault.code,
                format!(
                    "channel {}: source failure code {} does not fit the target width",
                    source.id,
                    raw.value()
                ),
            )
            .in_group(self.source.id)
        };
        if self.mode == ProfileMode::PreserveWords {
            // Raw mode keeps every source word verbatim; if the target still
            // declares the same code it remains a failure by representation.
            target.validate_word(raw).map_err(width_error)?;
            return Ok(raw);
        }
        match target.reserved {
            Some(reserved) => Ok(reserved),
            None => Err(Fault::new(
                Code::Reserved,
                format!(
                    "channel {}: target profile declares no reserved code, so raw {} cannot remain a failure",
                    source.id,
                    raw.value()
                ),
            )
            .in_group(self.source.id)),
        }
    }
}

pub(super) fn parse_order(value: &str) -> Result<Order> {
    match value {
        "le" => Ok(Order::Little),
        "be" => Ok(Order::Big),
        _ => Err(Fault::new(Code::TextSyntax, "expected le or be")),
    }
}

pub(super) fn parse_channel(tokens: &mut Tokens<'_>) -> Result<Channel> {
    Ok(parse_channel_edit(tokens)?.0)
}

fn parse_channel_edit(tokens: &mut Tokens<'_>) -> Result<(Channel, ReservedEdit)> {
    let id = tokens.number("channel id")?;
    if id == 0 {
        return Err(Fault::new(Code::Layout, "channel id must be positive"));
    }
    let shape = tokens.token("word type")?;
    let signedness = if shape.starts_with('i') {
        crate::model::Signedness::Signed
    } else if shape.starts_with('u') {
        crate::model::Signedness::Unsigned
    } else {
        return Err(Fault::new(
            Code::TextSyntax,
            "word type must start with i or u",
        ));
    };
    let bits = shape[1..]
        .parse::<u8>()
        .map_err(|_| Fault::new(Code::TextSyntax, "invalid word width"))?;
    if bits % 8 != 0 {
        return Err(Fault::new(
            Code::TextSyntax,
            "word width must be a whole number of bytes",
        ));
    }
    let width = Width::from_bytes(bits / 8)?;
    let gain = tokens.number("gain")?;
    let bias = tokens.number("bias")?;
    let places = tokens.number("scale places")?;
    let unit = tokens.number("unit code")?;
    let reserved = match tokens.optional() {
        None => ReservedEdit::Unspecified,
        Some("-") => ReservedEdit::Clear,
        Some(value) => ReservedEdit::Set(Word::new(value.parse().map_err(|_| {
            Fault::new(Code::TextSyntax, format!("invalid reserved code: {value}"))
        })?)?),
    };
    Ok((
        Channel {
            id,
            width,
            signedness,
            calibration: Calibration::new(gain, bias, places)?,
            unit,
            reserved: match reserved {
                ReservedEdit::Set(word) => Some(word),
                ReservedEdit::Unspecified | ReservedEdit::Clear => None,
            },
        },
        reserved,
    ))
}
