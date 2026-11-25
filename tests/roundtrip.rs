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
