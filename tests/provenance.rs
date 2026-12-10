//! End-to-end provenance tests for repeated slicing.
//!
//! These cover the contract from the task: after one or more slices, a word can
//! be located both in the current product and back in the original archive;
//! structural ancestors never receive a fabricated origin; and a stencil that
//! no longer matches the product is rejected with a provenance fault.

use shardstencil::archive::Archive;
use shardstencil::exchange::{self, Sample};
use shardstencil::model::{Code, Limits, Scope, Selection, Version};
use shardstencil::report::{self, resolve_origin, GroupGeometry, SliceMode};
use std::io::Cursor;

fn sample_archive(version: Version) -> Vec<u8> {
    let mut text = Vec::new();
    exchange::sample(
        &mut text,
        Sample {
            version,
            extra_rows: 0,
        },
    )
    .unwrap();
    let mut binary = Cursor::new(Vec::new());
    exchange::pack(Cursor::new(text), &mut binary, None, Limits::default()).unwrap();
    binary.into_inner()
}

fn slice_once(
    input: &[u8],
    scope: Scope,
    rows: Option<(u32, u32)>,
    channels: &[u32],
) -> Vec<u8> {
    let mut source = Archive::with_reader(Cursor::new(input.to_vec()), Limits::default()).unwrap();
    let selection = Selection {
        scope,
        rows: rows.map_or(Default::default(), |(start, stop)| {
            shardstencil::model::RowRange::new(start, Some(stop)).unwrap()
        }),
        channels: channels.iter().copied().collect(),
        require_channels: false,
    };
    let mut output = Cursor::new(Vec::new());
    report::slice(
        &mut source,
        &mut output,
        Limits::default(),
        &selection,
        SliceMode::KeepAncestors,
    )
    .unwrap();
    output.into_inner()
}

/// Resolve an origin through the public report API using the verified geometry.
fn trace(bytes: &[u8], group: u32, row: u32, channel: u32) -> Option<shardstencil::report::OriginTrace> {
    let mut archive = Archive::with_reader(Cursor::new(bytes.to_vec()), Limits::default()).unwrap();
    let reader = archive.group(group).unwrap();
    let geometry = GroupGeometry::from_verified(reader.metadata());
    let row_count = reader.metadata().entry.rows;
    drop(reader);
    resolve_origin(&archive, &geometry, group, row, channel, row_count)
        .unwrap()
}

#[test]
fn slice_publishes_version_three_with_a_stencil_section() {
    let original = sample_archive(Version::V2);
    let sliced = slice_once(&original, Scope::Group(12), Some((0, 2)), &[8]);
    let archive = Archive::with_reader(Cursor::new(sliced), Limits::default()).unwrap();
    assert_eq!(archive.version(), Version::V3);
    assert!(!archive.stencils().is_empty());
    assert!(archive.stencils().get(12).is_some());
}

#[test]
fn single_slice_resolves_to_the_original_word_position() {
    let original = sample_archive(Version::V2);
    let sliced = slice_once(&original, Scope::Group(12), Some((0, 2)), &[8]);

    // Ground truth straight from the original archive.
    let mut origin_archive =
        Archive::with_reader(Cursor::new(original.clone()), Limits::default()).unwrap();
    let mut origin_reader = origin_archive.group(12).unwrap();
    let origin_column = origin_reader.metadata().specification.layout.column(8).unwrap();
    let (origin_cell, _) = origin_reader.measure_word(0, origin_column).unwrap();

    let trace = trace(&sliced, 12, 0, 8).expect("stencil origin");
    let root = trace.original();
    assert_eq!(root.start, origin_cell.offset);
    assert_eq!(root.end, origin_cell.offset + 2);
    assert_eq!(root.group, 12);
    assert_eq!(root.row, 0);
    // One current-archive hop plus one direct-parent hop.
    assert_eq!(trace.depth(), 2);
}

