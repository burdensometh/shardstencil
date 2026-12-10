//! Physical verification of boundary list entries without the archive directory.
//!
//! The scanner treats every list record as a claim. A record is adopted only
//! when its declared interval is internally non-conflicting and the bytes at
//! that interval independently form a valid ShardStencil group: signature,
//! header fields agreeing with the list, channel table, stride geometry,
//! CRC-32 over descriptors and rows, and the recorded full-span digest.
//! Groups that fail any check are rejected individually; the rest survive.

use super::hash::Fnv64;
use super::list::{BoundaryEntry, BoundaryList};
use crate::archive::{decode_columns, Cell, DecodedRow, Input, VerifiedGroup};
use crate::model::{
    Code, Fault, Limits, Meter, Result, Selection, Version, Word,
};
use crate::wire::{
    decode_channel, Crc32, FileHeader, GroupHeader, CHANNEL_SIZE, FILE_HEADER_SIZE,
    GROUP_HEADER_SIZE,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

/// Why a listed entry could not be confirmed. Each variant has a stable slug
/// for machine-readable reports and maps to a fault code for CLI handling.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RejectReason {
    /// Record violates basic numeric/identity rules.
    InvalidRecord,
    /// Two list records claim the same group id.
    DuplicateId,
    /// Declared length is smaller than a group header.
    SpanTooShort,
    /// start + length overflows u64.
    SpanOverflow,
    /// The interval escapes the physical file or starts inside the file header.
    SpanOutOfFile,
    /// Two declared intervals overlap (or coincide).
    SpanOverlap,
    /// The limits rejected the declared group geometry.
    Limits,
    /// Physical bytes could not be read inside the trusted file length.
    PhysicalRead,
    /// The GRP! signature, reserved bytes or order byte are invalid.
    GroupHeader,
    /// A group header field disagrees with the list record.
    HeaderField,
    /// The declared SSW scale is invalid for the dialect.
    Scale,
    /// Header geometry (stride bounds or known size versus listed length).
    Geometry,
    /// Channel descriptors, channel ids or stride are invalid.
    ChannelTable,
    /// Recomputed body CRC-32 disagrees with the header or list CRC.
    BodyCrc,
    /// The full-span FNV digest disagrees with the list's saved digest; this
    /// is the value-sensitive archive binding that blocks cross-use.
    SpanDigest,
    /// Group identity/hierarchy construction rejected the record.
    Hierarchy,
}

