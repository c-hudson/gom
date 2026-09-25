//! `gom-doom`: one player's copy of a game of Doom, driven over a pipe.
//!
//! All of it is in C — see `c/gom.c` for what it says and hears. This only
//! hands the C its arguments, because Cargo builds Rust programs.

use std::ffi::{CString, c_char, c_int};

unsafe extern "C" {
    fn gom_doom_main(argc: c_int, argv: *mut *mut c_char) -> c_int;
}

fn main() {
    let args: Vec<CString> = std::env::args()
        .map(|a| CString::new(a).expect("an argument with a NUL in it"))
        .collect();
    let mut argv: Vec<*mut c_char> = args.iter().map(|a| a.as_ptr() as *mut c_char).collect();
    argv.push(std::ptr::null_mut());
    // The C keeps pointers into `args` for as long as it runs, which is until
    // the process ends: `args` lives until then too.
    let code = unsafe { gom_doom_main(args.len() as c_int, argv.as_mut_ptr()) };
    std::process::exit(code);
}
