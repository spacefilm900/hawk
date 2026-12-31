//! POSIX.1-2024 shortest matching, checked against a table recorded from
//! gawk 5.4.1 `--posix` (the default MinRX matcher).
//!
//! The table is `tests/corpus/shortest_match.json`. It covers match, sub,
//! gsub, split and FS, in the C locale and in UTF-8. RS is checked
//! separately: a multi-character RS is unspecified in POSIX, and hawkr
//! keeps its existing rule that an empty match does not separate records.
//! Without `--posix`, gawk 5.4.1 treats RS as a regular expression and
//! agrees with that rule on `RS = "a*?"`. With `--posix`, gawk does not
//! compile a multi-character RS as a regex, so those RS lines are not
//! copied from `gawk --posix`.

use std::process::{Command, Stdio};

fn hawkr(locale: &str, program: &str, input: &str) -> String {
    String::from_utf8_lossy(&hawkr_stdout_input(locale, program, input)).into_owned()
}

fn hawkr_stdout(locale: &str, program: &str) -> Vec<u8> {
    hawkr_stdout_input(locale, program, "")
}

fn hawkr_stdout_input(locale: &str, program: &str, input: &str) -> Vec<u8> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hawkr"))
        .env("LC_ALL", locale)
        .arg(program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("hawkr runs");
    use std::io::Write;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn hawkr_env(locale: &str, pattern: &str, text: &str, program: &str, input: &str) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hawkr"))
        .env("LC_ALL", locale)
        .env("PAT", pattern)
        .env("TEXT", text)
        .arg(program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("hawkr runs");
    use std::io::Write;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{pattern} {text:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn shortest_match_table_agrees_with_gawk() {
    let raw = std::fs::read_to_string("tests/corpus/shortest_match.json").unwrap();
    // The table is small enough to scan without a JSON crate: each case
    // is checked by running the same probe the table was built with.
    let cases = parse_cases(&raw);
    assert!(cases.len() > 400, "table looks truncated");
    let prog = r#"BEGIN {
      s = ENVIRON["TEXT"]
      r = match(s, ENVIRON["PAT"])
      printf "match %d %d\n", RSTART, RLENGTH
      t = s; n = sub(ENVIRON["PAT"], "<&>", t); printf "sub %d %s\n", n, t
      t = s; n = gsub(ENVIRON["PAT"], "<&>", t); printf "gsub %d %s\n", n, t
      n = split(s, A, ENVIRON["PAT"]); printf "split %d", n
      for (i = 1; i <= n; i++) printf " [%s]", A[i]
      printf "\n"
    }"#;
    let fs_prog = r#"BEGIN { FS = ENVIRON["PAT"] } { print NF; for (i = 1; i <= NF; i++) printf "[%s]", $i; print "" }"#;
    for case in &cases {
        let out = hawkr_env(&case.locale, &case.pattern, &case.input, prog, "");
        let mut got = std::collections::HashMap::new();
        for line in out.lines() {
            let (k, rest) = line.split_once(' ').unwrap_or((line, ""));
            got.insert(k.to_string(), rest.to_string());
        }
        for key in ["match", "sub", "gsub", "split"] {
            assert_eq!(
                got.get(key).map(String::as_str),
                Some(case.field(key)),
                "{} {:?} {} {key}",
                case.locale,
                case.input,
                case.pattern
            );
        }
        let fs = hawkr_env(
            &case.locale,
            &case.pattern,
            &case.input,
            fs_prog,
            &format!("{}\n", case.input),
        );
        let fs = fs.trim().replace('\n', " ");
        assert_eq!(
            fs,
            case.field("fs"),
            "{} {:?} {} fs",
            case.locale,
            case.input,
            case.pattern
        );
    }
}

#[test]
fn empty_shortest_match_does_not_separate_records() {
    // match("abc", /a*?/) is the empty string. An empty match is not a
    // record separator, so the whole input stays one record.
    let out = hawkr_env(
        "C",
        "a*?",
        "",
        r#"BEGIN { RS = "a*?" } { print NR, $0 }"#,
        "abc",
    );
    assert_eq!(out, "1 abc\n");
}

#[test]
fn empty_alternative_inside_a_repeat_terminates() {
    // `(a|())*` can loop without consuming text. The shortest-match walk
    // must still finish, and `b+?` then takes one `b`.
    let out = hawkr(
        "C",
        r#"BEGIN { print match("aaab", /(a|())*b+?/), RLENGTH }"#,
        "",
    );
    assert_eq!(out, "1 4\n");
}

#[test]
fn many_shortest_repetitions_stay_bounded() {
    // Each copy of `a??` is its own shortest repetition. The walk must
    // finish without copying a huge counter vector into every state.
    let out = hawkr(
        "C",
        r#"BEGIN { print match("a", /(a??){2000}/), RLENGTH }"#,
        "",
    );
    assert_eq!(out, "1 0\n");
}

#[test]
fn utf8_shortest_match_counts_characters() {
    // gawk 5.4.1 counts bytes, so this UTF-8 case follows the ASCII string
    // `ae`, where gawk's RLENGTH is 2.
    let out = hawkr(
        "en_US.UTF-8",
        r#"BEGIN { print match("aé", /.*.+?/), RLENGTH }"#,
        "",
    );
    assert_eq!(out, "1 2\n");
}

#[test]
fn posix_gawk_rs_uses_the_first_character() {
    // With --posix, gawk 5.4.1 does not treat a multi-character RS as a
    // regex. hawkr keeps the regex rule: `bc` separates `abc` into `a`.
    let out = hawkr_env(
        "C",
        "bc",
        "",
        r#"BEGIN { RS = "bc" } { print NR, $0 }"#,
        "abc",
    );
    assert_eq!(out, "1 a\n");
}

#[test]
fn utf8_shortest_match_stays_on_character_boundaries() {
    // A shortest match must not begin or end inside `é`.
    let out = hawkr(
        "en_US.UTF-8",
        r#"BEGIN {
            print match("xé", /x*?/), RSTART, RLENGTH
            print match("éx", /(é|x)*?/), RSTART, RLENGTH
            print match("aé", /a??|é/), RSTART, RLENGTH
            print match("éa", /a??|é/), RSTART, RLENGTH
        }"#,
        "",
    );
    assert_eq!(out, "1 1 0\n1 1 0\n1 1 0\n1 1 1\n");
}

#[test]
fn invalid_utf8_bytes_are_characters_for_shortest_matches() {
    // Each invalid byte is a character of its own. A shortest match may
    // start on that byte, and the minimized counts advance past it.
    let dir = std::env::temp_dir();
    let run = |name: &str, bytes: &[u8], program: &str| {
        let path = dir.join(format!("hawkr-short-{name}-{}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let program = program.replace("FILE", path.to_str().unwrap());
        let out = hawkr_stdout("C.UTF-8", &program);
        let _ = std::fs::remove_file(&path);
        out
    };
    assert_eq!(
        run(
            "xstar",
            &[0x80, 0x61],
            r#"BEGIN { getline s < "FILE"; print match(s, /x*?/), RSTART, RLENGTH }"#,
        ),
        b"1 1 0\n"
    );
    assert_eq!(
        run(
            "gsub",
            &[0x61, 0x80, 0x80, 0x62],
            r#"BEGIN { getline s < "FILE"; print gsub(/x*?/, "-", s); print s }"#,
        ),
        b"5\n-a-\x80-\x80-b-\n"
    );
    assert_eq!(
        run(
            "aplus",
            &[0x61, 0x61, 0x80, 0x61],
            r#"BEGIN { getline s < "FILE"; print match(s, /a+?/), RSTART, RLENGTH }"#,
        ),
        b"1 1 1\n"
    );
    assert_eq!(
        run(
            "astar",
            &[0x61, 0x61, 0x80, 0x61],
            r#"BEGIN { getline s < "FILE"; print match(s, /a*a*?/), RSTART, RLENGTH }"#,
        ),
        b"1 1 2\n"
    );
    assert_eq!(
        run(
            "trunc",
            &[0xc3, 0x61],
            r#"BEGIN { getline s < "FILE"; print match(s, /a*?/), RSTART, RLENGTH; print match(s, /.+/), RSTART, RLENGTH }"#,
        ),
        b"1 1 0\n2 2 1\n"
    );
}

#[test]
fn zero_count_repeat_does_not_expand_its_body() {
    // `{0}` discards the body. Building `((a{32767}){32767})` first would
    // allocate about a billion instructions.
    let out = hawkr(
        "C",
        r#"BEGIN { print match("b", /((a{32767}){32767}){0}b+?/), RLENGTH }"#,
        "",
    );
    assert_eq!(out, "1 1\n");
}

#[test]
fn counted_alternatives_use_the_emitted_program_size() {
    // Three counted alternatives fit in the program-size limit once the
    // estimate counts only the Fork, Goto and Join instructions.
    let out = hawkr(
        "C",
        r#"BEGIN { print match("", /(a|bc){32767}?(a|bc){32767}?(a|bc){32767}?/) }"#,
        "",
    );
    assert_eq!(out, "0\n");
}

#[test]
fn raw_shortest_match_counts_a_transcoded_byte_once() {
    // The raw pattern runs on a copy where 0x80 is ED B2 80. That encoding
    // is still one character, so the shortest `+?` can extend past the first `a`.
    let dir = std::env::temp_dir();
    let path = dir.join(format!("hawkr-short-raw-{}", std::process::id()));
    std::fs::write(&path, b"a\x80").unwrap();
    let program = format!(
        r#"BEGIN {{ getline s < "{}"; print match(s, /[a\200]*[a\200]+?/), RSTART, RLENGTH }}"#,
        path.display()
    );
    let out = hawkr_stdout("C.UTF-8", &program);
    let _ = std::fs::remove_file(&path);
    assert_eq!(out, b"1 1 2\n");
}

#[test]
fn stacked_repeat_keeps_the_older_reading() {
    // `a+??` is undefined. hawkr still reads it as ((a+)?)?.
    let out = hawkr("C", r#"BEGIN { print match("aaa", /a+??/), RLENGTH }"#, "");
    assert_eq!(out, "1 3\n");
}

struct Case {
    locale: String,
    pattern: String,
    input: String,
    fields: Vec<(String, String)>,
}

impl Case {
    fn field(&self, key: &str) -> &str {
        self.fields
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    }
}

/// Read the committed table. The file is written by the generator as
/// ordinary JSON with one string field per result.
fn parse_cases(raw: &str) -> Vec<Case> {
    let mut cases = Vec::new();
    let mut locale = String::new();
    let mut pattern = String::new();
    let mut input = String::new();
    let mut fields = Vec::new();
    let mut in_gawk = false;
    for line in raw.lines() {
        let line = line.trim().trim_end_matches(',');
        if let Some(v) = string_field(line, "locale") {
            locale = v;
        } else if let Some(v) = string_field(line, "pattern") {
            pattern = v;
        } else if let Some(v) = string_field(line, "input") {
            input = v;
        } else if line.starts_with("\"gawk\"") {
            in_gawk = true;
            fields.clear();
        } else if in_gawk && line == "}" {
            cases.push(Case {
                locale: locale.clone(),
                pattern: pattern.clone(),
                input: input.clone(),
                fields: fields.clone(),
            });
            in_gawk = false;
        } else if in_gawk && let Some((k, v)) = any_string_field(line) {
            fields.push((k, v));
        }
    }
    cases
}

fn string_field(line: &str, key: &str) -> Option<String> {
    let prefix = format!("\"{key}\": \"");
    let rest = line.strip_prefix(&prefix)?;
    Some(unescape(rest.strip_suffix('"')?))
}

fn any_string_field(line: &str) -> Option<(String, String)> {
    let line = line.strip_prefix('"')?;
    let (key, rest) = line.split_once("\": \"")?;
    Some((key.to_string(), unescape(rest.strip_suffix('"')?)))
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('n') => out.push('\n'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}