impl RejectReason {
    pub const fn slug(self) -> &'static str {
        match self {
            Self::InvalidRecord => "invalid-record",
            Self::DuplicateId => "duplicate-group-id",
            Self::SpanTooShort => "span-too-short",
            Self::SpanOverflow => "span-overflow",
            Self::SpanOutOfFile => "span-out-of-file",
            Self::SpanOverlap => "span-conflict-overlap",
            Self::Limits => "limits",
            Self::PhysicalRead => "physical-read",
            Self::GroupHeader => "group-header",
            Self::HeaderField => "header-field-mismatch",
            Self::Scale => "scale",
            Self::Geometry => "span-geometry",
            Self::ChannelTable => "channel-table",
            Self::BodyCrc => "body-crc",
            Self::SpanDigest => "archive-binding-digest",
            Self::Hierarchy => "hierarchy",
        }
    }

    pub const fn code(self) -> Code {
        match self {
            Self::InvalidRecord | Self::DuplicateId | Self::SpanOverlap
            | Self::SpanOverflow => Code::Conflict,
            Self::SpanTooShort | Self::SpanOutOfFile | Self::Geometry | Self::Limits => {
                Code::Budget
            }
            Self::PhysicalRead => Code::Truncated,
            Self::GroupHeader | Self::HeaderField | Self::ChannelTable | Self::Hierarchy => {
                Code::GroupHeader
            }
            Self::Scale => Code::Scale,
            Self::BodyCrc | Self::SpanDigest => Code::Integrity,
        }
    }

    /// Lower rank is the primary reason reported when one entry has several
    /// defects; structural span conflicts dominate semantic re-checks.
    pub const fn rank(self) -> u8 {
        match self {
            Self::InvalidRecord => 0,
            Self::DuplicateId => 1,
            Self::SpanOverflow => 2,
            Self::SpanOutOfFile => 3,
            Self::SpanTooShort => 4,
            Self::SpanOverlap => 5,
            Self::Limits => 6,
            Self::PhysicalRead => 7,
            Self::GroupHeader => 8,
            Self::HeaderField => 9,
            Self::Scale => 10,
            Self::Geometry => 11,
            Self::ChannelTable => 12,
            Self::BodyCrc => 13,
            Self::SpanDigest => 14,
            Self::Hierarchy => 15,
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::InvalidRecord => "boundary record is invalid",
            Self::DuplicateId => "duplicate group id in boundary list",
            Self::SpanTooShort => "declared span is shorter than a group header",
            Self::SpanOverflow => "declared span end overflows the address space",
            Self::SpanOutOfFile => "declared span lies outside the archive file",
            Self::SpanOverlap => "declared span overlaps another list entry",
            Self::Limits => "declared group exceeds configured read limits",
            Self::PhysicalRead => "physical extent could not be read",
            Self::GroupHeader => "physical group header is invalid",
            Self::HeaderField => "physical group header disagrees with the list record",
            Self::Scale => "group scale is invalid for the archive dialect",
            Self::Geometry => "header geometry does not match the declared span",
            Self::ChannelTable => "channel descriptor table is invalid",
            Self::BodyCrc => "group body CRC-32 verification failed",
            Self::SpanDigest => "physical span digest does not match the list binding",
            Self::Hierarchy => "group identity or hierarchy is invalid",
        }
    }

    pub fn fault(self, detail: impl Into<String>) -> Fault {
        Fault::new(self.code(), detail)
    }
}

/// The adopted evidence for one group: which list record was used and exactly
/// which independent checks confirmed the physical bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GroupBasis {
    pub list_line: u64,
    pub start: u64,
    pub end: u64,
    pub list_crc: u32,
    pub body_crc: u32,
    pub digest_recorded: Option<u64>,
    pub digest_observed: u64,
    pub digest_match: bool,
    pub version: Version,
    pub checks: Vec<&'static str>,
}

/// A list entry that passed every independent check.
#[derive(Clone, Debug)]
pub struct BoundaryConfirmation {
    pub entry: BoundaryEntry,
    pub group: VerifiedGroup,
    pub basis: GroupBasis,
}

impl BoundaryConfirmation {
    pub const fn id(&self) -> u32 {
        self.entry.id
    }
}

/// A list entry that could not be confirmed, with every detected reason.
#[derive(Clone, Debug)]
pub struct BoundaryRejection {
    pub line: u64,
    pub id: Option<u32>,
    pub reasons: Vec<RejectReason>,
    pub fault: Fault,
}

impl BoundaryRejection {
    pub fn primary_reason(&self) -> RejectReason {
        self.reasons
            .iter()
            .copied()
            .min_by_key(|reason| reason.rank())
            .unwrap_or(RejectReason::InvalidRecord)
    }
}

/// One verdict per parsed list entry, in list order.
#[derive(Clone, Debug)]
pub enum EntryVerdict {
    Adopted(BoundaryConfirmation),
    Rejected(BoundaryRejection),
}

/// Complete scanning outcome.
#[derive(Clone, Debug)]
pub struct BoundaryScanResult {
    pub verdicts: Vec<EntryVerdict>,
    /// Malformed list lines that named no usable record.
    pub parse_issues: Vec<super::list::BoundaryListIssue>,
    pub version: Version,
}

