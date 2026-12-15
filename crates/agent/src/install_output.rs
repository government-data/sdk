//! What `install` shows while it runs under install.sh, or on a terminal
//! (manual install of 2026-12-15): short lines a person reads ("images
//! 3/24", "waiting for a lake machine…"), each `install: …`, and the
//! warnings; every log line, JSON as the services' (sdk decision 0027),
//! goes to `updater/install.log` only. Elsewhere (the service, a pipe, the
//! tests) the agent logs JSON on stderr as before.
//!
//! A progress line is an INFO event of target [`TARGET`] ([`progress!`]);
//! it never reaches the JSON log. One carrying `done` and `total` (a count,
//! "images 3/24") is rewritten in place on a terminal, and elsewhere
//! printed at its first, every quarter and its last.

use std::io::{IsTerminal, Write};
use std::sync::Mutex;

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::Layer;

/// The target of a progress line.
pub const TARGET: &str = "progress";

/// The variable install.sh sets for the agent's `install`: `human`.
pub const ENV: &str = "QD_INSTALL_OUTPUT";

/// A progress line: `progress!("images {n}/{total}")`, or with the count
/// `progress!(done = n, total = t, "images {n}/{t}")`.
#[macro_export]
macro_rules! progress {
    ($($arg:tt)+) => {
        ::tracing::info!(target: $crate::install_output::TARGET, $($arg)+)
    };
}

/// Whether `install` shows short lines: install.sh asks for them, or
/// stderr is a terminal.
pub fn human_wanted() -> bool {
    std::env::var(ENV).is_ok_and(|v| v == "human") || std::io::stderr().is_terminal()
}

/// What an event says on the terminal.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Said {
    pub message: String,
    pub done: Option<u64>,
    pub total: Option<u64>,
}

impl Visit for Said {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        }
    }
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_string();
        }
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        match field.name() {
            "done" => self.done = Some(value),
            "total" => self.total = Some(value),
            _ => {}
        }
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        if let Ok(v) = u64::try_from(value) {
            self.record_u64(field, v);
        }
    }
}

/// How a line is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// A whole line.
    Whole(String),
    /// A count's line, rewritten in place on a terminal.
    Count(String),
}

/// The terminal's line for an event of `target` at `level`, if any: a
/// progress line, or a warning or error; nothing else (the JSON log has
/// it). A count off a terminal is shown at its first, every quarter and its
/// last only.
pub fn line(target: &str, level: Level, said: &Said, terminal: bool) -> Option<Line> {
    if level == Level::WARN {
        return Some(Line::Whole(format!("install: warning: {}", said.message)));
    }
    if level == Level::ERROR {
        return Some(Line::Whole(format!("install: error: {}", said.message)));
    }
    if target != TARGET || level != Level::INFO {
        return None;
    }
    let text = format!("install: {}", said.message);
    match (said.done, said.total) {
        (Some(done), Some(total)) if total > 0 => {
            if terminal {
                return Some(Line::Count(text));
            }
            let quarter = |q: u64| done == (total * q).div_ceil(4);
            (done == 1 || done == total || (1..4).any(quarter)).then_some(Line::Whole(text))
        }
        _ => Some(Line::Whole(text)),
    }
}

/// The layer that writes those lines to stderr.
struct Human {
    terminal: bool,
    /// A count's line is open (no newline yet).
    open: Mutex<bool>,
}

impl<S: Subscriber> Layer<S> for Human {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let mut said = Said::default();
        event.record(&mut said);
        let Some(line) = line(meta.target(), *meta.level(), &said, self.terminal) else {
            return;
        };
        let mut open = self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut err = std::io::stderr().lock();
        let _ = match line {
            Line::Count(text) => {
                *open = true;
                write!(err, "\r\x1b[K{text}")
            }
            Line::Whole(text) => {
                let before = if std::mem::take(&mut *open) { "\n" } else { "" };
                writeln!(err, "{before}{text}")
            }
        };
        let _ = err.flush();
    }
}

/// Whether a log line goes to the JSON log: INFO and above, not a
/// progress line.
fn logged(meta: &tracing::Metadata<'_>) -> bool {
    *meta.level() <= Level::INFO && meta.target() != TARGET
}

