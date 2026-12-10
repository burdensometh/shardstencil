//! End-to-end coverage for explicit group-boundary-list recovery.
//!
//! These tests mirror the repair scenario from the task: the archive's main
//! directory is damaged, a list saved from the same archive is used only when
//! explicitly supplied, groups are independently re-verified at their original
//! physical positions, and a list is never accepted against an archive with
//! the same layout but different measurements.

use shardstencil::archive::Archive;
use shardstencil::boundary::{BoundaryList, BoundaryScan, RejectReason};
use shardstencil::exchange::{self, Sample};
use shardstencil::model::{Code, Limits, Selection, Version};
use shardstencil::report::{self, ExportFormat};
use std::collections::BTreeSet;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SERIAL: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let serial = TEMP_SERIAL.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "shardstencil-boundary-{label}-{}-{serial}",
        std::process::id()
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn sample_v2() -> Vec<u8> {
    let mut text = Vec::new();
    exchange::sample(
        &mut text,
        Sample {
            version: Version::V2,
            extra_rows: 0,
        },
    )
    .unwrap();
    let mut binary = Cursor::new(Vec::new());
    exchange::pack(Cursor::new(text), &mut binary, None, Limits::default()).unwrap();
    binary.into_inner()
}

/// Same group/channel layout as the V2 sample, different measurement words.
/// Group 91 is intentionally an empty group whose physical extent is therefore
/// byte-identical in both archives.
const SAME_LAYOUT_VALUES_B: &str = r#"shardtext 2
group 30 - le
channel 2 i24 1 0 1 41
channel 8 u64 -13 21 3 50
channel 3 u8 1 0 1 7
data
row 111 0 9
row 222 257 2
row 333 1 0
row 444 1 0
end
group 12 30 be
channel 2 i64 1 0 1 41
channel 8 u16 1 0 1 50
channel 6 u48 1 0 1 63
data
row 123456789 258 1
row 987654321 65407 2
end
group 91 12 le
channel 2 i32 1 0 1 41
data
end
group 77 - be
channel 3 u24 1 0 0 7
data
row 12345678
end
"#;

/// Two small archives with identical layout and every group carrying rows.
const STRICT_A: &str = r#"shardtext 2
group 5 - le
channel 1 i16 1 0 0 9
channel 2 u8 1 0 0 3
data
row 10 20
row -1 255
end
group 6 5 be
channel 7 u24 1 0 0 1
data
row 11184810
row 654321
end
"#;

const STRICT_B: &str = r#"shardtext 2
group 5 - le
channel 1 i16 1 0 0 9
channel 2 u8 1 0 0 3
data
row 77 88
row -2 1
end
group 6 5 be
channel 7 u24 1 0 0 1
data
row 12345678
row 123456
end
"#;

fn pack_text(text: &str) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    exchange::pack(
        Cursor::new(text.as_bytes().to_vec()),
        &mut out,
        None,
        Limits::default(),
    )
    .unwrap();
    out.into_inner()
}

fn corrupt_directory(bytes: &mut [u8]) {
    let start = u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
    assert!(start < bytes.len());
    // Damage several directory records and the directory CRC coverage.
    for offset in [start, start + 3, start + 40, start + 47, start + 80] {
        if offset < bytes.len() {
            bytes[offset] ^= 0xFF;
        }
    }
}

fn json_u64(line: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\":");
    let position = line.find(&needle)? + needle.len();
    let rest = line[position..].trim_start();
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    rest[..end].trim().parse().ok()
}

fn parse_jsonl_offsets(output: &[u8]) -> Vec<u64> {
    String::from_utf8(output.to_vec())
        .unwrap()
        .lines()
        .map(|line| json_u64(line, "offset").unwrap())
        .collect()
}

