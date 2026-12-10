use shardstencil::archive::Archive;
use shardstencil::exchange::{self, Sample};
use shardstencil::model::{Calibration, Code, Limits, Scope, Selection, Version, Word};
use shardstencil::report::{self, ExportFormat};
use std::io::Cursor;

const ENTRY_SIZE: u64 = 40;
const GROUP_HEADER_SIZE: u64 = 32;

fn packed(version: Version) -> Vec<u8> {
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

fn directory_start(archive: &[u8]) -> u64 {
    u64::from_le_bytes(archive[8..16].try_into().unwrap())
}

fn entry_offset(archive: &[u8], group: u32) -> u64 {
    let count = u32::from_le_bytes(archive[4..8].try_into().unwrap());
    let start = directory_start(archive);
    for index in 0..count {
        let base = start + u64::from(index) * ENTRY_SIZE;
        let id = u32::from_le_bytes(
            archive[base as usize..base as usize + 4]
                .try_into()
                .unwrap(),
        );
        if id == group {
            return base;
        }
    }
    panic!("group {group} absent");
}

fn group_start(archive: &[u8], entry: u64) -> u64 {
    u64::from_le_bytes(
        archive[entry as usize + 8..entry as usize + 16]
            .try_into()
            .unwrap(),
    )
}

#[test]
fn ssw3_packs_with_a_calibration_seal_per_group() {
    let binary = packed(Version::V3);
    assert_eq!(&binary[..4], b"SSW3");
    let mut reader = Archive::with_reader(Cursor::new(&binary), Limits::default()).unwrap();
    assert!(reader.version().sealed());
    let summary =
        report::audit(&mut reader, Scope::All, &mut Vec::new(), false).unwrap();
    assert_eq!(summary.rejected.len(), 0);
    assert_eq!(summary.healthy, 4);
    // Every directory entry carries a nonzero seal in its reserved tail field.
    let count = u32::from_le_bytes(binary[4..8].try_into().unwrap());
    let start = directory_start(&binary);
    for index in 0..count {
        let base = start + u64::from(index) * ENTRY_SIZE;
        let seal = u32::from_le_bytes(
            binary[base as usize + 36..base as usize + 40]
                .try_into()
                .unwrap(),
        );
        assert_ne!(seal, 0, "group {index} must carry a calibration seal");
    }
}

#[test]
fn ssw3_round_trips_through_text_without_a_byte_change() {
    let original = packed(Version::V3);
    let mut source = Archive::with_reader(Cursor::new(&original), Limits::default()).unwrap();
    let mut text = Vec::new();
    report::unpack(&mut source, &mut text).unwrap();
    assert_eq!(&text[..12], b"shardtext 3\n");
    let mut repacked = Cursor::new(Vec::new());
    exchange::pack(
        Cursor::new(text),
        &mut repacked,
        Some(Version::V3),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(original, repacked.into_inner());
}

#[test]
fn ssw3_extreme_scale_and_extreme_words_are_lossless() {
    let text = b"shardtext 3\ngroup 7 - le\n\
        channel 1 i64 -9223372036854775808 -9223372036854775808 18 99\n\
        channel 2 u64 9223372036854775807 9223372036854775807 0 1\n\
        channel 3 u8 1 0 18 2\n\
        data\n\
        row -9223372036854775808 18446744073709551615 255\n\
        row 9223372036854775807 0 0\n\
        end\n";
    let mut binary = Cursor::new(Vec::new());
    exchange::pack(
        Cursor::new(&text[..]),
        &mut binary,
        Some(Version::V3),
        Limits::default(),
    )
    .unwrap();
    let original = binary.into_inner();

    // The extreme calibration still satisfies the 128-bit exact measurement domain.
    let scale = Calibration::new(i64::MIN, i64::MIN, 18).unwrap();
    let raw = Word::new(i128::from(u64::MAX)).unwrap();
    assert_eq!(scale.inverse_exact(scale.apply(raw)).unwrap(), raw);

    let mut source = Archive::with_reader(Cursor::new(&original), Limits::default()).unwrap();
    let mut text_out = Vec::new();
    report::unpack(&mut source, &mut text_out).unwrap();
    let mut repacked = Cursor::new(Vec::new());
    exchange::pack(
        Cursor::new(text_out),
        &mut repacked,
        Some(Version::V3),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(original, repacked.into_inner());
}

#[test]
fn seal_catches_a_legal_places_change_even_with_body_crc_refreshed() {
    let mut binary = packed(Version::V3);
    let entry = entry_offset(&binary, 12);
    let gstart = group_start(&binary, entry) as usize;

    // First channel's places byte; move to another legal value in range 0..=18.
    let places_at = gstart + GROUP_HEADER_SIZE as usize + 6;
    let old = binary[places_at];
    let new = (old + 7) % 19;
    assert_ne!(old, new);
    binary[places_at] = new;

    // Recompute the body CRC exactly as an attacker would, in header and directory.
    let length = u64::from_le_bytes(
        binary[entry as usize + 16..entry as usize + 24]
            .try_into()
            .unwrap(),
    );
    let body_start = gstart + GROUP_HEADER_SIZE as usize;
    let body_end = gstart + length as usize;
    let crc = crc32(&binary[body_start..body_end]);
    binary[gstart + 24..gstart + 28].copy_from_slice(&crc.to_le_bytes());
    binary[entry as usize + 32..entry as usize + 36].copy_from_slice(&crc.to_le_bytes());
    // Refresh directory CRC and file header CRC so structural validation passes.
    let count = u32::from_le_bytes(binary[4..8].try_into().unwrap());
    let dir_start = directory_start(&binary) as usize;
    let dir_crc = crc32(&binary[dir_start..dir_start + count as usize * ENTRY_SIZE as usize]);
    binary[24..28].copy_from_slice(&dir_crc.to_le_bytes());
    let header_crc = crc32(&binary[..32]);
    binary[32..36].copy_from_slice(&header_crc.to_le_bytes());

    let mut reader = Archive::with_reader(Cursor::new(&binary), Limits::default()).unwrap();
    let mut out = Vec::new();
    let audit = report::audit(&mut reader, Scope::All, &mut out, false).unwrap();
    assert_eq!(audit.rejected.len(), 1);
    let issue = &audit.rejected[0];
    assert_eq!(issue.fault.code, Code::Calibration);
    assert_eq!(issue.group, 12);
    assert_eq!(audit.healthy, 3);

    // The tampered group is isolated on export; independent groups still emit.
    let mut reader = Archive::with_reader(Cursor::new(&binary), Limits::default()).unwrap();
    let mut rows = Vec::new();
    let export = report::export(
        &mut reader,
        &Selection::default(),
        &mut rows,
        ExportFormat::JsonLines,
        None,
    )
    .unwrap();
    assert_eq!(export.rejected.len(), 1);
    assert_eq!(export.rejected[0].fault.code, Code::Calibration);
    let text = String::from_utf8(rows).unwrap();
    assert!(!text.contains("\"group\":12"));
    assert!(text.contains("\"group\":77"));
    assert!(text.contains("\"group\":30"));
}

#[test]
fn seal_covers_gain_and_bias_not_only_places() {
    let mut binary = packed(Version::V3);
    let entry = entry_offset(&binary, 77);
    let gstart = group_start(&binary, entry) as usize;
    // Channel 3 of group 77 is identity (gain=1 at descriptor offset 8). Flip
    // the gain to another legal nonzero value without touching any row word.
    let gain_at = gstart + GROUP_HEADER_SIZE as usize + 8;
    binary[gain_at] = 2;

    let length = u64::from_le_bytes(
        binary[entry as usize + 16..entry as usize + 24]
            .try_into()
            .unwrap(),
    );
    let body_start = gstart + GROUP_HEADER_SIZE as usize;
    let crc = crc32(&binary[body_start..gstart + length as usize]);
    binary[gstart + 24..gstart + 28].copy_from_slice(&crc.to_le_bytes());
    binary[entry as usize + 32..entry as usize + 36].copy_from_slice(&crc.to_le_bytes());
    let count = u32::from_le_bytes(binary[4..8].try_into().unwrap());
    let dir_start = directory_start(&binary) as usize;
    let dir_crc = crc32(&binary[dir_start..dir_start + count as usize * ENTRY_SIZE as usize]);
    binary[24..28].copy_from_slice(&dir_crc.to_le_bytes());
    let header_crc = crc32(&binary[..32]);
    binary[32..36].copy_from_slice(&header_crc.to_le_bytes());

    let mut reader = Archive::with_reader(Cursor::new(&binary), Limits::default()).unwrap();
    let fault = match reader.group(77) {
        Ok(_) => panic!("seal mismatch must reject group 77"),
        Err(fault) => fault,
    };
    assert_eq!(fault.code, Code::Calibration);
    assert_eq!(fault.group, Some(77));
}

#[test]
fn legacy_dialects_remain_readable_and_report_unsealed_calibration() {
    for version in [Version::V1, Version::V2] {
        let binary = packed(version);
        let mut reader = Archive::with_reader(Cursor::new(&binary), Limits::default()).unwrap();
        assert!(!reader.version().sealed());
        let mut out = Vec::new();
        let audit = report::audit(&mut reader, Scope::All, &mut out, false).unwrap();
        assert_eq!(audit.rejected.len(), 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("calibration=unsealed"));
        assert!(text.contains("lack an independent calibration seal"));

        // Legacy directory entries keep their reserved seal field at zero.
        let count = u32::from_le_bytes(binary[4..8].try_into().unwrap());
        let start = directory_start(&binary);
        for index in 0..count {
            let base = (start + u64::from(index) * ENTRY_SIZE) as usize;
            assert_eq!(&binary[base + 36..base + 40], &[0, 0, 0, 0]);
        }
    }
}

#[test]
fn legacy_shared_places_scramble_is_invisible_to_old_checks() {
    // Documents the historical gap: SSW1 group-header byte 19 (shared places)
    // is covered by no CRC, so a legal change passes every structural check.
    let mut binary = packed(Version::V1);
    let entry = entry_offset(&binary, 12);
    let gstart = group_start(&binary, entry) as usize;
    let old = binary[gstart + 19];
    binary[gstart + 19] = (old + 5) % 19;
    let count = u32::from_le_bytes(binary[4..8].try_into().unwrap());
    let dir_start = directory_start(&binary) as usize;
    let dir_crc = crc32(&binary[dir_start..dir_start + count as usize * ENTRY_SIZE as usize]);
    binary[24..28].copy_from_slice(&dir_crc.to_le_bytes());
    let header_crc = crc32(&binary[..32]);
    binary[32..36].copy_from_slice(&header_crc.to_le_bytes());

    let mut reader = Archive::with_reader(Cursor::new(&binary), Limits::default()).unwrap();
    let audit = report::audit(&mut reader, Scope::All, &mut Vec::new(), false).unwrap();
    assert_eq!(audit.rejected.len(), 0, "legacy dialect cannot seal this field");
    assert_eq!(audit.healthy, 4);
}

#[test]
fn converted_legacy_archive_gains_seal_protection() {
    let legacy = packed(Version::V2);
    let mut old = Archive::with_reader(Cursor::new(legacy), Limits::default()).unwrap();
    let mut bytes = Cursor::new(Vec::new());
    report::transcode(
        &mut old,
        &mut bytes,
        Version::V3,
        Limits::default(),
        None,
    )
    .unwrap();
    let upgraded = bytes.into_inner();
    assert_eq!(&upgraded[..4], b"SSW3");
    let mut reader = Archive::with_reader(Cursor::new(&upgraded), Limits::default()).unwrap();
    let audit = report::audit(&mut reader, Scope::All, &mut Vec::new(), false).unwrap();
    assert_eq!(audit.rejected.len(), 0);
    assert_eq!(audit.healthy, 4);
}

fn crc32(bytes: &[u8]) -> u32 {
    // Mirrors the reflected IEEE CRC-32 used by the wire format.
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 0 {
                crc >> 1
            } else {
                (crc >> 1) ^ 0xedb8_8320
            };
        }
    }
    !crc
}
