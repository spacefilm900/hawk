//! The bytecode engine must match the tree walker.
//!
//! The bytecode engine is the default.  `HAWKR_VM=0` selects the tree walker.
//! A program the compiler cannot yet translate falls back and must still match.

use std::io::Write;
use std::process::{Command, Stdio};

fn run(vm: bool, args: &[&str], input: &str) -> (Vec<u8>, Vec<u8>, i32) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hawkr"));
    cmd.env("LC_ALL", "C")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if vm {
        cmd.env("HAWKR_VM", "1");
    } else {
        cmd.env("HAWKR_VM", "0");
    }
    let mut child = cmd.spawn().expect("hawkr runs");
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
        "hawkr-vm-{}-{}.stats",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_file(&stats);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hawkr"));
    cmd.env("LC_ALL", "C")
        .env("HAWKR_VM", "1")
        .env("HAWKR_VM_STATS", &stats)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("hawkr runs");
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
fn match_operator_runs_on_the_vm() {
    // `~` is compiled now.  The stats file must say the VM ran.
    let prog = "BEGIN { print (\"a\" ~ /a/) }";
    let walk = run(false, &[prog], "");
    let stats =
        std::env::temp_dir().join(format!("hawkr-vm-fallback-{}.stats", std::process::id()));
    let _ = std::fs::remove_file(&stats);
    let out = Command::new(env!("CARGO_BIN_EXE_hawkr"))
        .env("LC_ALL", "C")
        .env("HAWKR_VM", "1")
        .env("HAWKR_VM_STATS", &stats)
        .arg(prog)
        .output()
        .unwrap();
    let used = std::fs::read_to_string(&stats).unwrap_or_default();
    let _ = std::fs::remove_file(&stats);
    assert!(used.contains("vm"), "expected the VM, stats {used:?}");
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

#[test]
fn latest_evaluation_order_cases_match() {
    same(
        &["function positive(x) { return x > 0 } BEGIN { x=0; print positive(2) }"],
        "",
    );
    same(
        &["function f(a) { return 1 } BEGIN { x[1]=9; print f(x) }"],
        "",
    );
    same(&["BEGIN { a[1] += (1 in a); print a[1] }"], "");
    same(&["BEGIN { $0=\"1\"; $1 += ($1=5); print $1 }"], "");
    same(
        &[
            "function first(a,k) { for (k in a) return 1 } BEGIN { a[\"x\"]=1; b[\"y\"]=1; b[\"z\"]=1; n=0; for (i in b) { first(a); n++ } print n }",
        ],
        "",
    );
    same(
        &[
            "BEGIN { SUBSEP=\":\"; b[\"u;v\"]=\"q\"; a[(SUBSEP=\";\"), b[\"u\",\"v\"]]=1; print (\";:q\" in a), (\";;q\" in a) }",
        ],
        "",
    );
    same(
        &["function f(a) { print length(a); a[1]=9 } BEGIN { f(x); print x[1] }"],
        "",
    );
    same(
        &["function side() { print \"side\"; return 1 } BEGIN { $(-1)=side() }"],
        "",
    );
}

#[test]
fn generated_differential_programs_match() {
    // Grammar-based programs from tools/vm_fuzz.py, not a handful of templates.
    let hawkr = env!("CARGO_BIN_EXE_hawkr");
    let status = std::process::Command::new("python3")
        .args([
            "tools/vm_fuzz.py",
            "--count",
            "300",
            "--seed",
            "11",
            "--require-vm",
            "--hawkr",
            hawkr,
        ])
        .status()
        .expect("python3 runs the fuzzer");
    assert!(status.success(), "grammar fuzzer found a mismatch");
}

#[test]
fn regression_printf_then_bare_print() {
    same(&["BEGIN { printf \"%s\\n\", 1; print }"], "");
}

#[test]
fn regression_sub_field_inside_subscript() {
    same(&["BEGIN { print (B[b, A[sub($0, \"Z\", $2)]] -= 1) }"], "");
}

#[test]
fn regression_untyped_numeric_read_becomes_scalar() {
    same(&["BEGIN { print x == 0; x[1]=7; print x[1] }"], "");
    same(&["BEGIN { x += y; y[1]=1; print y[1] }"], "");
}

#[test]
fn regression_sub_converts_replacement_before_target() {
    same(
        &[
            "BEGIN { CONVFMT=\"%.3f\"; a[\"%.1f\"]=\"a\"; sub(/a/, 1.234, a[CONVFMT=\"%.1f\"]); print a[\"%.1f\"] }",
        ],
        "",
    );
}

#[test]
fn regression_printf_snapshots_convfmt_before_format() {
    same(
        &["BEGIN { CONVFMT=\"%.3f\"; printf ((CONVFMT=\"%.1f\") ? \"%s\\n\" : \"\"), 1.234 }"],
        "",
    );
}

#[test]
fn manual_review_control_and_aliasing_match() {
    // Cases the generator reaches only rarely: next and exit inside a
    // function, a range rule, concatenation that snapshots CONVFMT, and
    // an untyped name compared with a constant.
    same(
        &["function f() { next } { f(); print \"no\" } END { print \"end\", NR }"],
        "a\nb\n",
    );
    same(
        &["function f() { exit 3 } BEGIN { f(); print \"no\" } END { print \"end\" }"],
        "",
    );
    same(&["NR==1, NR==2 { print NR }"], "a\nb\nc\n");
    same(
        &["BEGIN { CONVFMT=\"%.3g\"; print 1.25 (CONVFMT=\"%.1g\") }"],
        "",
    );
    same(&["BEGIN { print (x < 1); x[1]=7 }"], "");
    same(
        &["function f(a) { g(a) } function g(b) { b[1]=4 } BEGIN { f(z); print z[1] }"],
        "",
    );
    same(
        &["BEGIN { i=0; for (i=0; i<4; i++) { if (i==1) continue; s=s i } print s }"],
        "",
    );
}

#[test]
fn review_fused_return_keeps_branch_targets() {
    // The true branch jumps to the load that `fuse_return` would remove.
    // Both calls must return the local, not an uninitialized value.
    same(
        &["function f(x,y) { if (x) y=1; else y=2; return y } BEGIN { print f(1), f(0) }"],
        "",
    );
    same(
        &["function f(x,y) { if (x) y=1; return y } BEGIN { y=9; print f(1), f(0) }"],
        "",
    );
    same(
        &["function f(x,y) { while (x) { y=1; break } return y } BEGIN { print f(1), f(0) }"],
        "",
    );
    same(
        &["function f(x,y) { y = x ? 1 : 2; return y } BEGIN { print f(1), f(0) }"],
        "",
    );
    same(
        &["function f(x,y) { y = x && 1; return y } BEGIN { print f(1), f(0) }"],
        "",
    );
}

#[test]
fn review_next_and_exit_drop_function_frames() {
    // A function that leaves through `next` or `exit` must not keep its
    // parameters.  END would otherwise read the parameter instead of the
    // global of the same name.
    same(
        &["function skip(x) { next } { skip(7) } END { print x + 0 }"],
        "a\n",
    );
    same(
        &["function skip(x) { exit } BEGIN { skip(7) } END { print x + 0 }"],
        "",
    );
}

#[test]
fn review_builtin_conversion_order_matches() {
    same(
        &["BEGIN { CONVFMT=\"%.3f\"; print substr(1.234, (CONVFMT=\"%.1f\") ? 1 : 1) }"],
        "",
    );
    same(
        &["BEGIN { CONVFMT=\"%.3f\"; print index(1.234, (CONVFMT=\"%.1f\") ? \"23\" : \"23\") }"],
        "",
    );
    same(
        &["BEGIN { CONVFMT=\"%.3f\"; print match(1.234, (CONVFMT=\"%.1f\") ? \"23\" : \"23\") }"],
        "",
    );
    same(
        &[
            "BEGIN { CONVFMT=\"%.3f\"; print split(1.234, a, (CONVFMT=\"%.1f\") ? \"x\" : \"x\"), a[1] }",
        ],
        "",
    );
    same(
        &["BEGIN { CONVFMT=\"%.3f\"; print sprintf(1.234, (CONVFMT=\"%.1f\")) }"],
        "",
    );
    same(
        &[
            "function text() { CONVFMT=\"%.1f\"; return \"1x2\" } BEGIN { CONVFMT=\"%.3f\"; print text() ~ 1.234 }",
        ],
        "",
    );
    same(
        &["function boom() { print \"side\"; return \"x\" } BEGIN { print sub(\"(\", boom()) }"],
        "",
    );
    same(
        &["function sep() { print \"side\"; return \" \" } BEGIN { a=1; split(\"x\", a, sep()) }"],
        "",
    );
}

#[test]
fn review_getline_snapshots_rs_and_source() {
    let dir = std::env::temp_dir().join(format!("hawkr-getline-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("data"), b"one:two\n").unwrap();
    std::fs::write(dir.join("1.234"), b"AAA\n").unwrap();
    std::fs::write(dir.join("1.2"), b"BBB\n").unwrap();
    let data = dir.join("data");
    let prog = format!(
        "BEGIN {{ RS=\":\"; getline a[(RS=\"\\n\")] < \"{}\"; print a[\"\\n\"] }}",
        data.display()
    );
    // The source is converted before the target changes CONVFMT.
    let conv = "BEGIN { CONVFMT=\"%.3f\"; getline a[(CONVFMT=\"%.1f\")] < 1.234; for (k in a) print a[k] }";
    for p in [prog.as_str(), conv] {
        let walk = run_in(false, p, &dir);
        let vm = run_in(true, p, &dir);
        assert_eq!(walk, vm, "getline differed for {p}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn run_in(vm: bool, prog: &str, dir: &std::path::Path) -> (Vec<u8>, Vec<u8>, i32) {
    let out = Command::new(env!("CARGO_BIN_EXE_hawkr"))
        .env("LC_ALL", "C")
        .env("HAWKR_VM", if vm { "1" } else { "0" })
        .current_dir(dir)
        .arg(prog)
        .output()
        .unwrap();
    (out.stdout, out.stderr, out.status.code().unwrap_or(-1))
}

#[test]
fn regression_printf_inside_printf_argument() {
    same(
        &["function f() { printf \"%s\\n\", 4 } BEGIN { printf \"%s\\n\", f() }"],
        "",
    );
}

#[test]
fn regression_getline_creates_array_element_at_eof() {
    same(
        &["BEGIN { getline a[1] < \"/dev/null\"; print (1 in a), a[1] }"],
        "",
    );
}

#[test]
fn documented_recursion_depth_still_runs() {
    // DESIGN.md documents about 300 000 levels on the release walker.
    // 5000 is the differential stress depth and must succeed on both engines.
    let prog =
        "function depth(n) { return n == 0 ? 0 : 1 + depth(n - 1) } BEGIN { print depth(5000) }";
    same(&[prog], "");
    let vm = run(true, &[prog], "");
    assert_eq!(vm.2, 0, "depth(5000) must succeed");
    assert!(vm.1.is_empty(), "depth(5000) wrote stderr: {:?}", vm.1);
    assert_eq!(vm.0, b"5000\n");
}

#[test]
fn old_template_programs_still_match() {
    // A few thousand small programs.  Each one asserts that the VM ran.
    let mut n = 0usize;
    for i in 0..40 {
        for j in 0..20 {
            let prog = format!(
                "function f(a, b) {{ a = a + b; return a }} \
                 BEGIN {{ CONVFMT=\"%.{p}g\"; OFMT=\"%.{q}g\"; OFS=\":\"; ORS=\"|\"; SUBSEP=\",\"; \
                 i={i}; print (arr[i, j]=(i={j})), i; \
                 s = i (CONVFMT=\"%.1f\"); print s; \
                 print f(i, i++), i; \
                 arr[i] += (i in arr); print arr[1]+0, arr[2]+0; \
                 NF=2; $1=i; $2=j; $1 += ($1=3); print $1, NF }}",
                p = 3 + (i % 4),
                q = 2 + (j % 3),
            );
            same(&[&prog], "");
            n += 1;
        }
    }
    for nrec in 1..30 {
        for depth in 1..8 {
            let prog = format!(
                "function rec(n) {{ return n <= 1 ? 1 : n + rec(n-1) }} \
                 function touch(a, k) {{ a[k] = a[k] + 1; return a[k] }} \
                 function pass(x) {{ return x }} \
                 function become(a) {{ a[1] = {n} }} \
                 BEGIN {{ print rec({d}); u; print pass(u), length(u); \
                 touch(g, {k}); print g[{k}]; \
                 become(z); print z[1]; \
                 print rec({n}) }}",
                d = depth,
                k = nrec,
                n = nrec,
            );
            same(&[&prog], "");
            n += 1;
        }
    }
    for i in 0..50 {
        for j in 0..12 {
            let prog = format!(
                "BEGIN {{ i={i}; j={j}; \
                 print (i < j), (i <= j), (i == j), (i != j), (i > j), (i >= j); \
                 s = \"x\"; s = s i; s = s j; print s; \
                 a[i \"-\" j] = i + j; print a[i \"-\" j]; \
                 print ((i) in a), ((j) in a); \
                 x = i; print x++, ++x, x--; \
                 CONVFMT=\"%.{p}g\"; print i / 3 \"\" }}",
                p = 1 + (j % 6),
            );
            same(&[&prog], "");
            n += 1;
        }
    }
    for i in 1..40 {
        let prog = format!(
            "function f(a, b, c) {{ print a, b, c; return a + b }} \
             BEGIN {{ x={i}; print f(x, x=x+1, x), x; \
             print f({i}); \
             g[1]=1; print f(g) }}"
        );
        // `f(g)` passes an array; the VM must match the walker's error.
        same(&[&prog], "");
        n += 1;
    }
    for i in 0..25 {
        let prog = format!(
            "BEGIN {{ SUBSEP=\":\"; a[\"k\", (SUBSEP=\";\")] = {i}; \
             print a[\"k:;\"], a[\"k;;\"]; \
             OFS=\"-\"; print 1, (OFS=\":\"), 2; \
             ORS=\"#\"; print \"z\" }}"
        );
        same(&[&prog], "");
        n += 1;
    }
    for i in 0..20 {
        let prog = format!(
            "BEGIN {{ $0=\"a b c\"; NF={nf}; print NF, $0; \
             NF=1.9; print NF; \
             $2 = {i}; print $0, NF }}",
            nf = 1 + (i % 4),
        );
        same(&[&prog], "");
        n += 1;
    }
    for i in 0..30 {
        let prog = format!(
            "function outer(a) {{ return inner(a) }} \
             function inner(b) {{ b = b + {i}; return b }} \
             BEGIN {{ x=1; print outer(x), x; \
             print outer(x, x=9), x }}"
        );
        same(&[&prog], "");
        n += 1;
    }
    for i in 0..40 {
        for j in 0..8 {
            let prog = format!(
                "function f(p) {{ p = p + {j}; return p }} \
                 BEGIN {{ CONVFMT=\"%.{p}g\"; x={i}; \
                 print f(x), x; \
                 a[x] = (x = x + 1); print a[{i}], x; \
                 print (x ? \"y\" : \"n\"), (0 || x), (1 && x) }}",
                p = 2 + (j % 5),
            );
            same(&[&prog], "");
            n += 1;
        }
    }
    // Error cases: division by zero, scalar as array, bad field index.
    for i in 0..15 {
        same(&[&format!("BEGIN {{ print {i} / 0 }}")], "");
        same(&[&format!("BEGIN {{ x={i}; print x[1] }}")], "");
        same(
            &[&format!(
                "function side() {{ print \"side\"; return 1 }} BEGIN {{ $({neg})=side() }}",
                neg = -i - 1
            )],
            "",
        );
        n += 3;
    }
    assert!(n >= 2000, "generated {n} programs");
}

/// Run `BEGIN { print 1 }` with the given environment, after clearing the
/// VM selectors so a value in the developer's shell cannot change the
/// result.  Returns stdout and the stats file contents (empty if the
/// walker ran: stats are written only when the VM is selected).
fn run_vm_env(envs: &[(&str, &str)], stats: &std::path::Path) -> (Vec<u8>, String) {
    let _ = std::fs::remove_file(stats);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hawkr"));
    cmd.env("LC_ALL", "C")
        .env_remove("HAWKR_VM")
        .env_remove("HAWK_VM")
        .env_remove("HAWKR_VM_STATS")
        .env_remove("HAWK_VM_STATS")
        .arg("BEGIN { print 1 }")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in envs {
        cmd.env(key, value);
    }
    let out = cmd.output().expect("hawkr runs");
    assert!(
        out.status.success(),
        "stderr {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let used = std::fs::read_to_string(stats).unwrap_or_default();
    let _ = std::fs::remove_file(stats);
    (out.stdout, used)
}

#[test]
fn hawkr_vm_zero_selects_the_walker() {
    let stats =
        std::env::temp_dir().join(format!("hawkr-vm-alias-new-{}.stats", std::process::id()));
    let stats_s = stats.to_str().unwrap();
    let (out, used) = run_vm_env(&[("HAWKR_VM", "0"), ("HAWKR_VM_STATS", stats_s)], &stats);
    assert_eq!(out, b"1\n");
    assert!(
        used.is_empty(),
        "HAWKR_VM=0 should skip the VM, stats {used:?}"
    );
}

#[test]
fn hawk_vm_alias_zero_selects_the_walker() {
    let stats =
        std::env::temp_dir().join(format!("hawkr-vm-alias-old-{}.stats", std::process::id()));
    let stats_s = stats.to_str().unwrap();
    let (out, used) = run_vm_env(&[("HAWK_VM", "0"), ("HAWKR_VM_STATS", stats_s)], &stats);
    assert_eq!(out, b"1\n");
    assert!(
        used.is_empty(),
        "HAWK_VM=0 should still select the walker, stats {used:?}"
    );
}

#[test]
fn hawkr_vm_wins_over_hawk_vm_when_both_are_set() {
    let stats = std::env::temp_dir().join(format!("hawkr-vm-prec-{}.stats", std::process::id()));
    let stats_s = stats.to_str().unwrap();
    // New name asks for the VM, old name asks for the walker: the VM runs.
    let (out, used) = run_vm_env(
        &[
            ("HAWKR_VM", "1"),
            ("HAWK_VM", "0"),
            ("HAWKR_VM_STATS", stats_s),
        ],
        &stats,
    );
    assert_eq!(out, b"1\n");
    assert!(used.contains("vm"), "HAWKR_VM should win, stats {used:?}");
    // New name asks for the walker, old name asks for the VM: the walker runs.
    let (out, used) = run_vm_env(
        &[
            ("HAWKR_VM", "0"),
            ("HAWK_VM", "1"),
            ("HAWKR_VM_STATS", stats_s),
        ],
        &stats,
    );
    assert_eq!(out, b"1\n");
    assert!(
        used.is_empty(),
        "HAWKR_VM=0 should win over HAWK_VM=1, stats {used:?}"
    );
}

#[test]
fn hawk_vm_stats_alias_still_records_the_engine() {
    let stats =
        std::env::temp_dir().join(format!("hawkr-vm-stats-old-{}.stats", std::process::id()));
    let stats_s = stats.to_str().unwrap();
    let (out, used) = run_vm_env(&[("HAWKR_VM", "1"), ("HAWK_VM_STATS", stats_s)], &stats);
    assert_eq!(out, b"1\n");
    assert!(
        used.contains("vm"),
        "HAWK_VM_STATS should still be honoured, stats {used:?}"
    );
}

#[test]
fn hawkr_vm_stats_wins_over_hawk_vm_stats_when_both_are_set() {
    let new = std::env::temp_dir().join(format!("hawkr-vm-stats-new-{}.stats", std::process::id()));
    let old =
        std::env::temp_dir().join(format!("hawkr-vm-stats-lose-{}.stats", std::process::id()));
    let _ = std::fs::remove_file(&new);
    let _ = std::fs::remove_file(&old);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hawkr"));
    let out = cmd
        .env("LC_ALL", "C")
        .env_remove("HAWKR_VM")
        .env_remove("HAWK_VM")
        .env("HAWKR_VM", "1")
        .env("HAWKR_VM_STATS", &new)
        .env("HAWK_VM_STATS", &old)
        .arg("BEGIN { print 1 }")
        .output()
        .expect("hawkr runs");
    assert!(out.status.success());
    assert_eq!(out.stdout, b"1\n");
    let new_text = std::fs::read_to_string(&new).unwrap_or_default();
    let old_text = std::fs::read_to_string(&old).unwrap_or_default();
    let _ = std::fs::remove_file(&new);
    let _ = std::fs::remove_file(&old);
    assert!(
        new_text.contains("vm"),
        "new stats path should be used, got {new_text:?}"
    );
    assert!(
        old_text.is_empty(),
        "old stats path should be ignored, got {old_text:?}"
    );
}
