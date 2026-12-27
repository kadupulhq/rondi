//! Daemon messages: plain text on standard error or in syslog up to the
//! `-V` level, and structured events in the `-o` file.

use super::config::{LogFile, LogLevel};
use std::io::Write;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy)]
pub(crate) struct Log {
    level: LogLevel,
    text: Text,
}

/// The log of the running daemon, for code that is not handed one.
static CURRENT: OnceLock<Log> = OnceLock::new();

/// Writes `text` as [`Log::event`] writes its plain text. Before a daemon
/// has started its log, nothing is written.
pub(crate) fn report(level: LogLevel, text: &str) {
    if let Some(log) = CURRENT.get()
        && level <= log.level
    {
        log.plain(level, text);
    }
}

/// Where the plain-text messages go.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Text {
    StandardError,
    Syslog,
    /// A background daemon with a `-o` file has only the file.
    Nowhere,
}

impl Text {
    fn choose(foreground: bool, has_file: bool) -> Self {
        match (foreground, has_file) {
            (true, _) => Self::StandardError,
            (false, true) => Self::Nowhere,
            (false, false) => Self::Syslog,
        }
    }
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
        let text = Text::choose(foreground, file.is_some());
        if text == Text::Syslog {
            // SAFETY: the identifier is a static string, which `openlog`
            // keeps a pointer to.
            unsafe { libc::openlog(c"rrdcached".as_ptr(), libc::LOG_PID, libc::LOG_DAEMON) };
        }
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
        let log = Self { level, text };
        let _ = CURRENT.set(log);
        log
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_goes_to_one_place() {
        assert_eq!(Text::choose(true, false), Text::StandardError);
        assert_eq!(Text::choose(true, true), Text::StandardError);
        assert_eq!(Text::choose(false, false), Text::Syslog);
        assert_eq!(Text::choose(false, true), Text::Nowhere);
    }

    #[test]
    fn levels_map_to_the_syslog_severities() {
        // The severity numbers of syslog(3), most severe first.
        let levels = [
            LogLevel::Emerg,
            LogLevel::Alert,
            LogLevel::Crit,
            LogLevel::Err,
            LogLevel::Warning,
            LogLevel::Notice,
            LogLevel::Info,
            LogLevel::Debug,
        ];
        for (severity, level) in (0..).zip(levels) {
            assert_eq!(priority(level), severity, "{level:?}");
        }
    }
}
