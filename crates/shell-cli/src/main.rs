//! The console shell binary: a REPL over the same broker seam as the iced
//! window.
//!
//! Deliberately dumb: parsing and execution live in [`shell_cli::repl`],
//! state in [`shell_cli::ConsoleShell`]. This file owns only the loop, the
//! prompt, and where messages go.
//!
//! No logging backend is installed here — that is `browser-entry`'s job for
//! the windowed session — so the library crates' `log` calls are quiet
//! no-ops in this binary, and everything the user should see arrives as a
//! REPL message on stdout.

use browser_config::BROWSER_NAME;
use shell_cli::ConsoleShell;
use shell_cli::repl::{self, Outcome};
use std::io::{BufRead, Write, stdin, stdout};
use std::process::ExitCode;

/// The largest single command line the REPL will read, in bytes of input
/// (the trailing newline does not count). Derived from the broker's own
/// [`browser_sandbox::LIMITS`] `max_string` ceiling so an oversized paste
/// cannot make the console buffer unbounded amounts of input before
/// `repl::parse` ever sees it; deriving keeps the two in lockstep instead
/// of trusting a duplicated literal.
const MAX_LINE_BYTES: usize = browser_sandbox::LIMITS.max_string as usize;

/// What one capped read from the console input produced.
#[derive(Debug)]
enum LineRead {
  /// The input side ended with nothing left to read.
  Eof,
  /// A whole line within the cap, delimiter included (as [`BufRead::read_line`]
  /// delivers it; `repl::parse` trims).
  Line(String),
  /// The line passed [`MAX_LINE_BYTES`]; its remainder has been drained so
  /// the next read starts on the following command.
  TooLong,
}

/// Read one line from `input`, refusing to buffer more than [`MAX_LINE_BYTES`]
/// bytes of it.
///
/// The cap is enforced while reading, not after: chunks are walked with
/// [`BufRead::fill_buf`] / [`BufRead::consume`], so a hostile paste cannot
/// make the console allocate unbounded input before `repl::parse` ever sees
/// it. Once the line is provably over the cap its remainder is drained (up
/// to and including the next newline, or EOF) so the following read starts
/// on a clean boundary. A short line that ends at EOF (no newline) is still
/// a line.
fn read_line_capped(input: &mut impl BufRead) -> std::io::Result<LineRead> {
  let mut bytes: Vec<u8> = Vec::new();
  loop {
    let avail = input.fill_buf()?;
    if avail.is_empty() {
      // EOF: nothing at all is the clean end of the session; a partial line
      // with no trailing newline is still a (bounded) line.
      if bytes.is_empty() {
        return Ok(LineRead::Eof);
      }
      return Ok(LineRead::Line(finish_line(bytes)?));
    }
    match avail.iter().position(|&b| b == b'\n') {
      Some(pos) => {
        // The delimiter is in this chunk: the content before it decides.
        // Over the cap, the newline is consumed right here, so there is
        // nothing left to drain - draining further would eat the NEXT line.
        let over_cap = bytes.len() + pos > MAX_LINE_BYTES;
        bytes.extend_from_slice(&avail[..=pos]);
        input.consume(pos + 1);
        if over_cap {
          // Rejected without inspection: not even a UTF-8 check, since the
          // whole point is that hostile input must not steer the console.
          return Ok(LineRead::TooLong);
        }
        return Ok(LineRead::Line(finish_line(bytes)?));
      }
      None => {
        if bytes.len() + avail.len() > MAX_LINE_BYTES {
          // No newline in sight and already over the cap: the line is
          // hopeless. Drop this chunk, then drain through the next newline
          // (or EOF) so the following read starts on the next command.
          // (Lengths are computed in their own statements: reading them
          // inside the `consume` call would keep the chunk's borrow of
          // `input` alive across the call's own mutable borrow.)
          let chunk_len = avail.len();
          input.consume(chunk_len);
          loop {
            let rest = input.fill_buf()?;
            if rest.is_empty() {
              break; // EOF ended the oversized line too.
            }
            match rest.iter().position(|&b| b == b'\n') {
              Some(pos) => {
                input.consume(pos + 1);
                break;
              }
              None => {
                let chunk_len = rest.len();
                input.consume(chunk_len);
              }
            }
          }
          return Ok(LineRead::TooLong);
        }
        let chunk_len = avail.len();
        bytes.extend_from_slice(avail);
        input.consume(chunk_len);
      }
    }
  }
}

/// Turn a complete, within-cap line into the String `repl::parse` expects,
/// matching what [`BufRead::read_line`] does: a line that is not valid UTF-8
/// is an error (the console exits on it), never a silent replacement.
fn finish_line(bytes: Vec<u8>) -> std::io::Result<String> {
  String::from_utf8(bytes)
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "stream did not contain valid UTF-8"))
}

