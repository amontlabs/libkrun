//! Captures what the calling thread logs, as tests share the process-wide logger.

use std::cell::RefCell;
use std::sync::Once;

use log::{Level, LevelFilter, Log, Metadata, Record};

struct Capture {
    filter: LevelFilter,
    messages: Vec<(Level, String)>,
}

thread_local! {
    static CAPTURE: RefCell<Option<Capture>> = const { RefCell::new(None) };
}

struct ThreadLogger;

impl Log for ThreadLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        CAPTURE.with_borrow(|capture| {
            capture
                .as_ref()
                .is_some_and(|capture| metadata.level() <= capture.filter)
        })
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            let message = record.args().to_string();
            CAPTURE.with_borrow_mut(|capture| {
                let capture = capture.as_mut().unwrap();
                capture.messages.push((record.level(), message));
            });
        }
    }

    fn flush(&self) {}
}

/// Run `f`, and return what it logs on this thread at the levels `filter` lets through.
pub(super) fn capture_log(filter: LevelFilter, f: impl FnOnce()) -> Vec<(Level, String)> {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        log::set_logger(&ThreadLogger).unwrap();
        log::set_max_level(LevelFilter::Trace);
    });

    CAPTURE.set(Some(Capture {
        filter,
        messages: Vec::new(),
    }));
    f();
    CAPTURE.take().unwrap().messages
}
