//! `--pivot` takes named modes only; point pivots are per part in the script.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::io::Write;
use std::process::{Command, Stdio};

fn run_eval(args: &[&str], stdin_data: &str) -> (i32, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sculta"))
        .arg("eval")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn sculta");
    // A usage error exits before it reads the script, which closes the pipe.
    if let Err(e) = child.stdin.take().unwrap().write_all(stdin_data.as_bytes()) {
        assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe, "{e}");
    }
    let out = child.wait_with_output().expect("wait sculta");
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stderr).into_owned())
}

#[test]
fn point_pivot_on_cli_is_a_usage_error_that_names_the_script_form() {
    for point in ["(0,0,0)", "0,0,0", "(0, 0, 0)"] {
        let (code, err) = run_eval(&["--pivot", point, "-"], "a = box(1, 1, 1)\n");
        assert_eq!(code, 2, "--pivot {point} should exit 2: {err}");
        assert!(err.contains("--pivot takes origin|center|base"), "{point}: {err}");
        assert!(err.contains("part | pivot((x, y, z))"), "{point}: {err}");
        assert!(!err.contains("or a point (x,y,z)"), "stale message leaked for {point}: {err}");
    }
}

#[test]
fn named_pivot_modes_still_parse_on_cli() {
    for mode in ["origin", "center", "base"] {
        let (code, err) = run_eval(&["--pivot", mode, "-"], "a = box(1, 1, 1)\n");
        assert_eq!(code, 0, "--pivot {mode} should succeed: {err}");
    }
}
