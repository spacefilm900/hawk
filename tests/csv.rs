//! End-to-end tests for `--csv` and `--csv-sep`.
//!
//! Each case runs twice: once on the default bytecode engine and once on
//! the tree walker (`HAWKR_VM=0`).  The two engines share the CSV reader
//! and splitter, so they must print the same bytes.
//!
//! Expected output follows the approved Phase 4 CSV specification
//! (gawk 5.4.2 and onetrue awk 20261106, with the owner's decisions).
//! Warning tests check the approved FS/RS sentences.  Command-line errors
//! whose wording is not approved yet check only the exit status and that
//! stderr starts with `hawkr:`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

/// The helper program used by many of the proposed tests.
const SHOW: &str = r#"{ printf "NR=%d NF=%d [%s]", NR, NF, $0; for (i = 1; i <= NF; i++) printf " <%s>", $i; print "" }"#;

const FS_WARN: &str = "setting FS has no effect with --csv, because fields are separated by commas";
const RS_WARN: &str =
    "setting RS has no effect with --csv, because records end at line breaks outside quotes";

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A temporary directory that is removed when the test ends.
struct Work {
    dir: PathBuf,
}

impl Work {
    fn new(tag: &str) -> Work {
        let dir = std::env::temp_dir().join(format!(
            "hawkr-csv-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        Work { dir }
    }

    fn write(&self, name: &str, data: &[u8]) {
        fs::write(self.dir.join(name), data).expect("write fixture");
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Run hawkr once.  `walk` selects the tree walker.
fn hawkr_once(
    walk: bool,
    args: &[&str],
    input: &[u8],
    cwd: Option<&Path>,
    locale: &str,
) -> (Vec<u8>, Vec<u8>, i32) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hawkr"));
    cmd.env("LC_ALL", locale)
        .env("HAWKR_VM", if walk { "0" } else { "1" })
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let mut child = cmd.spawn().expect("hawkr runs");
    // A usage error can exit before reading stdin; ignore that broken pipe.
    let _ = child.stdin.take().unwrap().write_all(input);
    let out = child.wait_with_output().expect("hawkr finishes");
    (out.stdout, out.stderr, out.status.code().unwrap_or(-1))
}

/// Run the same command on both engines and demand identical results.
fn both(args: &[&str], input: &[u8], cwd: Option<&Path>, locale: &str) -> (Vec<u8>, Vec<u8>, i32) {
    let vm = hawkr_once(false, args, input, cwd, locale);
    let walk = hawkr_once(true, args, input, cwd, locale);
    assert_eq!(
        vm,
        walk,
        "engines differed for {args:?}\nvm stdout: {:?}\nwalk stdout: {:?}\nvm stderr: {:?}\nwalk stderr: {:?}",
        String::from_utf8_lossy(&vm.0),
        String::from_utf8_lossy(&walk.0),
        String::from_utf8_lossy(&vm.1),
        String::from_utf8_lossy(&walk.1),
    );
    vm
}

fn both_c(args: &[&str], input: &[u8]) -> (Vec<u8>, Vec<u8>, i32) {
    both(args, input, None, "C")
}

fn stdout_ok(args: &[&str], input: &[u8], want: &str) {
    let (o, e, rc) = both_c(args, input);
    assert_eq!(rc, 0, "exit for {args:?}: {}", String::from_utf8_lossy(&e));
    assert_eq!(
        e,
        b"",
        "stderr for {args:?}: {}",
        String::from_utf8_lossy(&e)
    );
    assert_eq!(String::from_utf8_lossy(&o), want, "stdout for {args:?}");
}

fn with_warn(args: &[&str], input: &[u8], want_out: &str, warn: &str, rc_want: i32) {
    let (o, e, rc) = both_c(args, input);
    assert_eq!(rc, rc_want, "exit for {args:?}");
    assert_eq!(String::from_utf8_lossy(&o), want_out, "stdout for {args:?}");
    let err = String::from_utf8_lossy(&e);
    assert!(
        err.starts_with("hawkr: warning"),
        "warning prefix for {args:?}: {err}"
    );
    assert!(err.contains(warn), "warning text for {args:?}: {err}");
}

fn csv_show(input: &[u8], want: &str) {
    stdout_ok(&["--csv", SHOW], input, want);
}

// ---------------------------------------------------------------- A. mode

#[test]
fn a1_without_csv_comma_is_not_a_separator() {
    stdout_ok(&["{ print NF }"], b"a,b\n", "1\n");
}

#[test]
fn a2_without_csv_quotes_are_ordinary() {
    stdout_ok(&["{ print $1 }"], b"\"a,b\",c\n", "\"a,b\",c\n");
}

#[test]
fn a3_csv_splits_on_commas() {
    stdout_ok(&["--csv", "{ print NF }"], b"a,b\n", "2\n");
}

#[test]
fn a4_csv_twice_is_the_same_as_once() {
    stdout_ok(&["--csv", "--csv", "{ print NF }"], b"a,b\n", "2\n");
}

#[test]
fn a5_csv_after_the_program_is_a_file_name() {
    let (o, e, rc) = both_c(&["{ print NF }", "--csv"], b"a,b\n");
    assert_eq!(rc, 2);
    assert_eq!(o, b"");
    let err = String::from_utf8_lossy(&e);
    assert!(
        err.starts_with("hawkr: can't read input file --csv:"),
        "{err}"
    );
}

#[test]
fn a6_short_k_is_not_accepted() {
    let (_, e, rc) = both_c(&["-k", "{ print NF }"], b"a,b\n");
    assert_eq!(rc, 2);
    let err = String::from_utf8_lossy(&e);
    assert!(err.starts_with("hawkr: unknown option -k"), "{err}");
}

#[test]
fn a7_csv_on_empty_input_prints_nothing() {
    stdout_ok(&["--csv", "{ print NF }"], b"", "");
}

// A8 is the existing suite: without --csv, nothing may change.

// ---------------------------------------------------------- B. splitting

#[test]
fn b1_quoted_field_keeps_its_comma() {
    csv_show(
        b"abc,\"quoted, data\",def\n",
        "NR=1 NF=3 [abc,\"quoted, data\",def] <abc> <quoted, data> <def>\n",
    );
}

#[test]
fn b2_doubled_quotes_become_one_quote() {
    csv_show(
        b"\"She said \"\"Stop!\"\".\",x\n",
        "NR=1 NF=2 [\"She said \"\"Stop!\"\".\",x] <She said \"Stop!\".> <x>\n",
    );
}

#[test]
fn b3_quoted_quote_character() {
    csv_show(b"\"\"\"\",a\n", "NR=1 NF=2 [\"\"\"\",a] <\"> <a>\n");
}

#[test]
fn b4_several_doubled_quotes() {
    csv_show(
        b"\"a\"\"b\"\"c\",\"\"\"\"\n",
        "NR=1 NF=2 [\"a\"\"b\"\"c\",\"\"\"\"] <a\"b\"c> <\">\n",
    );
}

#[test]
fn b5_empty_fields_are_kept() {
    csv_show(b",a,,b,\n", "NR=1 NF=5 [,a,,b,] <> <a> <> <b> <>\n");
}

#[test]
fn b6_only_commas() {
    csv_show(b",,\n", "NR=1 NF=3 [,,] <> <> <>\n");
}

#[test]
fn b7_trailing_comma_adds_an_empty_field() {
    csv_show(b"a,b,\n", "NR=1 NF=3 [a,b,] <a> <b> <>\n");
}

#[test]
fn b8_quoted_field_then_trailing_comma() {
    csv_show(b"\"a\",\n", "NR=1 NF=2 [\"a\",] <a> <>\n");
}

#[test]
fn b9_blank_line_has_no_fields() {
    csv_show(
        b"a,b\n\nc,d\n",
        "NR=1 NF=2 [a,b] <a> <b>\nNR=2 NF=0 []\nNR=3 NF=2 [c,d] <c> <d>\n",
    );
}

#[test]
fn b10_quoted_empty_field() {
    csv_show(b"\"\"\n", "NR=1 NF=1 [\"\"] <>\n");
}

#[test]
fn b11_two_quoted_empty_fields() {
    csv_show(b"\"\",\"\"\n", "NR=1 NF=2 [\"\",\"\"] <> <>\n");
}

#[test]
fn b12_last_record_without_newline() {
    csv_show(
        b"a,b\nc,d",
        "NR=1 NF=2 [a,b] <a> <b>\nNR=2 NF=2 [c,d] <c> <d>\n",
    );
}

#[test]
fn b13_spaces_are_part_of_the_field() {
    csv_show(b" a , b \n", "NR=1 NF=2 [ a , b ] < a > < b >\n");
}

#[test]
fn b14_space_before_quote_is_not_quoted() {
    csv_show(b"a, \"b,c\"\n", "NR=1 NF=3 [a, \"b,c\"] <a> < \"b> <c\">\n");
}

#[test]
fn b15_quoted_field_containing_quotes() {
    csv_show(
        b"\"\"\"a\"\"\",b\n",
        "NR=1 NF=2 [\"\"\"a\"\"\",b] <\"a\"> <b>\n",
    );
}

#[test]
fn b16_quoted_numbers_compare_as_numbers() {
    stdout_ok(
        &["--csv", "{ print ($1 == 10), ($2 + 1) }"],
        b"\"10\",007\n",
        "1 8\n",
    );
}

#[test]
fn b17_length_counts_unquoted_field_bytes() {
    stdout_ok(
        &["--csv", "{ print length($1), length($2) }"],
        b"\"a\"\"b\",\"c\nd\"\n",
        "3 3\n",
    );
}

#[test]
fn b18_quoted_field_of_20000_characters() {
    let mut input = b"a,\"".to_vec();
    input.extend(std::iter::repeat_n(b'x', 20000));
    input.extend_from_slice(b"\",c\n");
    stdout_ok(&["--csv", "{ print NF, length($2) }"], &input, "3 20000\n");
}

#[test]
fn b19_utf8_quoted_field_length_counts_characters() {
    let (o, e, rc) = both(
        &["--csv", "{ print NF, length($2) }"],
        "a,\"é,ü\",x\n".as_bytes(),
        None,
        "C.UTF-8",
    );
    assert_eq!(rc, 0, "{}", String::from_utf8_lossy(&e));
    assert_eq!(e, b"");
    assert_eq!(String::from_utf8_lossy(&o), "3 3\n");
}

#[test]
fn b20_nul_byte_is_kept() {
    csv_show(b"a,b\0c,d\n", "NR=1 NF=3 [a,b\0c,d] <a> <b\0c> <d>\n");
}

// --------------------------------------------------------- C. malformed

#[test]
fn c1_unclosed_quote_takes_the_rest_of_the_file() {
    csv_show(
        b"a,\"b,c\nd,e\n",
        "NR=1 NF=2 [a,\"b,c\nd,e\n] <a> <b,c\nd,e\n>\n",
    );
}

#[test]
fn c2_unclosed_quote_on_the_last_record() {
    csv_show(
        b"a,b\nc,\"d",
        "NR=1 NF=2 [a,b] <a> <b>\nNR=2 NF=2 [c,\"d] <c> <d>\n",
    );
}

#[test]
fn c3_quote_in_the_middle_of_an_unquoted_field() {
    csv_show(
        b"ab\"cd,e\"f\n",
        "NR=1 NF=2 [ab\"cd,e\"f] <ab\"cd> <e\"f>\n",
    );
}

#[test]
fn c4_quote_after_quoted_text_does_not_close() {
    csv_show(b"\"ab\"cd,e\n", "NR=1 NF=1 [\"ab\"cd,e] <ab\"cd,e>\n");
}

#[test]
fn c5_text_after_a_closing_quote() {
    csv_show(
        b"\"ab\",\"cd\"ef\n",
        "NR=1 NF=2 [\"ab\",\"cd\"ef] <ab> <cd\"ef>\n",
    );
}

#[test]
fn c6_doubled_quote_in_an_unquoted_field() {
    csv_show(b"a\"\"b,c\n", "NR=1 NF=2 [a\"\"b,c] <a\"\"b> <c>\n");
}

#[test]
fn c7_unclosed_quote_then_newline() {
    // `$0` is `"\n`, so the SHOW brackets close on the next line.
    csv_show(b"\"\n", "NR=1 NF=1 [\"\n] <\n>\n");
}

#[test]
fn c8_text_after_a_quoted_span_makes_one_field() {
    let (o, e, rc) = both_c(&["--csv", SHOW], b"\"a,b\nc,d\n\"e,f\n");
    assert_eq!((rc, e.as_slice()), (0, b"".as_slice()));
    let text = String::from_utf8_lossy(&o);
    assert!(text.starts_with("NR=1 NF=1 "), "{text}");
}

#[test]
fn c9_stray_quote_joins_following_lines() {
    csv_show(
        b"a\"b,c\nd,e\n",
        "NR=1 NF=3 [a\"b,c\nd,e\n] <a\"b> <c\nd> <e\n>\n",
    );
}

// ------------------------------------------------------ D. records, NR, RS

#[test]
fn d1_record_spans_a_quoted_newline() {
    csv_show(
        b"a,\"b\nc\",d\ne,f\n",
        "NR=1 NF=3 [a,\"b\nc\",d] <a> <b\nc> <d>\nNR=2 NF=2 [e,f] <e> <f>\n",
    );
}

#[test]
fn d2_nr_and_fnr_count_records_not_lines() {
    let work = Work::new("d2");
    work.write("f1.csv", b"1,\"x\ny\"\n2,z\n");
    work.write("f2.csv", b"\"p\nq\nr\",3\n4,5\n");
    let (o, e, rc) = both(
        &[
            "--csv",
            "{ printf \"%s %d %d\\n\", FILENAME, NR, FNR }",
            "f1.csv",
            "f2.csv",
        ],
        b"",
        Some(work.path()),
        "C",
    );
    assert_eq!((rc, e.as_slice()), (0, b"".as_slice()));
    assert_eq!(
        String::from_utf8_lossy(&o),
        "f1.csv 1 1\nf1.csv 2 2\nf2.csv 3 1\nf2.csv 4 2\n"
    );
}

#[test]
fn d3_rs_from_dash_v_is_ignored() {
    with_warn(
        &["--csv", "-v", "RS=;", SHOW],
        b"a,b;c,\"d\ne\";f\n",
        "NR=1 NF=3 [a,b;c,\"d\ne\";f] <a> <b;c> <d\ne\";f>\n",
        RS_WARN,
        0,
    );
}

#[test]
fn d4_paragraph_rs_is_ignored() {
    with_warn(
        &["--csv", "-v", "RS=", SHOW],
        b"a,b\n\nc,\"d\n\ne\"\nf,g\n",
        "NR=1 NF=2 [a,b] <a> <b>\nNR=2 NF=0 []\nNR=3 NF=2 [c,\"d\n\ne\"] <c> <d\n\ne>\nNR=4 NF=2 [f,g] <f> <g>\n",
        RS_WARN,
        0,
    );
}

#[test]
fn d5_regex_rs_is_ignored() {
    with_warn(
        &["--csv", "-v", "RS=;|\\n", "{ print NR, NF }"],
        b"a,b;c,d\ne,f\n",
        "1 3\n2 2\n",
        RS_WARN,
        0,
    );
}

#[test]
fn d6_assigning_rs_in_begin_is_ignored() {
    with_warn(
        &["--csv", "BEGIN { RS = \"\" } { print NR, NF }"],
        b"a,b\n\nc,d\n",
        "1 2\n2 0\n3 2\n",
        RS_WARN,
        0,
    );
}

#[test]
fn d7_unclosed_quote_does_not_carry_into_the_next_file() {
    let work = Work::new("d7");
    work.write("f1.csv", b"a,\"b\n");
    work.write("f2.csv", b"c,d\n");
    let (o, e, rc) = both(
        &["--csv", "{ print NR, NF }", "f1.csv", "f2.csv"],
        b"",
        Some(work.path()),
        "C",
    );
    assert_eq!((rc, e.as_slice()), (0, b"".as_slice()));
    assert_eq!(String::from_utf8_lossy(&o), "1 2\n2 2\n");
}

#[test]
fn d8_next_skips_a_record_that_spans_lines() {
    stdout_ok(
        &["--csv", "NR == 1 { next } { print NR, \"[\" $0 \"]\" }"],
        b"\"a\nb\",c\nd,e\n",
        "2 [d,e]\n",
    );
}

#[test]
fn d9_blank_line_inside_quotes_stays_in_the_record() {
    csv_show(b"\"a\n\nb\",c\n", "NR=1 NF=2 [\"a\n\nb\",c] <a\n\nb> <c>\n");
}

// ---------------------------------------------------------------- E. CRLF

#[test]
fn e1_crlf_outside_quotes_is_a_line_break() {
    csv_show(
        b"a,b\r\nc,d\r\n",
        "NR=1 NF=2 [a,b] <a> <b>\nNR=2 NF=2 [c,d] <c> <d>\n",
    );
}

#[test]
fn e2_crlf_inside_quotes_keeps_the_line_feed() {
    csv_show(
        b"a,\"b\r\nc\",d\r\n",
        "NR=1 NF=3 [a,\"b\nc\",d] <a> <b\nc> <d>\n",
    );
}

#[test]
fn e3_bare_cr_is_kept() {
    csv_show(
        b"a,\"b\rc\",d\re,f\r\n",
        "NR=1 NF=4 [a,\"b\rc\",d\re,f] <a> <b\rc> <d\re> <f>\n",
    );
}

#[test]
fn e4_mixed_crlf_and_lf_inside_quotes() {
    csv_show(
        b"\"a\r\nb\nc\",d\r\n",
        "NR=1 NF=2 [\"a\nb\nc\",d] <a\nb\nc> <d>\n",
    );
}

#[test]
fn e5_getline_also_strips_crlf() {
    stdout_ok(
        &["--csv", "{ while ((getline l) > 0) print \"[\" l \"]\" }"],
        b"a,b\r\n\"c\r\nd\",e\r\n",
        "[\"c\nd\",e]\n",
    );
}

#[test]
fn e6_cr_at_end_of_file_is_removed() {
    csv_show(
        b"a,b\r\nc,d\r",
        "NR=1 NF=2 [a,b] <a> <b>\nNR=2 NF=2 [c,d] <c> <d>\n",
    );
}

// ----------------------------------------------------------- F. FS and RS

#[test]
fn f1_assigning_fs_in_begin_warns_and_is_ignored() {
    let prog = format!("BEGIN {{ FS = \":\" }} {SHOW}");
    with_warn(
        &["--csv", &prog],
        b"a,b:c\n",
        "NR=1 NF=2 [a,b:c] <a> <b:c>\n",
        FS_WARN,
        0,
    );
}

#[test]
fn f2_dash_f_warns_and_is_ignored() {
    with_warn(
        &["--csv", "-F", ":", SHOW],
        b"a,b:c\n",
        "NR=1 NF=2 [a,b:c] <a> <b:c>\n",
        FS_WARN,
        0,
    );
}

#[test]
fn f3_attached_dash_f_warns_and_is_ignored() {
    with_warn(
        &["--csv", "-F:", SHOW],
        b"a,b:c\n",
        "NR=1 NF=2 [a,b:c] <a> <b:c>\n",
        FS_WARN,
        0,
    );
}

#[test]
fn f4_dash_v_fs_warns_and_is_ignored() {
    with_warn(
        &["--csv", "-v", "FS=:", SHOW],
        b"a,b:c\n",
        "NR=1 NF=2 [a,b:c] <a> <b:c>\n",
        FS_WARN,
        0,
    );
}

#[test]
fn f5_fs_operand_warns_and_is_ignored() {
    let work = Work::new("f5");
    work.write("in.txt", b"a,b:c\n");
    let (o, e, rc) = both(
        &["--csv", SHOW, "FS=:", "in.txt"],
        b"",
        Some(work.path()),
        "C",
    );
    assert_eq!(rc, 0);
    assert_eq!(String::from_utf8_lossy(&o), "NR=1 NF=2 [a,b:c] <a> <b:c>\n");
    let err = String::from_utf8_lossy(&e);
    assert!(err.contains(FS_WARN), "{err}");
}

#[test]
fn f6_assigning_fs_after_the_first_record() {
    let prog = format!("{SHOW} NR == 1 {{ FS = \":\" }}");
    with_warn(
        &["--csv", &prog],
        b"a,b:c\nd,e:f\n",
        "NR=1 NF=2 [a,b:c] <a> <b:c>\nNR=2 NF=2 [d,e:f] <d> <e:f>\n",
        FS_WARN,
        0,
    );
}

#[test]
fn f7_fs_warning_is_printed_once() {
    let (o, e, rc) = both_c(
        &["--csv", "BEGIN { FS = \":\"; FS = \";\" } { print NF }"],
        b"a,b\n",
    );
    assert_eq!(rc, 0);
    assert_eq!(String::from_utf8_lossy(&o), "2\n");
    let err = String::from_utf8_lossy(&e);
    assert_eq!(err.matches(FS_WARN).count(), 1, "{err}");
}

#[test]
fn f8_fs_value_still_changes() {
    with_warn(
        &["--csv", "BEGIN { FS = \":\"; print \"[\" FS \"]\" }"],
        b"",
        "[:]\n",
        FS_WARN,
        0,
    );
}

#[test]
fn f9_default_fs_is_still_a_space() {
    stdout_ok(&["--csv", "BEGIN { print \"[\" FS \"]\" }"], b"", "[ ]\n");
}

#[test]
fn f10_fs_warning_does_not_change_exit_status() {
    with_warn(
        &["--csv", "BEGIN { FS = \":\"; exit 3 }"],
        b"",
        "",
        FS_WARN,
        3,
    );
}

#[test]
fn f11_assigning_fs_in_end_warns() {
    with_warn(&["--csv", "END { FS = \":\" }"], b"a,b\n", "", FS_WARN, 0);
}

#[test]
fn f12_assigning_rs_in_begin_warns_and_is_ignored() {
    let prog = format!("BEGIN {{ RS = \";\" }} {SHOW}");
    with_warn(
        &["--csv", &prog],
        b"a;b\nc;d\n",
        "NR=1 NF=1 [a;b] <a;b>\nNR=2 NF=1 [c;d] <c;d>\n",
        RS_WARN,
        0,
    );
}

#[test]
fn f13_dash_v_rs_warns() {
    with_warn(
        &["--csv", "-v", "RS=;", SHOW],
        b"a;b\n",
        "NR=1 NF=1 [a;b] <a;b>\n",
        RS_WARN,
        0,
    );
}

/// Column of `needle` in `prog`, 1-based, matching hawkr's caret columns.
fn column_of(prog: &str, needle: &str) -> u32 {
    (prog.find(needle).expect(needle) + 1) as u32
}

fn warning_caret_column(stderr: &str) -> u32 {
    let caret = stderr
        .lines()
        .find(|line| line.contains('^'))
        .expect("caret line");
    (caret.find('^').expect("caret") - 4 + 1) as u32
}

fn assert_fs_warning_at(prog: &str, needle: &str) {
    let (o, e, rc) = both_c(&["--csv", prog], b"");
    assert_eq!(rc, 0, "{}", String::from_utf8_lossy(&e));
    assert_eq!(o, b"");
    let err = String::from_utf8_lossy(&e);
    assert!(err.contains(FS_WARN), "{err}");
    assert_eq!(
        warning_caret_column(&err),
        column_of(prog, needle),
        "caret for {prog:?}:\n{err}"
    );
}

#[test]
fn fs_warning_nested_assignment_points_at_the_outer_equals() {
    let prog = r#"BEGIN { FS = (x = ":") }"#;
    let (o, e, rc) = both_c(&["--csv", prog], b"");
    assert_eq!(rc, 0, "{}", String::from_utf8_lossy(&e));
    assert_eq!(o, b"");
    let err = String::from_utf8_lossy(&e);
    assert!(err.contains(FS_WARN), "{err}");
    // Ordinary `FS = ...` warnings put the caret on the `=`.
    assert_eq!(warning_caret_column(&err), column_of(prog, "FS =") + 3);
}

#[test]
fn fs_warning_increment_points_at_fs() {
    assert_fs_warning_at("BEGIN { x = 1; FS++ }", "++");
}

#[test]
fn fs_warning_getline_points_at_getline() {
    let prog = "BEGIN { x = 1; getline FS }";
    let (o, e, rc) = both_c(&["--csv", prog], b"a,b\n");
    assert_eq!(rc, 0, "{}", String::from_utf8_lossy(&e));
    let err = String::from_utf8_lossy(&e);
    assert!(err.contains(FS_WARN), "{err}");
    assert_eq!(warning_caret_column(&err), column_of(prog, "getline"));
    let _ = o;
}

#[test]
fn fs_warning_sub_points_at_sub() {
    assert_fs_warning_at(r#"BEGIN { x=1; sub(/ /,"x",FS) }"#, "sub(");
}

#[test]
fn fs_warning_sub_nested_replacement_points_at_sub() {
    assert_fs_warning_at(r#"BEGIN { sub(/ /, (x=":"), FS) }"#, "sub(");
}

#[test]
fn fs_warning_getline_file_points_at_the_getline_operator() {
    let work = Work::new("getline-span");
    work.write("data.csv", b"a,b\n");
    let prog = r#"BEGIN { getline FS < (path="data.csv") }"#;
    let (_, e, rc) = both(&["--csv", prog], b"", Some(work.path()), "C");
    assert_eq!(rc, 0, "{}", String::from_utf8_lossy(&e));
    let err = String::from_utf8_lossy(&e);
    assert!(err.contains(FS_WARN), "{err}");
    assert_eq!(warning_caret_column(&err), column_of(prog, "<"));
}

#[test]
fn fs_warning_plus_equals_points_at_the_operator() {
    assert_fs_warning_at("BEGIN { n=1; FS += n }", "+=");
}

#[test]
fn rs_warning_plus_equals_field_points_at_the_operator() {
    let prog = "BEGIN { RS += $1 }";
    let (_, e, rc) = both_c(&["--csv", prog], b"2\n");
    assert_eq!(rc, 0, "{}", String::from_utf8_lossy(&e));
    let err = String::from_utf8_lossy(&e);
    assert!(err.contains(RS_WARN), "{err}");
    assert_eq!(warning_caret_column(&err), column_of(prog, "+="));
}

#[test]
fn fs_warning_simple_getline_after_operand_keeps_its_location() {
    let work = Work::new("getline-operand");
    work.write("data.csv", b"a,b\n");
    let prog = "BEGIN { getline FS }";
    let (_, e, rc) = both(
        &["--csv", prog, "x=1", "data.csv"],
        b"",
        Some(work.path()),
        "C",
    );
    assert_eq!(rc, 0, "{}", String::from_utf8_lossy(&e));
    let err = String::from_utf8_lossy(&e);
    assert!(err.contains(FS_WARN), "{err}");
    assert!(
        err.contains("at line 1, column"),
        "warning lost its source location:\n{err}"
    );
    assert_eq!(warning_caret_column(&err), column_of(prog, "getline"));
}

#[test]
fn fs_warning_for_in_points_at_for() {
    let prog = "BEGIN { x=1; a[1]=1; for (FS in a) print FS }";
    let (_, e, rc) = both_c(&["--csv", prog], b"");
    assert_eq!(rc, 0, "{}", String::from_utf8_lossy(&e));
    let err = String::from_utf8_lossy(&e);
    assert!(err.contains(FS_WARN), "{err}");
    assert_eq!(warning_caret_column(&err), column_of(prog, "for"));
}

#[test]
fn f14_fs_semicolon_does_not_become_the_csv_separator() {
    let prog = format!("BEGIN {{ FS = \";\" }} {SHOW}");
    with_warn(
        &["--csv", &prog],
        b"a;\"b;c\";d\n",
        "NR=1 NF=1 [a;\"b;c\";d] <a;\"b;c\";d>\n",
        FS_WARN,
        0,
    );
}

// -------------------------------------------------------------- G. split

fn begin_split(prog: &str, want: &str) {
    stdout_ok(&["--csv", prog], b"", want);
}

#[test]
fn g1_split_without_separator_uses_csv_rules() {
    begin_split(
        r#"BEGIN { n = split("a,\"b,c\",\"d\"\"e\",", x); printf "%d", n; for (i = 1; i <= n; i++) printf " [%s]", x[i]; print "" }"#,
        "4 [a] [b,c] [d\"e] []\n",
    );
}

#[test]
fn g2_split_keeps_a_trailing_empty_piece() {
    begin_split(
        r#"BEGIN { n = split("a,b,", z); printf "%d", n; for (i = 1; i <= n; i++) printf " [%s]", z[i]; print "" }"#,
        "3 [a] [b] []\n",
    );
}

#[test]
fn g3_split_with_explicit_comma_is_plain() {
    begin_split(
        r#"BEGIN { n = split("a,\"b,c\",\"d\"\"e\",", x, ","); printf "%d", n; for (i = 1; i <= n; i++) printf " [%s]", x[i]; print "" }"#,
        "5 [a] [\"b] [c\"] [\"d\"\"e\"] []\n",
    );
}

#[test]
fn g4_split_with_fs_uses_the_fs_value() {
    begin_split(
        r#"BEGIN { n = split("a,\"b,c\",\"d\"\"e\",", x, FS); printf "%d", n; for (i = 1; i <= n; i++) printf " [%s]", x[i]; print "" }"#,
        "1 [a,\"b,c\",\"d\"\"e\",]\n",
    );
}

#[test]
fn g5_split_with_semicolon() {
    begin_split(
        r#"BEGIN { n = split("a;b c", x, ";"); printf "%d", n; for (i = 1; i <= n; i++) printf " [%s]", x[i]; print "" }"#,
        "2 [a] [b c]\n",
    );
}

#[test]
fn g6_split_with_space() {
    begin_split(
        r#"BEGIN { n = split("a b,c", y, " "); printf "%d", n; for (i = 1; i <= n; i++) printf " [%s]", y[i]; print "" }"#,
        "2 [a] [b,c]\n",
    );
}

#[test]
fn g7_split_into_characters() {
    begin_split(
        r#"BEGIN { n = split("ab", z, ""); printf "%d", n; for (i = 1; i <= n; i++) printf " [%s]", z[i]; print "" }"#,
        "2 [a] [b]\n",
    );
}

#[test]
fn g8_split_with_comma_regex() {
    begin_split(r#"BEGIN { n = split("a,b", w, /,/); print n }"#, "2\n");
}

#[test]
fn g9_split_keeps_a_newline_inside_quotes() {
    begin_split(
        "BEGIN { n = split(\"a,\\\"b\\nc\\\",d\", x); printf \"%d\", n; for (i = 1; i <= n; i++) printf \" [%s]\", x[i]; print \"\" }",
        "3 [a] [b\nc] [d]\n",
    );
}

#[test]
fn g10_split_without_separator_ignores_assigned_fs() {
    with_warn(
        &[
            "--csv",
            r#"BEGIN { FS = ";"; n = split("a;b,c", x); printf "%d", n; for (i = 1; i <= n; i++) printf " [%s]", x[i]; print "" }"#,
        ],
        b"",
        "2 [a;b] [c]\n",
        FS_WARN,
        0,
    );
}

#[test]
fn g11_split_trailing_comma() {
    begin_split(
        r#"BEGIN { n = split("a,", x); printf "%d", n; for (i = 1; i <= n; i++) printf " [%s]", x[i]; print "" }"#,
        "2 [a] []\n",
    );
}

#[test]
fn g12_split_empty_string_returns_zero() {
    begin_split("BEGIN { print split(\"\", a) }", "0\n");
}

#[test]
fn g13_split_empty_string_with_explicit_comma() {
    begin_split(r#"BEGIN { print split("", a, ",") }"#, "0\n");
}

// ----------------------------------------------------- H. fields and $0

#[test]
fn h1_field_assignment_rebuilds_with_ofs() {
    stdout_ok(
        &["--csv", "{ $2 = \"x\"; print \"[\" $0 \"]\", NF }"],
        b"a,\"b,c\",d\n",
        "[a x d] 3\n",
    );
}

#[test]
fn h2_rebuilt_fields_are_not_requoted() {
    stdout_ok(
        &[
            "--csv",
            "{ $2 = \"p,q\"; print \"[\" $0 \"]\"; $3 = \"r\\\"s\"; print \"[\" $0 \"]\" }",
        ],
        b"a,b,c\n",
        "[a p,q c]\n[a p,q r\"s]\n",
    );
}

#[test]
fn h3_assigning_dollar0_splits_as_csv() {
    stdout_ok(
        &[
            "--csv",
            "{ $0 = \"p,\\\"q,r\\\",s\"; printf \"%d <%s> <%s> <%s>\\n\", NF, $1, $2, $3 }",
        ],
        b"a,b\n",
        "3 <p> <q,r> <s>\n",
    );
}

#[test]
fn h4_ofs_is_used_when_rebuilding() {
    stdout_ok(
        &[
            "--csv",
            "BEGIN { OFS = \";\" } { $2 = \"x\"; print \"[\" $0 \"]\" }",
        ],
        b"a,b,c\n",
        "[a;x;c]\n",
    );
}

#[test]
fn h5_ofs_comma_rebuilds_without_quotes() {
    stdout_ok(
        &["--csv", "BEGIN { OFS = \",\" } { $2 = \"x\"; print $0 }"],
        b"a,\"b,c\",d\n",
        "a,x,d\n",
    );
}

#[test]
fn h6_assigning_nf_rebuilds() {
    stdout_ok(
        &[
            "--csv",
            "{ NF = 2; print \"[\" $0 \"]\", NF; NF = 4; print \"[\" $0 \"]\", NF }",
        ],
        b"a,\"b,c\",d\n",
        "[a b,c] 2\n[a b,c  ] 4\n",
    );
}

#[test]
fn h7_assigning_past_nf_adds_empty_fields() {
    stdout_ok(
        &[
            "--csv",
            "{ $(NF+2) = \"x\"; printf \"[%s] NF=%d <%s>\\n\", $0, NF, $3 }",
        ],
        b"a,\"b,c\"\n",
        "[a b,c  x] NF=4 <>\n",
    );
}

#[test]
fn h8_sub_on_dollar0_resplits_as_csv() {
    stdout_ok(
        &[
            "--csv",
            "{ sub(/b,c/, \"Z\"); print \"[\" $0 \"]\", NF, \"<\" $2 \">\" }",
        ],
        b"a,\"b,c\",d\n",
        "[a,\"Z\",d] 3 <Z>\n",
    );
}

#[test]
fn h9_sub_on_a_field_rebuilds_with_ofs() {
    stdout_ok(
        &["--csv", "{ sub(/b/, \"Z\", $2); print \"[\" $0 \"]\" }"],
        b"a,\"b,c\",d\n",
        "[a Z,c d]\n",
    );
}

#[test]
fn h10_assigning_dollar0_to_itself_keeps_csv_fields() {
    stdout_ok(&["--csv", "{ $0 = $0; print NF }"], b"a,\"b,c\",d\n", "3\n");
}

#[test]
fn h11_assigning_rebuilt_dollar0_resplits_plain_commas() {
    stdout_ok(
        &["--csv", "{ $2 = \"x\"; $0 = $0; print NF, \"<\" $1 \">\" }"],
        b"a,\"b,c\",d\n",
        "1 <a x d>\n",
    );
}

#[test]
fn h12_concatenating_dollar0_resplits() {
    stdout_ok(
        &["--csv", "{ $0 = $0 \",\" $0; print NF }"],
        b"\"a,b\",c\n",
        "4\n",
    );
}

#[test]
fn h13_rebuild_drops_original_quotes() {
    stdout_ok(
        &["--csv", "{ $3 = \"z\"; print \"[\" $0 \"]\" }"],
        b"\"a,b\",c,d\n",
        "[a,b c z]\n",
    );
}

// ------------------------------------------------------------- I. getline

#[test]
fn i1_getline_reads_csv_records() {
    stdout_ok(
        &[
            "--csv",
            "{ print \"first\", NR, \"[\" $0 \"]\"; r = getline; print r, NR, \"[\" $0 \"]\", NF }",
        ],
        b"a,\"b\nc\",d\ne,\"f,g\",h\ni,j\n",
        "first 1 [a,\"b\nc\",d]\n1 2 [e,\"f,g\",h] 3\nfirst 3 [i,j]\n0 3 [i,j] 2\n",
    );
}

#[test]
fn i2_getline_var_leaves_dollar0_alone() {
    stdout_ok(
        &[
            "--csv",
            "{ r = getline v; print r, NR, \"[\" v \"] [\" $0 \"]\" }",
        ],
        b"a,\"b\nc\",d\ne,\"f,g\",h\ni,j\n",
        "1 2 [e,\"f,g\",h] [a,\"b\nc\",d]\n0 3 [e,\"f,g\",h] [i,j]\n",
    );
}

#[test]
fn i3_getline_var_does_not_change_fields() {
    stdout_ok(
        &["--csv", "{ r = getline v; print \"[\" $0 \"]\", NF }"],
        b"a,b\nc,\"d,e\"\n",
        "[a,b] 2\n",
    );
}

#[test]
fn i4_getline_in_begin_reads_a_csv_record() {
    stdout_ok(
        &["--csv", "BEGIN { getline; print \"[\" $0 \"]\", NF }"],
        b"\"a\nb\",c\nd,e\n",
        "[\"a\nb\",c] 2\n",
    );
}

#[test]
fn i5_getline_from_file_reads_csv_records() {
    let work = Work::new("i5");
    work.write("g.csv", b"x,\"y\nz\",w\r\nq,\"r,s\"\n");
    let (o, e, rc) = both(
        &[
            "--csv",
            "BEGIN { while ((r = getline < \"g.csv\") > 0) print \"[\" $0 \"]\", NF, NR }",
        ],
        b"",
        Some(work.path()),
        "C",
    );
    assert_eq!((rc, e.as_slice()), (0, b"".as_slice()));
    assert_eq!(
        String::from_utf8_lossy(&o),
        "[x,\"y\nz\",w] 3 0\n[q,\"r,s\"] 2 0\n"
    );
}

#[test]
fn i6_getline_var_from_file() {
    let work = Work::new("i6");
    work.write("g.csv", b"x,\"y\nz\",w\r\nq,\"r,s\"\n");
    let (o, e, rc) = both(
        &[
            "--csv",
            "BEGIN { while ((getline v < \"g.csv\") > 0) print \"[\" v \"]\" }",
        ],
        b"",
        Some(work.path()),
        "C",
    );
    assert_eq!((rc, e.as_slice()), (0, b"".as_slice()));
    assert_eq!(String::from_utf8_lossy(&o), "[x,\"y\nz\",w]\n[q,\"r,s\"]\n");
}

#[test]
fn i7_getline_from_pipe() {
    let work = Work::new("i7");
    work.write("g.csv", b"x,\"y\nz\",w\r\nq,\"r,s\"\n");
    let (o, e, rc) = both(
        &[
            "--csv",
            "BEGIN { c = \"cat g.csv\"; while ((c | getline) > 0) print \"[\" $0 \"]\", NF }",
        ],
        b"",
        Some(work.path()),
        "C",
    );
    assert_eq!((rc, e.as_slice()), (0, b"".as_slice()));
    assert_eq!(
        String::from_utf8_lossy(&o),
        "[x,\"y\nz\",w] 3\n[q,\"r,s\"] 2\n"
    );
}

#[test]
fn i8_getline_var_from_pipe() {
    let work = Work::new("i8");
    work.write("g.csv", b"x,\"y\nz\",w\r\nq,\"r,s\"\n");
    let (o, e, rc) = both(
        &[
            "--csv",
            "BEGIN { c = \"cat g.csv\"; while ((c | getline v) > 0) print \"[\" v \"]\" }",
        ],
        b"",
        Some(work.path()),
        "C",
    );
    assert_eq!((rc, e.as_slice()), (0, b"".as_slice()));
    assert_eq!(String::from_utf8_lossy(&o), "[x,\"y\nz\",w]\n[q,\"r,s\"]\n");
}

#[test]
fn i9_unclosed_quote_in_main_input_does_not_affect_getline_file() {
    let work = Work::new("i9");
    work.write("m.csv", b"a,\"open\nb,c\n");
    work.write("h.csv", b"p,q\nr,s\n");
    let (o, e, rc) = both(
        &[
            "--csv",
            "BEGIN { while ((getline < \"h.csv\") > 0) print \"h:[\" $0 \"]\" } { print \"m:[\" $0 \"]\" }",
            "m.csv",
        ],
        b"",
        Some(work.path()),
        "C",
    );
    assert_eq!((rc, e.as_slice()), (0, b"".as_slice()));
    assert_eq!(
        String::from_utf8_lossy(&o),
        "h:[p,q]\nh:[r,s]\nm:[a,\"open\nb,c\n]\n"
    );
}

#[test]
fn i10_getline_var_from_file_returns_last_record_without_newline() {
    let work = Work::new("i10");
    work.write("n.csv", b"a,b\nc,d");
    let (o, e, rc) = both(
        &[
            "--csv",
            "BEGIN { while ((r = (getline v < \"n.csv\")) > 0) print \"[\" v \"]\"; print \"last\", r }",
        ],
        b"",
        Some(work.path()),
        "C",
    );
    assert_eq!((rc, e.as_slice()), (0, b"".as_slice()));
    assert_eq!(String::from_utf8_lossy(&o), "[a,b]\n[c,d]\nlast 0\n");
}

#[test]
fn i11_getline_from_file_returns_last_record_without_newline() {
    let work = Work::new("i11");
    work.write("n.csv", b"a,b\nc,d");
    let (o, e, rc) = both(
        &[
            "--csv",
            "BEGIN { while ((r = (getline < \"n.csv\")) > 0) print \"[\" $0 \"]\"; print \"last\", r }",
        ],
        b"",
        Some(work.path()),
        "C",
    );
    assert_eq!((rc, e.as_slice()), (0, b"".as_slice()));
    assert_eq!(String::from_utf8_lossy(&o), "[a,b]\n[c,d]\nlast 0\n");
}

#[test]
fn i12_getline_var_from_pipe_returns_last_record_without_newline() {
    let work = Work::new("i12");
    work.write("n.csv", b"a,b\nc,d");
    let (o, e, rc) = both(
        &[
            "--csv",
            "BEGIN { c = \"cat n.csv\"; while ((c | getline v) > 0) print \"[\" v \"]\" }",
        ],
        b"",
        Some(work.path()),
        "C",
    );
    assert_eq!((rc, e.as_slice()), (0, b"".as_slice()));
    assert_eq!(String::from_utf8_lossy(&o), "[a,b]\n[c,d]\n");
}

#[test]
fn i13_getline_from_file_returns_record_ended_by_unclosed_quote() {
    let work = Work::new("i13");
    work.write("u.csv", b"p,q\nr,\"s\nt,u\n");
    let (o, e, rc) = both(
        &[
            "--csv",
            "BEGIN { while ((r = (getline v < \"u.csv\")) > 0) print \"[\" v \"]\" }",
        ],
        b"",
        Some(work.path()),
        "C",
    );
    assert_eq!((rc, e.as_slice()), (0, b"".as_slice()));
    assert_eq!(String::from_utf8_lossy(&o), "[p,q]\n[r,\"s\nt,u\n]\n");
}

#[test]
fn i14_getline_from_pipe_returns_record_ended_by_unclosed_quote() {
    let work = Work::new("i14");
    work.write("u.csv", b"p,q\nr,\"s\nt,u\n");
    let (o, e, rc) = both(
        &[
            "--csv",
            "BEGIN { c = \"cat u.csv\"; while ((c | getline) > 0) print \"[\" $0 \"]\" }",
        ],
        b"",
        Some(work.path()),
        "C",
    );
    assert_eq!((rc, e.as_slice()), (0, b"".as_slice()));
    assert_eq!(String::from_utf8_lossy(&o), "[p,q]\n[r,\"s\nt,u\n]\n");
}

#[test]
fn i15_getline_from_main_input_returns_last_record_without_newline() {
    stdout_ok(
        &[
            "--csv",
            "{ while ((r = getline v) > 0) print \"[\" v \"]\" }",
        ],
        b"a,b\nc,d",
        "[c,d]\n",
    );
}

#[test]
fn i16_main_input_returns_last_record_without_newline() {
    stdout_ok(
        &["--csv", "{ print \"[\" $0 \"]\" }"],
        b"a,b\nc,d",
        "[a,b]\n[c,d]\n",
    );
}

// -------------------------------------------------------------- J. output

#[test]
fn j1_print_writes_dollar0_with_quotes() {
    stdout_ok(&["--csv", "{ print }"], b"\"a,b\",c\n", "\"a,b\",c\n");
}

#[test]
fn j2_print_fields_joins_with_ofs() {
    stdout_ok(
        &["--csv", "{ print $1, $2 }"],
        b"\"a,b\",\"c\"\"d\"\n",
        "a,b c\"d\n",
    );
}

#[test]
fn j3_printf_does_not_quote_fields() {
    stdout_ok(
        &["--csv", "{ printf \"%s|%s\\n\", $1, $2 }"],
        b"\"a,b\",\"c\"\"d\"\n",
        "a,b|c\"d\n",
    );
}

#[test]
fn j4_print_to_pipe_after_crlf() {
    // `cat -A` is GNU-only; macOS `cat` has `-e`, which also marks the
    // end of the line with `$` and would show a leftover CR as `^M`.
    stdout_ok(&["--csv", "{ print | \"cat -e\" }"], b"a,b\r\n", "a,b$\n");
}

#[test]
fn j5_print_to_file_keeps_embedded_newline() {
    let work = Work::new("j5");
    let (o, e, rc) = both(
        &[
            "--csv",
            "{ print > \"o.txt\"; close(\"o.txt\") } END { while ((getline l < \"o.txt\") > 0) print \"saved:[\" l \"]\" }",
        ],
        b"\"a\nb\",c\n",
        Some(work.path()),
        "C",
    );
    assert_eq!((rc, e.as_slice()), (0, b"".as_slice()));
    assert_eq!(String::from_utf8_lossy(&o), "saved:[\"a\nb\",c]\n");
}

#[test]
fn j6_print_rebuilt_record_is_not_requoted() {
    stdout_ok(
        &["--csv", "{ $1 = \"x,y\"; print $0 }"],
        b"a,b\n",
        "x,y b\n",
    );
}

// ----------------------------------------------------------- K. --csv-sep

#[test]
fn k1_csv_sep_semicolon() {
    stdout_ok(
        &["--csv-sep", ";", "{ print \"<\" $2 \">\", NF }"],
        b"a;\"b;c\";d\n",
        "<b;c> 3\n",
    );
}

#[test]
fn k2_csv_sep_equals_form() {
    stdout_ok(
        &["--csv-sep=;", "{ print \"<\" $2 \">\", NF }"],
        b"a;\"b;c\";d\n",
        "<b;c> 3\n",
    );
}

#[test]
fn k3_csv_and_csv_sep_together() {
    stdout_ok(
        &["--csv", "--csv-sep", ";", "{ print \"<\" $2 \">\", NF }"],
        b"a;\"b;c\";d\n",
        "<b;c> 3\n",
    );
}

#[test]
fn k4_csv_sep_backslash_t_means_tab() {
    stdout_ok(
        &["--csv-sep", "\\t", "{ print NF }"],
        b"a\t\"b\tc\"\td\n",
        "3\n",
    );
}

#[test]
fn k5_csv_sep_records_still_span_quoted_newlines() {
    stdout_ok(
        &["--csv-sep", ";", "{ print NR }"],
        b"a;\"b\nc\";d\ne;f\n",
        "1\n2\n",
    );
}

#[test]
fn k6_split_without_separator_uses_csv_sep() {
    stdout_ok(
        &[
            "--csv-sep",
            ";",
            "BEGIN { n = split(\"a;\\\"b;c\\\"\", x); print n, x[2] }",
        ],
        b"",
        "2 b;c\n",
    );
}

#[test]
fn k7_split_with_explicit_semicolon_is_plain() {
    stdout_ok(
        &[
            "--csv-sep",
            ";",
            "BEGIN { n = split(\"a;b\", x, \";\"); print n, \"[\" x[1] \"]\" }",
        ],
        b"",
        "2 [a]\n",
    );
}

#[test]
fn k8_rebuild_still_uses_ofs() {
    stdout_ok(
        &["--csv-sep", ";", "{ $2 = \"x\"; print $0 }"],
        b"a;b;c\n",
        "a x c\n",
    );
}

#[test]
fn k9_comma_is_ordinary_when_separator_is_semicolon() {
    stdout_ok(
        &["--csv-sep", ";", SHOW],
        b"a,b;c\n",
        "NR=1 NF=2 [a,b;c] <a,b> <c>\n",
    );
}

#[test]
fn k10_dash_f_does_not_set_the_csv_separator() {
    let (o, e, rc) = both_c(&["--csv-sep", ";", "-F", ":", "{ print NF }"], b"a;b\n");
    assert_eq!(rc, 0);
    assert_eq!(String::from_utf8_lossy(&o), "2\n");
    let err = String::from_utf8_lossy(&e);
    assert!(
        err.contains(
            "setting FS has no effect with --csv-sep, because fields are separated by the character given to --csv-sep"
        ),
        "{err}"
    );
}

const CSV_SEP_USAGE: &str = "usage: hawkr [-F fs][-v var=value][-f progfile | 'prog'][file ...]\n";

#[test]
fn k11_empty_csv_sep_is_an_error() {
    csv_sep_error(
        &["--csv-sep", "", "{ print NF }"],
        "hawkr: --csv-sep needs a separator, but the value given is empty\n",
    );
}

#[test]
fn k12_multichar_csv_sep_is_an_error() {
    csv_sep_error(
        &["--csv-sep", ";;", "{ print NF }"],
        "hawkr: --csv-sep takes one single-byte character, such as ';', or '\\t' for a tab\n",
    );
}

#[test]
fn k13_quote_csv_sep_is_an_error() {
    csv_sep_error(
        &["--csv-sep", "\"", "{ print NF }"],
        "hawkr: --csv-sep can't be a double quote, because quotes mark quoted fields\n",
    );
}

#[test]
fn k14_missing_csv_sep_value_is_an_error() {
    csv_sep_error(
        &["--csv-sep"],
        "hawkr: --csv-sep needs a separator after it, for example --csv-sep ';'\n",
    );
}

#[test]
fn k15_conflicting_csv_sep_values_are_an_error() {
    csv_sep_error(
        &["--csv-sep", ";", "--csv-sep", "|", "{ print NF }"],
        "hawkr: --csv-sep was given twice, with different separators; give it once\n",
    );
}

/// `--csv-sep` command-line errors: exit 2 and the approved message plus usage.
fn csv_sep_error(args: &[&str], message: &str) {
    let (_, e, rc) = both_c(args, b"");
    assert_eq!(rc, 2, "exit for {args:?}");
    let err = String::from_utf8_lossy(&e);
    assert_eq!(
        err,
        format!("{message}{CSV_SEP_USAGE}"),
        "stderr for {args:?}"
    );
}

#[test]
fn k16_csv_sep_comma_is_the_same_as_csv() {
    stdout_ok(&["--csv-sep", ",", "{ print NF }"], b"a,b\n", "2\n");
}

#[test]
fn k17_csv_sep_still_strips_crlf() {
    stdout_ok(
        &["--csv-sep", ";", SHOW],
        b"a;b\r\n",
        "NR=1 NF=2 [a;b] <a> <b>\n",
    );
}

// Extra cases named by the approved --csv-sep rules, beyond the K table.
#[test]
fn csv_sep_literal_tab_is_accepted() {
    stdout_ok(
        &["--csv-sep", "\t", "{ print NF }"],
        b"a\t\"b\tc\"\td\n",
        "3\n",
    );
}

#[test]
fn csv_sep_utf8_e_acute_is_an_error() {
    csv_sep_error(
        &["--csv-sep", "é", "{ print NF }"],
        "hawkr: --csv-sep takes one single-byte character, such as ';', or '\\t' for a tab\n",
    );
}

#[test]
fn csv_sep_newline_is_an_error() {
    csv_sep_error(
        &["--csv-sep", "\n", "{ print NF }"],
        "hawkr: --csv-sep can't be a line break, because line breaks end records\n",
    );
}

#[test]
fn csv_sep_cr_is_an_error() {
    csv_sep_error(
        &["--csv-sep", "\r", "{ print NF }"],
        "hawkr: --csv-sep can't be a carriage return, because it's part of a Windows line ending\n",
    );
}

#[test]
fn csv_sep_same_value_twice_is_fine() {
    stdout_ok(
        &["--csv-sep", ";", "--csv-sep", ";", "{ print NF }"],
        b"a;b\n",
        "2\n",
    );
}
