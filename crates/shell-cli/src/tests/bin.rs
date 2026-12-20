use super::{LineRead, MAX_LINE_BYTES, read_line_capped};
use std::io::{BufRead, Cursor};

fn capped(data: &[u8]) -> Cursor<Vec<u8>> {
  Cursor::new(data.to_vec())
}

/// A reader that hands its input out in small fixed-size pieces: a one-shot
/// buffer like `Cursor` returns the whole remainder in a single fill, so the
/// accumulation and drain loops only ever run once. Chunk boundaries — and
/// the loop iterations they force — need a reader that doles the input out
/// piece by piece.
struct ChunkedReader<'a> {
  data: &'a [u8],
  pos: usize,
  chunk: usize,
}

impl<'a> ChunkedReader<'a> {
  fn new(data: &'a [u8], chunk: usize) -> Self {
    Self { data, pos: 0, chunk }
  }
}

impl<'a> BufRead for ChunkedReader<'a> {
  fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
    let end = (self.pos + self.chunk).min(self.data.len());
    Ok(&self.data[self.pos..end])
  }

  fn consume(&mut self, amt: usize) {
    self.pos += amt;
  }
}

// `BufRead` requires `Read`; the reader is only ever driven through
// `fill_buf`/`consume`, so this is the plain copy-through default.
impl<'a> std::io::Read for ChunkedReader<'a> {
  fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
    let avail = self.fill_buf()?;
    let n = avail.len().min(buf.len());
    buf[..n].copy_from_slice(&avail[..n]);
    self.consume(n);
    Ok(n)
  }
}

#[test]
fn reads_plain_lines_until_eof() {
  let mut input = capped(b"help\nquit\n");
  assert!(matches!(
    read_line_capped(&mut input),
    Ok(LineRead::Line(line)) if line == "help\n"
  ));
  assert!(matches!(
    read_line_capped(&mut input),
    Ok(LineRead::Line(line)) if line == "quit\n"
  ));
  assert!(matches!(read_line_capped(&mut input), Ok(LineRead::Eof)));
}

#[test]
fn empty_input_is_eof() {
  let mut input = capped(b"");
  assert!(matches!(read_line_capped(&mut input), Ok(LineRead::Eof)));
}

#[test]
fn short_line_without_newline_at_eof_is_still_a_line() {
  let mut input = capped(b"abc");
  assert!(matches!(
    read_line_capped(&mut input),
    Ok(LineRead::Line(line)) if line == "abc"
  ));
  assert!(matches!(read_line_capped(&mut input), Ok(LineRead::Eof)));
}

#[test]
fn line_at_the_cap_is_accepted() {
  // MAX_LINE_BYTES - 1 bytes of content plus the newline: MAX total.
  let mut input = capped(format!("{}\n", "x".repeat(MAX_LINE_BYTES - 1)).as_bytes());
  assert!(matches!(read_line_capped(&mut input), Ok(LineRead::Line(_))));
  // Exactly at the cap: accepted, mirroring the broker's `len > cap` rule.
  let mut input = capped(format!("{}\n", "x".repeat(MAX_LINE_BYTES)).as_bytes());
  assert!(matches!(read_line_capped(&mut input), Ok(LineRead::Line(_))));
  assert!(matches!(read_line_capped(&mut input), Ok(LineRead::Eof)));
}

#[test]
fn over_cap_line_is_rejected_and_fully_drained() {
  // One byte past the cap of content, then a real command: the oversized
  // line must be rejected whole, and the drain must not eat the next one.
  let oversized = format!("{}\nquit\n", "x".repeat(MAX_LINE_BYTES + 1));
  let mut input = capped(oversized.as_bytes());
  assert!(matches!(read_line_capped(&mut input), Ok(LineRead::TooLong)));
  assert!(matches!(
    read_line_capped(&mut input),
    Ok(LineRead::Line(line)) if line == "quit\n"
  ));
  assert!(matches!(read_line_capped(&mut input), Ok(LineRead::Eof)));
}

#[test]
fn over_cap_line_ending_at_eof_is_drained_to_end() {
  // No trailing newline at all: the drain must still run to EOF.
  let oversized = "x".repeat(MAX_LINE_BYTES + 10);
  let mut input = capped(oversized.as_bytes());
  assert!(matches!(read_line_capped(&mut input), Ok(LineRead::TooLong)));
  assert!(matches!(read_line_capped(&mut input), Ok(LineRead::Eof)));
}

#[test]
fn invalid_utf8_line_fails_like_read_line_would() {
  // 0xFF is not valid UTF-8: `BufRead::read_line` errors on such a line,
  // and the capped reader must too (the console exits on it).
  let mut input = capped(b"open \xff\n");
  let err = read_line_capped(&mut input).expect_err("invalid UTF-8 must fail");
  assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn over_cap_invalid_utf8_is_rejected_without_inspection() {
  // The over-cap path drops the line unread: hostile bytes must not be
  // able to end the console session through a UTF-8 error.
  let mut data = vec![0xFF_u8; MAX_LINE_BYTES + 1];
  data.extend_from_slice(b"\nquit\n");
  let mut input = capped(&data);
  assert!(matches!(read_line_capped(&mut input), Ok(LineRead::TooLong)));
  assert!(matches!(
    read_line_capped(&mut input),
    Ok(LineRead::Line(line)) if line == "quit\n"
  ));
}

#[test]
fn lines_assembled_across_many_fills() {
  // Two-byte fills: "help\n" spans several fills (three accumulation
  // iterations) instead of a single whole-buffer read.
  let mut input = ChunkedReader::new(b"help\nquit\n", 2);
  assert!(matches!(
    read_line_capped(&mut input),
    Ok(LineRead::Line(line)) if line == "help\n"
  ));
  assert!(matches!(
    read_line_capped(&mut input),
    Ok(LineRead::Line(line)) if line == "quit\n"
  ));
  assert!(matches!(read_line_capped(&mut input), Ok(LineRead::Eof)));
}

#[test]
fn over_cap_across_fills_drains_to_the_next_command() {
  // The cap trips while no newline is visible yet, so the drain loop runs
  // over real content: with 64-byte fills and 100 bytes past the payload's
  // overrun, the newline lands mid-fill (byte 36 of 42), and whatever
  // follows it in that same fill must survive for the next command.
  let payload = "x".repeat(MAX_LINE_BYTES + 100);
  let mut data = payload.into_bytes();
  data.extend_from_slice(b"\nquit\n");
  let mut input = ChunkedReader::new(&data, 64);
  assert!(matches!(read_line_capped(&mut input), Ok(LineRead::TooLong)));
  assert!(matches!(
    read_line_capped(&mut input),
    Ok(LineRead::Line(line)) if line == "quit\n"
  ));
  assert!(matches!(read_line_capped(&mut input), Ok(LineRead::Eof)));
}