impl BoundaryScanResult {
    pub fn adopted(&self) -> impl Iterator<Item = &BoundaryConfirmation> {
        self.verdicts.iter().filter_map(|verdict| match verdict {
            EntryVerdict::Adopted(confirmed) => Some(confirmed),
            EntryVerdict::Rejected(_) => None,
        })
    }

    pub fn rejected(&self) -> impl Iterator<Item = &BoundaryRejection> {
        self.verdicts.iter().filter_map(|verdict| match verdict {
            EntryVerdict::Adopted(_) => None,
            EntryVerdict::Rejected(rejected) => Some(rejected),
        })
    }

    pub fn adopted_count(&self) -> usize {
        self.verdicts
            .iter()
            .filter(|verdict| matches!(verdict, EntryVerdict::Adopted(_)))
            .count()
    }

    pub fn rejected_count(&self) -> usize {
        self.verdicts.len() - self.adopted_count()
    }

    pub fn listed_count(&self) -> usize {
        self.verdicts.len()
    }

    /// All listed records and lines are cleanly confirmed.
    pub fn complete(&self) -> bool {
        self.rejected_count() == 0 && self.parse_issues.is_empty()
    }

    pub fn rows_confirmed(&self) -> u64 {
        self.adopted().map(|confirmed| u64::from(confirmed.entry.rows)).sum()
    }

    pub fn digest_matches(&self) -> usize {
        self.adopted()
            .filter(|confirmed| confirmed.basis.digest_match && confirmed.basis.digest_recorded.is_some())
            .count()
    }

    pub fn digest_mismatches(&self) -> usize {
        self.rejected()
            .filter(|rejected| rejected.reasons.contains(&RejectReason::SpanDigest))
            .count()
    }

    /// Adopted group ids in list order.
    pub fn adopted_ids(&self) -> Vec<u32> {
        self.adopted().map(|confirmed| confirmed.entry.id).collect()
    }
}

/// Reads an archive directly through the metered physical layer; it never
/// parses or trusts the tail directory.
pub struct BoundaryScan<R: Read + Seek> {
    input: Input<R>,
    page: Vec<u8>,
    header_version: Option<Version>,
}

impl BoundaryScan<File> {
    pub fn open(path: impl AsRef<Path>, limits: Limits) -> Result<Self> {
        let file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(Fault::new(Code::Io, "archive input must be a regular file"));
        }
        Self::with_reader(file, limits)
    }
}

impl<R: Read + Seek> BoundaryScan<R> {
    pub fn with_reader(reader: R, limits: Limits) -> Result<Self> {
        let mut input = Input::new(reader, limits)?;
        // The header is corroborating evidence only; a damaged directory does
        // not touch it, but a bad header must not be fatal when the list
        // declares the dialect.
        let mut header = [0u8; FILE_HEADER_SIZE];
        let header_version = match input.read_at(0, &mut header) {
            Ok(()) => FileHeader::decode(&header).map(|header| header.version).ok(),
            Err(_) => None,
        };
        let page = vec![0u8; limits.page_bytes];
        Ok(Self {
            input,
            page,
            header_version,
        })
    }

    pub const fn file_size(&self) -> u64 {
        self.input.len()
    }

    pub fn meter(&self) -> Meter {
        self.input.meter()
    }

    pub fn header_version(&self) -> Option<Version> {
        self.header_version
    }

    /// Run conflict analysis and independent verification for every record.
    pub fn scan(&mut self, list: &BoundaryList) -> Result<BoundaryScanResult> {
        let version = list.version.or(self.header_version).ok_or_else(|| {
            Fault::new(
                Code::FileHeader,
                "cannot determine SSW dialect: list has no archive version and the file header is unreadable",
            )
        })?;
        let flags = self.conflict_flags(list);
        let mut verdicts = Vec::with_capacity(list.entries.len());
        for (index, entry) in list.entries.iter().copied().enumerate() {
            let reasons = flags[index].clone();
            if !reasons.is_empty() {
                verdicts.push(EntryVerdict::Rejected(Self::conflict_rejection(
                    entry, reasons,
                )));
                continue;
            }
            match self.verify_entry(version, entry) {
                Ok(confirmed) => verdicts.push(EntryVerdict::Adopted(confirmed)),
                Err(rejection) => verdicts.push(EntryVerdict::Rejected(rejection)),
            }
        }
        Ok(BoundaryScanResult {
            verdicts,
            parse_issues: list.issues.clone(),
            version,
        })
    }

