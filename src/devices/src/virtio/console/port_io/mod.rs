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
    const MAX_MESSAGE_LEN: usize = 1024;
    const LOG_TARGET: &'static str = "init_or_kernel";
    // Large enough for a verbose boot, so that only a guest flooding its console hits it.
    const BUDGET_BYTES: u32 = 1024 * 1024;
    const BUDGET_BYTES_PER_SECOND: u32 = 16 * 1024;
    // The logger's timestamp, level and target take up space even if the line is empty.
    const RECORD_OVERHEAD: usize = 64;
    // Leaves room for the longest count.
    const MAX_NOTICE_LEN: usize = 64;

    fn new() -> Self {
        Self {
            buf: Vec::new(),
            budget: LogBudget::new(
                Self::BUDGET_BYTES,
                Self::BUDGET_BYTES_PER_SECOND,
                (Self::RECORD_OVERHEAD + Self::MAX_NOTICE_LEN) as u32,
                Instant::now(),
            ),
        }
    }

    fn flush(&mut self, now: Instant, mut log: impl FnMut(&str)) {
        let budget = &mut self.budget;
        let mut log_within_budget = |message: &str| {
            if let Some(suppressed) = budget.spend(Self::RECORD_OVERHEAD + message.len(), now) {
                if suppressed > 0 {
                    log(&format!("[{suppressed} console messages suppressed]"));
                }
                log(message);
            }
        };

        let mut start = 0;
        for (i, ch) in self.buf.iter().enumerate() {
            if *ch == b'\n' {
                let line = &self.buf[start..i];
                // The guest's tty layer ends lines with CR LF.
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                log_line("", line, &mut log_within_budget);
                start = i + 1;
            }
        }
        self.buf.drain(0..start);
        // Make sure to not grow the internal buffer forever!
        if self.buf.len() > Self::FORCE_FLUSH_TRESHOLD {
            let end = self.buf.len() - incomplete_char_len(&self.buf);
            log_line(
                "[missing newline]",
                &self.buf[..end],
                &mut log_within_budget,
            );
            self.buf.drain(..end);
        }
    }
}

/// How many bytes at the end of `text` start a character that `text` does not complete.
fn incomplete_char_len(text: &[u8]) -> usize {
    text.utf8_chunks()
        .last()
        .map(|chunk| chunk.invalid())
        .filter(|tail| str::from_utf8(tail).is_err_and(|e| e.error_len().is_none()))
        .map_or(0, <[u8]>::len)
}

/// Whether `ch` could change how a terminal shows the text around it.
fn alters_display(ch: char) -> bool {
    match ch {
        '\t' => false,
        // Line and paragraph separators, then bidirectional overrides and isolates.
        '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => true,
        _ => ch.is_control(),
    }
}

