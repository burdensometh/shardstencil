//! Regression coverage for per-channel byte order: one channel line accepts
//! inheritance (`inherit` or omitted), explicit big-endian (`be`) and explicit
//! little-endian (`le`). Covers split-read decoding of negative narrow words
//! and unsigned extremes, byte-identical text round trips, profile edits, and
//! per-group rejection of an illegal channel order byte.
use shardstencil::archive::Archive;
use shardstencil::exchange::{self, ProfileMode, ProfilePlan};
use shardstencil::model::{Code, Limits, Scope, Selection};
use shardstencil::report::{self, ExportFormat, LocationRequest};
use std::io::Cursor;

/// Three groups in one archive:
/// - group 40 is little-endian; channel 2 inherits (i24 negative narrow),
///   channel 9 is explicitly big-endian (the opposite board order),
///   channel 8 is explicitly big-endian u64 with the unsigned extreme and a
///   byte-pattern value that exposes any endian mistake;
/// - group 41 is big-endian; its only channel is explicitly little-endian i16;
/// - group 77 is an independent big-endian group with one inherited u24.
const FIXTURE: &[u8] = b"shardtext 2
group 40 - le
channel 2 i24 1 0 0 11
channel 9 i24 1 0 0 12 be
channel 8 u64 1 0 0 13 be
data
row -8388608 -8388608 18446744073709551615
row 1 -1 72623859790382856
end
group 41 - be
channel 3 i16 1 0 0 14 le
data
row -32768
row 32767
end
group 77 - be
channel 3 u24 1 0 0 7
data
row 14593470
end
";

// Physical layout offsets derived from the 40-byte header and 32-byte records:
// group 40 starts at 40; its header ends at 72; descriptors at 72..168;
// first row at 168 with stride 14 (3 + 3 + 8).
const G40_START: u64 = 40;
const G40_DESC0_ORDER_BYTE: u64 = G40_START + 32 + 0 * 32 + 7; // 79  -> inherit = 0
const G40_DESC1_ORDER_BYTE: u64 = G40_START + 32 + 1 * 32 + 7; // 111 -> be = 2
const G41_ORDER_BYTE: u64 = 196 + 32 + 7; // 235 -> le = 1
const G77_ORDER_BYTE: u64 = 264 + 32 + 7; // 303 -> inherit = 0

fn pack(text: &[u8], limits: Limits) -> Vec<u8> {
    let mut output = Cursor::new(Vec::new());
    exchange::pack(Cursor::new(text), &mut output, None, limits).expect("pack fixture");
    output.into_inner()
}

fn detail(
    reader: &mut Archive<Cursor<Vec<u8>>>,
    group: u32,
    row: u32,
    channel: u32,
) -> String {
    let mut output = Vec::new();
    report::describe_word(
        reader,
        LocationRequest {
            group,
            row,
            channel,
        },
        &mut output,
        true,
    )
    .expect("locate detail");
    String::from_utf8(output).expect("utf8 detail")
}

#[test]
fn descriptor_order_bytes_encode_the_three_states() {
    let bytes = pack(FIXTURE, Limits::default());
    assert_eq!(bytes[G40_DESC0_ORDER_BYTE as usize], 0);
    assert_eq!(bytes[G40_DESC1_ORDER_BYTE as usize], 2);
    assert_eq!(bytes[G41_ORDER_BYTE as usize], 1);
    assert_eq!(bytes[G77_ORDER_BYTE as usize], 0);
}

