//! What a PDF says about itself, with an arbitrary Info dictionary in it.
//!
//! The input is the body of the object that the trailer names, so that its
//! strings and dates are reached on every run. Reading it may not panic, and
//! what comes out must be in the ranges it promises.

#![no_main]

use ajian_io::MemSource;
use libfuzzer_sys::fuzz_target;

mod promises;

fuzz_target!(|info: &[u8]| {
    let file = [
        &b"%PDF-1.4\n2 0 obj\n"[..],
        info,
        b"\nendobj\ntrailer\n<< /Info 2 0 R >>\nstartxref\n9\n%%EOF\n",
    ]
    .concat();
    let size = file.len() as u64;
    let meta = promises::format("pdf").metadata(&MemSource::new(file), 0, size);
    promises::check(&meta);
});
