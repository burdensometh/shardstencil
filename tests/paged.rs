use shardstencil::archive::{Archive, Body};
use shardstencil::exchange::{self, Sample};
use shardstencil::model::{Code, Limits, Scope, Selection, Version};
use shardstencil::report::{self, ExportFormat};
use std::collections::BTreeSet;
use std::fs;
use std::io::Cursor;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn sample_text(version: Version) -> Vec<u8> {
    let mut text = Vec::new();
    exchange::sample(
        &mut text,
        Sample {
            version,
            extra_rows: 0,
        },
    )
    .unwrap();
    text
}

fn pack_legacy(text: &[u8], version: Version) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    exchange::pack(
        Cursor::new(text.to_vec()),
        &mut out,
        Some(version),
        Limits::default(),
    )
    .unwrap();
    out.into_inner()
}

fn pack_paged(text: &[u8], version: Version, page_size: usize) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    exchange::pack_paged(
        Cursor::new(text.to_vec()),
        &mut out,
        Some(version),
        Limits::default(),
        page_size,
    )
    .unwrap();
    out.into_inner()
}

/// Snapshot every decoded cell as (group, row, channel id, raw, exact coefficient).
fn snapshot(bytes: &[u8]) -> Vec<(u32, u32, u32, i128, i128)> {
    let mut archive = Archive::with_reader(Cursor::new(bytes.to_vec()), Limits::default()).unwrap();
    let entries = archive.directory().entries().to_vec();
    let mut result = Vec::new();
    for entry in entries {
        let mut reader = archive.group(entry.id).unwrap();
        let columns: Vec<usize> = (0..reader.metadata().specification.layout.channels().len())
            .collect();
        for row in 0..entry.rows {
            let decoded = reader.row(row, &columns).unwrap();
            for cell in decoded.cells {
                result.push((
                    entry.id,
                    row,
                    cell.channel.id,
                    cell.raw.value(),
                    cell.exact().coefficient(),
                ));
            }
        }
    }
    result
}

#[test]
fn paged_archive_preserves_rows_numbers_offsets_and_values() {
    let text = sample_text(Version::V2);
    let legacy = pack_legacy(&text, Version::V2);
    let paged = pack_paged(&text, Version::V2, 7);

    // Every measurement is identical, including exact scaled values.
    assert_eq!(snapshot(&legacy), snapshot(&paged));

    let mut archive = Archive::with_reader(Cursor::new(paged.clone()), Limits::default()).unwrap();
    let group30 = archive.group(30).unwrap();
    match group30.metadata().body {
        Body::Paged(ref map) => {
            // Pages contiguously tile the unchanged row stream; group 30 is the
            // first directory entry, so its payload starts at the legacy offset.
            assert_eq!(map.payload_start, 168);
            assert_eq!(map.payload_len, 48);
            assert_eq!(map.pages.len(), 7);
            assert_eq!(map.pages[0].start, 168);
            assert_eq!(map.pages.last().unwrap().end(), Some(216));
        }
        Body::Whole => panic!("expected a paged group"),
    }

    // Group 30 precedes its appended table, so its physical word offsets equal
    // the legacy archive exactly and row numbers stay 0..3.
    let mut legacy_archive =
        Archive::with_reader(Cursor::new(legacy), Limits::default()).unwrap();
    let mut paged_archive = Archive::with_reader(Cursor::new(paged), Limits::default()).unwrap();
    for row in 0..4u32 {
        let legacy_cell = legacy_archive
            .group(30)
            .unwrap()
            .row(row, &[0])
            .unwrap()
            .cells
            .remove(0);
        let paged_cell = paged_archive
            .group(30)
            .unwrap()
            .row(row, &[0])
            .unwrap()
            .cells
            .remove(0);
        assert_eq!(paged_cell.offset, legacy_cell.offset);
        assert_eq!(paged_cell.offset, 168 + u64::from(row) * 12);
        assert_eq!(paged_cell.raw, legacy_cell.raw);
        assert_eq!(paged_cell.exact(), legacy_cell.exact());
    }

    // A full audit scan confirms every page and all seven rows.
    let mut reader = paged_archive.group(30).unwrap();
    let scan = reader.scan_page_ranges().unwrap();
    assert_eq!(scan.total_pages, 7);
    assert_eq!(scan.bad_pages, 0);
    assert_eq!(scan.confirmed_rows, 4);
    assert!(scan.ranges.is_empty());
}

fn custom_group_text() -> Vec<u8> {
    b"shardtext 2\n\
      group 5 - le\n\
      channel 1 u32 1 0 0 7\n\
      channel 2 u32 1 0 0 7\n\
      data\n\
      row 100 200\n\
      row 101 201\n\
      row 102 202\n\
      row 103 203\n\
      end\n"
        .to_vec()
}

