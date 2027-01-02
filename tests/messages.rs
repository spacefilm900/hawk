//! Full stderr of the approved Phase 3 messages.
//!
//! Each test runs the real binary and compares stderr exactly, including
//! the source line and the caret.  The same cases are also run on both
//! engines, which must print the same diagnostics.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn hawkr(args: &[&str], input: &str, walk: bool) -> (String, i32) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hawkr"));
    cmd.env("LC_ALL", "C")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Choose the engine explicitly every time: "0" picks the tree walker and
    // anything else picks the bytecode VM. Setting it (rather than removing it)
    // also overrides a HAWKR_VM or HAWK_VM value inherited from the shell.
    cmd.env("HAWKR_VM", if walk { "0" } else { "1" });
    let mut child = cmd.spawn().expect("hawkr runs");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code().unwrap_or(-1),
    )
}

fn check(args: &[&str], input: &str, stderr: &str, status: i32) {
    for walk in [false, true] {
        let (err, rc) = hawkr(args, input, walk);
        assert_eq!(rc, status, "status for {args:?} walk={walk}\n{err}");
        assert_eq!(err, stderr, "stderr for {args:?} walk={walk}");
    }
}

fn usage(msg: &str) -> String {
    format!("hawkr: {msg}\nusage: hawkr [-F fs][-v var=value][-f progfile | 'prog'][file ...]\n")
}

#[test]
fn command_line_messages() {
    check(
        &["-v"],
        "",
        &usage("-v needs a value after it, for example -v limit=10"),
        2,
    );
    check(
        &["-F"],
        "",
        &usage("-F needs a value after it, for example -F ':'"),
        2,
    );
    check(
        &["-f"],
        "",
        &usage("-f needs a file name after it, for example -f prog.awk"),
        2,
    );
    check(
        &["-v", "bad", "BEGIN { }"],
        "",
        &usage("-v needs name=value, for example -v limit=10, but got 'bad'"),
        2,
    );
    check(
        &["--bogus", "BEGIN { }"],
        "",
        &usage("unknown option --bogus; run hawkr --help to see the options"),
        2,
    );
    check(
        &["-f", "missing.awk"],
        "",
        &usage("can't read program file missing.awk: No such file or directory"),
        2,
    );
    check(&[], "", &usage("no program given"), 2);
}

