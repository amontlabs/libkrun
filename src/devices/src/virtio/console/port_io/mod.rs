use log::Level;
use std::io;
use std::time::Instant;
use utils::eventfd::EventFd;
use vm_memory::{VolatileSlice, WriteVolatile};

use crate::log_budget::LogBudget;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

pub trait PortInput {
    #[cfg(not(windows))]
    fn read_volatile(&mut self, buf: &mut VolatileSlice) -> Result<usize, io::Error>;

    #[cfg(windows)]
    fn read_bytes(&mut self, buf: &mut [u8]) -> Result<usize, io::Error>;

    fn wait_until_readable(&self, stopfd: Option<&EventFd>);
}

pub trait PortOutput {
    fn write_volatile(&mut self, buf: &VolatileSlice) -> Result<usize, io::Error>;

    fn wait_until_writable(&self);
}

/// Terminal properties associated with this port
pub trait PortTerminalProperties: Send + Sync {
    fn get_win_size(&self) -> (u16, u16);
}

pub fn term_fixed_size(width: u16, height: u16) -> Box<dyn PortTerminalProperties + Send + Sync> {
    Box::new(PortTerminalPropertiesFixed((width, height)))
}

pub fn output_to_log_as_err() -> Box<dyn PortOutput + Send> {
    Box::new(PortOutputLog::new())
}

struct PortTerminalPropertiesFixed((u16, u16));

impl PortTerminalProperties for PortTerminalPropertiesFixed {
    fn get_win_size(&self) -> (u16, u16) {
        self.0
    }
}

pub struct PortOutputLog {
    buf: Vec<u8>,
    budget: LogBudget,
}

impl PortOutputLog {
    const FORCE_FLUSH_TRESHOLD: usize = 512;
    const LOG_TARGET: &'static str = "init_or_kernel";
    const MAX_MESSAGE_LEN: usize = 1024;
    // Large enough for a verbose boot, so that only a guest flooding its console hits it.
    const BUDGET_MESSAGES: u32 = 4096;
    const BUDGET_MESSAGES_PER_SECOND: u32 = 16;

    fn new() -> Self {
        Self {
            buf: Vec::new(),
            budget: LogBudget::new(Self::BUDGET_MESSAGES, Self::BUDGET_MESSAGES_PER_SECOND),
        }
    }

    /// Pass the lines the guest has completed to `log`, as far as the budget allows.
    fn flush(&mut self, now: Instant, mut log: impl FnMut(&str)) {
        let mut start = 0;
        for i in 0..self.buf.len() {
            if self.buf[i] == b'\n' {
                log_line(&mut self.budget, now, "", &self.buf[start..i], &mut log);
                start = i + 1;
            }
        }
        self.buf.drain(0..start);
        // Make sure to not grow the internal buffer forever!
        if self.buf.len() > Self::FORCE_FLUSH_TRESHOLD {
            let prefix = "[missing newline]";
            log_line(&mut self.budget, now, prefix, &self.buf, &mut log);
            self.buf.clear();
        }
    }
}

/// Log a line of guest output, in messages of at most `MAX_MESSAGE_LEN` bytes of it.
fn log_line(
    budget: &mut LogBudget,
    now: Instant,
    prefix: &str,
    mut line: &[u8],
    log: &mut impl FnMut(&str),
) {
    loop {
        let (part, rest) = line.split_at(line.len().min(PortOutputLog::MAX_MESSAGE_LEN));
        if let Some(suppressed) = budget.admit(now) {
            if suppressed > 0 {
                log(&format!("[{suppressed} console messages suppressed]"));
            }
            log(&format!("{prefix}{}", escape_line(part)));
        }
        if rest.is_empty() {
            return;
        }
        line = rest;
    }
}

/// Decodes a line of guest output, escaping the characters that could change how
/// a terminal shows it or the text around it.
fn escape_line(line: &[u8]) -> String {
    // The guest's tty layer ends lines with CR LF.
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let mut escaped = String::with_capacity(line.len());
    for ch in String::from_utf8_lossy(line).chars() {
        // The ranges are the bidirectional overrides and isolates.
        let escape = ch != '\t' && ch.is_control()
            || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
        if escape {
            escaped.extend(ch.escape_default());
        } else {
            escaped.push(ch);
        }
    }
    escaped
}

