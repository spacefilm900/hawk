//! The bytecode engine must match the tree walker.
//!
//! The tree walker is the default.  Setting `HAWK_VM` asks hawk to compile
//! the program; a program outside the slice falls back and must still match.

use std::io::Write;
use std::process::{Command, Stdio};

fn run(vm: bool, args: &[&str], input: &str) -> (String, String, i32) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hawk"));
    cmd.env("LC_ALL", "C")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if vm {
        cmd.env("HAWK_VM", "1");
    } else {
        cmd.env_remove("HAWK_VM");
    }
    let mut child = cmd.spawn().expect("hawk runs");
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code().unwrap_or(-1),
    )
}

fn same(args: &[&str], input: &str) {
    let walk = run(false, args, input);
    let vm = run(true, args, input);
    assert_eq!(
        walk, vm,
        "tree walker and bytecode engine differed for {args:?}"
    );
}

#[test]
fn arithmetic_loop_matches() {
    same(
        &["BEGIN { s = 0; for (i = 1; i <= 1000; i++) s += i; print s }"],
        "",
    );
}

#[test]
fn volume_shape_matches() {
    let prog = r#"
    {
        characters += length($0) + 1
        words += NF
        lines++
        count = split(tolower($0), parts, /[^a-z']+/)
        for (i = 1; i <= count; i++) {
            word = parts[i]
            sub(/^'+/, "", word)
            sub(/'+$/, "", word)
            if (word != "") frequency[word]++
        }
    }
    END {
        for (word in frequency) unique++
        printf "%d %d %d %d\n", characters, words, lines, unique
    }
    "#;
    same(&[prog], "Hello, world!\nO'Brien said 'hi'\n");
}

#[test]
fn compound_assignment_sees_the_right_hand_side_first() {
    // The right-hand side runs before the old value is read.
    same(&["BEGIN { i = 1; i += (i = 5); print i }"], "");
}

#[test]
fn array_assignment_evaluates_the_subscript_first() {
    same(
        &["BEGIN { i = 1; a[i] = (i = 2); print a[1], a[2], i }"],
        "",
    );
}

#[test]
fn and_or_skip_the_unused_side() {
    same(
        &["BEGIN { i = 0; if (0 && (i = 1)) print \"bad\"; if (1 || (i = 2)) print i }"],
        "",
    );
}

#[test]
fn division_by_zero_matches() {
    same(&["BEGIN { print 1 / 0 }"], "");
}

#[test]
fn unsupported_program_falls_back() {
    // `while` is compiled, but a user function is not.  The fallback must
    // still print the same result.
    same(
        &["function f(x) { return x + 1 } BEGIN { print f(41) }"],
        "",
    );
}

#[test]
fn unary_plus_converts_a_numeric_string() {
    same(&["BEGIN { print +\"01\"; print -\"01\" }"], "");
}

#[test]
fn while_and_else_match() {
    same(
        &["BEGIN { i = 0; while (i < 3) i++; if (i == 3) print \"yes\"; else print \"no\" }"],
        "",
    );
}