#[test]
fn syntax_messages() {
    check(
        &["BEGIN { print \"abc }"],
        "",
        "hawkr: syntax error at line 1, column 15: this string has no closing \"\n    BEGIN { print \"abc }\n                  ^\nhint: a string must end on the line where it starts; use \\n for a line break\n",
        2,
    );
    check(
        &["BEGIN { print /abc }"],
        "",
        "hawkr: syntax error at line 1, column 15: this regular expression has no closing /\n    BEGIN { print /abc }\n                  ^\nhint: to match a / inside it, write \\/\n",
        2,
    );
    check(
        &["BEGIN { @ }"],
        "",
        "hawkr: syntax error at line 1, column 9: '@' isn't part of the AWK language\n    BEGIN { @ }\n            ^\n",
        2,
    );
    check(
        &["BEGIN { é }"],
        "",
        "hawkr: syntax error at line 1, column 9: 'é' isn't part of the AWK language\n    BEGIN { é }\n            ^\n",
        2,
    );
    check(
        &["BEGIN { if x }"],
        "",
        "hawkr: syntax error at line 1, column 12: expected '(' after if, but found 'x'\n    BEGIN { if x }\n               ^\n",
        2,
    );
    check(
        &["BEGIN { x = (1, 2) }"],
        "",
        "hawkr: syntax error at line 1, column 13: a list in brackets, such as (1, 2), can only be used before 'in', as in (i, j) in arr, or after print\n    BEGIN { x = (1, 2) }\n                ^\n",
        2,
    );
    check(
        &["function f(x) { return x } BEGIN { f (1) }"],
        "",
        "hawkr: syntax error at line 1, column 36: there must be no space between a function name and its '(': write f(1), not f (1)\n    function f(x) { return x } BEGIN { f (1) }\n                                       ^\n",
        2,
    );
    check(
        &["function f(x) { return x } BEGIN { print f }"],
        "",
        "hawkr: syntax error at line 1, column 42: 'f' is a function, so it can't be used as a variable or array\n    function f(x) { return x } BEGIN { print f }\n                                             ^\n",
        2,
    );
    check(
        &["function g() { } function f(g) { }"],
        "",
        "hawkr: syntax error at line 1, column 29: parameter 'g' of function f has the same name as a function; rename the parameter\n    function g() { } function f(g) { }\n                                ^\n",
        2,
    );
    check(
        &["func f() { }"],
        "",
        "hawkr: syntax error at line 1, column 1: 'func' isn't part of POSIX AWK; write 'function' instead\n    func f() { }\n    ^\n",
        2,
    );
    check(
        &["/a/, { print }"],
        "",
        "hawkr: syntax error at line 1, column 6: a range pattern needs a second pattern after the ',', as in /start/, /end/\n    /a/, { print }\n         ^\n",
        2,
    );
    check(
        &["/a/ )"],
        "",
        "hawkr: syntax error at line 1, column 5: after a pattern, expected '{' or a new line, but found ')'\n    /a/ )\n        ^\n",
        2,
    );
    check(
        &["function 1() { }"],
        "",
        "hawkr: syntax error at line 1, column 10: expected a function name after 'function', but found '1'\n    function 1() { }\n             ^\n",
        2,
    );
    check(
        &["function FILENAME() { }"],
        "",
        "hawkr: syntax error at line 1, column 10: FILENAME is a built-in variable, so it can't be a function name\n    function FILENAME() { }\n             ^\n",
        2,
    );
    check(
        &["function f() { } function f() { }"],
        "",
        "hawkr: syntax error at line 1, column 27: function f is already defined on line 1, column 10\n    function f() { } function f() { }\n                              ^\n",
        2,
    );
    check(
        &["function f(1) { }"],
        "",
        "hawkr: syntax error at line 1, column 12: expected a parameter name, but found '1'\n    function f(1) { }\n               ^\n",
        2,
    );
    check(
        &["function f(f) { }"],
        "",
        "hawkr: syntax error at line 1, column 12: function f has a parameter also called f; rename the parameter\n    function f(f) { }\n               ^\n",
        2,
    );
    check(
        &["function f(FILENAME) { }"],
        "",
        "hawkr: syntax error at line 1, column 12: FILENAME is a built-in variable, so it can't be a parameter of function f\n    function f(FILENAME) { }\n               ^\n",
        2,
    );
    check(
        &["function f(x, x) { }"],
        "",
        "hawkr: syntax error at line 1, column 15: parameter x appears twice in function f\n    function f(x, x) { }\n                  ^\n",
        2,
    );
    check(
        &["BEGIN { print 1"],
        "",
        "hawkr: syntax error at line 1, column 16: the program ended before the '{' on line 1, column 7 was closed\n    BEGIN { print 1\n                   ^\nhint: add a '}' to close it\n",
        2,
    );
    check(
        &["{ x ) }"],
        "",
        "hawkr: syntax error at line 1, column 5: unexpected ')'\n    { x ) }\n        ^\n",
        2,
    );
    check(
        &["BEGIN { break }"],
        "",
        "hawkr: syntax error at line 1, column 9: break can only be used inside a loop (while, do or for)\n    BEGIN { break }\n            ^\n",
        2,
    );
    check(
        &["BEGIN { continue }"],
        "",
        "hawkr: syntax error at line 1, column 9: continue can only be used inside a loop (while, do or for)\n    BEGIN { continue }\n            ^\n",
        2,
    );
    check(
        &["BEGIN { next }"],
        "",
        "hawkr: syntax error at line 1, column 9: next can't be used in a BEGIN action, because no input has been read yet\n    BEGIN { next }\n            ^\n",
        2,
    );
    check(
        &["END { next }"],
        "",
        "hawkr: syntax error at line 1, column 7: next can't be used in an END action, because all the input has been read\n    END { next }\n          ^\n",
        2,
    );
    check(
        &["BEGIN { nextfile }"],
        "",
        "hawkr: syntax error at line 1, column 9: nextfile can't be used in a BEGIN action, because no input has been read yet\n    BEGIN { nextfile }\n            ^\n",
        2,
    );
    check(
        &["function f() { nextfile }"],
        "",
        "hawkr: syntax error at line 1, column 16: nextfile can't be used inside a function (here, function f)\n    function f() { nextfile }\n                   ^\n",
        2,
    );
    check(
        &["BEGIN { return 1 }"],
        "",
        "hawkr: syntax error at line 1, column 9: return can only be used inside a function\n    BEGIN { return 1 }\n            ^\n",
        2,
    );
    check(
        &["BEGIN { 1 = 2 }"],
        "",
        "hawkr: syntax error at line 1, column 11: only a variable, an array element or a field can be assigned to\n    BEGIN { 1 = 2 }\n              ^\n",
        2,
    );
    check(
        &["BEGIN { ++1 }"],
        "",
        "hawkr: syntax error at line 1, column 9: ++ only works on a variable, an array element or a field\n    BEGIN { ++1 }\n            ^\n",
        2,
    );
    check(
        &["BEGIN { --1 }"],
        "",
        "hawkr: syntax error at line 1, column 9: -- only works on a variable, an array element or a field\n    BEGIN { --1 }\n            ^\n",
        2,
    );
    check(
        &["{ print ( }"],
        "",
        "hawkr: syntax error at line 1, column 11: unexpected '}'\n    { print ( }\n              ^\n",
        2,
    );
    check(
        &["BEGIN { print sqrt 4 }"],
        "",
        "hawkr: syntax error at line 1, column 15: sqrt needs brackets, as in sqrt(4)\n    BEGIN { print sqrt 4 }\n                  ^\n",
        2,
    );
    check(
        &["BEGIN { print substr(\"a\") }"],
        "",
        "hawkr: syntax error at line 1, column 15: substr takes 2 or 3 arguments, but is given 1\n    BEGIN { print substr(\"a\") }\n                  ^\n",
        2,
    );
    check(
        &["BEGIN { print index(\"a\") }"],
        "",
        "hawkr: syntax error at line 1, column 15: index takes 2 arguments, but is given 1\n    BEGIN { print index(\"a\") }\n                  ^\n",
        2,
    );
    check(
        &["BEGIN { split(\"a b\", (\"a\")) }"],
        "",
        "hawkr: syntax error at line 1, column 9: the second argument to split must be an array name, as in split(s, parts)\n    BEGIN { split(\"a b\", (\"a\")) }\n            ^\n",
        2,
    );
    check(
        &["BEGIN { sub(/a/, \"b\", \"a\") }"],
        "",
        "hawkr: syntax error at line 1, column 9: the third argument to sub must be a variable, an array element or a field, because sub changes it\n    BEGIN { sub(/a/, \"b\", \"a\") }\n            ^\n",
        2,
    );
    check(
        &["BEGIN { gsub(/a/, \"b\", \"a\") }"],
        "",
        "hawkr: syntax error at line 1, column 9: the third argument to gsub must be a variable, an array element or a field, because gsub changes it\n    BEGIN { gsub(/a/, \"b\", \"a\") }\n            ^\n",
        2,
    );
}