    fn conflict_flags(&self, list: &BoundaryList) -> Vec<Vec<RejectReason>> {
        let count = list.entries.len();
        let mut flags = vec![Vec::new(); count];
        let flag = |flags: &mut [Vec<RejectReason>], index: usize, reason: RejectReason| {
            if !flags[index].contains(&reason) {
                flags[index].push(reason);
            }
        };

        // Identity conflicts: group ids are unique within an archive.
        let mut by_id: BTreeMap<u32, usize> = BTreeMap::new();
        for (index, entry) in list.entries.iter().enumerate() {
            if entry.id == 0 {
                flag(&mut flags, index, RejectReason::InvalidRecord);
            }
            if let Some(&previous) = by_id.get(&entry.id) {
                flag(&mut flags, index, RejectReason::DuplicateId);
                flag(&mut flags, previous, RejectReason::DuplicateId);
            } else {
                by_id.insert(entry.id, index);
            }
        }

        let file_len = self.input.len();
        let mut intervals: Vec<Option<(u64, u64)>> = Vec::with_capacity(count);
        for (index, entry) in list.entries.iter().enumerate() {
            if entry.length < GROUP_HEADER_SIZE as u64 {
                flag(&mut flags, index, RejectReason::SpanTooShort);
            }
            if entry.start < FILE_HEADER_SIZE as u64 {
                flag(&mut flags, index, RejectReason::SpanOutOfFile);
            }
            match entry.end() {
                Some(end) if end <= file_len => intervals.push(Some((entry.start, end))),
                Some(_) => {
                    flag(&mut flags, index, RejectReason::SpanOutOfFile);
                    intervals.push(None);
                }
                None => {
                    flag(&mut flags, index, RejectReason::SpanOverflow);
                    intervals.push(None);
                }
            }
        }

        // Pairwise overlap detection over the claimed intervals.
        for left in 0..count {
            let Some((start_l, end_l)) = intervals[left] else {
                continue;
            };
            for right in (left + 1)..count {
                let Some((start_r, end_r)) = intervals[right] else {
                    continue;
                };
                if start_l < end_r && start_r < end_l {
                    flag(&mut flags, left, RejectReason::SpanOverlap);
                    flag(&mut flags, right, RejectReason::SpanOverlap);
                }
            }
        }
        flags
    }

    fn conflict_rejection(entry: BoundaryEntry, reasons: Vec<RejectReason>) -> BoundaryRejection {
        let primary = reasons
            .iter()
            .copied()
            .min_by_key(|reason| reason.rank())
            .unwrap_or(RejectReason::InvalidRecord);
        let detail = reasons
            .iter()
            .map(|reason| reason.description())
            .collect::<Vec<_>>()
            .join("; ");
        let fault = primary
            .fault(detail)
            .at(entry.start)
            .in_group(entry.id);
        BoundaryRejection {
            line: entry.line,
            id: Some(entry.id),
            reasons,
            fault,
        }
    }

    fn reject(
        entry: BoundaryEntry,
        reason: RejectReason,
        fault: Fault,
    ) -> BoundaryRejection {
        BoundaryRejection {
            line: entry.line,
            id: Some(entry.id),
            reasons: vec![reason],
            fault: fault.in_group(entry.id),
        }
    }

