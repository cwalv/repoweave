//! The one way rwv writes to its standard output.
//!
//! A reader that closes the pipe, as `rwv status | head -1` does, has stopped
//! reading, which is its choice and not a failure. Writes after that are
//! dropped and the verb carries on: a verb that changes the workspace is not
//! abandoned halfway because nobody is looking at what it prints.
//!
//! `println!` panics on a closed pipe, and resetting SIGPIPE for the process
//! would end rwv wherever it writes to a subprocess's stdin that has already
//! exited, so neither does this job. Any other write error is still an error.

use std::fmt;
use std::io::{self, Write};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};

static READER_GONE: AtomicBool = AtomicBool::new(false);
static WRITTEN: AtomicBool = AtomicBool::new(false);
static DIVERTED: AtomicBool = AtomicBool::new(false);

/// While alive, what `out!` and `outln!` print goes to standard error, so a
/// `--json` run's standard output holds its envelope and nothing else.
pub(crate) struct Diverted;

impl Diverted {
    pub(crate) fn begin() -> Self {
        DIVERTED.store(true, Ordering::Relaxed);
        Diverted
    }
}

impl Drop for Diverted {
    fn drop(&mut self) {
        DIVERTED.store(false, Ordering::Relaxed);
    }
}

/// Whether this process has written anything to its standard output.
pub(crate) fn written() -> bool {
    WRITTEN.load(Ordering::Relaxed)
}

/// For a program that rwv runs beside its answer: what that prints goes with rwv's
/// messages.
pub(crate) fn with_the_messages() -> Stdio {
    io::stderr().into()
}

fn settle(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {
            READER_GONE.store(true, Ordering::Relaxed);
            Ok(())
        }
        other => other,
    }
}

pub(crate) fn write(args: fmt::Arguments<'_>, newline: bool) -> io::Result<()> {
    if DIVERTED.load(Ordering::Relaxed) {
        let mut err = io::stderr().lock();
        err.write_fmt(args)?;
        return if newline {
            err.write_all(b"\n")
        } else {
            Ok(())
        };
    }
    WRITTEN.store(true, Ordering::Relaxed);
    if READER_GONE.load(Ordering::Relaxed) {
        return Ok(());
    }
    let mut out = io::stdout().lock();
    settle(out.write_fmt(args).and_then(|()| {
        if newline {
            out.write_all(b"\n")
        } else {
            Ok(())
        }
    }))
}

pub(crate) fn write_bytes(bytes: &[u8]) -> io::Result<()> {
    WRITTEN.store(true, Ordering::Relaxed);
    if READER_GONE.load(Ordering::Relaxed) {
        return Ok(());
    }
    settle(io::stdout().lock().write_all(bytes))
}

pub(crate) fn flush() -> io::Result<()> {
    if READER_GONE.load(Ordering::Relaxed) {
        return Ok(());
    }
    settle(io::stdout().flush())
}

/// What `out!` and `outln!` expand to: `print!` and `println!` that survive a
/// closed pipe and panic, as they do, on any other failure.
pub(crate) fn print(args: fmt::Arguments<'_>, newline: bool) {
    if let Err(e) = write(args, newline) {
        panic!("failed printing to stdout: {e:#}");
    }
}

macro_rules! out {
    ($($arg:tt)*) => {
        $crate::stdout::print(format_args!($($arg)*), false)
    };
}

macro_rules! outln {
    () => {
        $crate::stdout::print(format_args!(""), true)
    };
    ($($arg:tt)*) => {
        $crate::stdout::print(format_args!($($arg)*), true)
    };
}