#[test]
fn too_many_function_arguments_warns_and_runs() {
    check(
        &["function f(x) { return x } BEGIN { f(1, 2) }"],
        "",
        "hawkr: warning at line 1, column 36: function f accepts only 1 value but is given 2 values; the extra one is not used\n    function f(x) { return x } BEGIN { f(1, 2) }\n                                       ^\n",
        0,
    );
}

#[test]
fn runtime_messages() {
    check(
        &["BEGIN { a[1]=1; print a }"],
        "",
        "hawkr: error at line 1, column 23: 'a' is an array, so it can't be used as a single value\n    before reading any input\n    BEGIN { a[1]=1; print a }\n                          ^\nhint: use an element such as a[\"key\"], or loop over it with for (k in a)\n",
        2,
    );
    check(
        &["BEGIN { a[1]=1; a=2 }"],
        "",
        "hawkr: error at line 1, column 18: 'a' is an array, so it can't be given a single value\n    before reading any input\n    BEGIN { a[1]=1; a=2 }\n                     ^\nhint: assign to an element instead, such as a[\"key\"] = 2\n",
        2,
    );
    check(
        &["BEGIN { a=1; a[1]=2 }"],
        "",
        "hawkr: error at line 1, column 14: 'a' already holds a single value, so it can't be used as an array\n    before reading any input\n    BEGIN { a=1; a[1]=2 }\n                 ^\nhint: use a different name for the array\n",
        2,
    );
    check(
        &["function f() { next } BEGIN { f() }"],
        "",
        "hawkr: error at line 1, column 16: next can't be used in a function called from a BEGIN action, because no input has been read yet\n    before reading any input\n    function f() { next } BEGIN { f() }\n                   ^\n",
        2,
    );
    check(
        &["BEGIN { NF=-1 }"],
        "",
        "hawkr: error at line 1, column 11: NF is the number of fields, so it can't be negative, but it was set to -1\n    before reading any input\n    BEGIN { NF=-1 }\n              ^\n",
        2,
    );
    check(
        &["BEGIN { print $(log(-1)) }"],
        "",
        "hawkr: error at line 1, column 15: this field number isn't a number\n    before reading any input\n    BEGIN { print $(log(-1)) }\n                  ^\n",
        2,
    );
    check(
        &["BEGIN { print $(-1) }"],
        "",
        "hawkr: error at line 1, column 15: there is no field -1; fields are numbered from 1, and $0 is the whole record\n    before reading any input\n    BEGIN { print $(-1) }\n                  ^\n",
        2,
    );
    check(
        &["BEGIN { unknown(1) }"],
        "",
        "hawkr: error at line 1, column 9: there is no function called 'unknown'\n    before reading any input\n    BEGIN { unknown(1) }\n            ^\n",
        2,
    );
    check(
        &["function f() { return f() } BEGIN { f() }"],
        "",
        "hawkr: error at line 1, column 23: functions are calling each other too deeply; a function may be calling itself without ever stopping\n    before reading any input\n    function f() { return f() } BEGIN { f() }\n                          ^\n",
        2,
    );
    check(
        &["BEGIN { print 1 / 0 }"],
        "",
        "hawkr: error at line 1, column 17: division by zero\n    before reading any input\n    BEGIN { print 1 / 0 }\n                    ^\n",
        2,
    );
    check(
        &["BEGIN { print 1 % 0 }"],
        "",
        "hawkr: error at line 1, column 17: division by zero: the number on the right of % is 0\n    before reading any input\n    BEGIN { print 1 % 0 }\n                    ^\n",
        2,
    );
    check(
        &["END { print 1 / 0 }"],
        "",
        "hawkr: error at line 1, column 15: division by zero\n    after reading all the input\n    END { print 1 / 0 }\n                  ^\n",
        2,
    );
}

