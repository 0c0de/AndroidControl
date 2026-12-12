//! Android Control — view & control an Android device from the PC (scrcpy-style, original
//! implementation). See README.md / docs/ARCHITECTURE.md.

mod bench;
mod cli;
mod gpu;
mod pipeline;
mod server;
mod ui;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match cli::parse(&args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("ac: {e}\n{}", cli::usage());
            return ExitCode::from(2);
        }
    };
    if opts.help {
        println!("{}", cli::usage());
        return ExitCode::SUCCESS;
    }
    if opts.bench_seconds > 0 {
        return bench::run(&opts);
    }
    match ui::run(&opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ac: {e}");
            ExitCode::FAILURE
        }
    }
}
