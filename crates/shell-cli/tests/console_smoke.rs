// End-to-end smoke test: drive the real binary over a pipe.
//
// The unit tests cover parsing and broker wiring; this proves the shipped
// binary composes them — banner, prompt, command replies, clean exit — with
// nothing but stdin/stdout, the way a user (or a CI job) meets it.

// Tests may expect(): a panic there is the failure signal, not a crash in
// shipped code. The workspace-wide lint stays on for libs (repo pattern).
#![allow(clippy::expect_used)]

use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn the_console_answers_a_piped_session() {
  let mut child = Command::new(env!("CARGO_BIN_EXE_shell-cli"))
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .expect("spawn shell-cli");
  {
    let stdin = child.stdin.as_mut().expect("stdin handle");
    writeln!(stdin, "tabs").expect("write `tabs`");
    writeln!(stdin, "# a comment, ignored").expect("write comment");
    writeln!(stdin, "quit").expect("write `quit`");
  } // stdin closed: the binary sees EOF after the commands it needs.

  let output = child.wait_with_output().expect("collect output");
  assert!(
    output.status.success(),
    "stderr: {}",
    String::from_utf8_lossy(&output.stderr)
  );
  let stdout = String::from_utf8_lossy(&output.stdout);
  assert!(stdout.contains("console shell"), "{stdout}");
  assert!(stdout.contains("no open tabs"), "{stdout}");
}