#[test]
fn regex_runtime_messages() {
    let cases = [
        (
            "BEGIN { print match(\"a\", \"a|\") }",
            "hawkr: error at line 1, column 15: /a|/ isn't a valid regular expression: there is nothing on one side of a '|'\n    before reading any input\n    BEGIN { print match(\"a\", \"a|\") }\n                  ^\nhint: to match a | itself, write \\|\n",
        ),
        (
            "BEGIN { print match(\"a\", \"*a\") }",
            "hawkr: error at line 1, column 15: /*a/ isn't a valid regular expression: '*' has nothing before it to repeat\n    before reading any input\n    BEGIN { print match(\"a\", \"*a\") }\n                  ^\nhint: to match a * itself, write \\*\n",
        ),
        (
            "BEGIN { print match(\"a\", \"{2}a\") }",
            "hawkr: error at line 1, column 15: /{2}a/ isn't a valid regular expression: '{' has nothing before it to repeat\n    before reading any input\n    BEGIN { print match(\"a\", \"{2}a\") }\n                  ^\nhint: to match a { itself, write \\{\n",
        ),
        (
            "BEGIN { print match(\"a\", \"(a\") }",
            "hawkr: error at line 1, column 15: /(a/ isn't a valid regular expression: a '(' is never closed\n    before reading any input\n    BEGIN { print match(\"a\", \"(a\") }\n                  ^\nhint: add a ')', or write \\( to match a ( itself\n",
        ),
        (
            "BEGIN { print match(\"a\", \"a{2\") }",
            "hawkr: error at line 1, column 15: /a{2/ isn't a valid regular expression: a repeat count such as {2} or {2,5} is missing its closing '}'\n    before reading any input\n    BEGIN { print match(\"a\", \"a{2\") }\n                  ^\n",
        ),
        (
            "BEGIN { print match(\"a\", \"a{3,2}\") }",
            "hawkr: error at line 1, column 15: /a{3,2}/ isn't a valid regular expression: in {3,2} the second number is smaller than the first\n    before reading any input\n    BEGIN { print match(\"a\", \"a{3,2}\") }\n                  ^\nhint: write {2,3}\n",
        ),
        (
            "BEGIN { print match(\"a\", \"[a\") }",
            "hawkr: error at line 1, column 15: /[a/ isn't a valid regular expression: a '[' is never closed by ']'\n    before reading any input\n    BEGIN { print match(\"a\", \"[a\") }\n                  ^\n",
        ),
        (
            "BEGIN { print match(\"a\", \"[a-[:digit:]]\") }",
            "hawkr: error at line 1, column 15: /[a-[:digit:]]/ isn't a valid regular expression: a range can't end with a class such as [:digit:]\n    before reading any input\n    BEGIN { print match(\"a\", \"[a-[:digit:]]\") }\n                  ^\nhint: list them separately, as in [a[:digit:]]\n",
        ),
        (
            "BEGIN { print match(\"a\", \"[z-a]\") }",
            "hawkr: error at line 1, column 15: /[z-a]/ isn't a valid regular expression: the range z-a runs backwards\n    before reading any input\n    BEGIN { print match(\"a\", \"[z-a]\") }\n                  ^\nhint: write a-z\n",
        ),
        (
            "BEGIN { print match(\"a\", \"[9-0]\") }",
            "hawkr: error at line 1, column 15: /[9-0]/ isn't a valid regular expression: the range 9-0 runs backwards\n    before reading any input\n    BEGIN { print match(\"a\", \"[9-0]\") }\n                  ^\nhint: write 0-9\n",
        ),
        (
            "BEGIN { print match(\"a\", \"[[:alpha]\") }",
            "hawkr: error at line 1, column 15: /[[:alpha]/ isn't a valid regular expression: '[:' is never closed by ':]'\n    before reading any input\n    BEGIN { print match(\"a\", \"[[:alpha]\") }\n                  ^\n",
        ),
        (
            "BEGIN { print match(\"a\", \"[[:bogus:]]\") }",
            "hawkr: error at line 1, column 15: /[[:bogus:]]/ isn't a valid regular expression: there is no class called [:bogus:]; the classes are alnum, alpha, blank, cntrl, digit, graph, lower, print, punct, space, upper and xdigit\n    before reading any input\n    BEGIN { print match(\"a\", \"[[:bogus:]]\") }\n                  ^\n",
        ),
        (
            "BEGIN { print match(\"a\", \"[[.ab.]]\") }",
            "hawkr: error at line 1, column 15: /[[.ab.]]/ isn't a valid regular expression: hawkr supports only a single character inside [. .] and [= =], as in [.a.], so [.ab.] can't be used\n    before reading any input\n    BEGIN { print match(\"a\", \"[[.ab.]]\") }\n                  ^\n",
        ),
        (
            "BEGIN { print match(\"a\", \"a{99999}\") }",
            "hawkr: error at line 1, column 15: /a{99999}/ isn't a valid regular expression: a repeat count can't be more than 32767\n    before reading any input\n    BEGIN { print match(\"a\", \"a{99999}\") }\n                  ^\n",
        ),
        (
            "BEGIN { print match(\"a\", \"(a{1000}){1001}\") }",
            "hawkr: error at line 1, column 15: /(a{1000}){1001}/ isn't a valid regular expression: it is too big for hawkr to handle\n    before reading any input\n    BEGIN { print match(\"a\", \"(a{1000}){1001}\") }\n                  ^\nhint: use smaller repeat counts\n",
        ),
    ];
    for (prog, stderr) in cases {
        check(&[prog], "", stderr, 2);
    }
}