#[test]
fn mixed_orders_decode_extremes_across_one_byte_read_boundaries() {
    let bytes = pack(FIXTURE, Limits::default());
    let limits = Limits {
        page_bytes: 1,
        ..Limits::default()
    };
    let mut reader = Archive::with_reader(Cursor::new(bytes), limits).expect("open");

    let mut output = Vec::new();
    let summary = report::export(
        &mut reader,
        &Selection::default(),
        &mut output,
        ExportFormat::JsonLines,
        None,
    )
    .expect("export");
    assert_eq!(summary.confirmed_groups, 3);
    assert_eq!(summary.emitted_words, 9);
    assert_eq!(summary.rejected.len(), 0);

    let text = String::from_utf8(output).unwrap();
    for needle in [
        // Inherited little-endian i24 minimum.
        r#"{"group":40,"row":0,"channel":2,"offset":168,"raw":"-8388608""#,
        // Explicit big-endian i24 minimum in a little-endian group.
        r#"{"group":40,"row":0,"channel":9,"offset":171,"raw":"-8388608""#,
        // Unsigned 64-bit extreme on an explicit big-endian channel.
        r#"{"group":40,"row":0,"channel":8,"offset":174,"raw":"18446744073709551615""#,
        // Byte-pattern u64 that swaps to a wildly different value under le.
        r#"{"group":40,"row":1,"channel":8,"offset":188,"raw":"72623859790382856""#,
        // Explicit little-endian i16 minimum in a big-endian group.
        r#"{"group":41,"row":0,"channel":3,"offset":260,"raw":"-32768""#,
        r#"{"group":41,"row":1,"channel":3,"offset":262,"raw":"32767""#,
        // Inherited big-endian u24 in the independent neighbor group.
        r#"{"group":77,"row":0,"channel":3,"offset":328,"raw":"14593470""#,
    ] {
        assert!(text.contains(needle), "export missing {needle}\n{text}");
    }
    // Every physical read request is one byte; words still assemble whole.
    assert_eq!(reader.meter().largest_read, 1);

    let ch2 = detail(&mut reader, 40, 0, 2);
    assert!(ch2.contains("order=le kind=i24 raw=-8388608"), "{ch2}");
    assert!(ch2.contains("bytes=000080"), "{ch2}");

    let ch9 = detail(&mut reader, 40, 0, 9);
    assert!(ch9.contains("order=be kind=i24 raw=-8388608"), "{ch9}");
    assert!(ch9.contains("bytes=800000"), "{ch9}");

    let wide = detail(&mut reader, 40, 1, 8);
    assert!(wide.contains("order=be kind=u64 raw=72623859790382856"), "{wide}");
    assert!(wide.contains("bytes=0102030405060708"), "{wide}");

    let i16 = detail(&mut reader, 41, 0, 3);
    assert!(i16.contains("order=le kind=i16 raw=-32768"), "{i16}");
    assert!(i16.contains("bytes=0080"), "{i16}");

    let neighbor = detail(&mut reader, 77, 0, 3);
    assert!(neighbor.contains("order=be kind=u24 raw=14593470"), "{neighbor}");
    assert!(neighbor.contains("bytes=deadbe"), "{neighbor}");
}

#[test]
fn text_round_trip_emits_tokens_and_repacks_byte_identically() {
    let original = pack(FIXTURE, Limits::default());
    let mut reader = Archive::with_reader(Cursor::new(&original), Limits::default()).unwrap();
    let mut text = Cursor::new(Vec::new());
    report::unpack(&mut reader, &mut text).expect("unpack");
    let rendered = String::from_utf8(text.into_inner()).unwrap();

    assert!(rendered.contains("channel 2 i24 1 0 0 11 inherit\n"), "{rendered}");
    assert!(rendered.contains("channel 9 i24 1 0 0 12 be\n"), "{rendered}");
    assert!(rendered.contains("channel 8 u64 1 0 0 13 be\n"), "{rendered}");
    assert!(rendered.contains("channel 3 i16 1 0 0 14 le\n"), "{rendered}");
    assert!(rendered.contains("channel 3 u24 1 0 0 7 inherit\n"), "{rendered}");

    let repacked = pack(rendered.as_bytes(), Limits::default());
    assert_eq!(repacked, original);
}