#[test]
fn list_confirms_all_groups_after_directory_is_destroyed() {
    let good = sample_v2();
    let mut archive = Archive::with_reader(Cursor::new(good.clone()), Limits::default()).unwrap();
    let list = BoundaryList::from_archive(&mut archive).unwrap();
    let mut list_text = Vec::new();
    list.write(&mut list_text).unwrap();
    let list_text = String::from_utf8(list_text).unwrap();
    assert!(list_text.contains("shardboundaries 1"));
    assert_eq!(list_text.lines().filter(|line| line.starts_with("group ")).count(), 4);

    let parsed = BoundaryList::parse(Cursor::new(list_text.as_bytes()), Limits::default()).unwrap();
    assert_eq!(parsed.entries.len(), 4);
    assert!(parsed.entries.iter().all(|entry| entry.span_digest.is_some()));

    // Without the list the damaged directory follows the old failure rules.
    let mut damaged = good.clone();
    corrupt_directory(&mut damaged);
    let old_error = Archive::with_reader(Cursor::new(damaged.clone()), Limits::default())
        .err()
        .expect("damaged directory must be rejected by the old path");
    assert_eq!(old_error.code, Code::Directory);

    // The explicit list path recovers every group at its original positions.
    let mut scan = BoundaryScan::with_reader(Cursor::new(damaged), Limits::default()).unwrap();
    let result = scan.scan(&parsed).unwrap();
    assert!(result.complete(), "unexpected rejections: {result:?}");
    assert_eq!(result.adopted_count(), 4);
    assert_eq!(result.rows_confirmed(), 7);
    assert_eq!(result.digest_matches(), 4);
    for confirmed in result.adopted() {
        assert!(confirmed.basis.digest_match);
        assert!(confirmed.basis.checks.contains(&"body-crc32"));
        assert!(confirmed.basis.checks.contains(&"span-fnv1a64"));
    }

    // Position-preserving boundary export matches the healthy export offsets.
    let mut boundary_out = Vec::new();
    let summary = report::export_boundaries(
        &mut scan,
        &result,
        &parsed,
        &Selection::default(),
        &mut boundary_out,
        ExportFormat::JsonLines,
        None,
        Default::default(),
    )
    .unwrap();
    assert_eq!(summary.confirmed_groups, 4);
    assert_eq!(summary.emitted_words, 19);
    let boundary_offsets = parse_jsonl_offsets(&boundary_out);

    let mut healthy = Archive::with_reader(Cursor::new(good.clone()), Limits::default()).unwrap();
    let mut healthy_out = Vec::new();
    let healthy_summary =
        report::export(&mut healthy, &Selection::default(), &mut healthy_out, ExportFormat::JsonLines, None)
            .unwrap();
    assert_eq!(healthy_summary.emitted_words, 19);
    let healthy_offsets = parse_jsonl_offsets(&healthy_out);
    assert_eq!(boundary_offsets, healthy_offsets);
    let boundary_text = String::from_utf8(boundary_out).unwrap();
    assert!(boundary_text.contains("\"basis\":{"));
    assert!(boundary_text.contains("\"archive_binding\":\"match\""));
    assert!(boundary_text.contains("\"offset\":171"));

    // Repacked recovery reconstructs the pristine archive byte-for-byte.
    let mut recovered = Cursor::new(Vec::new());
    let recovery =
        report::recover_boundaries(&mut scan, &result, &mut recovered, Limits::default()).unwrap();
    assert_eq!(recovery.converted.groups, 4);
    assert_eq!(recovery.converted.rows, 7);
    assert!(recovery.skipped.is_empty());
    assert_eq!(recovered.into_inner(), good);
}