/// Log a line of guest output, in several messages if it is too long for one.
fn log_line(prefix: &str, line: &[u8], log: &mut impl FnMut(&str)) {
    let mut message = String::from(prefix);
    let mut append = |part: &str| {
        if message.len() + part.len() > PortOutputLog::MAX_MESSAGE_LEN {
            log(&message);
            message.clear();
        }
        message.push_str(part);
    };
    for ch in String::from_utf8_lossy(line).chars() {
        if alters_display(ch) {
            append(&ch.escape_default().to_string());
        } else {
            append(ch.encode_utf8(&mut [0; 4]));
        }
    }
    log(&message);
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

    fn write_at(output: &mut PortOutputLog, now: Instant, data: &[u8]) -> Vec<String> {
        let mut messages = Vec::new();
        output.buf.extend_from_slice(data);
        output.flush(now, |message| messages.push(message.to_string()));
        messages
    }

    fn write(output: &mut PortOutputLog, data: &[u8]) -> Vec<String> {
        write_at(output, Instant::now(), data)
    }

    fn write_once(data: &[u8]) -> Vec<String> {
        write(&mut PortOutputLog::new(), data)
    }

    #[test]
    fn characters_that_alter_the_display_are_escaped() {
        for (input, expected) in [
            ("\x1b[2J\n", r"\u{1b}[2J"),
            ("\x1b]52;c;cm0=\x07\n", r"\u{1b}]52;c;cm0=\u{7}"),
            ("\u{9b}2J\n", r"\u{9b}2J"),
            ("a\x7fb\x00c\n", r"a\u{7f}b\u{0}c"),
            ("fake\rline\n", r"fake\rline"),
            ("\u{202a}\u{202e}txt\n", r"\u{202a}\u{202e}txt"),
            ("\u{2066}\u{2069}txt\n", r"\u{2066}\u{2069}txt"),
            ("a\u{2028}b\u{2029}c\n", r"a\u{2028}b\u{2029}c"),
        ] {
            assert_eq!(write_once(input.as_bytes()), [expected]);
        }
    }

    #[test]
    fn printable_text_is_unchanged() {
        assert_eq!(
            write_once("[  OK  ]\tdémarré ✓ 起動\r\n\n".as_bytes()),
            ["[  OK  ]\tdémarré ✓ 起動", ""]
        );
        assert_eq!(write_once(b"bad \xff byte\n"), ["bad \u{fffd} byte"]);
    }

    #[test]
    fn incomplete_line_is_kept_until_it_ends_or_grows_too_long() {
        let mut output = PortOutputLog::new();
        assert!(write(&mut output, b"hel").is_empty());
        assert_eq!(write(&mut output, b"lo\nwor"), ["hello"]);
        assert_eq!(write(&mut output, b"ld\r"), [""; 0]);
        assert_eq!(write(&mut output, b"\n"), ["world"]);

        let long = "x".repeat(PortOutputLog::FORCE_FLUSH_TRESHOLD + 1);
        assert_eq!(
            write(&mut output, long.as_bytes()),
            [format!("[missing newline]{long}")]
        );
        assert!(output.buf.is_empty());
    }

    #[test]
    fn character_split_between_writes_is_kept_whole() {
        let (start, end) = "🦀".as_bytes().split_at(3);
        let long = "x".repeat(PortOutputLog::FORCE_FLUSH_TRESHOLD);
        let mut output = PortOutputLog::new();
        assert_eq!(
            write(&mut output, &[long.as_bytes(), start].concat()),
            [format!("[missing newline]{long}")]
        );
        assert_eq!(write(&mut output, &[end, b"\n"].concat()), ["🦀"]);

        // An invalid byte cannot be completed, so it is not kept.
        assert_eq!(
            write(&mut output, &[long.as_bytes(), b"\xff"].concat()),
            [format!("[missing newline]{long}\u{fffd}")]
        );
        assert!(output.buf.is_empty());
    }

    #[test]
    fn long_line_is_split_between_characters_within_the_limit() {
        const MAX: usize = PortOutputLog::MAX_MESSAGE_LEN;
        for (ch, logged) in [
            ("é", "é"),
            ("🦀", "🦀"),
            ("\x1b", r"\u{1b}"),
            ("\u{2028}", r"\u{2028}"),
        ] {
            // Every way for the character to straddle the limit.
            for padding in MAX - logged.len() - 1..=MAX + 1 {
                let padding = "x".repeat(padding);
                let messages = write_once(format!("{padding}{ch}{ch}\n").as_bytes());

                assert_eq!(messages.concat(), format!("{padding}{logged}{logged}"));
                assert!(messages.iter().all(|message| message.len() <= MAX));
                // Neither a character nor an escape sequence is cut.
                assert_eq!(
                    messages
                        .iter()
                        .map(|message| message.matches(logged).count())
                        .sum::<usize>(),
                    2
                );
            }
        }
    }

    #[test]
    fn flood_is_suppressed_until_the_budget_recovers() {
        const LINE_COST: u32 = PortOutputLog::RECORD_OVERHEAD as u32 + 9;
        let start = Instant::now();
        let mut output = PortOutputLog::new();
        output.budget = LogBudget::new(2 * LINE_COST, LINE_COST, 0, start);

        assert_eq!(
            write_at(&mut output, start, &b"123456789\n".repeat(5)),
            ["123456789", "123456789"]
        );
        assert_eq!(
            write_at(&mut output, start + Duration::from_secs(1), b"back\n"),
            ["[3 console messages suppressed]", "back"]
        );
    }

    #[test]
    fn flood_of_empty_lines_stays_within_the_budget() {
        const SECONDS: usize = 60;
        const WRITES_PER_SECOND: usize = 10;
        let mut output = PortOutputLog::new();
        let start = Instant::now();
        let flood = [b'\n'; 4096];

        let mut records = 0;
        let mut bytes = 0;
        for i in 0..=SECONDS * WRITES_PER_SECOND {
            let now = start + Duration::from_secs(1) * i as u32 / WRITES_PER_SECOND as u32;
            for message in write_at(&mut output, now, &flood) {
                records += 1;
                bytes += PortOutputLog::RECORD_OVERHEAD + message.len();
            }
        }

        let budget = PortOutputLog::BUDGET_BYTES as usize
            + PortOutputLog::BUDGET_BYTES_PER_SECOND as usize * SECONDS;
        assert!(bytes <= budget, "{bytes} > {budget}");
        assert!(records <= budget / PortOutputLog::RECORD_OVERHEAD);
        // The budget is spent rather than withheld.
        assert!(bytes > budget * 9 / 10, "{bytes} of {budget}");
    }
}
