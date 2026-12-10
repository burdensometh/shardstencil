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

Every `slice` writes an SSW3 archive carrying a protected stencil section. A stencil records, for each retained word, the parent group, row and byte offset it came from, and re-slicing composes the chains so a word in any later product can be traced back through every intermediate archive to the original one. Empty structural ancestors carry only a marker and can never be assigned an origin. `locate` prints the normal current-file location first, then one `origin` line per hop and an `original` line giving the word's group, row and byte interval in the initial archive. Before an origin is reported, every stencil is reconciled against the current group's verified layout, row count and channel extents; a mismatch names the group and range and fails with a provenance error rather than claiming a false source. SSW1 and SSW2 archives have no stencil section, so their `locate` output is unchanged.

`profile` writes editable group and channel declarations. `reprofile` applies the sheet to an archive: `--mode measurement` requires every affected value to map exactly onto a word in the new profile with the same unit code. `--mode raw` keeps each raw word and changes how it is represented or interpreted. `convert` handles shared-scale SSW1 and per-channel-scale SSW2. Use `convert --scale N` to re-express calibration coefficients exactly when their new values fit.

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
