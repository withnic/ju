//! Thin binary entry point for ju.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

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