    fn verify_entry(
        &mut self,
        version: Version,
        entry: BoundaryEntry,
    ) -> std::result::Result<BoundaryConfirmation, BoundaryRejection> {
        self.input
            .limits()
            .group(entry.length, entry.channels, entry.rows)
            .map_err(|fault| Self::reject(entry, RejectReason::Limits, fault.at(entry.start)))?;

        // 1. Physical group header at the claimed start.
        let mut header_bytes = [0u8; GROUP_HEADER_SIZE];
        self.input
            .read_at(entry.start, &mut header_bytes)
            .map_err(|fault| Self::reject(entry, RejectReason::PhysicalRead, fault))?;
        let header = GroupHeader::decode(&header_bytes, entry.start)
            .map_err(|fault| Self::reject(entry, RejectReason::GroupHeader, fault))?;

        // 2. The embedded header must agree with the list record and the
        //    dialect scale/geometry rules. `check` also compares the body CRC.
        let wire = entry.as_entry();
        header
            .check(wire, version)
            .map_err(|fault| Self::reject(entry, header_reason(&fault), fault))?;

        // 3. Channel descriptor table; the CRC covers descriptors and rows.
        let mut checksum = Crc32::default();
        let mut digest = Fnv64::new();
        digest.update(&header_bytes);
        let mut channels = Vec::with_capacity(usize::from(header.channels));
        let mut channel_ids = BTreeSet::new();
        let mut section = [0u8; CHANNEL_SIZE];
        let mut position = entry.start + GROUP_HEADER_SIZE as u64;
        for _ in 0..header.channels {
            self.input
                .read_at(position, &mut section)
                .map_err(|fault| Self::reject(entry, RejectReason::PhysicalRead, fault))?;
            checksum.update(&section);
            digest.update(&section);
            let channel = decode_channel(&section, version, header.shared_places, position)
                .map_err(|fault| Self::reject(entry, RejectReason::ChannelTable, fault))?;
            if !channel_ids.insert(channel.id) {
                return Err(Self::reject(
                    entry,
                    RejectReason::ChannelTable,
                    Fault::new(
                        Code::Layout,
                        format!("repeated channel {}", channel.id),
                    )
                    .at(position),
                ));
            }
            channels.push(channel);
            position += CHANNEL_SIZE as u64;
        }
        let layout = crate::model::Layout::new(channels)
            .map_err(|fault| Self::reject(entry, RejectReason::ChannelTable, fault))?;
        if layout.stride() != header.stride {
            return Err(Self::reject(
                entry,
                RejectReason::ChannelTable,
                Fault::new(
                    Code::Layout,
                    "declared stride differs from channel widths",
                )
                .at(entry.start + 20),
            ));
        }

        // 4. All encoded rows, paged through the metered reader.
        let first_row = header.row_start(entry.start);
        let end = entry.end().expect("arithmetic validated by conflict pass");
        let mut cursor = first_row;
        while cursor < end {
            let size = (end - cursor).min(self.page.len() as u64) as usize;
            let page = &mut self.page[..size];
            self.input
                .read_at(cursor, page)
                .map_err(|fault| Self::reject(entry, RejectReason::PhysicalRead, fault))?;
            checksum.update(page);
            digest.update(page);
            cursor += size as u64;
        }
        let body_crc = checksum.finish();
        if body_crc != header.crc {
            return Err(Self::reject(
                entry,
                RejectReason::BodyCrc,
                Fault::new(
                    Code::Integrity,
                    "group body CRC mismatch (precise differing byte unknown)",
                )
                .at(first_row),
            ));
        }
        if body_crc != entry.crc {
            return Err(Self::reject(
                entry,
                RejectReason::BodyCrc,
                Fault::new(
                    Code::Integrity,
                    "list CRC-32 does not match the recomputed group body CRC",
                )
                .at(first_row),
            ));
        }

        // 5. Value-sensitive full-extent binding against the saved digest.
        let observed_digest = digest.finish();
        let digest_match = match entry.span_digest {
            Some(recorded) => recorded == observed_digest,
            None => true,
        };
        if !digest_match {
            return Err(Self::reject(
                entry,
                RejectReason::SpanDigest,
                Fault::new(
                    Code::Integrity,
                    format!(
                        "list span digest {:016x} does not match physical extent {:016x}",
                        entry.span_digest.unwrap_or(0),
                        observed_digest
                    ),
                )
                .at(entry.start),
            ));
        }

        let specification = crate::model::Group::new(
            entry.id,
            entry.parent,
            entry.order,
            layout,
        )
        .map_err(|fault| Self::reject(entry, RejectReason::Hierarchy, fault))?;
        let group = VerifiedGroup {
            entry: wire,
            specification,
            first_row,
        };
        self.input.meter.groups_verified += 1;
        let mut checks = vec![
            "list-record",
            "file-extent",
            "group-signature",
            "header-fields",
            "scale",
            "geometry",
            "channel-table",
            "body-crc32",
        ];
        if entry.span_digest.is_some() {
            checks.push("span-fnv1a64");
        }
        Ok(BoundaryConfirmation {
            entry,
            group,
            basis: GroupBasis {
                list_line: entry.line,
                start: entry.start,
                end,
                list_crc: entry.crc,
                body_crc,
                digest_recorded: entry.span_digest,
                digest_observed: observed_digest,
                digest_match,
                version,
                checks,
            },
        })
    }