impl PortOutput for PortOutputLog {
    fn write_volatile(&mut self, buf: &VolatileSlice) -> Result<usize, io::Error> {
        self.buf.write_volatile(buf).map_err(io::Error::other)?;
        self.flush(
            Instant::now(),
            |message| log::log!(target: Self::LOG_TARGET, Level::Error, "{message}"),
        );
        Ok(buf.len())
    }

    fn wait_until_writable(&self) {}
}

pub struct PortInputEmpty {}

impl PortInputEmpty {
    pub fn new() -> Self {
        PortInputEmpty {}
    }
}

impl Default for PortInputEmpty {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn write(output: &mut PortOutputLog, now: Instant, data: &[u8]) -> Vec<String> {
        let mut messages = Vec::new();
        output.buf.extend_from_slice(data);
        output.flush(now, |message| messages.push(message.to_string()));
        messages
    }

    #[test]
    fn characters_that_alter_the_display_are_escaped() {
        for (input, expected) in [
            ("\x1b[2J", r"\u{1b}[2J"),
            ("\x1b]52;c;cm0=\x07", r"\u{1b}]52;c;cm0=\u{7}"),
            ("a\x7fb\x00c", r"a\u{7f}b\u{0}c"),
            ("fake\rline", r"fake\rline"),
            ("\u{9b}2J", r"\u{9b}2J"),
            ("\u{202a}\u{202e}txt", r"\u{202a}\u{202e}txt"),
            ("\u{2066}\u{2069}txt", r"\u{2066}\u{2069}txt"),
        ] {
            assert_eq!(escape_line(input.as_bytes()), expected);
        }
    }

    #[test]
    fn printable_text_is_unchanged() {
        let text = "[  OK  ]\tdémarré ✓ 起動";
        assert_eq!(escape_line(text.as_bytes()), text);
        assert_eq!(escape_line(b"bad \xff byte"), "bad \u{fffd} byte");
    }

    #[test]
    fn only_the_cr_of_the_line_ending_is_dropped() {
        assert_eq!(escape_line(b"line\r"), "line");
        assert_eq!(escape_line(b"a\rb\r\r"), r"a\rb\r");
        assert_eq!(escape_line(b"\r"), "");
    }

    #[test]
    fn incomplete_line_is_kept_until_it_ends_or_grows_too_long() {
        let now = Instant::now();
        let mut output = PortOutputLog::new();
        assert!(write(&mut output, now, b"hel").is_empty());
        assert_eq!(write(&mut output, now, b"lo\n\nwor"), ["hello", ""]);
        assert_eq!(write(&mut output, now, b"ld\r\n"), ["world"]);

        let long = "x".repeat(PortOutputLog::FORCE_FLUSH_TRESHOLD + 1);
        assert_eq!(
            write(&mut output, now, long.as_bytes()),
            [format!("[missing newline]{long}")]
        );
        assert!(output.buf.is_empty());
    }

    #[test]
    fn long_line_is_split() {
        const MAX: usize = PortOutputLog::MAX_MESSAGE_LEN;
        for (len, parts) in [(MAX, 1), (MAX + 1, 2), (3 * MAX, 3)] {
            let line = "x".repeat(len);
            let messages = write(
                &mut PortOutputLog::new(),
                Instant::now(),
                format!("{line}\n").as_bytes(),
            );
            assert_eq!(messages.len(), parts);
            assert!(messages.iter().all(|message| message.len() <= MAX));
            assert_eq!(messages.concat(), line);
        }
    }

    #[test]
    fn flood_is_suppressed_until_the_budget_recovers() {
        const BURST: usize = PortOutputLog::BUDGET_MESSAGES as usize;
        let now = Instant::now();
        let mut output = PortOutputLog::new();

        // Empty lines are not free, and neither are the parts of a long one.
        let long_line = vec![b'x'; 2 * PortOutputLog::MAX_MESSAGE_LEN];
        let flood = [&vec![b'\n'; BURST - 1][..], &long_line, b"\n\n"].concat();
        assert_eq!(write(&mut output, now, &flood).len(), BURST);

        let later = now + Duration::from_secs(1);
        assert_eq!(
            write(&mut output, later, b"back\n"),
            ["[2 console messages suppressed]", "back"]
        );
        let sustained = write(&mut output, later, &flood).len();
        assert_eq!(
            sustained as u32,
            PortOutputLog::BUDGET_MESSAGES_PER_SECOND - 1
        );
    }
}
