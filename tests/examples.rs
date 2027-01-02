//! Run every documented example and compare it with its saved output.
//!
//! The command is taken from the opening comment of each example, so this
//! checks the same command that a reader is told to run.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Names of files in a directory with the given extension, without that extension.
fn names(dir: &Path, extension: &str) -> BTreeSet<String> {
    fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
        .map(|entry| entry.expect("directory entry").path())
        .filter(|path| path.extension().and_then(|e| e.to_str()) == Some(extension))
        .map(|path| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .expect("file name is UTF-8")
                .to_string()
        })
        .collect()
}

/// Write an output line in the same form as the sample in an example's comment.
fn comment_line(line: &str) -> String {
    if line.is_empty() {
        "#".to_string()
    } else {
        format!("#     {line}")
    }
}

/// Check that the sample printed in the opening comment agrees with the output.
fn check_header_sample(name: &str, source: &str, expected: &str) {
    let lines: Vec<&str> = source.lines().collect();
    let markers: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| **line == "# It prints:" || **line == "# It starts by printing:")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(markers.len(), 1, "{name}: expected one output sample");
    let marker = markers[0];
    assert_eq!(
        lines.get(marker + 1),
        Some(&"#"),
        "{name}: missing blank comment"
    );
    let sample = &lines[marker + 2..];

    // Trailing blank output lines are not repeated in the comment.
    let mut output: Vec<&str> = expected.lines().collect();
    while output.last() == Some(&"") {
        output.pop();
    }
    let encoded: Vec<String> = output.iter().map(|line| comment_line(line)).collect();

    if lines[marker] == "# It prints:" {
        assert!(
            sample.len() >= encoded.len()
                && sample[..encoded.len()]
                    .iter()
                    .zip(&encoded)
                    .all(|(a, b)| *a == b.as_str()),
            "{name}: the output shown in the opening comment is out of date"
        );
        // The next line must not add anything to the documented output.
        if let Some(next) = sample.get(encoded.len()) {
            assert!(
                !next.starts_with("#     "),
                "{name}: the opening comment shows extra output"
            );
        }
    } else {
        let end = sample
            .iter()
            .position(|line| *line == "# The rest is omitted here.")
            .unwrap_or_else(|| panic!("{name}: partial output sample has no ending"));
        assert!(end >= 2, "{name}: partial output sample is empty");
        assert_eq!(sample[end - 1], "#", "{name}: missing blank comment");
        let shown = &sample[..end - 1];
        assert!(
            shown.len() < encoded.len(),
            "{name}: partial output sample must omit some output"
        );
        for (i, line) in shown.iter().enumerate() {
            assert_eq!(
                *line,
                encoded[i],
                "{name}: the output sample differs at output line {}",
                i + 1
            );
        }
    }
}

/// Extract the documented command without passing it through a shell.
fn documented_command(name: &str, source: &str) -> Vec<String> {
    // Search only the consecutive comment lines at the start of the file.
    let commands: Vec<&str> = source
        .lines()
        .take_while(|line| line.starts_with('#'))
        .filter_map(|line| line.strip_prefix("#     hawkr "))
        .collect();
    assert_eq!(
        commands.len(),
        1,
        "{name}: the opening comment must contain one hawkr command"
    );

    // The examples use simple arguments. Reject shell syntax so that a future
    // command cannot silently be run differently from the way it is documented.
    let args: Vec<String> = commands[0].split_whitespace().map(str::to_string).collect();
    for arg in &args {
        assert!(
            arg.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_./:=+-".contains(c)),
            "{name}: unsupported character in documented argument {arg:?}"
        );
    }
    let program = format!("examples/{name}.awk");
    assert!(
        args.windows(2)
            .any(|pair| pair[0] == "-f" && pair[1] == program),
        "{name}: the documented command does not run {program}"
    );
    args
}

#[test]
fn documented_examples_print_expected_output() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let examples = names(&root.join("examples"), "awk");
    let outputs = names(&root.join("examples/expected"), "out");
    assert!(!examples.is_empty(), "no example programs found");
    assert_eq!(
        examples, outputs,
        "every example must have one saved output, and every saved output must have an example"
    );

    let index =
        fs::read_to_string(root.join("examples/README.md")).expect("examples/README.md exists");
    let mut failures = Vec::new();

    for name in &examples {
        let source =
            fs::read_to_string(root.join(format!("examples/{name}.awk"))).expect("read example");
        assert!(
            index.contains(&format!("({name}.awk)")),
            "examples/README.md does not link to {name}.awk"
        );
        let expected = fs::read(root.join(format!("examples/expected/{name}.out")))
            .expect("read expected output");
        let args = documented_command(name, &source);
        check_header_sample(
            name,
            &source,
            std::str::from_utf8(&expected).expect("expected output is UTF-8"),
        );

        // Run both the normal engine and the older tree-walking engine.
        for walker in [false, true] {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_hawkr"));
            cmd.args(&args)
                .current_dir(&root)
                .env("LC_ALL", "C")
                .env_remove("HAWKR_VM")
                .env_remove("HAWKR_VM_STATS")
                .stdin(Stdio::null());
            if walker {
                cmd.env("HAWKR_VM", "0");
            }
            let out = cmd.output().expect("hawkr runs");
            if !out.status.success() || !out.stderr.is_empty() || out.stdout != expected {
                failures.push(format!(
                    "{name} ({}): exit {}\n--- expected ---\n{}\n--- actual ---\n{}\n--- errors ---\n{}",
                    if walker { "tree walker" } else { "default engine" },
                    out.status,
                    String::from_utf8_lossy(&expected),
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr),
                ));
            }
        }
    }

    // Report every failing example together, rather than stopping at the first.
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
