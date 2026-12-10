use shardstencil::archive::Archive;
use shardstencil::exchange::{self, Sample};
use shardstencil::model::{Calibration, Code, Limits, Scope, Selection, Version, Word};
use shardstencil::report::{self, CompareMode, ExportFormat, SliceMode};
use std::io::Cursor;

fn sample(version: Version) -> Vec<u8> {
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

#[test]
fn handles_extreme_words_and_nearest_even() {
    let scale = Calibration::new(1, 0, 1).unwrap();
    for (raw, rounded) in [(-35, "-4"), (-25, "-2"), (5, "0"), (15, "2"), (35, "4")] {
        let exact = scale.apply(Word::new(raw).unwrap());
        assert_eq!(exact.render(Some(0)).unwrap(), rounded);
    }
    let scale = Calibration::new(i64::MIN, i64::MIN, 18).unwrap();
    let raw = Word::new(i128::from(u64::MAX)).unwrap();
    assert_eq!(scale.apply(raw).coefficient(), i128::MIN);
    assert_eq!(
        scale.apply(raw).render(Some(0)).unwrap(),
        "-170141183460469231732"
    );
    assert_eq!(scale.inverse_exact(scale.apply(raw)).unwrap(), raw);
}

#[test]
fn split_reads_do_not_change_words_or_layout() {
    let archive = sample(Version::V2);
    let limits = Limits {
        page_bytes: 1,
        ..Limits::default()
    };
    let mut reader = Archive::with_reader(Cursor::new(&archive), limits).unwrap();
    let mut output = Vec::new();
    let exported = report::export(
        &mut reader,
        &Selection::default(),
        &mut output,
        ExportFormat::JsonLines,
        None,
    )
    .unwrap();
    assert_eq!(exported.confirmed_groups, 4);
    assert_eq!(exported.emitted_words, 19);
    let text = String::from_utf8(output).unwrap();
    assert!(text.contains("\"raw\":\"18446744073709551615\""));
    assert!(text.contains("\"raw\":\"-9223372036854775808\""));
    assert!(text.contains("\"offset\":171"));
    assert_eq!(reader.meter().largest_read, 1);
}

#[test]
fn does_not_confirm_corrupt_group_and_retains_independent_spans() {
    let mut binary = sample(Version::V2);
    let mut reader = Archive::with_reader(Cursor::new(&binary), Limits::default()).unwrap();
    let offset = reader.group(12).unwrap().metadata().first_row;
    binary[offset as usize] ^= 3;
    let mut reader = Archive::with_reader(Cursor::new(binary), Limits::default()).unwrap();
    let mut result = Vec::new();
    let audit = report::audit(&mut reader, Scope::All, &mut result, true).unwrap();
    assert_eq!(audit.rejected.len(), 1);
    assert_eq!(audit.rejected[0].fault.code, Code::Integrity);
    assert_eq!(audit.rejected[0].fault.offset, Some(offset));
    assert_eq!(audit.healthy, 3);
    assert!(reader.group(77).is_ok());
}

#[test]
fn converts_and_slices_without_changing_the_measurement() {
    let mut old =
        Archive::with_reader(Cursor::new(sample(Version::V1)), Limits::default()).unwrap();
    let mut bytes = Cursor::new(Vec::new());
    report::transcode(
        &mut old,
        &mut bytes,
        Version::V2,
        Limits::default(),
        Some(2),
    )
    .unwrap();
    let mut newer = Archive::with_reader(bytes, Limits::default()).unwrap();
    let compare = report::compare(
        &mut old,
        &mut newer,
        CompareMode::Measurement,
        5,
        Vec::new(),
    )
    .unwrap();
    assert_eq!(compare.differences, 0);
    assert_eq!(compare.compared_words, 19);
    let mut result = Cursor::new(Vec::new());
    let pick = Selection {
        scope: Scope::Group(12),
        ..Selection::default()
    };
    report::slice(
        &mut newer,
        &mut result,
        Limits::default(),
        &pick,
        SliceMode::KeepAncestors,
    )
    .unwrap();
    let mut sliced = Archive::with_reader(result, Limits::default()).unwrap();
    assert_eq!(sliced.directory().path(12), Some(vec![30, 12]));
    assert_eq!(sliced.group(30).unwrap().metadata().entry.rows, 0);
    assert_eq!(sliced.group(12).unwrap().metadata().entry.rows, 2);
}

#[test]
fn text_limits_and_grammar_keep_source_line() {
    let source = b"shardtext 2\ngroup 5 - be\nchannel 17 i24 1 0 0 9\ndata\nrow -8388609\nend\n";
    let result = exchange::pack(
        Cursor::new(source),
        Cursor::new(Vec::new()),
        None,
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(result.code, Code::WordRange);
    assert_eq!(result.line, Some(5));
    assert_eq!(result.group, Some(5));
    let limits = Limits {
        text_line_bytes: 16,
        ..Limits::default()
    };
    let result =
        exchange::pack(Cursor::new(source), Cursor::new(Vec::new()), None, limits).unwrap_err();
    assert_eq!(result.code, Code::Budget);
    assert_eq!(result.line, Some(3));
}

fn pack_text(text: &str, version: Version) -> Vec<u8> {
    let mut binary = Cursor::new(Vec::new());
    exchange::pack(
        Cursor::new(text.as_bytes()),
        &mut binary,
        Some(version),
        Limits::default(),
    )
    .unwrap();
    binary.into_inner()
}

fn invalid_text(version: u8) -> String {
    // Channel 8 reserves raw 42 inside its 8-bit width. Rows 1 and 2 report a
    // failure; row 3 has a real zero so the two must stay distinguishable.
    // Version 1 shares one decimal scale across the group.
    let narrow_places = if version == 1 { 0 } else { 1 };
    format!(
        "shardtext {version}\n\
         group 30 - le\n\
         channel 2 i24 1 0 {narrow_places} 41\n\
         channel 8 u8 1 0 0 50 42\n\
         data\n\
         row -25 42\n\
         row -15 42\n\
         row 25 0\n\
         end\n"
    )
}

#[test]
fn reserved_code_round_trips_through_text_and_binary() {
    for version in [Version::V1, Version::V2] {
        let binary = pack_text(&invalid_text(version.number()), version);
        let mut archive =
            Archive::with_reader(Cursor::new(&binary), Limits::default()).unwrap();
        let reader = archive.group(30).unwrap();
        let channel = reader.metadata().specification.layout.channels()[1];
        assert_eq!(channel.reserved.map(Word::value), Some(42));
        let mut result = Vec::new();
        report::unpack(&mut archive, &mut result).unwrap();
        let text = String::from_utf8(result).unwrap();
        assert!(text.contains("channel 8 u8 1 0 0 50 42\n"));
    }
}

#[test]
fn invalid_words_do_not_enter_measurements_or_statistics() {
    let binary = pack_text(&invalid_text(2), Version::V2);
    let mut archive =
        Archive::with_reader(Cursor::new(&binary), Limits::default()).unwrap();
    let mut stats = Vec::new();
    report::statistics(&mut archive, &Selection::default(), &mut stats).unwrap();
    let stats = String::from_utf8(stats).unwrap();
    let line = stats
        .lines()
        .find(|line| line.contains("channel=8"))
        .expect("channel 8 statistics");
    // Two failures and one real zero: count excludes the failures, and the
    // zero count reflects the single genuine zero only.
    assert!(line.contains("count=1 "), "{line}");
    assert!(line.contains("invalid=2 "), "{line}");
    assert!(line.contains("zero=1 "), "{line}");
    assert!(line.contains("min=0 "), "{line}");
    assert!(line.contains("max=0 "), "{line}");

    // A numeric bound cannot select a failed measurement, but unit-only output
    // still delivers its raw bytes.
    let mut filtered = Vec::new();
    let predicate = shardstencil::model::MeasurementRange::new(
        Some(shardstencil::model::Bound::Included("0".parse().unwrap())),
        None,
        None,
    )
    .unwrap();
    report::export_where(
        &mut archive,
        &Selection::default(),
        &mut filtered,
        ExportFormat::Csv,
        None,
        predicate,
    )
    .unwrap();
    let filtered = String::from_utf8(filtered).unwrap();
    assert!(!filtered.contains(",42,invalid,"), "{filtered}");
    assert!(filtered.contains(",0,0,"), "{filtered}");
}

#[test]
fn export_marks_failures_and_keep_raw_bytes() {
    let binary = pack_text(&invalid_text(2), Version::V2);
    let mut archive =
        Archive::with_reader(Cursor::new(&binary), Limits::default()).unwrap();
    let mut output = Vec::new();
    report::export(
        &mut archive,
        &Selection::default(),
        &mut output,
        ExportFormat::Csv,
        None,
    )
    .unwrap();
    let text = String::from_utf8(output).unwrap();
    assert!(text.contains(",42,invalid,50"), "{text}");
    assert!(text.contains(",0,0,50"), "{text}");
}

#[test]
fn reprofile_measurement_preserves_failure_identity() {
    let binary = pack_text(&invalid_text(2), Version::V2);
    let mut archive =
        Archive::with_reader(Cursor::new(&binary), Limits::default()).unwrap();
    // Rescale channel 8 by ten and declare a new failure code.
    let profile = "shardprofile 1\nchannel 30 8 u8 10 0 0 50 7\n";
    let plan = exchange::ProfilePlan::parse(Cursor::new(profile.as_bytes()), Limits::default())
        .unwrap();
    plan.check_groups([30u32]).unwrap();
    let mut output = Cursor::new(Vec::new());
    report::reprofile(
        &mut archive,
        &mut output,
        Limits::default(),
        &plan,
        exchange::ProfileMode::PreserveMeasurements,
    )
    .unwrap();
    let mut reprofiled =
        Archive::with_reader(Cursor::new(output.into_inner()), Limits::default()).unwrap();
    let mut exported = Vec::new();
    report::export(
        &mut reprofiled,
        &Selection::default(),
        &mut exported,
        ExportFormat::Csv,
        None,
    )
    .unwrap();
    let text = String::from_utf8(exported).unwrap();
    // The failures become the new reserved code 7, real zeros stay zeros.
    assert!(text.contains(",7,invalid,50"), "{text}");
    assert!(text.contains(",0,0,50"), "{text}");
}

#[test]
fn reprofile_rejects_a_real_measurement_hitting_the_reserved_code() {
    let binary = pack_text(&invalid_text(2), Version::V2);
    let mut archive =
        Archive::with_reader(Cursor::new(&binary), Limits::default()).unwrap();
    // Channel 2's real measurement -25 rescales to -5, colliding with a target
    // failure code of -5. The edit must be rejected, naming the source word.
    let profile = "shardprofile 1\nchannel 30 2 i24 5 0 1 41 -5\n";
    let plan = exchange::ProfilePlan::parse(Cursor::new(profile.as_bytes()), Limits::default())
        .unwrap();
    let error = report::reprofile(
        &mut archive,
        Cursor::new(Vec::new()),
        Limits::default(),
        &plan,
        exchange::ProfileMode::PreserveMeasurements,
    )
    .unwrap_err();
    assert_eq!(error.code, Code::Reserved);
    assert_eq!(error.group, Some(30));
    assert!(error.detail.contains("raw -25"), "{}", error.detail);
    assert!(error.detail.contains("reserved code -5"), "{}", error.detail);
}

#[test]
fn legacy_archives_treat_every_raw_word_as_a_measurement() {
    // A version 2 archive written before reserved codes carries no declaration.
    let legacy = pack_text(
        "shardtext 2\ngroup 5 - le\nchannel 7 u8 1 0 0 9\ndata\nrow 42\nend\n",
        Version::V2,
    );
    let mut archive =
        Archive::with_reader(Cursor::new(&legacy), Limits::default()).unwrap();
    let channel = archive.group(5).unwrap().metadata().specification.layout.channels()[0];
    assert_eq!(channel.reserved, None);
    let mut stats = Vec::new();
    report::statistics(&mut archive, &Selection::default(), &mut stats).unwrap();
    let stats = String::from_utf8(stats).unwrap();
    assert!(stats.contains("count=1 invalid=0"), "{stats}");
}

#[test]
fn convert_and_slice_keep_the_reserved_declaration() {
    let binary = pack_text(&invalid_text(2), Version::V2);
    let mut archive =
        Archive::with_reader(Cursor::new(&binary), Limits::default()).unwrap();
    let mut converted = Cursor::new(Vec::new());
    report::transcode(
        &mut archive,
        &mut converted,
        Version::V2,
        Limits::default(),
        Some(1),
    )
    .unwrap();
    let mut converted =
        Archive::with_reader(converted, Limits::default()).unwrap();
    let channel = converted.group(30).unwrap().metadata().specification.layout.channels()[1];
    assert_eq!(channel.reserved.map(Word::value), Some(42));
    let mut sliced = Cursor::new(Vec::new());
    let selection = Selection {
        scope: Scope::Group(30),
        channels: [2u32, 8].into_iter().collect(),
        ..Selection::default()
    };
    report::slice(
        &mut converted,
        &mut sliced,
        Limits::default(),
        &selection,
        SliceMode::KeepAncestors,
    )
    .unwrap();
    let mut sliced = Archive::with_reader(sliced, Limits::default()).unwrap();
    let channel = sliced.group(30).unwrap().metadata().specification.layout.channels()[1];
    assert_eq!(channel.reserved.map(Word::value), Some(42));
}

#[test]
fn comparison_treats_invalid_as_distinct_from_a_zero_measurement() {
    let invalid = pack_text(&invalid_text(2), Version::V2);
    // The same group with raw 42 reinterpreted as a real measurement.
    let measured = pack_text(
        "shardtext 2\ngroup 30 - le\nchannel 2 i24 1 0 1 41\nchannel 8 u8 1 0 0 50\ndata\nrow -25 42\nrow -15 42\nrow 25 0\nend\n",
        Version::V2,
    );
    let mut left =
        Archive::with_reader(Cursor::new(&invalid), Limits::default()).unwrap();
    let mut right =
        Archive::with_reader(Cursor::new(&measured), Limits::default()).unwrap();
    let result = report::compare(
        &mut left,
        &mut right,
        CompareMode::Measurement,
        10,
        Vec::new(),
    )
    .unwrap();
    // Two failures on the left stay distinct from the two values on the right.
    assert_eq!(result.differences, 2);
}