fn main() -> ExitCode {
  // Servo's content-process re-exec (ADR-0001): this binary can host the
  // real engine when built with `browser-engine-servo/servo`, in which
  // case Servo may relaunch it with `--content-process <token>`. Handle
  // that before the REPL banner — a content process is not a console
  // session. (The stub build has no content processes to host; a stray
  // pair is rejected, never run.)
  if browser_engine_servo::maybe_run_content_process(&std::env::args().collect::<Vec<_>>()) {
    // Unreachable: handling the pair ends the process inside Servo.
    return ExitCode::SUCCESS;
  }

  // Deliberately no termination-signal watcher here (unlike `rowser`): the
  // REPL blocks on stdin reads, and a flag polled from another thread cannot
  // wake it without rewriting the loop around a self-pipe. Signals keep their
  // default disposition — Ctrl-C ends the console the way any shell tool's
  // would, and there is no UI session to wind down.
  println!("{BROWSER_NAME} console shell");
  println!("the same broker as the windowed shell, behind a text prompt.");
  println!("type `help` for commands; `quit` (or `exit`) to leave.");

  let mut shell = ConsoleShell::new();
  // The engine-disconnect latch lives in the shell; this only makes sure
  // the stdout report reaches the user exactly once.
  let mut reported_gone = false;
  // One lock held for the whole session: `Stdin` itself is only `Read` on
  // this toolchain (`BufRead` lives on `StdinLock`), and nothing else in the
  // process reads stdin, so there is no lock to contend with.
  let mut input = stdin().lock();

  loop {
    print!("{BROWSER_NAME}> ");
    if stdout().flush().is_err() {
      break; // stdout went away (closed pipe): nothing left to serve.
    }
    let line = match read_line_capped(&mut input) {
      Ok(LineRead::Eof) => break, // EOF: the input side went away too.
      Ok(LineRead::Line(line)) => line,
      Ok(LineRead::TooLong) => {
        // The oversized remainder was drained inside the reader; the next
        // prompt starts on the following command, not mid-line.
        println!("{BROWSER_NAME}: line ignored; longer than the {MAX_LINE_BYTES}-byte input limit");
        continue;
      }
      Err(err) => {
        // An input failure is not a clean end of session (EOF is): leave,
        // but say so in the exit status too, so pipes and scripts can tell
        // "user closed the console" from "the console broke".
        eprintln!("{BROWSER_NAME}: input failed ({err}); leaving the console shell");
        return ExitCode::FAILURE;
      }
    };

    match repl::parse(&line) {
      Err(message) => println!("{BROWSER_NAME}: {message}"),
      // Blank line or comment: straight back to the prompt.
      Ok(None) => continue,
      Ok(Some(command)) => {
        let (outcome, message) = repl::execute(&mut shell, command);
        if !message.is_empty() {
          println!("{message}");
        }
        // One pump per command keeps broker state fresh for the next reply
        // (the engine answers asynchronously); a console has no vsync.
        shell.pump_events();
        if !reported_gone && shell.engine_gone() {
          reported_gone = true;
          println!("{BROWSER_NAME}: the engine event channel is gone; tabs will stop updating");
        }
        // A command that could not be delivered (engine gone or panicked)
        // must not pass as a silent success: this binary has no logging
        // backend, so stdout is where the drop surfaces.
        if shell.take_command_drops() {
          println!("{BROWSER_NAME}: the engine is unreachable; a command was dropped");
        }
        // Content-process crashes surface here for the same reason as the
        // lines above: this binary has no logging backend, so stdout is
        // where they land. The session keeps running without the dead tab;
        // the user closes or reopens it from the prompt.
        for id in shell.take_crashed_tabs() {
          println!("{BROWSER_NAME}: tab {id} crashed; its content process is gone");
        }
        // Page console output surfaces here for the same reason as the
        // lines above: this binary has no logging backend, so stdout is
        // where it lands. The text is content the user asked to see (the
        // console shell's whole point), and may carry anything the page
        // printed — which is exactly why it rides stdout here and never a
        // log line.
        for (id, entry) in shell.take_console_messages() {
          println!("{}", shell_cli::format_console_message(id, &entry));
        }
        // A dialog raised by content surfaces here for the same reason — and
        // more urgently: the page's script stays blocked until it is
        // answered, so an unreported arrival would read as a frozen tab.
        // Only the kind rides this line; the dialog's text belongs to the
        // `pending` listing where the user decides it.
        for (id, kind) in shell.take_dialog_reports() {
          println!("{}", shell_cli::format_dialog_report(id, kind));
        }
        // A page notification surfaces here for the same reason as console
        // output: this binary has no logging backend, and the notice's
        // title and body are the page's message to the user. They ride
        // stdout here — the deliberate surface — and never a log line.
        for (id, notification_id, title, body) in shell.take_notifications() {
          println!("{}", shell_cli::format_notification(id, notification_id, &title, &body));
        }
        // A context menu raised by content surfaces here for the same reason
        // as a dialog: the page waits on a selection or a dismissal. Only ids
        // and the item count ride this line — the labels belong to `pending`
        // (and `menu`), where the user reads them.
        for (id, menu_id, items) in shell.take_menu_reports() {
          println!("{}", shell_cli::format_menu_report(id, menu_id, items));
        }
        if matches!(outcome, Outcome::Quit) {
          break;
        }
      }
    }
  }

  ExitCode::SUCCESS
}

#[cfg(test)]
#[allow(clippy::expect_used)]
#[path = "tests/bin.rs"]
mod bin_tests;
