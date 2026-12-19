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
use std::io::{Write, stdin, stdout};
use std::process::ExitCode;

fn main() -> ExitCode {
  // Servo's content-process re-exec (ADR-0001): this binary can host the
  // real engine when built with `browser-engine-servo/servo`, in which
  // case Servo may relaunch it with `--content-process <token>`. Handle
  // that before the REPL banner — a content process is not a console
  // session. (The stub build has no content processes to host; a stray
  // pair is reported, never run.)
  if browser_engine_servo::maybe_run_content_process(&std::env::args().collect::<Vec<_>>()) {
    // Unreachable: handling the pair ends the process inside Servo.
    return ExitCode::SUCCESS;
  }

  println!("{BROWSER_NAME} console shell");
  println!("the same broker as the windowed shell, behind a text prompt.");
  println!("type `help` for commands; `quit` (or `exit`) to leave.");

  let mut shell = ConsoleShell::new();
  // The engine-disconnect latch lives in the shell; this only makes sure
  // the (otherwise silent) log warning reaches the user exactly once.
  let mut reported_gone = false;
  let input = stdin();

  loop {
    print!("{BROWSER_NAME}> ");
    if stdout().flush().is_err() {
      break; // stdout went away (closed pipe): nothing left to serve.
    }
    let mut line = String::new();
    match input.read_line(&mut line) {
      Ok(0) => break, // EOF: the input side went away too.
      Ok(_) => {}
      Err(err) => {
        eprintln!("{BROWSER_NAME}: input failed ({err}); leaving the console shell");
        break;
      }
    }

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
        if matches!(outcome, Outcome::Quit) {
          break;
        }
      }
    }
  }

  ExitCode::SUCCESS
}
