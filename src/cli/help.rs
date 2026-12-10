use crate::model::Result;
use std::io::Write;

const COMMANDS: &[(&str, &str, &str)] = &[
    (
        "pack",
        "SOURCE ARCHIVE [--version 1|2]",
        "Import a shardtext file; use - to read text from stdin.",
    ),
    (
        "unpack",
        "ARCHIVE [TEXT]",
        "Export complete archival text. A rejected group terminates this operation.",
    ),
    (
        "sample",
        "[TEXT] [--version 1|2] [--extra-rows N]",
        "Write deterministic demonstration measurements.",
    ),
    (
        "audit",
        "ARCHIVE [--group ID | --tree ID] [--layout] [--format text|jsonl] [--boundaries LIST]",
        "List trusted group ranges and persistent group failures. With --boundaries, verify a saved group boundary list against a directory-damaged archive.",
    ),
    (
        "export",
        "ARCHIVE [OUTPUT] [selection] [--format csv|jsonl] [--display N] [--boundaries LIST]",
        "Write one record per measurement, preserving raw value and original physical offset. With --boundaries the groups come from the list verification.",
    ),
    (
        "stats",
        "ARCHIVE [selection]",
        "Show exact channel extrema and source positions in the selected rows.",
    ),
    (
        "locate",
        "ARCHIVE --group ID --row N --channel ID [--detail] [--boundaries LIST]",
        "Resolve the physical half-open interval of a measurement word.",
    ),
    (
        "compare",
        "LEFT RIGHT [--group ID | --tree ID] [--mode measurement|representation] [--report-limit N]",
        "Compare complete destinations by group and channel id.",
    ),
    (
        "recover",
        "ARCHIVE RESULT [--boundaries LIST]",
        "Build a new archive with the complete independent branches that can be retained. With --boundaries, salvage groups confirmed by the list when the directory is unreadable.",
    ),
    (
        "boundaries",
        "ARCHIVE [LIST]",
        "Save the shardboundaries 1 group boundary list (spans, fields and content digests) from a readable archive.",
    ),
    (
        "verify-boundaries",
        "ARCHIVE --boundaries LIST [--format text|jsonl] [--layout] [--report FILE] [--export FILE] [--export-format csv|jsonl] [--recover RESULT] [selection]",
        "Explicitly verify a boundary list against the physical bytes; keep only independently confirmable groups and report original word positions and adoption basis.",
    ),
    (
        "convert",
        "ARCHIVE RESULT --version 1|2 [--scale N]",
        "Re-encode a complete archive, optionally at an equivalent decimal scale.",
    ),
    (
        "profile",
        "ARCHIVE [PROFILE] [--group ID | --tree ID]",
        "Write editable group and channel profiles.",
    ),
    (
        "reprofile",
        "ARCHIVE PROFILE RESULT [--mode measurement|raw]",
        "Apply a profile while preserving exact measurements or raw words.",
    ),
    (
        "slice",
        "ARCHIVE RESULT [selection] [--mode ancestry|standalone]",
        "Build an archive of selected rows and channels.",
    ),
];

/// Alternate spellings accepted on the command line; each maps to a canonical
/// command whose help text is printed.
const ALIASES: &[(&str, &str)] = &[
    ("boundary-list", "boundaries"),
    ("manifest", "boundaries"),
    ("verify_boundaries", "verify-boundaries"),
    ("boundary-verify", "verify-boundaries"),
    ("verify-boundary", "verify-boundaries"),
    ("repair", "verify-boundaries"),
    ("salvage", "verify-boundaries"),
];

pub(super) fn canonical(command: &str) -> &str {
    ALIASES
        .iter()
        .find(|(alias, _)| *alias == command)
        .map_or(command, |(_, canonical)| *canonical)
}

pub(super) fn known(command: &str) -> bool {
    let command = canonical(command);
    COMMANDS.iter().any(|(name, _, _)| *name == command)
}

pub(super) fn print(mut output: impl Write, topic: Option<&str>) -> Result<()> {
    if topic.is_none() {
        writeln!(output, "Usage: shardstencil COMMAND [OPTIONS]")?;
        writeln!(output, "Commands:")?;
    }
    let topic = topic.map(canonical);
    for &(name, arguments, description) in COMMANDS {
        if topic.is_none_or(|command| command == name) {
            writeln!(output, "  {name} {arguments}")?;
            writeln!(output, "    {description}")?;
        }
    }
    if matches!(topic, None | Some("export" | "stats" | "slice" | "verify-boundaries")) {
        writeln!(
            output,
            "Selection: [--group ID | --tree ID] [--rows START:STOP] [--channels ID,ID] [--require-channels]"
        )?;
        writeln!(
            output,
            "Rows are zero-based; stop is exclusive. Omitted endpoints are open."
        )?;
    }
    if matches!(topic, None | Some("export" | "stats")) {
        writeln!(
            output,
            "Measurement filter: [--min DECIMAL] [--max DECIMAL] [--unit CODE]"
        )?;
        writeln!(output, "The minimum is inclusive and the maximum is exclusive. Filtering uses exact values before display rounding.")?;
    }
    if topic == Some("slice") {
        writeln!(
            output,
            "Ancestry retains required parents as empty groups; standalone removes absent parents."
        )?;
    }
    if matches!(topic, None | Some("verify-boundaries" | "audit" | "export" | "recover" | "locate")) {
        writeln!(
            output,
            "Boundary lists: pass --boundaries LIST to use a saved shardboundaries 1 list explicitly."
        )?;
        writeln!(
            output,
            "The list is bound to its source archive by per-group CRC-32 and full-span FNV-1a digests; overlapping or unsupported entries are rejected and only independently confirmed groups are delivered."
        )?;
        if topic == Some("verify-boundaries") {
            writeln!(
                output,
                "Use --export FILE for position-preserving word records (JSONL includes the adoption basis) and --recover FILE for a repacked standard archive."
            )?;
        }
    }
    writeln!(
        output,
        "Read limits: --file-bytes N --group-bytes N --groups N --max-channels N --max-rows N"
    )?;
    writeln!(
        output,
        "             --depth N --work-bytes N --page-bytes N --line-bytes N --meter"
    )?;
    Ok(())
}
