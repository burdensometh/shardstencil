# ShardStencil archive format

The SSW1, SSW2 and SSW3 signatures identify three dialects. All metadata integers use little endian. Each group's fixed-width measurement words use its declared byte order. A group's row stride is the sum of its channel widths in descriptor order. Signed words use two's complement. Unit codes are opaque unsigned identifiers that downstream readers can match, including code zero.

SSW3 is the provenance dialect. Its group and channel encoding is identical to SSW2; it only adds a protected **stencil section** after the directory that records where every sliced word came from. The section begins at the first byte after the directory (`directory_start + directory_length`), so its position needs no header field and the 40-byte file header stays byte-compatible with SSW2.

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
| 6 | 1 | Decimal places in SSW2/SSW3, zero in SSW1 |
| 7 | 1 | Zero |
| 8 | 8 | Signed, nonzero gain |
| 16 | 8 | Signed bias |
| 24 | 2 | Unit code |
| 26 | 6 | Zero |

Exact measurement is `(word × gain + bias) / 10^places`, with places from 0 through 18. With 64-bit raw words and signed 64-bit coefficients, the signed 128-bit numerator is exact. Measurement comparison uses normalized decimals and never passes through floating point.

## Stencil section (SSW3 only)

A stencil records how one group of a sliced archive maps back to the archive it was cut from, and the chain of parent hops reaching the original archive. The section starts immediately after the directory and runs to the end of the file. It begins with a 24-byte header:

| Offset | Size | Field |
| ---: | ---: | --- |
| 0 | 4 | ASCII STN1 |
| 4 | 4 | Number of stencil blocks |
| 8 | 8 | Block-region byte length |
| 16 | 4 | CRC-32 of every block and every directory entry |
| 20 | 4 | Zero |

The block region holds one variable-length block per group, followed by a 40-byte fixed directory entry per block. A block starts with a 24-byte header giving the group id, a structural flag, the hop count, output row count, channel count and total block length. Its body is, in order:

1. One 24-byte hop per parent archive: absolute first-row offset (u64), parent row stride (u32), parent group id (u32), and four zero bytes. Hop 0 is the direct parent; later hops reach older archives.
2. One length-prefixed row table per hop. Each table is a u32 entry count followed by that many u32 row indices; `table[output_row]` is the row inside that hop's archive.
3. One variable-length channel map per retained channel: channel id (u32), width (u8), hop-offset count (u16), one zero byte, then one u32 in-row channel offset per hop.

A **structural block** sets its flag and stores no hops, row tables or channels. Because an ancestry group has no measurement words, it can never be assigned an origin: a lookup on it fails rather than inventing a source. The section CRC guards every block and directory entry, and origin resolution additionally reconciles each record against the current group's CRC-verified layout, row count and channel extents before reporting any location. A mismatch names the group and range and is rejected as a provenance fault instead of claiming a source.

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

Limits are applied before allocations based on disk declarations. Defaults are 1 GiB file, 32 MiB per group, 16,384 directory entries, 256 channels per group, 4,000,000 rows per group, depth 32 below root, 2 GiB total physical read work, 64 KiB pages, and 32 KiB per source text line. CLI overrides tighten these ceilings.
