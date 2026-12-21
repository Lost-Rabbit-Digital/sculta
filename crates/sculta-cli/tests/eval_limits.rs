//! `--max-statements` and `--max-macro-calls` raise the caps that generated scripts run into.
use std::io::Write;
use std::process::{Command, Stdio};

fn eval(args: &[&str], script: &str) -> (Option<i32>, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sculta"))
        .arg("eval")
        .args(args)
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sculta starts");
    // A rejected flag can end the process before it reads the script: a broken pipe is fine then.
    if let Err(e) = child.stdin.take().expect("stdin is piped").write_all(script.as_bytes()) {
        assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe, "script is written: {e}");
    }
    let out = child.wait_with_output().expect("sculta finishes");
    let text = [out.stdout, out.stderr].concat();
    let text = String::from_utf8_lossy(&text).into_owned();
    (out.status.code(), text)
}

#[test]
fn statement_limit_can_be_raised_or_lowered() {
    let script = format!("a = box(1, 1, 1)\n{}", "n = 1\n".repeat(4200));
    let (code, text) = eval(&[], &script);
    assert_eq!(code, Some(1));
    assert!(text.contains("maximum statement limit (4096)"), "{text}");
    assert_eq!(eval(&["--max-statements", "5000"], &script).0, Some(0));
    assert_eq!(eval(&["--max-statements", "0"], &script).0, Some(0));
    assert!(eval(&["--max-statements", "2"], &script).1.contains("limit (2)"));
}

#[test]
fn macro_call_limit_can_be_raised() {
    let script = format!("def f(i) = i\na = box(1, 1, 1)\n{}", "n = f(1)\n".repeat(2100));
    let (code, text) = eval(&[], &script);
    assert_eq!(code, Some(1));
    assert!(text.contains("total macro calls exceed limit (2048)"), "{text}");
    let (code, text) = eval(&["--max-macro-calls", "3000"], &script);
    assert_eq!(code, Some(0), "{text}");
}

#[test]
fn limit_flags_need_a_whole_number() {
    assert_eq!(eval(&["--max-statements", "lots"], "a = box(1, 1, 1)\n").0, Some(2));
}