/// JSON lines, as the services' (sdk decision 0027): `timestamp`,
/// `level`, `message` and the event's fields at the top.
fn json<S, W>(writer: W) -> impl Layer<S>
where
    S: Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
    W: for<'w> tracing_subscriber::fmt::MakeWriter<'w> + 'static,
{
    tracing_subscriber::fmt::layer()
        .json()
        .flatten_event(true)
        .with_current_span(false)
        .with_span_list(false)
        .with_writer(writer)
        .with_filter(tracing_subscriber::filter::filter_fn(logged))
}

/// JSON lines on stderr: the service, and the commands off a terminal.
pub fn init_json() {
    let _ = tracing_subscriber::registry()
        .with(json(std::io::stderr))
        .try_init();
}

/// `install`'s logging: short lines on stderr and JSON in `log` (0600,
/// appended) when [`human_wanted`]; else as [`init_json`]. Whether short
/// lines are shown.
pub fn init_install(log: &std::path::Path) -> bool {
    if !human_wanted() {
        init_json();
        return false;
    }
    let human = Human {
        terminal: std::io::stderr().is_terminal(),
        open: Mutex::new(false),
    };
    let file = log
        .parent()
        .map(std::fs::create_dir_all)
        .and_then(Result::ok)
        .and_then(|()| {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(log)
                .ok()
        });
    let registry = tracing_subscriber::registry().with(human);
    let _ = match file {
        Some(file) => registry.with(json(Mutex::new(file))).try_init(),
        None => registry.try_init(),
    };
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(message: &str, done: Option<u64>, total: Option<u64>) -> Said {
        Said {
            message: message.into(),
            done,
            total,
        }
    }

    #[test]
    fn progress_lines_and_warnings_show_other_log_lines_do_not() {
        let s = said("downloading the platform", None, None);
        assert_eq!(
            line(TARGET, Level::INFO, &s, false),
            Some(Line::Whole("install: downloading the platform".into()))
        );
        assert_eq!(line("agent::aws::images", Level::INFO, &s, false), None);
        assert_eq!(line(TARGET, Level::DEBUG, &s, false), None);
        assert_eq!(
            line(
                "agent::host",
                Level::WARN,
                &said("no answer", None, None),
                false
            ),
            Some(Line::Whole("install: warning: no answer".into()))
        );
        assert_eq!(
            line(
                "agent::host",
                Level::ERROR,
                &said("broken", None, None),
                true
            ),
            Some(Line::Whole("install: error: broken".into()))
        );
    }

    #[test]
    fn a_count_is_rewritten_on_a_terminal_and_shown_by_quarters_elsewhere() {
        let at = |n| said(&format!("images {n}/24"), Some(n), Some(24));
        assert_eq!(
            line(TARGET, Level::INFO, &at(3), true),
            Some(Line::Count("install: images 3/24".into()))
        );
        let shown: Vec<u64> = (1..=24)
            .filter(|n| line(TARGET, Level::INFO, &at(*n), false).is_some())
            .collect();
        assert_eq!(shown, vec![1, 6, 12, 18, 24]);
    }

    #[test]
    fn the_json_log_takes_info_and_above_but_no_progress_line() {
        use tracing::callsite::Identifier;
        struct Cs;
        impl tracing::callsite::Callsite for Cs {
            fn set_interest(&self, _: tracing::subscriber::Interest) {}
            fn metadata(&self) -> &tracing::Metadata<'_> {
                unreachable!()
            }
        }
        static CS: Cs = Cs;
        let meta = |target: &'static str, level| {
            tracing::Metadata::new(
                "e",
                target,
                level,
                None,
                None,
                None,
                tracing::field::FieldSet::new(&[], Identifier(&CS)),
                tracing::metadata::Kind::EVENT,
            )
        };
        assert!(logged(&meta("agent::host", Level::INFO)));
        assert!(logged(&meta("agent::host", Level::WARN)));
        assert!(!logged(&meta("agent::host", Level::DEBUG)));
        assert!(!logged(&meta(TARGET, Level::INFO)));
    }
}