    /// Decode every word of one row in descriptor order.
    pub fn raw_row(
        &mut self,
        confirmed: &BoundaryConfirmation,
        row: u32,
    ) -> Result<Vec<Word>> {
        let columns: Vec<usize> = (0..confirmed.group.specification.layout.channels().len())
            .collect();
        let decoded = self.row(confirmed, row, &columns)?;
        Ok(decoded.cells.into_iter().map(|cell| cell.raw).collect())
    }

    /// Decode selected columns of one row, retaining absolute word offsets.
    pub fn row(
        &mut self,
        confirmed: &BoundaryConfirmation,
        row: u32,
        columns: &[usize],
    ) -> Result<DecodedRow> {
        let id = confirmed.entry.id;
        if row >= confirmed.entry.rows {
            return Err(Fault::new(Code::Selection, "requested row is absent").in_group(id));
        }
        let stride = confirmed.group.specification.layout.stride() as usize;
        let start = confirmed.group.first_row + u64::from(row) * stride as u64;
        let mut row_bytes = vec![0u8; stride];
        self.input
            .read_at(start, &mut row_bytes)
            .map_err(|fault| fault.in_group(id))?;
        let cells = decode_columns(&confirmed.group.specification, columns, &row_bytes, start)
            .map_err(|fault| fault.in_group(id))?;
        self.input.note_decoded(1, cells.len() as u64);
        Ok(DecodedRow {
            group: id,
            row,
            cells,
        })
    }

    /// Batch-visit a row range with the same paging and metering as the
    /// directory-backed reader.
    pub fn visit(
        &mut self,
        confirmed: &BoundaryConfirmation,
        selection: &Selection,
        mut consume: impl FnMut(DecodedRow) -> Result<()>,
    ) -> Result<()> {
        let columns = selection.columns(&confirmed.group.specification.layout);
        if columns.is_empty() {
            return Ok(());
        }
        let rows = selection.rows.within(confirmed.entry.rows);
        let stride = confirmed.group.specification.layout.stride() as usize;
        if stride > self.page.len() {
            for row in rows {
                let decoded = self.row(confirmed, row, &columns)?;
                consume(decoded)?;
            }
            return Ok(());
        }
        let id = confirmed.entry.id;
        let geometry = &confirmed.group.specification;
        let batch = (self.page.len() / stride) as u32;
        let mut cursor = rows.start;
        while cursor < rows.end {
            let count = batch.min(rows.end - cursor);
            let start = confirmed.group.first_row + u64::from(cursor) * stride as u64;
            let page = &mut self.page[..count as usize * stride];
            self.input
                .read_at(start, page)
                .map_err(|fault| fault.in_group(id))?;
            for (position, bytes) in page.chunks_exact(stride).enumerate() {
                let row = cursor + position as u32;
                let at = start + (position as u64 * stride as u64);
                let cells = decode_columns(geometry, &columns, bytes, at)
                    .map_err(|fault| fault.in_group(id))?;
                self.input.note_decoded(1, cells.len() as u64);
                consume(DecodedRow {
                    group: id,
                    row,
                    cells,
                })?;
            }
            cursor += count;
        }
        Ok(())
    }

