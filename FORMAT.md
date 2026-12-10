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
| 28 | 1 | Reserved-code layout flag: 0 base descriptor table, 1 extended |
| 29 | 3 | Zero |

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

### Reserved failure codes

Instruments may report a failed measurement as an ordinary raw word still inside
the channel's word width. A channel may therefore declare one reserved code. The
group header's byte 28 is a layout flag: zero preserves the base 32-byte
descriptor above and is what every legacy archive contains; one appends
`CHANNEL_RESERVED_SIZE` (9) bytes to every descriptor in that group, so the table
size is `channels × 41`. The appended bytes are:

| Offset | Size | Field |
| ---: | ---: | --- |
| 32 | 1 | Presence, 0 for none or 1 for a declared code; other values are invalid |
| 33 | 8 | The code's raw bit pattern, little endian; zero when absent |

The stored pattern is masked to the channel's width and sign-extended on read,
so the reserved code always lies within the word domain. A group with no
declared codes keeps the base layout, meaning older readers and writers remain
byte-compatible. An archive that never declares a code can represent every raw
word as a real measurement. A declared code is never a measurement: value
filtering, statistics and comparison treat it as a failure and keep it distinct
from an actual zero measurement.

Exact measurement is `(word × gain + bias) / 10^places`, with places from 0 through 18. With 64-bit raw words and signed 64-bit coefficients, the signed 128-bit numerator is exact. Measurement comparison uses normalized decimals and never passes through floating point.

## Text formats

```text
shardtext 2
group 30 - le
channel 2 i24 1 0 1 41
channel 8 u64 -13 21 3 50 42
data
row -8388608 18446744073709551615
end
```

A `group` line gives ID, parent ID or `-`, and word order. Each `channel` gives ID, word type, gain, bias, places and unit. An optional seventh token declares a reserved failure code and must fit the channel's word width; `-` or an omitted token means the channel has no failure code. All channels precede `data`, followed by zero or more `row` commands and an `end`. Each row supplies a decimal integer for every descriptor in sequence. Version 1 requires each channel in a group to declare the same places. Whitespace and full-line or trailing `#` comments are accepted. Text source order determines directory order.

A profile starts with `shardprofile 1`. Each following optional edit is `group ID ORDER` or `channel GROUP_ID CHANNEL_ID WORD_TYPE GAIN BIAS PLACES UNIT [RESERVED]`. A profile may omit any group or channel. All names in a profile must resolve in the source file. A channel edit that omits the reserved token inherits the source declaration; an explicit `-` clears it and an integer replaces it. Exact reprofile rejects an altered unit code or an inexact mapping to the target scale, including half-grid values. In measurement mode a source failure word becomes the target reserved code; if the target declares none, or a real measurement would encode to the target code, the edit is rejected and the source channel and raw word are named.

Limits are applied before allocations based on disk declarations. Defaults are 1 GiB file, 32 MiB per group, 16,384 directory entries, 256 channels per group, 4,000,000 rows per group, depth 32 below root, 2 GiB total physical read work, 64 KiB pages, and 32 KiB per source text line. CLI overrides tighten these ceilings.
