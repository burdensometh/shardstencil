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
        "ARCHIVE [--group ID | --tree ID] [--layout] [--format text|jsonl]",
        "List trusted group ranges and persistent group failures.",
    ),
    (
        "export",
        "ARCHIVE [OUTPUT] [selection] [--format csv|jsonl] [--display N]",
        "Write one record per measurement, preserving raw value and offset.",
    ),
    (
        "stats",
        "ARCHIVE [selection]",
        "Show exact channel extrema and source positions in the selected rows.",
    ),
    (
        "locate",
        "ARCHIVE --group ID --row N --channel ID [--detail]",
        "Resolve the physical half-open interval of a measurement word.",
    ),
    (
        "compare",
        "LEFT RIGHT [--group ID | --tree ID] [--mode measurement|representation] [--report-limit N]",
        "Compare complete destinations by group and channel id.",
    ),
    (
        "recover",
        "ARCHIVE RESULT",
        "Build a new archive with the complete independent branches that can be retained.",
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

pub(super) fn known(command: &str) -> bool {
    COMMANDS.iter().any(|(name, _, _)| *name == command)
}

pub(super) fn print(mut output: impl Write, topic: Option<&str>) -> Result<()> {
    if topic.is_none() {
        writeln!(output, "Usage: shardstencil COMMAND [OPTIONS]")?;
        writeln!(output, "Commands:")?;
    }
    for &(name, arguments, description) in COMMANDS {
        if topic.is_none_or(|command| command == name) {
            writeln!(output, "  {name} {arguments}")?;
            writeln!(output, "    {description}")?;
        }
    }
    if matches!(topic, None | Some("export" | "stats" | "slice")) {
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
        writeln!(output, "A declared reserved code is a failed measurement: numeric bounds exclude it and statistics report it as invalid.")?;
    }
    if topic == Some("slice") {
        writeln!(
            output,
            "Ancestry retains required parents as empty groups; standalone removes absent parents."
        )?;
    }
    if matches!(topic, None | Some("profile" | "reprofile")) {
        writeln!(
            output,
            "Channel syntax: GROUP CHANNEL WORD_TYPE GAIN BIAS PLACES UNIT [RESERVED]"
        )?;
        writeln!(
            output,
            "An omitted RESERVED inherits the source declaration; - clears it. Measurement reprofile maps failures to the target code and rejects a real measurement that would encode to it."
        )?;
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
