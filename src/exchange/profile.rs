use super::lexer::{Lines, Tokens};
use crate::model::{
    Calibration, Channel, ChannelOrder, Code, Fault, Group, Limits, Order, Result, Width, Word,
};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Write};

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
    channels: BTreeMap<u32, (Channel, u64)>,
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
                let channel = parse_channel(&mut tokens)?;
                tokens.finish()?;
                Limits::bound(
                    "profile channels",
                    edit.channels.len() as u64 + 1,
                    u64::from(limits.channels),
                )?;
                if edit.channels.insert(channel.id, (channel, line)).is_some() {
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
                    .chain(edit.channels.values().map(|(_, line)| *line))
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
        for (&id, &(channel, line)) in &edit.channels {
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
            writeln!(
                output,
                "channel {} {} {} {} {} {} {} {}",
                group.id,
                channel.id,
                channel.word_type(),
                channel.calibration.gain(),
                channel.calibration.bias(),
                channel.calibration.places(),
                channel.unit,
                channel.order.token()
            )?;
        }
        Ok(())
    }
}

impl AppliedProfile {
    pub fn word(&self, column: usize, raw: Word) -> Result<Word> {
        let source = self.source.layout.channels().get(column).ok_or_else(|| {
            Fault::new(Code::Layout, "column outside source profile").in_group(self.source.id)
        })?;
        let target = self.target.layout.channels()[column];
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
        target
            .validate_word(replaced)
            .map_err(|fault| fault.in_group(self.source.id))?;
        Ok(replaced)
    }
}

pub(super) fn parse_order(value: &str) -> Result<Order> {
    match value {
        "le" => Ok(Order::Little),
        "be" => Ok(Order::Big),
        _ => Err(Fault::new(Code::TextSyntax, "expected le or be")),
    }
}

/// Parse the optional trailing order selector of a `channel` line. The bare
/// absence of the token is handled by the caller as [`ChannelOrder::Inherit`];
/// this accepts the canonical spellings plus a few unambiguous aliases so
/// hand-written sheets from different board revisions keep loading.
pub(super) fn parse_channel_order(value: &str) -> Result<ChannelOrder> {
    match value {
        "inherit" | "inherited" | "auto" | "default" | "same" | "-" => {
            Ok(ChannelOrder::Inherit)
        }
        "le" | "little" | "little-endian" | "little_endian" => Ok(ChannelOrder::Little),
        "be" | "big" | "big-endian" | "big_endian" => Ok(ChannelOrder::Big),
        _ => Err(Fault::new(
            Code::TextSyntax,
            format!("invalid channel byte order {value}: expected inherit, le or be"),
        )),
    }
}

pub(super) fn parse_channel(tokens: &mut Tokens<'_>) -> Result<Channel> {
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
    // The seventh field is optional. Omitting it (old text) and spelling
    // "inherit" both select the group's byte order.
    let order = match tokens.optional_token() {
        Some(value) => parse_channel_order(value)?,
        None => ChannelOrder::Inherit,
    };
    Ok(Channel {
        id,
        width,
        signedness,
        calibration: Calibration::new(gain, bias, places)?,
        unit,
        order,
    })
}
