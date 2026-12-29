//! `ajian-broker.exe`: opens one external drive for reading, for the app
//! that lies next to it, and ends. See the library for how and why.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::exit;

use ajian_broker::Refusal;

fn main() {
    let code = run().unwrap_or_else(Refusal::exit_code);
    exit(code.cast_signed());
}

#[cfg(windows)]
fn run() -> Result<u32, Refusal> {
    use ajian_broker::{APP, Request, windows};

    let words: Option<Vec<String>> = std::env::args_os()
        .skip(1)
        .map(|word| word.into_string().ok())
        .collect();
    let words = words.ok_or(Refusal::BadRequest)?;
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let request = Request::parse(&words).ok_or(Refusal::BadRequest)?;
    let app = windows::this_image()
        .map_err(|_| Refusal::NotTheApp)?
        .with_file_name(APP);
    windows::hand_over(&request, &app)
}

/// There is nothing to do elsewhere: macOS has `authopen`, and Linux will
/// have udisks.
#[cfg(not(windows))]
fn run() -> Result<u32, Refusal> {
    Err(Refusal::BadRequest)
}
