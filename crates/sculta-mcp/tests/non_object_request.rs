//! A request that is valid JSON but not an object (a number, a string, `null`, or a batch
//! array) gets an Invalid Request reply with a null id. It used to be dropped without a reply,
//! so a client waiting for it hung.

use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn non_object_request_gets_invalid_request_reply() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sculta-mcp"))
        .env_remove("SCULTA_MCP_ROOT")
        .env_remove("SCULTA_MCP_LOG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn sculta-mcp");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(b"42\n{\"id\":2,\"method\":\"ping\"}\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let replies = String::from_utf8(out.stdout).unwrap();
    let mut lines = replies.lines();
    assert!(lines.next().is_some_and(|l| l.contains("-32600") && l.contains("\"id\":null")), "{replies}");
    assert!(lines.next().is_some_and(|l| l.contains("\"id\":2")), "{replies}");
}