#[test]
fn input_and_io_messages() {
    check(
        &["{ print }", "missing.txt"],
        "",
        "hawkr: can't read input file missing.txt: No such file or directory\n",
        2,
    );
    let dir = std::env::temp_dir().join(format!("hawkr-msg-dir-{}", std::process::id()));
    let _ = fs::create_dir(&dir);
    let (err, rc) = hawkr(&["{ print }"], "", false);
    let _ = err;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hawkr"));
    let out = cmd
        .env("LC_ALL", "C")
        .args(["{ print }"])
        .stdin(fs::File::open(&dir).unwrap())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "hawkr: can't read standard input: Is a directory\n"
    );
    let _ = fs::remove_dir(&dir);
    let _ = rc;

    check(
        &["BEGIN { print \"x\" > \"\" }"],
        "",
        "hawkr: error at line 1, column 19: this output redirection has an empty file name\n    before reading any input\n    BEGIN { print \"x\" > \"\" }\n                      ^\nhint: check that the variable holding the file name has a value\n",
        2,
    );
    check(
        &["BEGIN { getline x < \"\" }"],
        "",
        "hawkr: error at line 1, column 19: this getline has an empty file name\n    before reading any input\n    BEGIN { getline x < \"\" }\n                      ^\nhint: check that the variable holding the file name has a value\n",
        2,
    );
    if std::path::Path::new("/dev/full").exists() {
        check(
            &["BEGIN { print \"x\" > \"/dev/full\" }"],
            "",
            "hawkr: error at line 1, column 9: can't write to /dev/full: No space left on device\n    after reading all the input\n    BEGIN { print \"x\" > \"/dev/full\" }\n            ^\n",
            2,
        );
    }
    check(
        &["BEGIN { print \"x\" > \"no-such-dir/out.txt\" }"],
        "",
        "hawkr: error at line 1, column 19: can't open no-such-dir/out.txt for writing: No such file or directory\n    before reading any input\n    BEGIN { print \"x\" > \"no-such-dir/out.txt\" }\n                      ^\n",
        2,
    );
}

#[test]
fn printf_warning_once_per_statement() {
    check(
        &["{ printf \"%s %s\\n\", $1 }"],
        "a\nb\n",
        "hawkr: warning at line 1, column 3: this printf format asks for 2 values but is given only 1; the missing one is printed as empty\n    { printf \"%s %s\\n\", $1 }\n      ^\n",
        0,
    );
}

#[test]
fn syntax_error_from_a_program_file_names_the_file() {
    let path = std::env::temp_dir().join(format!("hawkr-msg-{}.awk", std::process::id()));
    fs::write(&path, "BEGIN { print ) }\n").unwrap();
    let shown = path.to_string_lossy();
    let stderr = format!(
        "hawkr: syntax error in {shown} at line 1, column 15: unexpected ')'\n    BEGIN {{ print ) }}\n                  ^\n"
    );
    check(&["-f", path.to_str().unwrap()], "", &stderr, 2);
    let _ = fs::remove_file(&path);
}

#[test]
fn runtime_error_names_the_input_record() {
    let dir = std::env::temp_dir();
    let prog = dir.join(format!("hawkr-run-{}.awk", std::process::id()));
    let data = dir.join(format!("hawkr-run-{}.txt", std::process::id()));
    fs::write(&prog, "{\n  print 1 / 0\n}\n").unwrap();
    fs::write(&data, "a\nb\n").unwrap();
    let stderr = format!(
        "hawkr: error in {} at line 2, column 11: division by zero\n    while reading record 1 of {}\n      print 1 / 0\n              ^\n",
        prog.display(),
        data.display()
    );
    check(
        &["-f", prog.to_str().unwrap(), data.to_str().unwrap()],
        "",
        &stderr,
        2,
    );
    let _ = fs::remove_file(&prog);
    let _ = fs::remove_file(&data);
}

#[test]
fn nested_program_and_output_failures() {
    let mut deep = String::from("BEGIN { print ");
    deep.push_str(&"(".repeat(6000));
    deep.push('1');
    deep.push_str(&")".repeat(6000));
    deep.push_str(" }\n");
    let path = std::env::temp_dir().join(format!("hawkr-deep-{}.awk", std::process::id()));
    fs::write(&path, &deep).unwrap();
    let line = deep.trim_end_matches('\n');
    let column = 5039usize;
    let mut caret = String::from("    ");
    caret.push_str(&" ".repeat(column - 1));
    caret.push('^');
    let stderr = format!(
        "hawkr: syntax error in {} at line 1, column {column}: the program is nested too deeply to read\n    {line}\n{caret}\nhint: move some of the inner parts into functions\n",
        path.display()
    );
    check(&["-f", path.to_str().unwrap()], "", &stderr, 2);
    let _ = fs::remove_file(&path);

    if !std::path::Path::new("/dev/full").exists() {
        return;
    }
    let out = Command::new(env!("CARGO_BIN_EXE_hawkr"))
        .env("LC_ALL", "C")
        .args(["BEGIN { print 1 }"])
        .stdout(
            fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .unwrap(),
        )
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "hawkr: can't write to standard output: No space left on device\n"
    );

    let help = Command::new(env!("CARGO_BIN_EXE_hawkr"))
        .args(["--help"])
        .stdout(
            fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .unwrap(),
        )
        .output()
        .unwrap();
    assert_eq!(help.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&help.stderr),
        "hawkr: can't write to standard output: No space left on device\n"
    );
}