#[test]
fn omitted_and_inherit_tokens_and_aliases_share_legacy_encoding() {
    let legacy = b"shardtext 2
group 1 - le
channel 1 i16 1 0 0 0
data
row -1
end
";
    let explicit = b"shardtext 2
group 1 - le
channel 1 i16 1 0 0 0 inherit
data
row -1
end
";
    let legacy_bytes = pack(legacy, Limits::default());
    let explicit_bytes = pack(explicit, Limits::default());
    assert_eq!(legacy_bytes, explicit_bytes);
    // Only channel descriptor: starts at 40 + 32 = 72; order byte is 79.
    assert_eq!(legacy_bytes[79], 0);

    for (token, code) in [
        ("inherit", 0u8),
        ("auto", 0),
        ("default", 0),
        ("same", 0),
        ("-", 0),
        ("le", 1),
        ("little", 1),
        ("little-endian", 1),
        ("little_endian", 1),
        ("be", 2),
        ("big", 2),
        ("big-endian", 2),
        ("big_endian", 2),
    ] {
        let text = format!(
            "shardtext 2\ngroup 1 - le\nchannel 1 i16 1 0 0 0 {token}\ndata\nrow -1\nend\n"
        );
        let bytes = pack(text.as_bytes(), Limits::default());
        assert_eq!(bytes[79], code, "token {token} should encode code {code}");
    }
}

#[test]
fn invalid_channel_order_text_is_a_located_syntax_error() {
    let text = b"shardtext 2
group 40 - le
channel 2 i24 1 0 0 11 sideways
data
row 1
end
";
    let error = exchange::pack(
        Cursor::new(&text[..]),
        Cursor::new(Vec::new()),
        None,
        Limits::default(),
    )
    .unwrap_err();
    assert_eq!(error.code, Code::TextSyntax);
    assert_eq!(error.line, Some(3));
    assert_eq!(error.group, Some(40));
}

#[test]
fn illegal_descriptor_order_pins_byte_and_rejects_only_its_group() {
    let bytes = pack(FIXTURE, Limits::default());
    let mut corrupt = bytes.clone();
    corrupt[G40_DESC1_ORDER_BYTE as usize] = 3;

    // Direct group access reports the exact descriptor byte.
    let mut reader =
        Archive::with_reader(Cursor::new(corrupt.clone()), Limits::default()).unwrap();
    let error = match reader.group(40) {
        Err(error) => error,
        Ok(_) => panic!("illegal channel order must reject group 40"),
    };
    assert_eq!(error.code, Code::Layout);
    assert_eq!(error.offset, Some(G40_DESC1_ORDER_BYTE));
    assert_eq!(error.group, Some(40));

    // Audit reports one rejected group and keeps the independent neighbors.
    let mut audit_out = Vec::new();
    let audit = report::audit(&mut reader, Scope::All, &mut audit_out, false).unwrap();
    assert_eq!(audit.rejected.len(), 1);
    assert_eq!(audit.rejected[0].group, 40);
    assert_eq!(
        audit.rejected[0].fault.offset,
        Some(G40_DESC1_ORDER_BYTE)
    );
    assert_eq!(audit.healthy, 2);
    assert!(reader.group(41).is_ok());
    assert!(reader.group(77).is_ok());

    // Export is partial: the bad group is listed, neighbor rows are emitted.
    let mut export_out = Vec::new();
    let summary = report::export(
        &mut reader,
        &Selection::default(),
        &mut export_out,
        ExportFormat::Csv,
        None,
    )
    .unwrap();
    assert_eq!(summary.rejected.len(), 1);
    assert_eq!(summary.confirmed_groups, 2);
    let csv = String::from_utf8(export_out).unwrap();
    assert!(csv.contains("41,0,3,260,-32768,-32768,14"), "{csv}");
    assert!(csv.contains("41,1,3,262,32767,32767,14"), "{csv}");
    assert!(csv.contains("77,0,3,328,14593470,14593470,7"), "{csv}");
    assert!(!csv.contains("\n40,"), "{csv}");

    // The surviving neighbor still decodes through its own effective order.
    let neighbor = detail(&mut reader, 41, 0, 3);
    assert!(neighbor.contains("order=le"), "{neighbor}");
    assert!(neighbor.contains("raw=-32768"), "{neighbor}");
}

