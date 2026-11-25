mod args;
mod commands;
mod help;
mod output;

use crate::model::Fault;
use std::ffi::OsString;
use std::io::{self, Write};

pub fn run(input: impl IntoIterator<Item = OsString>) -> u8 {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    match execute(input, &mut stdout, &mut stderr) {
        Ok(code) => code,
        Err(fault) => {
            let _ = writeln!(stderr, "{fault}");
            commands::exit_for(&fault)
        }
    }
}

fn execute(
    input: impl IntoIterator<Item = OsString>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> Result<u8, Fault> {
    let request = args::Request::parse(input)?;
    let code = commands::dispatch(request, stdout, stderr)?;
    stdout.flush()?;
    stderr.flush()?;
    Ok(code)
}
