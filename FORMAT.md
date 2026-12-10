# ShardStencil archive format

The SSW1 and SSW2 signatures identify two scale dialects. All metadata integers use little endian. Each group's fixed-width measurement words use its declared byte order. A group's row stride is the sum of its channel widths in descriptor order. Signed words use two's complement. Unit codes are opaque unsigned identifiers that downstream readers can match, including code zero.

## File header (40 bytes)

| Offset | Size | Field |
| ---: | ---: | --- |
| 0 | 4 | ASCII SSW1 or SSW2 |
| 4 | 4 | Count of group directory entries |
| 8 | 8 | Absolute start of directory |
| 16 | 8 | Directory bytes, exactly 40 times count |
| 24 | 4 | CRC-32 of complete directory |
| 28 | 4 | Zero |
| 32 | 4 | CRC-32 of header bytes 0 through 31 |
| 36 | 4 | Zero |

## Directory entry (40 bytes)

Entries occupy the tail of the file. In directory order, group spans exactly cover bytes between the file header and directory. Each parent must appear before its children. IDs are positive and unique within an archive.

| Offset | Size | Field |
| ---: | ---: | --- |
| 0 | 4 | Group ID |
| 4 | 4 | Parent ID, zero for a root |
| 8 | 8 | Absolute group offset |
| 16 | 8 | Group byte length |
| 24 | 4 | Number of rows, can be zero |
| 28 | 2 | Number of channels |
| 30 | 1 | Byte order, 0 little or 1 big |
| 31 | 1 | Zero |
| 32 | 4 | CRC-32 of channel descriptors and all encoded rows |
| 36 | 4 | Zero |

## Group header (32 bytes)

| Offset | Size | Field |
| ---: | ---: | --- |
| 0 | 4 | ASCII GRP! |
| 4 | 4 | Group ID, as in directory |
| 8 | 4 | Parent ID, as in directory |
| 12 | 4 | Number of rows, as in directory |
| 16 | 2 | Number of channels, as in directory |
| 18 | 1 | Byte order, as in directory |
| 19 | 1 | Shared decimal places in SSW1, zero in SSW2 |
| 20 | 4 | Row stride in bytes |
| 24 | 4 | Body CRC, as in directory |
| 28 | 4 | Zero |

## Channel descriptor (32 bytes)

The channel table begins immediately after the group header. A row begins immediately after the table. There is no alignment padding between descriptors, rows, or measurement words. CRC-32 uses the reflected IEEE polynomial with initial and final XOR of all ones. A body integrity diagnostic identifies the payload start when the differing byte is unknown. It cannot ascribe a checksum mismatch to a specific measurement.

| Offset | Size | Field |
| ---: | ---: | --- |
| 0 | 4 | Positive channel ID, unique within the group |
| 4 | 1 | Word size of 1, 2, 3, 4, 6 or 8 bytes |
| 5 | 1 | Signedness, 0 unsigned or 1 signed |
| 6 | 1 | Decimal places in SSW2, zero in SSW1 |
| 7 | 1 | Zero |
| 8 | 8 | Signed, nonzero gain |
| 16 | 8 | Signed bias |
| 24 | 2 | Unit code |
| 26 | 6 | Zero |

Exact measurement is `(word × gain + bias) / 10^places`, with places from 0 through 18. With 64-bit raw words and signed 64-bit coefficients, the signed 128-bit numerator is exact. Measurement comparison uses normalized decimals and never passes through floating point.

## Text formats

```text
shardtext 2
group 30 - le
channel 2 i24 1 0 1 41
channel 8 u64 -13 21 3 50
data
row -8388608 18446744073709551615
end
```

A `group` line gives ID, parent ID or `-`, and word order. Each `channel` gives ID, word type, gain, bias, places and unit. All channels precede `data`, followed by zero or more `row` commands and an `end`. Each row supplies a decimal integer for every descriptor in sequence. Version 1 requires each channel in a group to declare the same places. Whitespace and full-line or trailing `#` comments are accepted. Text source order determines directory order.

A profile starts with `shardprofile 1`. Each following optional edit is `group ID ORDER` or `channel GROUP_ID CHANNEL_ID WORD_TYPE GAIN BIAS PLACES UNIT`. A profile may omit any group or channel. All names in a profile must resolve in the source file. Exact reprofile rejects an altered unit code or an inexact mapping to the target scale, including half-grid values.

## Boundary list format (`shardboundaries 1`)

A boundary list is a line-oriented sidecar saved from a readable archive with the `boundaries` command. It is the explicit recovery map used when the archive directory is unreadable; ordinary reads never consult it. Whitespace and `#` comments follow the same rules as text formats.

```text
shardboundaries 1
archive 2 667 4
group 30 - 40 176 4 3 le 2f8d0f2e 8317e714c640b00d
group 12 30 216 160 2 3 be 4a9c5e0b f185d17b514e9231
```

The first line is exactly `shardboundaries 1`. The optional `archive VERSION FILE_BYTES GROUP_COUNT` line records the SSW dialect (`1`/`2`), source size and entry count; the dialect may also be recovered from the intact file header. Each `group` line gives, in order:

| Field | Meaning |
| --- | --- |
| `ID` | Positive group id (must be unique in the list) |
| `PARENT` | Parent id, or `-` (also `0`) for a root |
| `START` | Absolute byte offset of the group header |
| `LENGTH` | Group byte length (`START..START+LENGTH`, half-open) |
| `ROWS` | Declared row count |
| `CHANNELS` | Declared channel count |
| `ORDER` | `le` or `be` word order |
| `CRC` | Body CRC-32 (8 hex digits), as in the directory entry and group header |
| `DIGEST` | Optional FNV-1a 64 digest (16 hex digits) of the complete `LENGTH`-byte extent |

Verification of a record is independent and all checks must pass for adoption: the interval is in file range and does not overlap another listed interval; the physical `GRP!` header decodes and agrees with every list field; the scale is valid for the dialect; the header geometry equals `LENGTH` and the stride matches the decoded channel widths; all channel descriptors decode with unique ids; the reflected CRC-32 over descriptors and rows equals both the embedded header CRC and the list CRC; and, when present, the FNV-1a digest of the physical extent equals the recorded digest. Any failed check rejects only that entry with a stable reason slug (`span-conflict-overlap`, `duplicate-group-id`, `span-out-of-file`, `header-field-mismatch`, `channel-table`, `body-crc`, `archive-binding-digest`, ...). Lists from archives with identical layout but different measurement bytes fail the CRC/digest binding for every value-bearing group.

## Limits

Limits are applied before allocations based on disk declarations. Defaults are 1 GiB file, 32 MiB per group, 16,384 directory entries, 256 channels per group, 4,000,000 rows per group, depth 32 below root, 2 GiB total physical read work, 64 KiB pages, and 32 KiB per source text line. CLI overrides tighten these ceilings. Boundary list group records are counted against the same `--groups` ceiling and list lines against `--line-bytes`.
