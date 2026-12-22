use log::Level;
use std::io;
use utils::eventfd::EventFd;
use vm_memory::{VolatileSlice, WriteVolatile};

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

#[derive(Default)]
pub struct PortOutputLog {
    buf: Vec<u8>,
}

impl PortOutputLog {
    const FORCE_FLUSH_TRESHOLD: usize = 512;
    const MAX_MESSAGE_LEN: usize = 1024;
    const LOG_TARGET: &'static str = "init_or_kernel";

    fn new() -> Self {
        Self::default()
    }

    fn flush(&mut self, mut log: impl FnMut(&str)) {
        let mut start = 0;
        for (i, ch) in self.buf.iter().enumerate() {
            if *ch == b'\n' {
                let line = &self.buf[start..i];
                // The guest's tty layer ends lines with CR LF.
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                log_line("", line, &mut log);
                start = i + 1;
            }
        }
        self.buf.drain(0..start);
        // Make sure to not grow the internal buffer forever!
        if self.buf.len() > Self::FORCE_FLUSH_TRESHOLD {
            let end = self.buf.len() - incomplete_char_len(&self.buf);
            log_line("[missing newline]", &self.buf[..end], &mut log);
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
        self.flush(|message| log::log!(target: Self::LOG_TARGET, Level::Error, "{message}"));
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
    use super::*;

    fn write(output: &mut PortOutputLog, data: &[u8]) -> Vec<String> {
        let mut messages = Vec::new();
        output.buf.extend_from_slice(data);
        output.flush(|message| messages.push(message.to_string()));
        messages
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
}
