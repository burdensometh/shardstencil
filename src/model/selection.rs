use super::{Code, Fault, Layout, Result};
use std::collections::BTreeSet;
use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RowRange {
    pub start: u32,
    pub stop: Option<u32>,
}

impl RowRange {
    pub fn new(start: u32, stop: Option<u32>) -> Result<Self> {
        if stop.is_some_and(|stop| stop < start) {
            return Err(Fault::new(Code::Selection, "row stop is before start"));
        }
        Ok(Self { start, stop })
    }

    pub fn within(self, count: u32) -> Range<u32> {
        self.start.min(count)..self.stop.unwrap_or(count).min(count)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Scope {
    #[default]
    All,
    Group(u32),
    Subtree(u32),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Selection {
    pub scope: Scope,
    pub rows: RowRange,
    pub channels: BTreeSet<u32>,
    pub require_channels: bool,
}

impl Selection {
    pub fn check_channels(&self, layout: &Layout) -> Result<()> {
        if !self.require_channels {
            return Ok(());
        }
        let missing = self
            .channels
            .iter()
            .filter(|&&id| layout.column(id).is_none())
            .map(u32::to_string)
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            return Err(Fault::new(
                Code::Projection,
                format!("required channels absent: {}", missing.join(",")),
            ));
        }
        Ok(())
    }

    pub fn columns(&self, layout: &Layout) -> Vec<usize> {
        layout
            .channels()
            .iter()
            .enumerate()
            .filter_map(|(column, channel)| {
                (self.channels.is_empty() || self.channels.contains(&channel.id)).then_some(column)
            })
            .collect()
    }
}