#[test]
fn repeated_slice_resolves_through_the_chain_to_the_original() {
    let original = sample_archive(Version::V2);
    let first = slice_once(&original, Scope::Group(12), Some((0, 2)), &[8]);
    // Second slice keeps only the second row of the first slice.
    let second = slice_once(&first, Scope::Group(12), Some((1, 2)), &[8]);

    // That word is original group 12, row 1, channel 8.
    let mut origin_archive =
        Archive::with_reader(Cursor::new(original.clone()), Limits::default()).unwrap();
    let mut origin_group = origin_archive.group(12).unwrap();
    let origin_column = origin_group.metadata().specification.layout
        .column(8)
        .unwrap();
    let (origin_cell, _) = origin_group.measure_word(1, origin_column).unwrap();

    let trace = trace(&second, 12, 0, 8).expect("stencil origin");
    assert_eq!(trace.depth(), 3, "current + two parent archives");
    let root = trace.original();
    assert_eq!(root.group, 12);
    assert_eq!(root.row, 1);
    assert_eq!(root.start, origin_cell.offset);
    assert_eq!(root.end, origin_cell.offset + 2);

    // Every intermediate hop points at a real, internally consistent location.
    for hop in trace.hops.iter() {
        assert!(hop.end > hop.start);
    }
    assert_eq!(trace.hops[1].row, 1, "first slice's second row");
}

#[test]
fn repeated_slice_composes_non_trivial_row_selections() {
    let original = sample_archive(Version::V2);
    // First keep original rows 2 and 3; then keep only the second retained row,
    // which must resolve back to original group 30 row 3.
    let first = slice_once(&original, Scope::Group(30), Some((2, 4)), &[2]);
    let second = slice_once(&first, Scope::Group(30), Some((1, 2)), &[2]);

    let mut origin_archive =
        Archive::with_reader(Cursor::new(original.clone()), Limits::default()).unwrap();
    let mut origin_group = origin_archive.group(30).unwrap();
    let origin_column = origin_group.metadata().specification.layout.column(2).unwrap();
    let (origin_cell, _) = origin_group.measure_word(3, origin_column).unwrap();

    let trace = trace(&second, 30, 0, 2).expect("stencil origin");
    assert_eq!(trace.depth(), 3);
    let root = trace.original();
    assert_eq!(root.row, 3);
    assert_eq!(root.start, origin_cell.offset);
    // The intermediate archive's row 1 is also named correctly.
    assert_eq!(trace.hops[1].row, 1);
    assert_eq!(trace.hops[2].row, 3);
}

#[test]
fn every_retained_row_resolves_independently() {
    let original = sample_archive(Version::V2);
    // Keep two rows and confirm each output row traces to its own source row.
    let sliced = slice_once(&original, Scope::Group(30), Some((2, 4)), &[2]);
    for (output_row, source_row) in [(0u32, 2u32), (1u32, 3u32)] {
        let trace = trace(&sliced, 30, output_row, 2).expect("stencil origin");
        assert_eq!(trace.original().row, source_row);
    }
}

#[test]
fn structural_ancestor_carries_no_claimable_origin() {
    let original = sample_archive(Version::V2);
    let sliced = slice_once(&original, Scope::Group(12), Some((0, 2)), &[8]);
    let archive = Archive::with_reader(Cursor::new(sliced), Limits::default()).unwrap();
    let record = archive.stencils().get(30).expect("ancestor stencil exists");
    assert!(record.structural);
    assert!(record.hops.is_empty());
    assert!(record.channels.is_empty());
    assert!(record.row_maps.is_empty());
}

#[test]
fn resolve_rejects_a_structural_ancestor_with_a_provenance_fault() {
    let original = sample_archive(Version::V2);
    let sliced = slice_once(&original, Scope::Group(12), Some((0, 2)), &[8]);
    let mut archive = Archive::with_reader(Cursor::new(sliced), Limits::default()).unwrap();
    let reader = archive.group(30).unwrap();
    let geometry = GroupGeometry::from_verified(reader.metadata());
    let row_count = reader.metadata().entry.rows;
    drop(reader);
    let fault = resolve_origin(&archive, &geometry, 30, 0, 2, row_count).unwrap_err();
    assert_eq!(fault.code, Code::Provenance);
    assert_eq!(fault.group, Some(30));
}

