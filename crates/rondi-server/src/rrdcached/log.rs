//! Daemon messages: plain text on standard error or in syslog up to the
//! `-V` level, and structured events in the `-o` file.

use super::config::{LogFile, LogLevel};
use std::io::Write;
use std::sync::Arc;

pub(crate) struct Log {
    level: LogLevel,
    text: Text,
}

/// Where the plain-text messages go.
enum Text {
    StandardError,
    Syslog,
    /// A background daemon with a `-o` file has only the file.
    Nowhere,
}

impl Log {
    /// Starts logging. With a `-o` file, tracing events (the daemon's own
    /// and the request handlers') are written to it as JSON lines.
    // Compatibility: in the foreground the reference prints its messages up
    // to the `-V` level on standard error, LOG_ERR by default; in the
    // background they go to syslog as `rrdcached[<pid>]` with the daemon
    // facility, or to the `-o` file alone (RCD-50).
    // Provenance: black-box compatibility test.
    // Rondi difference (RD-007): `-o` holds Rondi's structured events, not
    // the reference's text.
    pub(crate) fn start(level: LogLevel, file: Option<LogFile>, foreground: bool) -> Self {
        let text = match (foreground, &file) {
            (true, _) => Text::StandardError,
            (false, Some(_)) => Text::Nowhere,
            (false, None) => {
                // SAFETY: the identifier is a static string, which `openlog`
                // keeps a pointer to.
                unsafe { libc::openlog(c"rrdcached".as_ptr(), libc::LOG_PID, libc::LOG_DAEMON) };
                Text::Syslog
            }
        };
        if let Some(file) = file {
            let verbosity = if level >= LogLevel::Debug {
                tracing::Level::DEBUG
            } else {
                tracing::Level::INFO
            };
            let _ = tracing_subscriber::fmt()
                .json()
                .with_max_level(verbosity)
                .with_writer(Arc::new(file.file))
                .try_init();
        }
        Self { level, text }
    }

    /// Records a lifecycle event: `text` as plain text when `level` is
    /// within `-V`, and `event` in the `-o` file.
    pub(crate) fn event(&self, level: LogLevel, event: &'static str, text: &str) {
        if level <= self.level {
            self.plain(level, text);
        }
        match level {
            LogLevel::Debug => tracing::debug!(detail = text, "{event}"),
            LogLevel::Info | LogLevel::Notice => tracing::info!(detail = text, "{event}"),
            LogLevel::Warning => tracing::warn!(detail = text, "{event}"),
            _ => tracing::error!(detail = text, "{event}"),
        }
    }

    /// Reports why the daemon stops.
    pub(crate) fn failure(&self, text: &str) {
        self.event(LogLevel::Err, "rrdcached_failed", text);
    }

    fn plain(&self, level: LogLevel, text: &str) {
        match self.text {
            Text::StandardError => {
                let _ = writeln!(std::io::stderr(), "{text}");
            }
            Text::Syslog => {
                // A NUL would end the message early; no message has one.
                let Ok(message) = std::ffi::CString::new(text) else {
                    return;
                };
                // SAFETY: the format takes exactly one string argument,
                // and both strings are NUL-terminated.
                unsafe { libc::syslog(priority(level), c"%s".as_ptr(), message.as_ptr()) };
            }
            Text::Nowhere => {}
        }
    }
}

fn priority(level: LogLevel) -> libc::c_int {
    match level {
        LogLevel::Emerg => libc::LOG_EMERG,
        LogLevel::Alert => libc::LOG_ALERT,
        LogLevel::Crit => libc::LOG_CRIT,
        LogLevel::Err => libc::LOG_ERR,
        LogLevel::Warning => libc::LOG_WARNING,
        LogLevel::Notice => libc::LOG_NOTICE,
        LogLevel::Info => libc::LOG_INFO,
        LogLevel::Debug => libc::LOG_DEBUG,
    }
}
