//! `edom-bench`: see `--help` and the crate documentation.

use std::io::Write;
use std::process::ExitCode;

use edom_bench::cli::{self, Command, Format};
use edom_bench::{machine, report};

fn main() -> ExitCode {
    let options = match cli::parse(std::env::args().skip(1)) {
        Ok(Command::Run(options)) => options,
        Ok(Command::Help) => {
            print!("{}", cli::USAGE);
            return ExitCode::SUCCESS;
        }
        Err(why) => {
            eprintln!("edom-bench: {why}\n\n{}", cli::USAGE);
            return ExitCode::from(2);
        }
    };
    if machine::is_debug_build() {
        eprintln!(
            "edom-bench: WARNING: this is a debug build; its numbers are not valid measurements"
        );
    }

    let report = edom_bench::run(&options, &mut |line| eprintln!("edom-bench: {line}"));
    let mut text = match options.format {
        Format::Text => report.render_text(),
        Format::Markdown => report.render_markdown(),
        Format::Json => report.render_json(),
    };
    if !text.ends_with('\n') {
        text.push('\n');
    }
    // A closed pipe on stdout is not worth a panic.
    let _ = std::io::stdout().lock().write_all(text.as_bytes());

    if options.require_lisp && !report::lisp_requirement_met(&report.scenarios) {
        eprintln!("edom-bench: --require-lisp: the real Lisp runtime was not measured");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
