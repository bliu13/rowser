//! Operating-system modules: one file per OS family, gated by `target_os`.
//!
//! Gating lives here and only here, so `lib.rs` stays a flat selector table.
//! Implementations live beside this file (`unix.rs`, `darwin.rs`,
//! `windows.rs`); generic code imports through this module and never reasons
//! about `target_os` itself.

#[cfg(any(
  target_os = "linux",
  target_os = "freebsd",
  target_os = "netbsd",
  target_os = "openbsd",
  target_os = "redox"
))]
pub mod unix;

#[cfg(target_os = "macos")]
pub mod darwin;

#[cfg(target_os = "windows")]
pub mod windows;