    /// Return the selected cell together with its raw wire bytes, for
    /// position-level `locate --detail` output.
    pub fn measure_word(
        &mut self,
        confirmed: &BoundaryConfirmation,
        row: u32,
        column: usize,
    ) -> Result<(Cell, Vec<u8>)> {
        let cell = self.row(confirmed, row, &[column])?.cells[0];
        let shift = confirmed.group.specification.layout.offset(column).expect("decoded column")
            as usize;
        let length = usize::from(cell.channel.width.bytes());
        let stride = confirmed.group.specification.layout.stride() as usize;
        let start = confirmed.group.first_row + u64::from(row) * stride as u64;
        let mut row_bytes = vec![0u8; stride];
        self.input
            .read_at(start, &mut row_bytes)
            .map_err(|fault| fault.in_group(confirmed.entry.id))?;
        Ok((cell, row_bytes[shift..shift + length].to_vec()))
    }
}

fn header_reason(fault: &Fault) -> RejectReason {
    match fault.code {
        Code::Scale => RejectReason::Scale,
        Code::Layout => RejectReason::Geometry,
        _ => RejectReason::HeaderField,
    }
}

/// Resolve a scope against the parent links recorded in the list. A missing
/// root is a selection error; the returned set contains list entry indices.
pub fn scope_indices(list: &BoundaryList, scope: crate::model::Scope) -> Result<BTreeSet<usize>> {
    use crate::model::Scope;
    let mut by_id: BTreeMap<u32, usize> = BTreeMap::new();
    for (index, entry) in list.entries.iter().enumerate() {
        by_id.insert(entry.id, index);
    }
    match scope {
        Scope::All => Ok((0..list.entries.len()).collect()),
        Scope::Group(id) => {
            let index = by_id.get(&id).copied().ok_or_else(|| {
                Fault::new(Code::Selection, "requested group is absent from boundary list")
                    .in_group(id)
            })?;
            Ok(BTreeSet::from([index]))
        }
        Scope::Subtree(root) => {
            if !by_id.contains_key(&root) {
                return Err(Fault::new(
                    Code::Selection,
                    "requested subtree root is absent from boundary list",
                )
                .in_group(root));
            }
            let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
            for entry in &list.entries {
                if let Some(parent) = entry.parent {
                    children.entry(parent).or_default().push(entry.id);
                }
            }
            let mut selected = BTreeSet::new();
            let mut stack = vec![root];
            while let Some(id) = stack.pop() {
                if let Some(&index) = by_id.get(&id) {
                    selected.insert(index);
                }
                if let Some(kids) = children.get(&id) {
                    stack.extend(kids.iter().copied());
                }
            }
            Ok(selected)
        }
    }
}

/// Physical path (root-first ids) for a list entry, following list parent
/// links; a missing parent simply truncates the path.
pub fn list_path(list: &BoundaryList, id: u32) -> Vec<u32> {
    let by_id: BTreeMap<u32, &BoundaryEntry> =
        list.entries.iter().map(|entry| (entry.id, entry)).collect();
    let mut path = Vec::new();
    let mut cursor = Some(id);
    let mut guard = 0;
    while let Some(current) = cursor {
        if guard > list.entries.len() + 1 {
            break;
        }
        guard += 1;
        path.push(current);
        cursor = by_id.get(&current).and_then(|entry| entry.parent);
    }
    path.reverse();
    path
}
