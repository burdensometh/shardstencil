# ShardStencil archive format

The SSW1 and SSW2 signatures identify two scale dialects. All metadata integers use little endian. Each group declares a default byte order, and each channel may inherit that order or pin its own little- or big-endian order (see the channel descriptor order byte). A group's row stride is the sum of its channel widths in descriptor order. Signed words use two's complement. Unit codes are opaque unsigned identifiers that downstream readers can match, including code zero.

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
| 7 | 1 | Channel byte order: 0 inherit the group order, 1 little endian, 2 big endian |
| 8 | 8 | Signed, nonzero gain |
| 16 | 8 | Signed bias |
| 24 | 2 | Unit code |
| 26 | 6 | Zero |

Descriptor byte 7 is the per-channel order selector. Code 0 is the reserved zero byte present in every archive produced before per-channel orders existed, so old archives keep their original interpretation: every channel uses the group byte order. Codes 1 and 2 pin the channel to little or big endian regardless of the group order, which lets one group mix channels from acquisition boards with different word orders. Readers resolve the effective order per channel when encoding and decoding words; widths of one byte are unaffected. Any other value is an illegal channel byte order. Its fault is located at that descriptor byte (descriptor start plus 7) and rejects only the group that owns the descriptor; audit and table export report the rejected group and continue with independently bounded neighbor groups, while strict operations such as unpack stop on the first rejected group.

Exact measurement is `(word × gain + bias) / 10^places`, with places from 0 through 18. With 64-bit raw words and signed 64-bit coefficients, the signed 128-bit numerator is exact. Measurement comparison uses normalized decimals and never passes through floating point.

## Text formats

```text
shardtext 2
group 30 - le
channel 2 i24 1 0 1 41 inherit
channel 9 i24 1 0 1 42 be
channel 8 u64 -13 21 3 50 le
data
row -8388608 -8388608 18446744073709551615
end
```

A `group` line gives ID, parent ID or `-`, and word order (`le` or `be`). Each `channel` gives ID, word type, gain, bias, places and unit, followed by one optional order selector: `inherit` (the default when the token is omitted, equivalent to the group order), `le` (explicit little endian) or `be` (explicit big endian). The same optional trailing token is accepted on profile `channel` edits; the writers always emit the canonical `inherit`, `le` or `be` token so unpack/pack and profile/reprofile round trips reproduce the descriptor bytes exactly. The parser also accepts the unambiguous aliases `auto`, `default`, `same`, `-`, `little`, `big`, `little-endian`/`little_endian` and `big-endian`/`big_endian`.

All channels precede `data`, followed by zero or more `row` commands and an `end`. Each row supplies a decimal integer for every descriptor in sequence. Version 1 requires each channel in a group to declare the same places. Whitespace and full-line or trailing `#` comments are accepted. Text source order determines directory order.

A profile starts with `shardprofile 1`. Each following optional edit is `group ID ORDER` or `channel GROUP_ID CHANNEL_ID WORD_TYPE GAIN BIAS PLACES UNIT [ORDER]`, where `[ORDER]` is the same optional channel selector as in shardtext. A profile may omit any group or channel. All names in a profile must resolve in the source file. Exact reprofile rejects an altered unit code or an inexact mapping to the target scale, including half-grid values.

Limits are applied before allocations based on disk declarations. Defaults are 1 GiB file, 32 MiB per group, 16,384 directory entries, 256 channels per group, 4,000,000 rows per group, depth 32 below root, 2 GiB total physical read work, 64 KiB pages, and 32 KiB per source text line. CLI overrides tighten these ceilings.