#[test]
fn compound_array_division_points_at_the_operator() {
    check(
        &["BEGIN { A[1] /= 0 }"],
        "",
        "hawkr: error at line 1, column 14: division by zero\n    before reading any input\n    BEGIN { A[1] /= 0 }\n                 ^\n",
        2,
    );
}

#[test]
fn review_locations_stay_on_the_failing_construct() {
    check(
        &["{ if (NR == 1) next; print 1/0 }"],
        "a\nb\n",
        "hawkr: error at line 1, column 29: division by zero\n    while reading record 2 of standard input\n    { if (NR == 1) next; print 1/0 }\n                                ^\n",
        2,
    );
    check(
        &["BEGIN { print \"previous\"; if (sprintf(\"%s%s\")) print 1 }"],
        "",
        "hawkr: warning at line 1, column 31: this sprintf format asks for 2 values but is given only 0; the missing ones are treated as empty\n    BEGIN { print \"previous\"; if (sprintf(\"%s%s\")) print 1 }\n                                  ^\n",
        0,
    );
    let nested = "hawkr: warning at line 1, column 15: this sprintf format asks for 2 values but is given only 1; the missing one is treated as empty\n    BEGIN { print sprintf(\"%s%s\", sprintf(\"%s\")) }\n                  ^\nhawkr: warning at line 1, column 31: this sprintf format asks for 1 value but is given only 0; the missing one is treated as empty\n    BEGIN { print sprintf(\"%s%s\", sprintf(\"%s\")) }\n                                  ^\n";
    check(
        &["BEGIN { print sprintf(\"%s%s\", sprintf(\"%s\")) }"],
        "",
        nested,
        0,
    );
    check(
        &["function f() { printf \"%s\" } BEGIN { f() }"],
        "",
        "hawkr: warning at line 1, column 16: this printf format asks for 1 value but is given only 0; the missing one is printed as empty\n    function f() { printf \"%s\" } BEGIN { f() }\n                   ^\n",
        0,
    );
    if std::path::Path::new("/dev/full").exists() {
        check(
            &["BEGIN { print \"x\" > \"/dev/full\"; x = 1 }"],
            "",
            "hawkr: error at line 1, column 9: can't write to /dev/full: No space left on device\n    after reading all the input\n    BEGIN { print \"x\" > \"/dev/full\"; x = 1 }\n            ^\n",
            2,
        );
    }
    check(
        &["BEGIN { print !(1, 2) in a }"],
        "",
        "hawkr: syntax error at line 1, column 16: a list in brackets, such as (1, 2), can only be used before 'in', as in (i, j) in arr, or after print\n    BEGIN { print !(1, 2) in a }\n                   ^\n",
        2,
    );
    check(
        &["BEGIN {\t@ }"],
        "",
        "hawkr: syntax error at line 1, column 9: '@' isn't part of the AWK language\n    BEGIN {\t@ }\n           \t^\n",
        2,
    );
}

#[test]
fn unexpected_invalid_byte_is_shown_unchanged() {
    let child = Command::new(env!("CARGO_BIN_EXE_hawkr"))
        .env("LC_ALL", "C")
        .arg({
            use std::os::unix::ffi::OsStrExt;
            std::ffi::OsStr::from_bytes(b"BEGIN { \xff }")
        })
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        out.stderr,
        b"hawkr: syntax error at line 1, column 9: '\xff' isn't part of the AWK language\n    BEGIN { \xff }\n            ^\n"
    );
}

#[test]
fn review_followups_keep_the_approved_locations() {
    check(
        &["BEGIN { print match(\"a\", \"[z--]\") }"],
        "",
        "hawkr: error at line 1, column 15: /[z--]/ isn't a valid regular expression: the range z-- runs backwards\n    before reading any input\n    BEGIN { print match(\"a\", \"[z--]\") }\n                  ^\nhint: write --z\n",
        2,
    );
    check(
        &["function f() { print \"inner\"; return \"outer\" } BEGIN { print f() > \"\" }"],
        "",
        "hawkr: error at line 1, column 66: this output redirection has an empty file name\n    before reading any input\n    function f() { print \"inner\"; return \"outer\" } BEGIN { print f() > \"\" }\n                                                                     ^\nhint: check that the variable holding the file name has a value\n",
        2,
    );
    if std::path::Path::new("/dev/full").exists() {
        check(
            &["BEGIN { print getline > \"/dev/full\" }"],
            "",
            "hawkr: error at line 1, column 9: can't write to /dev/full: No space left on device\n    after reading all the input\n    BEGIN { print getline > \"/dev/full\" }\n            ^\n",
            2,
        );
    }
    check(
        &["function fmt() { printf \"\"; return \"%s\" } BEGIN { printf fmt() }"],
        "",
        "hawkr: warning at line 1, column 51: this printf format asks for 1 value but is given only 0; the missing one is printed as empty\n    function fmt() { printf \"\"; return \"%s\" } BEGIN { printf fmt() }\n                                                      ^\n",
        0,
    );
}