#[test]
fn same_layout_different_values_cannot_cross_use_list() {
    let archive_a = sample_v2();
    let mut reader_a =
        Archive::with_reader(Cursor::new(archive_a.clone()), Limits::default()).unwrap();
    let list_a = BoundaryList::from_archive(&mut reader_a).unwrap();
    let mut list_bytes = Vec::new();
    list_a.write(&mut list_bytes).unwrap();
    let list_a = BoundaryList::parse(Cursor::new(list_bytes), Limits::default()).unwrap();

    let archive_b = pack_text(SAME_LAYOUT_VALUES_B);
    let mut scan =
        BoundaryScan::with_reader(Cursor::new(archive_b), Limits::default()).unwrap();
    let result = scan.scan(&list_a).unwrap();

    // Only the zero-row group 91 has byte-identical extent and is independently
    // confirmable; every measurement-bearing group is rejected by its binding.
    let adopted_ids: BTreeSet<u32> = result.adopted_ids().into_iter().collect();
    assert_eq!(adopted_ids, BTreeSet::from([91]));
    assert_eq!(
        result
            .adopted()
            .find(|c| c.id() == 91)
            .unwrap()
            .entry
            .rows,
        0
    );
    assert_eq!(result.rejected_count(), 3);
    // The list's recorded CRC/digest does not bind to B's physical bytes; the
    // mismatch is reported at whichever binding check fires first.
    let binding_reasons = [
        RejectReason::HeaderField,
        RejectReason::BodyCrc,
        RejectReason::SpanDigest,
    ];
    assert!(result
        .rejected()
        .all(|r| r.reasons.iter().any(|reason| binding_reasons.contains(reason))));

    let mut out = Vec::new();
    let summary = report::export_boundaries(
        &mut scan,
        &result,
        &list_a,
        &Selection::default(),
        &mut out,
        ExportFormat::JsonLines,
        None,
        Default::default(),
    )
    .unwrap();
    assert_eq!(summary.emitted_words, 0);
    assert!(out.is_empty());
}

#[test]
fn strict_pair_cross_use_confirms_nothing() {
    let a = pack_text(STRICT_A);
    let b = pack_text(STRICT_B);
    let mut reader = Archive::with_reader(Cursor::new(a), Limits::default()).unwrap();
    let list = BoundaryList::from_archive(&mut reader).unwrap();
    let mut bytes = Vec::new();
    list.write(&mut bytes).unwrap();
    let list = BoundaryList::parse(Cursor::new(bytes), Limits::default()).unwrap();

    let mut scan = BoundaryScan::with_reader(Cursor::new(b), Limits::default()).unwrap();
    let result = scan.scan(&list).unwrap();
    assert_eq!(result.adopted_count(), 0);
    assert_eq!(result.rejected_count(), 2);
}

#[test]
fn overlapping_list_spans_drop_conflicting_entries_only() {
    let good = sample_v2();
    let mut reader = Archive::with_reader(Cursor::new(good.clone()), Limits::default()).unwrap();
    let list = BoundaryList::from_archive(&mut reader).unwrap();
    let mut text = Vec::new();
    list.write(&mut text).unwrap();
    let text = String::from_utf8(text).unwrap();

    // Move group 12's claimed start onto group 30's start, creating an overlap.
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let mut parts: Vec<String> = lines[3].split_whitespace().map(str::to_owned).collect();
    assert_eq!(parts[1], "12");
    parts[3] = "40".to_owned(); // group 30's start
    lines[3] = parts.join(" ");

    let list = BoundaryList::parse(Cursor::new(lines.join("\n").as_bytes()), Limits::default()).unwrap();
    let mut damaged = good.clone();
    corrupt_directory(&mut damaged);
    let mut scan = BoundaryScan::with_reader(Cursor::new(damaged), Limits::default()).unwrap();
    let result = scan.scan(&list).unwrap();

    let overlap: Vec<u32> = result
        .rejected()
        .filter(|r| r.reasons.contains(&RejectReason::SpanOverlap))
        .map(|r| r.id.unwrap())
        .collect();
    assert_eq!(overlap, vec![30, 12]);
    let adopted: BTreeSet<u32> = result.adopted_ids().into_iter().collect();
    assert_eq!(adopted, BTreeSet::from([91, 77]));
}

