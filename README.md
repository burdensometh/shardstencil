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

`profile` writes editable group and channel declarations. `reprofile` applies the sheet to an archive: `--mode measurement` requires every affected value to map exactly onto a word in the new profile with the same unit code. `--mode raw` keeps each raw word and changes how it is represented or interpreted. `convert` handles shared-scale SSW1 and per-channel-scale SSW2 and SSW3. Use `convert --scale N` to re-express calibration coefficients exactly when their new values fit.

## Calibration integrity

SSW1 and SSW2 cannot independently prove a group's scale declarations. In SSW1 the group-wide decimal places sit in the group header outside any checksum, and in SSW2 a channel's places, gain and bias share the group span with the body CRC that protects them. A rewrite that shifts the decimal scale to another legal value and recomputes the body CRC then passes every structural check while the same raw words gain a different magnitude.

SSW3 keeps the SSW2 per-channel layout and adds an independent calibration seal per group. The seal is a domain-separated CRC-32 over every channel's identity and scale record, stored in the directory entry rather than the group span. The directory is itself covered by the file-header CRC, so the seal and the body CRC protect disjoint regions. When a group's declared scale no longer matches its seal — even if the new value is legal and the body CRC was refreshed — audit and export name the affected group in a `calibration` fault and isolate it from the result, while healthy independent groups are processed normally. Pack with `--version 3`, or upgrade an existing archive with `convert --version 3`, to obtain sealed groups. Legacy SSW1/SSW2 files remain readable under their original rules; audit marks their groups `calibration=unsealed` and emits a notice that group-level calibration lacks this protection.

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