fn channel_one_selection() -> Selection {
    Selection {
        scope: Scope::Group(5),
        channels: BTreeSet::from([1u32]),
        ..Selection::default()
    }
}

#[test]
fn cross_page_row_gate_requires_every_page_even_for_one_channel() {
    let text = custom_group_text();
    let paged = pack_paged(&text, Version::V2, 5);

    // Geometry: stride 8, pages of 5 bytes. Page 1 covers payload bytes 5..10,
    // so row 0 ([0,8)) and row 1 ([8,16)) both touch it; row 0's selected
    // channel 1 word lives entirely in good page 0.
    let map = {
        let mut archive =
            Archive::with_reader(Cursor::new(paged.clone()), Limits::default()).unwrap();
        let reader = archive.group(5).unwrap();
        match reader.metadata().body.clone() {
            Body::Paged(map) => map,
            Body::Whole => panic!("expected paged body"),
        }
    };
    assert_eq!(map.stride, 8);
    assert_eq!(map.pages[1].start, map.payload_start + 5);
    assert_eq!(map.pages[1].len, 5);
    assert_eq!(map.covering_pages(0), 0..2);
    assert_eq!(map.covering_pages(1), 1..4);

    // Untouched archive delivers all rows with original numbers and offsets.
    {
        let mut archive =
            Archive::with_reader(Cursor::new(paged.clone()), Limits::default()).unwrap();
        let mut reader = archive.group(5).unwrap();
        let mut delivered = Vec::new();
        let ranges = reader
            .visit_ranges(&channel_one_selection(), |row| {
                delivered.push((row.row, row.cells[0].raw.value(), row.cells[0].offset));
                Ok(())
            })
            .unwrap();
        assert!(ranges.is_empty());
        assert_eq!(
            delivered,
            vec![
                (0, 100, map.payload_start),
                (1, 101, map.payload_start + 8),
                (2, 102, map.payload_start + 16),
                (3, 103, map.payload_start + 24),
            ]
        );
    }

    // Corrupt the first byte of page 1 (belongs to unselected channel 2 /
    // cross-page bytes, never to channel 1's row-0 word).
    let mut bad = paged.clone();
    let victim = map.pages[1].start as usize;
    bad[victim] ^= 0x01;

    let mut archive = Archive::with_reader(Cursor::new(bad.clone()), Limits::default()).unwrap();
    let mut reader = archive.group(5).unwrap();
    let mut delivered = Vec::new();
    let ranges = reader
        .visit_ranges(&channel_one_selection(), |row| {
            delivered.push((row.row, row.cells[0].raw.value(), row.cells[0].offset));
            Ok(())
        })
        .unwrap();

    // Only rows 2 and 3, whose complete page sets avoid page 1, are delivered.
    assert_eq!(
        delivered,
        vec![
            (2, 102, map.payload_start + 16),
            (3, 103, map.payload_start + 24),
        ]
    );
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].group, 5);
    assert_eq!(ranges[0].start_row, 0);
    assert_eq!(ranges[0].end_row, 2);
    assert_eq!(ranges[0].page, 1);
    assert_eq!(ranges[0].fault.code, Code::Integrity);
    assert_eq!(ranges[0].fault.offset, Some(map.pages[1].start));

    // Direct single-row access applies the same whole-row gate even though the
    // projected column's bytes are on the good page.
    let fault = reader.row(0, &[0]).unwrap_err();
    assert_eq!(fault.code, Code::Integrity);
    assert!(reader.row(2, &[0]).is_ok());

    // The report layer records the range and marks the export partial.
    let mut archive =
        Archive::with_reader(Cursor::new(bad), Limits::default()).unwrap();
    let mut output = Vec::new();
    let summary = report::export(
        &mut archive,
        &channel_one_selection(),
        &mut output,
        ExportFormat::JsonLines,
        None,
    )
    .unwrap();
    assert_eq!(summary.emitted_rows, 2);
    assert_eq!(summary.emitted_words, 2);
    assert_eq!(summary.rejected.len(), 1);
    assert_eq!(summary.rejected[0].fault.code, Code::Integrity);
    let text = String::from_utf8(output).unwrap();
    assert!(text.contains("\"row\":2"));
    assert!(text.contains("\"row\":3"));
    assert!(!text.contains("\"row\":0"));
    assert!(!text.contains("\"row\":1"));
    assert_eq!(summary.health(), shardstencil::report::Health::Partial);
}