#[test]
fn corrupted_group_body_is_rejected_but_independent_spans_survive() {
    let good = sample_v2();
    let mut reader = Archive::with_reader(Cursor::new(good.clone()), Limits::default()).unwrap();
    let list = BoundaryList::from_archive(&mut reader).unwrap();
    let mut bytes = Vec::new();
    list.write(&mut bytes).unwrap();
    let list = BoundaryList::parse(Cursor::new(bytes), Limits::default()).unwrap();

    // Group 12's first row begins at its first_row (344 in the sample layout).
    let first_row = list.entries.iter().find(|e| e.id == 12).unwrap();
    let first_row_offset = 32 + usize::from(first_row.channels) * 32 + first_row.start as usize;
    let mut damaged = good;
    damaged[first_row_offset] ^= 0x01;

    let mut scan = BoundaryScan::with_reader(Cursor::new(damaged), Limits::default()).unwrap();
    let result = scan.scan(&list).unwrap();
    assert_eq!(result.adopted_count(), 3);
    let rejected = result.rejected().collect::<Vec<_>>();
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0].id, Some(12));
    assert!(rejected[0].reasons.contains(&RejectReason::BodyCrc));
    let adopted: BTreeSet<u32> = result.adopted_ids().into_iter().collect();
    assert_eq!(adopted, BTreeSet::from([30, 91, 77]));
}

#[test]
fn malformed_list_lines_become_issues_without_losing_valid_records() {
    let good = sample_v2();
    let mut reader = Archive::with_reader(Cursor::new(good), Limits::default()).unwrap();
    let list = BoundaryList::from_archive(&mut reader).unwrap();
    let mut text = Vec::new();
    list.write(&mut text).unwrap();
    let mut text = String::from_utf8(text).unwrap();
    text.push_str("group not-a-number - 40 64 0 1 le 00000000\n");
    text.push_str("frobnicate something\n");

    let parsed = BoundaryList::parse(Cursor::new(text.as_bytes()), Limits::default()).unwrap();
    assert_eq!(parsed.entries.len(), 4);
    assert_eq!(parsed.issues.len(), 2);
}

fn bin() -> String {
    env!("CARGO_BIN_EXE_shardstencil").to_owned()
}

fn run_cli(args: &[&str]) -> (std::process::ExitStatus, String, String) {
    let output = Command::new(bin())
        .args(args)
        .output()
        .expect("failed to run shardstencil binary");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    (output.status, stdout, stderr)
}

