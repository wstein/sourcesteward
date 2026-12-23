//! `print!`, `println!`, `eprint!` and `eprintln!` of this crate. They take the place of the std macros, which panic when
//! the reader of the output has gone (`stw … | head -1`). Here such a write does nothing: the command goes on, finishes
//! what it was doing and exits with the code of its own result. Every other write error stays a panic, as in std.
//! SIGPIPE stays ignored, so nothing ends in the middle of a write to the repository, and git sees no change.

use std::fmt::Arguments;
use std::io::{ErrorKind, Write};

pub(crate) fn write(mut out: impl Write, name: &str, text: Arguments<'_>) {
    match out.write_fmt(text) {
        Err(error) if error.kind() != ErrorKind::BrokenPipe => {
            panic!("failed printing to {name}: {error}")
        }
        _ => {}
    }
}

macro_rules! print {
    ($($arg:tt)*) => {
        $crate::print::write(::std::io::stdout(), "stdout", format_args!($($arg)*))
    };
}

macro_rules! println {
    () => {
        print!("\n")
    };
    ($($arg:tt)*) => {
        print!("{}\n", format_args!($($arg)*))
    };
}

macro_rules! eprint {
    ($($arg:tt)*) => {
        $crate::print::write(::std::io::stderr(), "stderr", format_args!($($arg)*))
    };
}

macro_rules! eprintln {
    () => {
        eprint!("\n")
    };
    ($($arg:tt)*) => {
        eprint!("{}\n", format_args!($($arg)*))
    };
}