#[test]
fn profile_round_trip_is_identity_and_channel_order_edit_reorders_wires() {
    let original = pack(FIXTURE, Limits::default());
    let mut reader = Archive::with_reader(Cursor::new(&original), Limits::default()).unwrap();

    let mut profile = Cursor::new(Vec::new());
    report::show_profile(&mut reader, Scope::All, &mut profile).unwrap();
    let profile_text = String::from_utf8(profile.into_inner()).unwrap();
    assert!(profile_text.contains("channel 40 9 i24 1 0 0 12 be\n"), "{profile_text}");

    // Applying the generated profile changes nothing and reproduces the file.
    let plan = ProfilePlan::parse(Cursor::new(profile_text.as_bytes()), Limits::default()).unwrap();
    let mut output = Cursor::new(Vec::new());
    let summary = report::reprofile(
        &mut reader,
        &mut output,
        Limits::default(),
        &plan,
        ProfileMode::PreserveMeasurements,
    )
    .unwrap();
    assert_eq!(summary.physical_changes, 0);
    assert_eq!(output.into_inner(), original);

    // A board revision pins channel 9 to little-endian; raw words are retained
    // and only the on-disk byte order changes.
    let edited = profile_text.replace(
        "channel 40 9 i24 1 0 0 12 be",
        "channel 40 9 i24 1 0 0 12 le",
    );
    let plan = ProfilePlan::parse(Cursor::new(edited.as_bytes()), Limits::default()).unwrap();
    let mut reader = Archive::with_reader(Cursor::new(original.clone()), Limits::default()).unwrap();
    let mut output = Cursor::new(Vec::new());
    let summary = report::reprofile(
        &mut reader,
        &mut output,
        Limits::default(),
        &plan,
        ProfileMode::PreserveWords,
    )
    .unwrap();
    assert_eq!(summary.physical_changes, 1);

    let reordered = output.into_inner();
    let mut reader = Archive::with_reader(Cursor::new(reordered), Limits::default()).unwrap();
    let located = detail(&mut reader, 40, 0, 9);
    assert!(located.contains("order=le kind=i24 raw=-8388608"), "{located}");
    assert!(located.contains("bytes=000080"), "{located}");

    let mut json = Vec::new();
    let selection = Selection {
        scope: Scope::Group(40),
        ..Selection::default()
    };
    report::export(
        &mut reader,
        &selection,
        &mut json,
        ExportFormat::JsonLines,
        None,
    )
    .unwrap();
    let json = String::from_utf8(json).unwrap();
    assert!(json.contains(r#""channel":9,"offset":171,"raw":"-8388608""#), "{json}");
}

#[test]
fn ssw1_text_accepts_channel_order_and_round_trips() {
    let text = b"shardtext 1
group 5 - le
channel 2 i24 1 0 1 9
channel 8 u16 1 0 1 9 be
data
row -8388608 65407
end
";
    let archive = pack(text, Limits::default());
    let mut reader = Archive::with_reader(Cursor::new(archive.clone()), Limits::default()).unwrap();
    let mut rendered = Cursor::new(Vec::new());
    report::unpack(&mut reader, &mut rendered).unwrap();
    let rendered = rendered.into_inner();
    assert!(rendered.starts_with(b"shardtext 1\n"));
    assert!(String::from_utf8_lossy(&rendered).contains("channel 8 u16 1 0 1 9 be\n"));
    let repacked = pack(&rendered, Limits::default());
    assert_eq!(repacked, archive);

    let detail = detail(&mut reader, 5, 0, 8);
    assert!(detail.contains("order=be kind=u16 raw=65407 value=6540.7"), "{detail}");
    assert!(detail.contains("bytes=ff7f"), "{detail}");
}
