//! The bytecode engine must match the tree walker.
//!
//! The tree walker is the default.  Setting `HAWK_VM` asks hawk to compile
//! the program; a program outside the slice falls back and must still match.

use std::io::Write;
use std::process::{Command, Stdio};

fn run(vm: bool, args: &[&str], input: &str) -> (Vec<u8>, Vec<u8>, i32) {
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
    (out.stdout, out.stderr, out.status.code().unwrap_or(-1))
}

fn same(args: &[&str], input: &str) {
    let walk = run(false, args, input);
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let stats = std::env::temp_dir().join(format!(
        "hawk-vm-{}-{}.stats",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_file(&stats);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hawk"));
    cmd.env("LC_ALL", "C")
        .env("HAWK_VM", "1")
        .env("HAWK_VM_STATS", &stats)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("hawk runs");
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let vm = (out.stdout, out.stderr, out.status.code().unwrap_or(-1));
    let used = std::fs::read_to_string(&stats).unwrap_or_default();
    let _ = std::fs::remove_file(&stats);
    assert!(
        used.contains("vm"),
        "VM did not run for {args:?}; stats were {used:?}"
    );
    assert_eq!(
        walk,
        vm,
        "tree walker and bytecode engine differed for {args:?}\nwalk stdout: {}\nvm stdout: {}",
        String::from_utf8_lossy(&walk.0),
        String::from_utf8_lossy(&vm.0)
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
    // `~` is outside this stage.  The fallback must still match, and the
    // stats file must say the tree walker ran.
    let prog = "BEGIN { print (\"a\" ~ /a/) }";
    let walk = run(false, &[prog], "");
    let stats = std::env::temp_dir().join(format!("hawk-vm-fallback-{}.stats", std::process::id()));
    let _ = std::fs::remove_file(&stats);
    let out = Command::new(env!("CARGO_BIN_EXE_hawk"))
        .env("LC_ALL", "C")
        .env("HAWK_VM", "1")
        .env("HAWK_VM_STATS", &stats)
        .arg(prog)
        .output()
        .unwrap();
    let used = std::fs::read_to_string(&stats).unwrap_or_default();
    let _ = std::fs::remove_file(&stats);
    assert!(used.contains("walk"), "expected fallback, stats {used:?}");
    assert_eq!(walk.0, out.stdout);
    assert_eq!(walk.2, out.status.code().unwrap_or(-1));
}

#[test]
fn unary_plus_converts_a_numeric_string() {
    same(&["BEGIN { print +\"01\"; print -\"01\" }"], "");
}

#[test]
fn two_arrays_in_one_loop_match() {
    // The inner loop alternates `parts` and `frequency`.  A one-entry
    // array cache misses on every switch; the result must still match.
    same(
        &[
            "BEGIN { n = split(\"a b a\", parts, / /); for (i = 1; i <= n; i++) frequency[parts[i]]++; print frequency[\"a\"], frequency[\"b\"] }",
        ],
        "",
    );
}

#[test]
fn scalar_used_as_array_matches() {
    same(&["BEGIN { x = 1; print x[1] }"], "");
}

#[test]
fn split_keeps_numeric_strings() {
    same(
        &["BEGIN { split(\"01 2\", a, / /); print (a[1] == 1), a[1], (a[2] == 2) }"],
        "",
    );
}

#[test]
fn sub_miss_keeps_a_numeric_string() {
    same(
        &["BEGIN { x = \"01\"; print sub(/z/, \"\", x), x, (x == 1) }"],
        "",
    );
}

#[test]
fn sub_hit_and_utf8_case_match() {
    same(
        &["BEGIN { w = \"'Hi\"; print sub(/^'+/, \"\", w), w; print tolower(\"CAFÉ\") }"],
        "",
    );
}

#[test]
fn invalid_bytes_survive_tolower_and_split() {
    // A stray 0x80 is one character and is not a letter.  The engines
    // must agree on the split and on the unchanged byte.
    same(
        &[
            "BEGIN { s = \"A\\x80B\"; print tolower(s); n = split(s, p, /[^a-z]+/); print n, p[1], p[2] }",
        ],
        "",
    );
}

#[test]
fn concat_ternary_and_in_match() {
    same(
        &[
            "BEGIN { s = \"a\" \"b\"; print s; print (1 ? \"y\" : \"n\"); a[1]=1; print ((1) in a), ((2) in a) }",
        ],
        "",
    );
}

#[test]
fn append_assignment_matches_and_sees_side_effects() {
    same(
        &["BEGIN { s = \"x\"; s = s \"y\"; print s; s = \"z\"; t = s; s = s \"q\"; print s, t }"],
        "",
    );
}

#[test]
fn do_break_continue_match() {
    same(
        &[
            "BEGIN { i = 0; do { i++; if (i == 2) continue; s = s i } while (i < 4); print s; for (j = 0; j < 5; j++) { if (j == 3) break; t = t j } print t }",
        ],
        "",
    );
}

#[test]
fn user_function_and_array_ref_match() {
    same(
        &[
            "function f(x) { return x + 1 } function fill(a) { a[1] = 7 } function rec(n) { return n <= 1 ? 1 : n * rec(n-1) } BEGIN { print f(41); fill(g); print g[1]; print rec(5); print f(1, 2+3) }",
        ],
        "",
    );
}

#[test]
fn function_extra_argument_is_evaluated() {
    same(
        &["function f(x) { return x } BEGIN { i = 0; print f(1, i = 4); print i }"],
        "",
    );
}

#[test]
fn print_snapshots_ofs_and_formats_with_current_ofmt() {
    same(&["BEGIN { print \"a\", (OFS=\":\") }"], "");
    same(&["BEGIN { print 1.25, (OFMT=\"%.1f\") }"], "");
}

#[test]
fn assignment_result_does_not_reevaluate_the_target() {
    same(&["BEGIN { i=1; print (a[i]=(i=2)), length(a) }"], "");
    same(&["BEGIN { print (NF=\"02\"), NF }"], "");
}

#[test]
fn subscript_key_uses_convfmt_from_before_the_right_hand_side() {
    same(
        &["BEGIN { CONVFMT=\"%.2f\"; i=1.25; a[i]=(CONVFMT=\"%.1f\"); for (k in a) print k }"],
        "",
    );
}

#[test]
fn postfix_increment_returns_a_number() {
    same(&["BEGIN { print i++; print i; i=\"01\"; print i++ }"], "");
}

#[test]
fn nf_assignment_is_not_cached_as_the_raw_number() {
    same(&["BEGIN { NF=1.9; print NF }"], "");
}

#[test]
fn subsep_is_captured_before_subscripts() {
    same(
        &["BEGIN { SUBSEP=\":\"; a[\"x\",(SUBSEP=\";\")]++; print a[\"x:;\"]+0, a[\"x;;\"]+0 }"],
        "",
    );
}

#[test]
fn concat_and_call_side_effects_match() {
    same(
        &["BEGIN { CONVFMT=\"%.2f\"; s=1.25 (CONVFMT=\"%.1f\"); print s }"],
        "",
    );
    same(&["function f(a) { print a } BEGIN { x=1; f(x, x=2) }"], "");
    same(
        &["function f(x) {} BEGIN { f(1,u); u[1]=7; print u[1] }"],
        "",
    );
    same(
        &["function f() { print \"side\"; return 1 } BEGIN { a=1; print a[f()] }"],
        "",
    );
}

#[test]
fn printf_side_effect_updates_the_next_read() {
    same(&["BEGIN { x=1; printf \"%d\\n\", x++; print x }"], "");
}

#[test]
fn while_and_else_match() {
    same(
        &["BEGIN { i = 0; while (i < 3) i++; if (i == 3) print \"yes\"; else print \"no\" }"],
        "",
    );
}

#[test]
fn delete_and_compound_assignment_match() {
    same(
        &[
            "BEGIN { a[1]=3; a[1]+=2; a[1]*=2; print a[1]; delete a[1]; print (1 in a); a[2]=1; delete a; print length(a) }",
        ],
        "",
    );
    same(
        &["BEGIN { $0=\"a b\"; $1 += 1; $2 = $2 \"!\"; print $0 }"],
        "",
    );
    same(&["BEGIN { i=1; a[i+1]=4; a[i+1]+=3; print a[2] }"], "");
}

#[test]
fn recursion_and_array_parameters_match() {
    same(
        &["function rec(n) { return n <= 1 ? 1 : n * rec(n-1) } BEGIN { print rec(6) }"],
        "",
    );
    same(
        &["function fill(a, k) { a[k] = k } BEGIN { fill(g, 2); print g[2] }"],
        "",
    );
    same(
        &["function become(a) { a[1] = 9 } BEGIN { become(x); print x[1] }"],
        "",
    );
}

#[test]
fn missing_and_extra_arguments_match() {
    same(
        &["function f(a, b) { print a, b, (b == \"\") } BEGIN { f(1) }"],
        "",
    );
    same(
        &["function f(x) { return x } BEGIN { i = 0; print f(1, i = 4); print i }"],
        "",
    );
}

#[test]
fn argument_side_effects_and_errors_match() {
    same(
        &["function f(a, b) { return a + b } BEGIN { i = 1; print f(i++, i++); print i }"],
        "",
    );
    same(
        &["function f(x) { return x + 1 } BEGIN { print f(1); print f(\"x\") }"],
        "",
    );
}

#[test]
fn generated_side_effect_programs_match() {
    // Section 5: generated programs with side effects in assignments and calls.
    let mut n = 0usize;
    for i in 1..8 {
        for j in 1..6 {
            let prog = format!(
                "function f(a, b) {{ a = a + b; return a }} BEGIN {{ i={i}; print (a[i]=(i={j})), i, f(i, i++), i; a[i]+=i; print a[1], a[2], length(a) }}"
            );
            same(&[&prog], "");
            n += 1;
        }
    }
    assert_eq!(n, 35);
}
