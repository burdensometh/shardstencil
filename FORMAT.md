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
| 32 | 4 | CRC-32 of channel descriptors and all encoded rows for the legacy body; for a `PG1!` group, the page-table CRC (which covers the descriptor CRC, table header and page records) |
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
| 28 | 4 | Page marker: zero for the legacy whole-group encoding, ASCII `PG1!` for a paged group |

The marker is the only difference in the group header between the two body organizations. A zero marker selects the rules below under "Legacy whole-group body"; every existing SSW1/SSW2 file keeps this encoding and is read exactly as before. An unknown nonzero marker is rejected as an unsupported group layout.

## Legacy whole-group body

After the channel table come all encoded rows contiguously. The group-header and directory CRC at offset 24/32 is the CRC-32 of the complete channel-descriptor table followed by every encoded row. A single mismatch rejects the whole group before row interpretation; the diagnostic identifies the payload start when the differing byte is unknown.

## Paged body (`PG1!`)

A paged group keeps the identical row byte stream — fixed-stride rows in descriptor order beginning immediately after the channel table, with no padding — but partitions that stream into contiguous **pages**. Pages are stored in file order at their declared extents; a page boundary is a byte boundary and may fall inside a row, so a sampled row can span two or more pages. Each page has its own CRC-32, giving every page an independent integrity basis.

The page table occupies the tail of the group interval, immediately after the `rows * stride` row bytes. The group length is exactly `32 + 32*channels + rows*stride + page_table_bytes`. The group-header/directory CRC field (offset 24/32) carries the page-table CRC described below, so the directory binding covers the attribution table.

### Page table header (40 bytes)

| Offset | Size | Field |
| ---: | ---: | --- |
| 0 | 4 | ASCII `PGT!` |
| 4 | 4 | Table version, currently 1 |
| 8 | 4 | Number of page records `P` |
| 12 | 4 | Record size, always 24 |
| 16 | 4 | Writer target page size in bytes (informational; record extents are authoritative) |
| 20 | 4 | Row stride, must equal the group stride |
| 24 | 4 | Row payload length, must equal `rows * stride` |
| 28 | 4 | CRC-32 of the channel-descriptor table |
| 32 | 4 | CRC-32 of header bytes 0..31 followed by all page records |
| 36 | 4 | Zero |

### Page record (24 bytes, `P` records)

| Offset | Size | Field |
| ---: | ---: | --- |
| 0 | 8 | Absolute file offset of the page data |
| 8 | 4 | Page data length in bytes (positive; the final page may be shorter) |
| 12 | 4 | CRC-32 of the page data |
| 16 | 4 | Page index, equal to the record position |
| 20 | 4 | Zero |

The records must tile the row payload exactly and in order: the first page starts at the row-payload start, each extent ends where the next begins, and the last page ends at the page-table offset. The table CRC must match and equal the group/directory CRC; the descriptor CRC must match the channel bytes. Failure of the table signature, table CRC, descriptor binding, or tiling means page attribution has no basis and the group's corresponding row range is rejected as a group-level integrity/layout fault.

### Row delivery rule

For a row, take the half-open byte interval of its **full stride** (all channels). The required pages are every record whose extent intersects that interval. A row is delivered only when every required page passes its independent CRC; projecting the export to one channel does not narrow the check — even a single selected channel requires confirmation of every page covering the complete row. Rows fully contained in confirmed pages are delivered with their original zero-based group row number, the true absolute physical offset of each word, and the exact calibrated value. Rows whose required page set includes an unconfirmable page form a rejected row range; readers report that half-open range (with the responsible page and offset) and continue with separately bounded ranges and groups where the command permits partial results (`export`, `stats`, `audit`). Strict operations (`unpack`, `convert`, `reprofile`, `slice`, `locate`) propagate the first such rejection.

`shardstencil pack --page-size N` writes a paged archive with target page size `N` bytes (positive; pages are the chunked row stream, so choose `N` smaller than a row stride to exercise crossing pages). Outputs of `slice`, `convert`, `reprofile` and `recover` are written as legacy whole-group archives.

CRC-32 uses the reflected IEEE polynomial with initial and final XOR of all ones. A body integrity diagnostic identifies the payload start when the differing byte is unknown. It cannot ascribe a checksum mismatch to a specific measurement.

## Channel descriptor (32 bytes)

The channel table begins immediately after the group header. The row stream begins immediately after the table (and the page table follows the row stream in a paged group). There is no alignment padding between descriptors, rows, pages, or measurement words.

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

Limits are applied before allocations based on disk declarations. Defaults are 1 GiB file, 32 MiB per group, 16,384 directory entries, 256 channels per group, 4,000,000 rows per group, depth 32 below root, 2 GiB total physical read work, 64 KiB read pages (the `--page-bytes` physical read chunk/buffer ceiling), and 32 KiB per source text line. CLI overrides tighten these ceilings. The persisted page size selected by `pack --page-size N` is a format/layout choice, not a read limit, and may be any positive byte count bounded by the group size limits.
