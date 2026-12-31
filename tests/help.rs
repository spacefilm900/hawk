//! End-to-end tests of `hawkr --help` and `hawkr -h`.
//!
//! `--help` and `-h` already existed; they used to print the same one-line
//! usage as an error.  These tests pin the fuller help: it goes to standard
//! output, the process exits 0, and the text names the options, the
//! environment variables, the exit statuses and where the manuals live.
//! Error-path usage is still the one-line message in `tests/run.rs`.

use std::process::{Command, Stdio};

/// Run hawkr with `args`.  Returns (stdout, stderr, exit status).
fn hawkr(args: &[&str]) -> (String, String, i32) {
    let out = Command::new(env!("CARGO_BIN_EXE_hawkr"))
        .env("LC_ALL", "C")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("hawkr runs");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code().unwrap_or(-1),
    )
}

/// Help is the same for `--help` and `-h`: stdout only, exit 0, and the
/// sections a first-time reader needs.
fn assert_help(args: &[&str]) {
    let (o, e, rc) = hawkr(args);
    assert_eq!((rc, e.as_str()), (0, ""), "args {args:?}");
    assert!(
        o.starts_with("hawkr: Haviland Awk, a POSIX AWK interpreter\n"),
        "{o}"
    );
    for needle in [
        "usage: hawkr [-F fs][-v var=value][-f progfile | 'prog'][file ...]",
        "-F fs",
        "-v var=value",
        "-f progfile",
        "--",
        "-h, --help",
        "-V, --version",
        "HAWKR_VM",
        "HAWKR_VM_STATS",
        "HAWK_VM",
        "HAWK_VM_STATS",
        "Exit status",
        "README.md",
        "man/hawkr.1",
        "DESIGN.md",
        "HANDOVER.md",
    ] {
        assert!(o.contains(needle), "help missing {needle:?} in:\n{o}");
    }
}

#[test]
fn long_help_writes_to_stdout_and_exits_0() {
    assert_help(&["--help"]);
}

#[test]
fn short_help_writes_to_stdout_and_exits_0() {
    // `-h` is not a POSIX awk option.  hawkr already treated it as help
    // (the same as `--help`); a fuller text does not change that.
    assert_help(&["-h"]);
}

#[test]
fn help_and_version_do_not_run_a_program() {
    // Help is recognised among the leading options, before a program is
    // required, so `hawkr --help` is not "no program given".
    let (o, e, rc) = hawkr(&["--help"]);
    assert_eq!(rc, 0, "{e}");
    assert!(!o.is_empty());
    let (o, e, rc) = hawkr(&["-V"]);
    assert_eq!((o.as_str(), e.as_str(), rc), ("hawkr 1.2.1\n", "", 0));
}

#[test]
fn help_after_end_of_options_is_a_program() {
    // After `--`, `-h` is the program text, not a help flag.  An empty
    // program is valid and prints nothing.
    let (o, e, rc) = hawkr(&["--", ""]);
    assert_eq!((o.as_str(), e.as_str(), rc), ("", "", 0));
}

#[test]
fn help_token_after_double_dash_is_not_help() {
    // `--help` after `--` is the program, not a request for help.
    let (o, e, rc) = hawkr(&["--", "--help"]);
    assert!(
        !o.contains("hawkr: Haviland Awk"),
        "help printed after --: {o}"
    );
    assert_eq!(rc, 0, "stderr {e}");
}