#[test]
fn read_error_keeps_invalid_filename_bytes() {
    use std::os::unix::ffi::OsStrExt;
    let mut dir_name = format!("hawkr-read-{}-", std::process::id()).into_bytes();
    dir_name.push(0xff);
    let dir = std::env::temp_dir().join(std::ffi::OsStr::from_bytes(&dir_name));
    // macOS rejects a file name that is not valid UTF-8.
    if fs::create_dir(&dir).is_err() {
        return;
    }
    let child = Command::new(env!("CARGO_BIN_EXE_hawkr"))
        .env("LC_ALL", "C")
        .arg("{ print }")
        .arg(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let _ = fs::remove_dir(&dir);
    assert_eq!(out.status.code(), Some(2));
    let mut want = b"hawkr: can't read input file ".to_vec();
    want.extend_from_slice(dir.as_os_str().as_bytes());
    want.extend_from_slice(b": Is a directory\n");
    assert_eq!(out.stderr, want);
}

#[test]
fn getline_read_failure_points_at_the_operator() {
    if !std::path::Path::new("/proc/self/mem").exists() {
        return;
    }
    check(
        &["BEGIN { print (getline x < \"/proc/self/mem\") }"],
        "",
        "hawkr: error at line 1, column 26: can't read input file /proc/self/mem: Input/output error\n    before reading any input\n    BEGIN { print (getline x < \"/proc/self/mem\") }\n                             ^\n",
        2,
    );
    check(
        &["{ print }", "/proc/self/mem"],
        "",
        "hawkr: can't read input file /proc/self/mem: Input/output error\n",
        2,
    );
}

#[test]
fn printf_warning_write_failure_stops_the_program() {
    if !std::path::Path::new("/dev/full").exists() {
        return;
    }
    for walk in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_hawkr"));
        cmd.env("LC_ALL", "C")
            .arg("BEGIN { printf \"%s\" }")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(std::fs::File::create("/dev/full").unwrap()));
        // Set the engine explicitly, as the `hawkr` helper above does, so an
        // inherited HAWKR_VM=0 can't make both runs use the tree walker.
        cmd.env("HAWKR_VM", if walk { "0" } else { "1" });
        let status = cmd.status().unwrap();
        assert_eq!(status.code(), Some(2), "walk={walk}");
    }
}

#[test]
fn nested_print_write_failure_stays_on_the_outer_print() {
    if !std::path::Path::new("/dev/full").exists() {
        return;
    }
    let prog = "function f() { print \"inner\"; return \"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\" } BEGIN { print f() > \"/dev/full\" }";
    check(
        &[prog],
        "",
        "hawkr: error at line 1, column 115: can't write to /dev/full: No space left on device\n    after reading all the input\n    function f() { print \"inner\"; return \"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\" } BEGIN { print f() > \"/dev/full\" }\n                                                                                                                      ^\n",
        2,
    );
}

#[test]
fn missing_span_omits_the_column_and_the_caret() {
    let err = hawkr::error::Error::syntax("unexpected ')'", 4);
    let diag = hawkr::diagnostic::describe(
        &err,
        None,
        &hawkr::source::SourceMap::command_line(b"BEGIN { print ) }"),
        None,
    );
    let text = hawkr::diagnostic::render(
        hawkr::diagnostic::Shape::Syntax,
        err.message().as_ref(),
        Some(&diag),
        None,
    );
    assert_eq!(
        String::from_utf8(text).unwrap(),
        "hawkr: syntax error at line 4: unexpected ')'\n"
    );
}

#[test]
fn builtin_without_parentheses_points_at_the_builtin() {
    check(
        &["BEGIN { x = substr }"],
        "",
        "hawkr: syntax error at line 1, column 13: substr needs brackets, as in substr(s, 2, 3)\n    BEGIN { x = substr }\n                ^\n",
        2,
    );
}

#[test]
fn getline_source_print_keeps_its_location_for_a_deferred_write_error() {
    if !std::path::Path::new("/dev/full").exists() {
        return;
    }
    let prog = "function source() { print \"x\" > \"/dev/full\"; return \"/dev/null\" }\nBEGIN { getline x < source() }";
    let (err, rc) = hawkr(&[prog], "", true);
    assert_eq!(rc, 2, "{err}");
    assert_eq!(
        err,
        "hawkr: error at line 1, column 21: can't write to /dev/full: No space left on device\n    after reading all the input\n    function source() { print \"x\" > \"/dev/full\"; return \"/dev/null\" }\n                        ^\n"
    );
}

