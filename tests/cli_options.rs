//! End-to-end tests for `--unbuffered` and `--dump-bytecode`.
//!
//! These flags are new.  The tests pin the approved behaviour: unbuffered
//! output is flushed as it is written, and a bytecode listing is printed
//! without running the program.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn hawkr() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hawkr"));
    cmd.env("LC_ALL", "C");
    cmd
}

fn run(args: &[&str], input: &str) -> (String, String, i32) {
    let mut child = hawkr()
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("hawkr runs");
    let mut stdin = child.stdin.take().unwrap();
    let _ = stdin.write_all(input.as_bytes());
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code().unwrap_or(-1),
    )
}

/// Read one line from `reader`, or `None` if nothing arrives before `wait`.
fn read_line_before(stdout: std::process::ChildStdout, wait: Duration) -> Option<String> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut line = String::new();
        let mut reader = BufReader::new(stdout);
        let _ = reader.read_line(&mut line);
        let _ = tx.send(line);
    });
    rx.recv_timeout(wait).ok().filter(|line| !line.is_empty())
}

fn shell_quote(path: &std::path::Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

fn awk_quote(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

fn temp_path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "hawkr-cli-{}-{}-{name}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn engines() -> [&'static str; 2] {
    ["1", "0"]
}

// ----------------------------------------------------------- --unbuffered

#[test]
fn unbuffered_flushes_stdout_after_each_print() {
    // Claim (a): stdout is flushed after each print, even when it is a pipe.
    for vm in engines() {
        let mut child = hawkr()
            .env("HAWKR_VM", vm)
            .args(["--unbuffered", "BEGIN { print \"ready\"; getline x }"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let line = read_line_before(stdout, Duration::from_secs(2));
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(line.as_deref(), Some("ready\n"), "HAWKR_VM={vm}");
    }
}

#[test]
fn unbuffered_flushes_stdout_after_each_printf() {
    for vm in engines() {
        let mut child = hawkr()
            .env("HAWKR_VM", vm)
            .args(["--unbuffered", "BEGIN { printf \"ready\\n\"; getline x }"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let line = read_line_before(stdout, Duration::from_secs(2));
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(line.as_deref(), Some("ready\n"), "HAWKR_VM={vm}");
    }
}

#[test]
fn without_unbuffered_a_pipe_keeps_stdout_buffered() {
    // Claim (c): without the option, a pipe does not flush each print.
    let mut child = hawkr()
        .args(["BEGIN { print \"ready\"; getline x }"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let line = read_line_before(stdout, Duration::from_millis(400));
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(line, None, "pipe stdout should stay buffered");
}

#[test]
fn without_unbuffered_a_file_keeps_stdout_buffered() {
    // Claim (c): without the option, a file does not flush each print.
    let path = temp_path("stdout-file");
    let file = fs::File::create(&path).unwrap();
    let mut child = hawkr()
        .args(["BEGIN { print \"ready\"; getline x }"])
        .stdin(Stdio::piped())
        .stdout(Stdio::from(file))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(400));
    let seen = fs::read_to_string(&path).unwrap_or_default();
    let _ = child.kill();
    let _ = child.wait();
    let _ = fs::remove_file(&path);
    assert_eq!(seen, "", "file stdout should stay buffered");
}

#[test]
fn without_unbuffered_a_terminal_flushes_stdout() {
    // Claim (c): without the option, a terminal already flushes stdout.
    let script = r#"
import os, pty, select, sys, time
pid, fd = pty.fork()
if pid == 0:
    os.execv(sys.argv[1], [sys.argv[1], 'BEGIN { print "ready"; getline x }'])
deadline = time.time() + 2
buf = b""
while time.time() < deadline:
    ready, _, _ = select.select([fd], [], [], 0.1)
    if ready:
        try:
            chunk = os.read(fd, 1024)
        except OSError:
            break
        if not chunk:
            break
        buf += chunk
        if b"ready" in buf:
            os.write(fd, b"\n")
            os.close(fd)
            os.waitpid(pid, 0)
            sys.stdout.write("SAW\n")
            sys.exit(0)
os.kill(pid, 9)
os.waitpid(pid, 0)
sys.exit(1)
"#;
    let out = Command::new("python3")
        .args(["-c", script, env!("CARGO_BIN_EXE_hawkr")])
        .env("LC_ALL", "C")
        .output()
        .expect("python3 pty");
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("SAW"),
        "terminal stdout was not flushed: stdout {:?} stderr {:?}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn unbuffered_flushes_pipe_redirects_after_each_write() {
    // Claim (a): a `|` command receives each write straight away.
    for vm in engines() {
        let marker = temp_path(&format!("pipe-{vm}"));
        let script = temp_path(&format!("reader-{vm}.py"));
        let _ = fs::remove_file(&marker);
        fs::write(
            &script,
            "import sys\nopen(sys.argv[1], 'w').write(sys.stdin.readline())\n",
        )
        .unwrap();
        let cmd = format!("python3 {} {}", shell_quote(&script), shell_quote(&marker));
        let cmd = awk_quote(&cmd);
        let prog = format!("BEGIN {{ print \"hello\" | \"{cmd}\"; getline x; close(\"{cmd}\") }}");
        let mut child = hawkr()
            .env("HAWKR_VM", vm)
            .args(["--unbuffered", &prog])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let start = Instant::now();
        let mut seen = String::new();
        while start.elapsed() < Duration::from_secs(2) {
            seen = fs::read_to_string(&marker).unwrap_or_default();
            if seen.contains("hello") {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_file(&marker);
        let _ = fs::remove_file(&script);
        assert!(
            seen.contains("hello"),
            "HAWKR_VM={vm}: pipe reader did not see the write; file {seen:?}"
        );
    }
}

#[test]
fn unbuffered_leaves_file_redirects_buffered() {
    // Claim (b): output to files is unaffected.
    let path = temp_path("redirect-file");
    let _ = fs::remove_file(&path);
    let prog = format!(
        "BEGIN {{ print \"secret\" > \"{}\"; getline x }}",
        path.display()
    );
    let mut child = hawkr()
        .args(["--unbuffered", &prog])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(400));
    let seen = fs::read_to_string(&path).unwrap_or_default();
    // Let the program finish so a successful run still writes the file.
    drop(child.stdin.take());
    let status = child.wait().unwrap();
    let after = fs::read_to_string(&path).unwrap_or_default();
    let _ = fs::remove_file(&path);
    assert!(
        !seen.contains("secret"),
        "file redirect was flushed early: {seen:?}"
    );
    assert_eq!(status.code(), Some(0));
    assert_eq!(after, "secret\n");
}

#[test]
fn unbuffered_does_not_change_records_or_fields() {
    // Claim (b): input and RS are unaffected.
    let input = "a b\n\nc d\n";
    let prog = "BEGIN { RS = \"\" } { print NR, NF, $1 }";
    let plain = run(&[prog], input);
    let flagged = run(&["--unbuffered", prog], input);
    assert_eq!(plain.2, 0, "{}", plain.1);
    assert_eq!(flagged, plain);
    assert_eq!(plain.0, "1 2 a\n2 2 c\n");
}

#[test]
fn unbuffered_still_runs_the_program() {
    let (o, e, rc) = run(&["--unbuffered", "BEGIN { print 1+2 }"], "");
    assert_eq!((o.as_str(), e.as_str(), rc), ("3\n", "", 0));
}

// -------------------------------------------------------- --dump-bytecode

#[test]
fn dump_bytecode_lists_without_running() {
    // Claims (d) and (e).
    let (o, e, rc) = run(
        &[
            "--dump-bytecode",
            "BEGIN { print \"RAN\"; x = 1 } { s += $1 } END { print s }",
        ],
        "should-not-be-read\n",
    );
    assert_eq!(rc, 0, "{e}");
    assert_eq!(e, "");
    // The listing may quote the program's own strings.  Running BEGIN
    // would print RAN alone, not a listing.
    assert!(o.starts_with("BEGIN\n"), "BEGIN ran: {o}");
    assert!(o.contains("main rules"), "{o}");
    assert!(o.contains("END"), "{o}");
}

#[test]
fn dump_bytecode_lists_every_function() {
    let (o, e, rc) = run(
        &[
            "--dump-bytecode",
            "function add(a, b) { return a + b } BEGIN { print add(1, 2) }",
        ],
        "",
    );
    assert_eq!(rc, 0, "{e}");
    assert!(o.contains("function add"), "{o}");
    assert!(!o.contains("3\n") || o.contains("BEGIN"), "{o}");
    assert!(!o.lines().any(|line| line == "3"), "program ran: {o}");
}

#[test]
fn dump_bytecode_does_not_read_input() {
    // If the program ran, getline would block on the open stdin pipe.
    let mut child = hawkr()
        .args(["--dump-bytecode", "{ getline; print \"READ\" }"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            let mut stdout = String::new();
            if let Some(mut out) = child.stdout.take() {
                use std::io::Read;
                let _ = out.read_to_string(&mut stdout);
            }
            assert_eq!(status.code(), Some(0), "{stdout}");
            // The listing quotes the program string.  Running the rule
            // would print READ alone, and would block in getline first.
            assert!(stdout.starts_with("BEGIN\n"), "{stdout}");
            return;
        }
        if start.elapsed() > Duration::from_secs(2) {
            let _ = child.kill();
            panic!("--dump-bytecode blocked, so it probably read input");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn dump_bytecode_syntax_error_exits_2() {
    // Claim (f).
    let (o, e, rc) = run(&["--dump-bytecode", "BEGIN {"], "");
    assert_eq!(rc, 2, "{e}");
    assert_eq!(o, "");
    assert!(e.contains("syntax error"), "{e}");
    assert!(!e.contains("unknown option"), "{e}");
}

#[test]
fn dump_bytecode_fallback_exits_2_with_the_stats_reason() {
    // Claims (f) and (g).  Deep nesting is legal, but the compiler stops
    // with reason "limit", the same reason HAWKR_VM_STATS records.
    let mut expr = "1".to_string();
    for _ in 0..420 {
        expr = format!("({expr}+1)");
    }
    let prog = format!("BEGIN {{ print {expr} }}");
    let stats = temp_path("stats");
    let _ = fs::remove_file(&stats);
    let run_stats = hawkr()
        .env("HAWKR_VM", "1")
        .env("HAWKR_VM_STATS", &stats)
        .arg(&prog)
        .output()
        .unwrap();
    assert_eq!(run_stats.status.code(), Some(0));
    let recorded = fs::read_to_string(&stats).unwrap_or_default();
    let _ = fs::remove_file(&stats);
    assert_eq!(recorded, "walk limit\n");

    let (o, e, rc) = run(&["--dump-bytecode", &prog], "");
    assert_eq!(rc, 2, "{e}");
    assert_eq!(o, "");
    assert_eq!(
        e,
        "hawkr: no bytecode listing: this program uses a feature the bytecode engine does not handle (limit), so hawkr would run it on the older engine\n"
    );
}

#[test]
fn dump_bytecode_reader_going_away_exits_quietly() {
    // A closed listing pipe should end like the rest of the CLI: SIGPIPE,
    // with no panic message.  The listing is larger than a pipe buffer, so
    // the write cannot finish after the reader has gone.
    let mut prog = String::from("BEGIN {\n");
    for i in 0..4000 {
        prog.push_str(&format!("  x{i} = {i}\n"));
    }
    prog.push_str("}\n");
    let mut child = hawkr()
        .args(["--dump-bytecode", &prog])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    let by_signal = out.status.signal() == Some(13);
    let by_status = out.status.code() == Some(141);
    assert!(
        by_signal || by_status,
        "expected SIGPIPE or status 141, got signal {:?} status {:?}",
        out.status.signal(),
        out.status.code()
    );
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
}

#[test]
fn dump_bytecode_preserves_regex_bytes() {
    let path = temp_path("regex.awk");
    let mut prog = b"/a".to_vec();
    prog.push(0xff);
    prog.extend_from_slice(b"b/ { print }\n");
    fs::write(&path, &prog).unwrap();
    let out = hawkr()
        .args(["--dump-bytecode", "-f", path.to_str().unwrap()])
        .output()
        .unwrap();
    let _ = fs::remove_file(&path);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let listing = String::from_utf8_lossy(&out.stdout);
    assert!(
        listing.contains("\\xff"),
        "regex byte was not preserved:\n{listing}"
    );
    assert!(
        !listing.contains('\u{fffd}'),
        "regex byte was replaced:\n{listing}"
    );
}

#[test]
fn dump_bytecode_accepts_dash_f() {
    let path = temp_path("prog.awk");
    fs::write(&path, "BEGIN { print \"RAN\" }\n").unwrap();
    let (o, e, rc) = run(&["--dump-bytecode", "-f", path.to_str().unwrap()], "");
    let _ = fs::remove_file(&path);
    assert_eq!(rc, 0, "{e}");
    assert!(o.starts_with("BEGIN\n"), "{o}");
}

#[test]
fn help_lists_the_new_options_and_stays_within_76_columns() {
    let (o, e, rc) = run(&["--help"], "");
    assert_eq!((rc, e.as_str()), (0, ""));
    for line in o.lines() {
        assert!(
            line.len() <= 76,
            "help line longer than 76 columns ({}): {line}",
            line.len()
        );
    }
    assert!(o.contains(
        "usage: hawkr [-F fs]... [-v var=value]... [--csv | --csv-sep c]\n             [--unbuffered] [--] ('prog' | -f progfile...) [file ...]\n       hawkr --dump-bytecode ('prog' | -f progfile...)\n       hawkr -h | --help\n       hawkr -V | --version"
    ), "{o}");
    assert!(o.contains(
        "  --unbuffered    send output on as soon as it is written, rather than\n                  collecting it first; output to files is unaffected"
    ), "{o}");
    assert!(o.contains(
        "  --dump-bytecode list the instructions the program is turned into, then\n                  exit without running it"
    ), "{o}");
    assert!(o.contains(
        "  2     an error stopped hawkr: a mistake on the command line, in the\n        program or while it was running, or a program that\n        --dump-bytecode can't list"
    ), "{o}");
}

#[test]
fn error_path_usage_stays_the_one_line_message() {
    let (o, e, rc) = run(&[], "");
    assert_eq!(rc, 2);
    assert_eq!(o, "");
    assert!(
        e.contains("usage: hawkr [-F fs][-v var=value][-f progfile | 'prog'][file ...]\n"),
        "{e}"
    );
}