#[test]
fn cli_full_repair_story_with_conflict_and_cross_use() {
    let dir = temp_dir("cli");
    let a_text = dir.join("a.txt");
    let a_ssw = dir.join("a.ssw");
    let a_damaged = dir.join("a-damaged.ssw");
    let list = dir.join("list.txt");
    let words = dir.join("words.jsonl");
    let recovered = dir.join("recovered.ssw");
    let b_text = dir.join("b.txt");
    let b_ssw = dir.join("b.ssw");
    let conflict_list = dir.join("conflict.txt");

    std::fs::write(&a_text, STRICT_A).unwrap();
    let (status, _, err) = run_cli(&[
        "pack",
        a_text.to_str().unwrap(),
        a_ssw.to_str().unwrap(),
        "--version",
        "2",
    ]);
    assert!(status.success(), "pack A failed: {err}");

    let (status, _, err) = run_cli(&["boundaries", a_ssw.to_str().unwrap(), list.to_str().unwrap()]);
    assert!(status.success(), "boundaries failed: {err}");
    let list_content = std::fs::read_to_string(&list).unwrap();
    assert!(list_content.contains("shardboundaries 1"));
    assert_eq!(list_content.lines().filter(|l| l.starts_with("group ")).count(), 2);

    // Damage the directory in a copy.
    let mut bytes = std::fs::read(&a_ssw).unwrap();
    corrupt_directory(&mut bytes);
    std::fs::write(&a_damaged, &bytes).unwrap();

    // Old rules still apply without the list.
    let (status, _, err) = run_cli(&["audit", a_damaged.to_str().unwrap()]);
    assert_eq!(status.code(), Some(3), "old audit should reject damaged directory: {err}");

    // Explicit list verification with delivery artifacts.
    let (status, stdout, err) = run_cli(&[
        "verify-boundaries",
        a_damaged.to_str().unwrap(),
        "--boundaries",
        list.to_str().unwrap(),
        "--format",
        "jsonl",
        "--export",
        words.to_str().unwrap(),
        "--recover",
        recovered.to_str().unwrap(),
    ]);
    assert!(status.success(), "verify should succeed for the true archive: {err}");
    let summary_line = stdout
        .lines()
        .find(|line| line.contains("\"kind\":\"boundary-summary\""))
        .unwrap();
    assert!(summary_line.contains("\"adopted\":2"), "{summary_line}");
    assert!(summary_line.contains("\"rejected\":0"));

    let word_lines: Vec<String> = std::fs::read_to_string(&words)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    // STRICT_A: group 5 has 2 rows x 2 channels = 4 words; group 6 has 2 rows x 1 = 2.
    assert_eq!(word_lines.len(), 6);
    assert!(word_lines.iter().all(|line| line.contains("\"basis\":{")));
    assert!(word_lines.iter().all(|line| line.contains("\"offset\":")));

    let (status, _, err) = run_cli(&["audit", recovered.to_str().unwrap()]);
    assert!(status.success(), "recovered archive must be readable: {err}");

    // Cross-use with the strict different-values archive B.
    std::fs::write(&b_text, STRICT_B).unwrap();
    let (status, _, err) = run_cli(&[
        "pack",
        b_text.to_str().unwrap(),
        b_ssw.to_str().unwrap(),
        "--version",
        "2",
    ]);
    assert!(status.success(), "pack B failed: {err}");
    let (status, stdout, _) = run_cli(&[
        "verify-boundaries",
        b_ssw.to_str().unwrap(),
        "--boundaries",
        list.to_str().unwrap(),
        "--format",
        "jsonl",
    ]);
    assert_eq!(status.code(), Some(3), "cross-use must be rejected");
    let summary_line = stdout
        .lines()
        .find(|line| line.contains("\"kind\":\"boundary-summary\""))
        .unwrap();
    assert!(summary_line.contains("\"adopted\":0"), "{summary_line}");

    // A conflicting list entry pair is reported with the stable slug and exit 3.
    let mut lines: Vec<String> = list_content.lines().map(str::to_owned).collect();
    let parts: Vec<String> = lines[2].split_whitespace().map(str::to_owned).collect();
    // lines[2] is the first group record (group 5); move group 6's start onto it
    // by editing the second group record instead.
    let mut parts6: Vec<String> = lines[3].split_whitespace().map(str::to_owned).collect();
    assert_eq!(parts6[1], "6");
    parts6[3] = parts[3].clone(); // same start as group 5 -> overlap
    lines[3] = parts6.join(" ");
    std::fs::write(&conflict_list, lines.join("\n") + "\n").unwrap();
    let (status, stdout, _) = run_cli(&[
        "verify-boundaries",
        a_damaged.to_str().unwrap(),
        "--boundaries",
        conflict_list.to_str().unwrap(),
        "--format",
        "jsonl",
    ]);
    assert_eq!(status.code(), Some(3));
    assert!(stdout.contains("span-conflict-overlap"), "{stdout}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_boundary_options_work_on_audit_export_locate_recover() {
    let dir = temp_dir("opts");
    let text = dir.join("a.txt");
    let ssw = dir.join("a.ssw");
    let damaged = dir.join("d.ssw");
    let list = dir.join("list.txt");
    let recovered = dir.join("r.ssw");
    std::fs::write(&text, STRICT_A).unwrap();
    let (status, _, err) = run_cli(&["pack", text.to_str().unwrap(), ssw.to_str().unwrap(), "--version", "2"]);
    assert!(status.success(), "{err}");
    let (status, _, err) = run_cli(&["boundaries", ssw.to_str().unwrap(), list.to_str().unwrap()]);
    assert!(status.success(), "{err}");
    let mut bytes = std::fs::read(&ssw).unwrap();
    corrupt_directory(&mut bytes);
    std::fs::write(&damaged, &bytes).unwrap();

    let (status, out, err) = run_cli(&["audit", damaged.to_str().unwrap(), "--boundaries", list.to_str().unwrap()]);
    assert!(status.success(), "audit --boundaries: {err}");
    assert!(out.contains("boundary-summary listed=2 adopted=2 rejected=0"), "{out}");

    let (status, out, err) = run_cli(&[
        "locate",
        damaged.to_str().unwrap(),
        "--boundaries",
        list.to_str().unwrap(),
        "--group",
        "6",
        "--row",
        "1",
        "--channel",
        "7",
        "--detail",
    ]);
    assert!(status.success(), "locate --boundaries: {err}");
    assert!(out.contains("kind=u24 raw=654321 value=654321"), "{out}");
    assert!(out.contains("boundary-line=4"), "{out}");

    let (status, out, err) = run_cli(&[
        "export",
        damaged.to_str().unwrap(),
        "--boundaries",
        list.to_str().unwrap(),
        "--format",
        "csv",
        "--group",
        "6",
    ]);
    assert!(status.success(), "export --boundaries: {err}");
    let csv_lines: Vec<&str> = out.lines().collect();
    assert_eq!(csv_lines[0], "group,row,channel,offset,raw,value,unit");
    assert_eq!(csv_lines.len(), 3, "header + 2 rows for group 6: {out}");

    let (status, _, err) = run_cli(&[
        "recover",
        damaged.to_str().unwrap(),
        recovered.to_str().unwrap(),
        "--boundaries",
        list.to_str().unwrap(),
    ]);
    assert!(status.success(), "recover --boundaries: {err}");
    let (status, _, err) = run_cli(&["audit", recovered.to_str().unwrap()]);
    assert!(status.success(), "recovered audit: {err}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn confirmed_child_is_recovered_as_detached_root_when_parent_rejected() {
    let good = sample_v2();
    let mut reader = Archive::with_reader(Cursor::new(good), Limits::default()).unwrap();
    let list = BoundaryList::from_archive(&mut reader).unwrap();
    let mut text = Vec::new();
    list.write(&mut text).unwrap();
    let mut text = String::from_utf8(text).unwrap();

    // Invalidate root group 30's binding digest in the list only; the archive
    // bytes are untouched and every other entry still verifies independently.
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let mut parts: Vec<String> = lines[2].split_whitespace().map(str::to_owned).collect();
    assert_eq!(parts[1], "30");
    *parts.last_mut().unwrap() = "0000000000000000".to_owned();
    lines[2] = parts.join(" ");
    text = lines.join("\n") + "\n";

    let list = BoundaryList::parse(Cursor::new(text.as_bytes()), Limits::default()).unwrap();
    let mut scan = BoundaryScan::with_reader(Cursor::new(sample_v2()), Limits::default()).unwrap();
    let result = scan.scan(&list).unwrap();
    let adopted: BTreeSet<u32> = result.adopted_ids().into_iter().collect();
    assert_eq!(adopted, BTreeSet::from([12, 91, 77]));
    assert_eq!(result.rejected_count(), 1);
    assert!(result.rejected().next().unwrap().reasons.contains(&RejectReason::SpanDigest));

    // Recovery keeps the confirmable child/subtree and detaches group 12.
    let mut out = Cursor::new(Vec::new());
    let recovery =
        report::recover_boundaries(&mut scan, &result, &mut out, Limits::default()).unwrap();
    assert_eq!(recovery.converted.groups, 3);
    assert_eq!(recovery.skipped.len(), 1);
    assert_eq!(recovery.skipped[0].group, 12);

    let mut restored =
        Archive::with_reader(Cursor::new(out.into_inner()), Limits::default()).unwrap();
    // Group 12 is now a root; its child 91 still hangs under it.
    assert_eq!(restored.directory().path(12), Some(vec![12]));
    assert_eq!(restored.directory().path(91), Some(vec![12, 91]));
    assert!(restored.group(12).is_ok());
    assert!(restored.group(91).is_ok());
    assert!(restored.group(77).is_ok());
    assert!(restored.group(30).is_err());
}