#[test]
fn getline_source_print_keeps_its_location_on_both_engines() {
    if !std::path::Path::new("/dev/full").exists() {
        return;
    }
    let prog = "function source() { print \"x\" > \"/dev/full\"; return \"/dev/null\" }\nBEGIN { getline x < source() }";
    check(
        &[prog],
        "",
        "hawkr: error at line 1, column 21: can't write to /dev/full: No space left on device\n    after reading all the input\n    function source() { print \"x\" > \"/dev/full\"; return \"/dev/null\" }\n                        ^\n",
        2,
    );
}

#[test]
fn deferred_write_error_names_the_outer_print_after_a_stdout_destination() {
    if !std::path::Path::new("/dev/full").exists() {
        return;
    }
    let prog = "function destination() { print \"inner\"; return \"/dev/full\" } BEGIN { print \"outer\" > destination() }";
    check(
        &[prog],
        "",
        "hawkr: error at line 1, column 70: can't write to /dev/full: No space left on device\n    after reading all the input\n    function destination() { print \"inner\"; return \"/dev/full\" } BEGIN { print \"outer\" > destination() }\n                                                                         ^\n",
        2,
    );
}

#[test]
fn stdout_flush_failure_keeps_the_plain_stdout_message_after_a_file_write() {
    if !std::path::Path::new("/dev/full").exists() {
        return;
    }
    let prog = "BEGIN { print \"file\" > \"/dev/full\"; print \"stdout\" }";
    for walk in [false, true] {
        let out = Command::new(env!("CARGO_BIN_EXE_hawkr"))
            .env("LC_ALL", "C")
            .env("HAWKR_VM", if walk { "0" } else { "1" })
            .arg(prog)
            .stdout(
                fs::OpenOptions::new()
                    .write(true)
                    .open("/dev/full")
                    .unwrap(),
            )
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "walk={walk}");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "hawkr: can't write to standard output: No space left on device\n",
            "walk={walk}"
        );
    }
}

#[test]
fn deferred_write_error_names_the_inner_print_after_a_later_null_write() {
    if !std::path::Path::new("/dev/full").exists() {
        return;
    }
    let prog = "function destination() { print \"inner\" > \"/dev/full\"; return \"/dev/null\" } BEGIN { print \"outer\" > destination() }";
    check(
        &[prog],
        "",
        "hawkr: error at line 1, column 26: can't write to /dev/full: No space left on device\n    after reading all the input\n    function destination() { print \"inner\" > \"/dev/full\"; return \"/dev/null\" } BEGIN { print \"outer\" > destination() }\n                             ^\n",
        2,
    );
}

#[test]
fn getline_field_target_error_points_at_the_field() {
    check(
        &["BEGIN { getline $(-1) < \"/dev/null\" }"],
        "",
        "hawkr: error at line 1, column 17: there is no field -1; fields are numbered from 1, and $0 is the whole record\n    before reading any input\n    BEGIN { getline $(-1) < \"/dev/null\" }\n                    ^\n",
        2,
    );
}

#[test]
fn print_empty_name_keeps_the_redirect_span_after_destination_evaluation() {
    check(
        &[
            "function destination() { print \"inner\"; return \"\" } BEGIN { print \"outer\" > destination() }",
        ],
        "",
        "hawkr: error at line 1, column 75: this output redirection has an empty file name\n    before reading any input\n    function destination() { print \"inner\"; return \"\" } BEGIN { print \"outer\" > destination() }\n                                                                              ^\nhint: check that the variable holding the file name has a value\n",
        2,
    );
}

#[test]
fn getline_empty_name_keeps_the_getline_span_after_source_evaluation() {
    check(
        &["function source() { print \"inner\"; return \"\" } BEGIN { getline x < source() }"],
        "",
        "hawkr: error at line 1, column 66: this getline has an empty file name\n    before reading any input\n    function source() { print \"inner\"; return \"\" } BEGIN { getline x < source() }\n                                                                     ^\nhint: check that the variable holding the file name has a value\n",
        2,
    );
}

#[test]
fn vm_nextfile_does_not_keep_its_span_for_a_later_error() {
    let dir = std::env::temp_dir().join(format!("hawkr-nextfile-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let first = dir.join("first");
    let second = dir.join("second");
    fs::write(&first, "one\n").unwrap();
    fs::write(&second, "two\n").unwrap();
    let first = first.to_str().unwrap();
    let second = second.to_str().unwrap();
    let prog = "NR==1 { nextfile } { x = 1 / 0 }";
    let want = format!(
        "hawkr: error at line 1, column 28: division by zero\n    while reading record 1 of {second}\n    NR==1 {{ nextfile }} {{ x = 1 / 0 }}\n                               ^\n"
    );
    check(&[prog, first, second], "", &want, 2);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn array_key_field_error_points_at_the_field() {
    check(
        &["BEGIN { a[$(-1)]++ }"],
        "",
        "hawkr: error at line 1, column 11: there is no field -1; fields are numbered from 1, and $0 is the whole record\n    before reading any input\n    BEGIN { a[$(-1)]++ }\n              ^\n",
        2,
    );
}

#[allow(dead_code)]
fn _keep_pathbuf(_: PathBuf) {}