#[test]
fn empty_row_selection_marks_the_group_structural() {
    let original = sample_archive(Version::V2);
    // A row interval past the end selects nothing, so the group keeps no words
    // and must not claim an origin for any measurement.
    let sliced = slice_once(&original, Scope::Group(12), Some((99, 105)), &[8]);
    let archive = Archive::with_reader(Cursor::new(sliced), Limits::default()).unwrap();
    let record = archive.stencils().get(12).expect("stencil present");
    assert!(record.structural);
    assert!(record.hops.is_empty());
    assert!(record.row_maps.is_empty());
    assert!(record.channels.is_empty());
}

#[test]
fn archive_without_stencils_leaves_locate_semantics_untouched() {
    let original = sample_archive(Version::V2);
    let mut archive = Archive::with_reader(Cursor::new(original), Limits::default()).unwrap();
    assert!(archive.stencils().is_empty());
    let reader = archive.group(12).unwrap();
    let geometry = GroupGeometry::from_verified(reader.metadata());
    let row_count = reader.metadata().entry.rows;
    drop(reader);
    let result = resolve_origin(&archive, &geometry, 12, 0, 8, row_count).unwrap();
    assert!(result.is_none(), "no provenance is not an error");
}

#[test]
fn corrupted_stencil_section_is_detected_by_its_crc() {
    let original = sample_archive(Version::V2);
    let mut sliced = slice_once(&original, Scope::Group(12), Some((0, 2)), &[8]);
    // Flip a byte inside the stencil section (it follows the directory).
    let stencil_start = u64::from_le_bytes(sliced[8..16].try_into().unwrap())
        + u64::from_le_bytes(sliced[16..24].try_into().unwrap());
    let index = stencil_start as usize + 40;
    sliced[index] ^= 0x5a;
    let fault = match Archive::with_reader(Cursor::new(sliced), Limits::default()) {
        Err(fault) => fault,
        Ok(_) => panic!("corrupted stencil section must fail to open"),
    };
    assert_eq!(fault.code, Code::Integrity);
}

#[test]
fn tampered_geometry_makes_origin_resolution_refuse_the_claim() {
    let original = sample_archive(Version::V2);
    let sliced = slice_once(&original, Scope::Group(12), Some((0, 2)), &[8]);

    // Hand resolve_origin a fabricated group geometry whose stride is smaller
    // than the word the stencil claims to locate. The record's channel extent
    // then crosses the current row, so the resolver must reject the origin
    // rather than emit a position that the product cannot contain.
    let mut archive = Archive::with_reader(Cursor::new(sliced), Limits::default()).unwrap();
    let reader = archive.group(12).unwrap();
    let mut geometry = GroupGeometry::from_verified(reader.metadata());
    let row_count = reader.metadata().entry.rows;
    drop(reader);
    geometry.stride = 1;

    let fault = resolve_origin(&archive, &geometry, 12, 0, 8, row_count).unwrap_err();
    assert_eq!(fault.code, Code::Provenance);
    assert_eq!(fault.group, Some(12));
}

#[test]
fn out_of_range_channel_is_not_claimed() {
    let original = sample_archive(Version::V2);
    let sliced = slice_once(&original, Scope::Group(12), Some((0, 2)), &[8]);
    let mut archive = Archive::with_reader(Cursor::new(sliced), Limits::default()).unwrap();
    let reader = archive.group(12).unwrap();
    let geometry = GroupGeometry::from_verified(reader.metadata());
    let row_count = reader.metadata().entry.rows;
    drop(reader);
    // Channel 2 exists in the original but was not carried into the slice, so
    // the stencil must not pretend to know where its source word is.
    let fault = resolve_origin(&archive, &geometry, 12, 0, 2, row_count).unwrap_err();
    assert_eq!(fault.code, Code::Provenance);
}
