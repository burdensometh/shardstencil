# ShardStencil

ShardStencil converts synthetic instrument measurements between text, fixed-word binary archives, and tabular output. Each group has a byte order, its own channel layout, and an optional parent group. The archive retains original integer words and the exact scale used to interpret them. The CLI reports the physical file location of each exported word.

## Build and try it

```sh
cargo test --locked --offline --all-targets
cargo build --locked --offline --bin shardstencil
sh scripts/smoke.sh target/debug/shardstencil
```

The crate uses Rust 1.85 or later and the standard library. Run `shardstencil help COMMAND` for command options.

```sh
shardstencil sample demo.txt
shardstencil pack demo.txt demo.ssw
shardstencil audit demo.ssw --layout --meter
shardstencil export demo.ssw --tree 30 --rows 0:2 --channels 2,8 --format jsonl
shardstencil locate demo.ssw --group 12 --row 0 --channel 8
shardstencil stats demo.ssw --group 30
shardstencil unpack demo.ssw copy.txt
shardstencil pack copy.txt copy.ssw
shardstencil compare demo.ssw copy.ssw --mode representation
```

`slice` copies selected rows and channels to a new archive. Its default mode represents required ancestors as empty groups. Use `--mode standalone` to omit unselected ancestors and detach the new roots. The operation renumbers rows from zero within the new file. Run `export` to retain source row numbers and offsets.

`profile` writes editable group and channel declarations. `reprofile` applies the sheet to an archive: `--mode measurement` requires every affected value to map exactly onto a word in the new profile with the same unit code. `--mode raw` keeps each raw word and changes how it is represented or interpreted. `convert` handles shared-scale SSW1 and per-channel-scale SSW2. Use `convert --scale N` to re-express calibration coefficients exactly when their new values fit.

## Boundary lists and directory-damaged recovery

When an archive's tail directory cannot be read, a `shardboundaries 1` group boundary list saved separately from the same archive can be used **explicitly** as the recovery map. Save one from a readable archive with:

```sh
shardstencil boundaries good.ssw boundaries.txt
```

Each `group` record carries the group id, parent, absolute span (`start length`), row/channel counts, byte order, the native body CRC-32 and an FNV-1a 64 digest of the complete physical extent. The list is a claim, not trust: `verify-boundaries` re-checks every record against the bytes at its declared position — `GRP!` header and field agreement, scale rules, channel table and stride, the CRC-32 over descriptors and rows, and the span digest.

```sh
# Verify every listed group; rich JSONL decision report on stdout.
shardstencil verify-boundaries damaged.ssw --boundaries boundaries.txt --format jsonl \
    --layout --report verify.jsonl --export words.jsonl --export-format jsonl \
    --recover salvaged.ssw
```

The same `--boundaries LIST` option is accepted by `audit`, `export`, `recover` and `locate`; without it every command follows the original trusted-directory rules unchanged. `verify-boundaries` is also available under the aliases `repair`, `salvage`, `boundary-verify` and `verify_boundaries`; `boundaries` has the aliases `boundary-list` and `manifest`.

Safety and retention rules:

- **Archive binding.** The per-group CRC-32 and full-span FNV digests are value-sensitive. A list from archive A is never accepted against archive B that shares the layout but holds different measurements: every measurement-bearing entry fails its binding check. A zero-row group whose bytes happen to be identical is still only adopted after its own independent checks pass.
- **Span conflicts.** Duplicate group ids, out-of-file or overflowing spans, and overlapping intervals reject every entry involved. A declared span that disagrees with the geometry encoded in its group header is rejected as well.
- **Insufficient basis.** A bad signature, mismatched header fields, invalid channel table, failed body CRC or digest mismatch rejects that entry alone; all other independently confirmable groups are retained. Malformed list lines are reported as list issues and never name a confirmed group.
- **Delivery preserves physical positions and basis.** Boundary `export` records keep the original absolute `offset` (and JSONL adds `end`); boundary JSONL word records and every report event carry the adopted `basis` (list line, span, both CRCs, observed/recorded digest, binding verdict and the check list). `locate --boundaries --detail` reports the raw bytes and calibration at the original position.
- **Recovery output.** `--recover`/`recover --boundaries` write a standard SSW archive from the confirmed raw words in list order. A confirmed child whose parent was not confirmed is written as a detached root (a notice is emitted) rather than dropped. When every listed group confirms, the repacked archive is byte-identical to the source archive.
- Exit `0` means every listed record and line is cleanly confirmed; any rejected entry or list issue publishes the report/result and exits `3`, matching the existing partial-result convention.

`scripts/boundary_demo.sh target/debug/shardstencil` runs the full scenario (healthy archive, damaged directory, cross-use twin, overlapping list) and checks the key outcomes.

## Input and failure behavior

Select groups by exact ID or by an entire subtree. A row interval is zero-based and half-open within each selected group. The default numeric display is exact. Requested fewer decimal places use nearest-even rounding for both signs. JSONL stores raw words and values as strings so a consumer can retain their precision. Use `--min`, `--max` and `--unit` to filter exact measurements before rendering. The lower bound is inclusive and the upper bound is exclusive. Use `--require-channels` to diagnose groups missing any selected channel. Compare can restrict the comparison to one group or to each archive’s view of a subtree. `locate --detail` includes the physical bytes and calibration calculation. `audit --format jsonl` writes group, channel and summary events.

The directory validates spans and hierarchy before group interpretation starts. Each selected group must pass header, layout and body checks before export. Audit and table export can report a bad group and continue into a separately bounded group. Strict operations such as `unpack`, `convert` and `reprofile` stop on the first rejected group. `recover` writes healthy branches, omitting descendants whose parent was omitted. File inputs must stay unchanged for the duration of a command.

| Exit | Meaning |
| --- | --- |
| 0 | Complete result |
| 2 | Invalid arguments or unavailable group, row or channel |
| 3 | Input, limit, integrity or publication failure, including partial audit, export or recovery |
| 4 | Verified comparison found differences |

Binary and named text destinations use temporary files in the destination directory and require a new path on a filesystem that supports hard links. The CLI syncs the new file before publishing. If a command can complete with a subset such as `export` or `recover`, exit 3 accompanies its published result. A fatal input error during a stdout stream can leave earlier output in the stream.

The read meter reports bytes returned by the underlying reader, successful read calls, actual seeks, verified groups, decoded rows and decoded words. Header and directory reads are included. Read caps limit each physical read request, and a separate total work limit counts repeated reads. The format and parser ceilings are documented in [FORMAT.md](FORMAT.md).