#[test]
fn lost_page_attribution_rejects_only_that_group_range() {
    let text = sample_text(Version::V2);
    let paged = pack_paged(&text, Version::V2, 7);

    let table_offset = {
        let mut archive =
            Archive::with_reader(Cursor::new(paged.clone()), Limits::default()).unwrap();
        let reader = archive.group(30).unwrap();
        match reader.metadata().body {
            Body::Paged(ref map) => map.table_offset,
            Body::Whole => panic!("expected paged body"),
        }
    };

    // Flip the first byte of the first page record in group 30's table.
    let mut bad_table = paged;
    bad_table[table_offset as usize + 40] ^= 0x01;

    let mut archive = Archive::with_reader(Cursor::new(bad_table), Limits::default()).unwrap();
    let summary = report::audit(&mut archive, Scope::All, Vec::new(), false).unwrap();
    assert_eq!(summary.rejected.len(), 1);
    assert_eq!(summary.rejected[0].group, 30);
    assert_eq!(summary.rejected[0].fault.code, Code::Integrity);
    assert_eq!(summary.healthy, 3);
    // Groups 12 (2 rows), 91 (0 rows) and 77 (1 row) remain confirmed.
    assert_eq!(summary.healthy_rows, 3);
    assert!(archive.group(30).is_err());
    assert!(archive.group(12).is_ok());
    assert!(archive.group(77).is_ok());
}

#[test]
fn legacy_whole_group_files_keep_original_rules() {
    let mut binary = pack_legacy(&sample_text(Version::V2), Version::V2);
    let mut reader = Archive::with_reader(Cursor::new(&binary), Limits::default()).unwrap();
    let first_row = reader.group(12).unwrap().metadata().first_row;
    assert!(matches!(
        reader.group(12).unwrap().metadata().body,
        Body::Whole
    ));
    binary[first_row as usize] ^= 3;

    let mut reader = Archive::with_reader(Cursor::new(binary), Limits::default()).unwrap();
    let result = report::audit(&mut reader, Scope::All, Vec::new(), true).unwrap();
    assert_eq!(result.rejected.len(), 1);
    assert_eq!(result.rejected[0].fault.code, Code::Integrity);
    assert_eq!(result.rejected[0].fault.offset, Some(first_row));
    assert_eq!(result.healthy, 3);
    assert!(reader.group(77).is_ok());
}

fn temp_dir(label: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "shardstencil-paged-{label}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn cli_paged_pack_audit_and_partial_export() {
    let dir = temp_dir("cli");
    let text_path = dir.join("demo.txt");
    let paged_path = dir.join("paged.ssw");
    let bad_path = dir.join("bad.ssw");
    fs::write(&text_path, sample_text(Version::V2)).unwrap();

    let bin = env!("CARGO_BIN_EXE_shardstencil");
    let pack = Command::new(bin)
        .args([
            "pack",
            text_path.to_str().unwrap(),
            paged_path.to_str().unwrap(),
            "--version",
            "2",
            "--page-size",
            "7",
        ])
        .output()
        .unwrap();
    assert!(
        pack.status.success(),
        "pack failed: {}",
        String::from_utf8_lossy(&pack.stderr)
    );

    let audit = Command::new(bin)
        .args(["audit", paged_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(audit.status.success());
    let audit_stdout = String::from_utf8_lossy(&audit.stdout);
    assert!(audit_stdout.contains("checked healthy=4 rejected=0 rows=7"));
    assert!(audit_stdout.contains("pages=7 bad-pages=0 confirmed-rows=4"));

    // Build a corrupted copy of group 30 page 1 through the library geometry.
    let paged_bytes = fs::read(&paged_path).unwrap();
    let victim = {
        let mut archive = Archive::open(&paged_path, Limits::default()).unwrap();
        let reader = archive.group(30).unwrap();
        match reader.metadata().body {
            Body::Paged(ref map) => map.pages[1].start as usize,
            Body::Whole => panic!("expected paged"),
        }
    };
    let mut bad = paged_bytes;
    bad[victim] ^= 0x01;
    fs::write(&bad_path, bad).unwrap();

    let export = Command::new(bin)
        .args([
            "export",
            bad_path.to_str().unwrap(),
            "--group",
            "30",
            "--channels",
            "2",
            "--format",
            "jsonl",
        ])
        .output()
        .unwrap();
    assert_eq!(export.status.code(), Some(3));
    let stdout = String::from_utf8_lossy(&export.stdout);
    assert!(stdout.contains("\"row\":2"));
    assert!(stdout.contains("\"row\":3"));
    assert!(!stdout.contains("\"row\":0"));
    let stderr = String::from_utf8_lossy(&export.stderr);
    assert!(stderr.contains("rows 0..2"));
    assert!(stderr.contains("page 1"));

    let _ = fs::remove_dir_all(&dir);
}
