//! Thin binary entry point for ju.

use std::process::ExitCode;

fn main() -> ExitCode {
    match ju::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("ju startup error: {err}");
            ExitCode::FAILURE
        }
    }
}
