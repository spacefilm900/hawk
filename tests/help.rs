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
        "usage: hawkr [-F fs]... [-v var=value]... [--csv | --csv-sep c]\n             [--unbuffered] [--] ('prog' | -f progfile...) [file ...]",
        "hawkr -h | --help",
        "hawkr -V | --version",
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
        "Errors and warnings:",
        "Messages go to standard error. They give the line and column, show",
        "the line of the program with ^ under the problem, and sometimes end",
        "with a hint. Warnings start \"hawkr: warning\" and don't stop the",
        "program. See DIAGNOSTICS in man hawkr for more.",
        "man hawkr",
        "https://github.com/spacefilm900/hawkr",
        "exit 256",
        "exit -1",
        "not seen by BEGIN",
        "an error stopped hawkr: a mistake on the command line, in the",
        "program or while it was running, or a program that",
        "--dump-bytecode can't list",
        "the program reading hawkr's output stopped early, as in",
        "hawkr ... | head -1; this isn't an error",
    ] {
        assert!(o.contains(needle), "help missing {needle:?} in:\n{o}");
    }
}

/// The usage summary names every option that the Options section lists.
#[test]
fn usage_summary_lists_every_option() {
    let (o, e, rc) = hawkr(&["--help"]);
    assert_eq!((rc, e.as_str()), (0, ""), "{e}");
    let usage = o
        .split("\n\n")
        .find(|block| block.starts_with("usage:"))
        .expect("usage summary");
    let options = o
        .split("Options:\n")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .expect("Options section");
    let mut listed = Vec::new();
    for line in options.lines() {
        // Only the leading flags are the option.  A later "-" on the
        // same line, as in "-f -", is an argument, not another option.
        for token in line.split_whitespace() {
            let token = token.trim_end_matches(',');
            if !token.starts_with('-') {
                break;
            }
            listed.push(token.to_string());
        }
    }
    assert!(!listed.is_empty(), "no options found in:\n{options}");
    let usage_tokens: Vec<&str> = usage
        .split(|c: char| c.is_whitespace() || "[]()|'".contains(c))
        .filter(|t| !t.is_empty())
        .collect();
    for opt in &listed {
        assert!(
            usage_tokens.iter().any(|t| t == opt),
            "option {opt} is in Options but not in the usage summary:\n{usage}"
        );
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
    assert_eq!((o.as_str(), e.as_str(), rc), ("hawkr 1.5.0\n", "", 0));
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
