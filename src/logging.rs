// -*- Rust -*-
//
// Log file: every event reported with "tracing" is a line in it, if its level is enabled.
//
// Nothing users type, and no password, may be logged.  So functions are marked with "#[instrument(skip_all)]", which logs
// none of the arguments, and name those which are logged in "fields(...)".
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::phoenix::StartupError;
use crate::timestamp::Timestamp;
use chrono::{DateTime, Local, TimeZone};
use parking_lot::Mutex;
use std::fmt::{self, Write as _};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::symlink;
use std::sync::OnceLock;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::registry::{LookupSpan, Registry, Scope};
use tracing_subscriber::reload;

static LOG: Mutex<Log> = Mutex::new(Log::Early(Vec::new()));
static FILTER: OnceLock<reload::Handle<Targets, Registry>> = OnceLock::new(); // what to log

// Where the log is written.
#[derive(Debug)]
enum Log {
    Early(Vec<EarlyLine>), // the log file isn't open yet, so the lines are kept until it is
    Open(File),
    Closed,
}

// A line which was logged before the log file was open.
#[derive(Debug)]
struct EarlyLine {
    time: DateTime<Local>,
    level: Level,
    target: &'static str, // module it is from
    text: String,
}

// XXX Should logfile use non-blocking code instead?

// Start logging, before it is known what to log and where.  Everything is kept until the log file is open.
pub fn start_logging() {
    let (filter, handle) = reload::Layer::new(Targets::new().with_default(LevelFilter::TRACE));

    // (This fails if a program which uses the library has set up its own logging, which is fine.)
    if tracing::subscriber::set_global_default(tracing_subscriber::registry().with(LogLayer.with_filter(filter))).is_ok() {
        let _ = FILTER.set(handle);
    }
}

// Open log file, for the events which a filter lets through, e.g. "info" for everything from level "info" up, or
// "info,phoenix_cmc::session=debug" for the debugging information of one module as well.
pub fn open_log(filter: Targets) -> Result<(), StartupError> {
    let t = Timestamp::now();
    let filename = t.localtime().format("logs/phoenix-%Y%m%d-%H%M%S.log").to_string();
    let mut logfile = match OpenOptions::new().append(true).create(true).open(&filename) {
        Ok(logfile) => logfile,
        Err(e) => return Err(StartupError::OpenLog(filename, e)),
    };
    let _ = fs::remove_file("log");
    if let Err(e) = symlink(&filename, "log") {
        return Err(StartupError::LinkLog(filename, e));
    }
    let _ = writeln!(io::stderr(), "Logging on \"{filename}\"."); // (The terminal can be gone if the server was restarted.)

    if FILTER.get().is_none() {
        start_logging();
    }
    set_filter(filter.clone());

    // Write what was logged before, as far as it is to be logged.
    let mut log = LOG.lock();
    if let Log::Early(lines) = &*log {
        for EarlyLine { time, level, text, .. } in lines.iter().filter(|line| filter.would_enable(line.target, &line.level)) {
            let _ = logfile.write_all(format_line(time, *level, text).as_bytes());
        }
    }
    *log = Log::Open(logfile);
    Ok(())
}

// Change what to log.
pub fn set_filter(filter: Targets) {
    if let Some(handle) = FILTER.get() {
        let _ = handle.reload(filter);
    }
}

// Close log file.
pub fn close_log() {
    *LOG.lock() = Log::Closed;
}

// Format a time for the log, always with 6 digits for the microseconds.
fn timestamp<Tz: TimeZone<Offset: fmt::Display>>(time: &DateTime<Tz>) -> String {
    time.format("%Y-%m-%d %H:%M:%S%.6f %z").to_string()
}

// Format a line of the log.
fn format_line(time: &DateTime<Local>, level: Level, text: &str) -> String {
    let time = timestamp(time);
    format!("[{time}] {level:>5} {text}\n")
}

// Write a line to the log file, or keep it until the file is open.  (The time is taken while the log is locked, so the lines are
// in order.)
fn write_line(level: Level, target: &'static str, text: &str) {
    let mut log = LOG.lock();
    let time = Local::now();
    match &mut *log {
        Log::Early(lines) => lines.push(EarlyLine { time, level, target, text: text.to_string() }),
        Log::Open(logfile) => {
            let _ = logfile.write_all(format_line(&time, level, text).as_bytes());
        }
        Log::Closed => {}
    }
}

// Report an error which ends the program, whether or not the log file is open yet.
pub fn report(message: &str) {
    write_line(Level::ERROR, module_path!(), message);
    display(message);
}

// Display an error or a warning.
fn display(message: &str) {
    let _ = io::stderr().write_all(format!("\n{message}\n").as_bytes());
}

// Fields of an event or of a span, with the values as text.
#[derive(Debug, Default)]
pub struct Fields {
    message: String,
    values: Vec<(&'static str, String)>,
}

impl Fields {
    // Set a field, replacing any earlier value.  An empty value removes the field.
    fn set(&mut self, name: &'static str, value: String) {
        if name == "message" {
            self.message = value;
        } else if value.is_empty() {
            self.values.retain(|field| field.0 != name);
        } else if let Some(field) = self.values.iter_mut().find(|field| field.0 == name) {
            field.1 = value;
        } else {
            self.values.push((name, value));
        }
    }
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        // (Quote the text of a field, unless it's a single word.  The message isn't quoted.)
        let plain = field.name() == "message" || !value.contains(|c: char| c.is_whitespace() || c == '"');
        self.set(field.name(), if plain { value.to_string() } else { format!("{value:?}") });
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.set(field.name(), format!("{value:?}"));
    }
}

// Display the fields, with the numbers of the connection and the session first, and then the message.  Control characters
// are escaped, so that nothing which came from a client can look like another line of the log.
impl fmt::Display for Fields {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut values: Vec<_> = self.values.iter().collect();
        values.sort_by_key(|(name, _)| match *name {
            "conn" => 0,
            "session" => 1,
            _ => 2,
        });
        let mut text = String::new();
        for (name, value) in values {
            write!(text, "{name}={value} ")?;
        }
        text.push_str(&self.message);
        for c in text.chars() {
            if c.is_control() { write!(f, "{}", c.escape_default())? } else { f.write_char(c)? }
        }
        Ok(())
    }
}

// Writes the events to the log file.
#[derive(Debug)]
pub struct LogLayer;

impl LogLayer {
    // Get the fields of all the spans in a scope, i.e. of a span and those around it.
    fn fields<S: Subscriber + for<'a> LookupSpan<'a>>(scope: Option<Scope<'_, S>>) -> Fields {
        let mut fields = Fields::default();
        for span in scope.into_iter().flat_map(|scope| scope.from_root()) {
            if let Some(span) = span.extensions().get::<Fields>() {
                for (name, value) in &span.values {
                    fields.set(name, value.clone());
                }
            }
        }
        fields
    }
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for LogLayer {
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let mut fields = Fields::default();
        attrs.record(&mut fields);
        if let Some(span) = ctx.span(id) {
            span.extensions_mut().insert(fields);
        }

        // The span of a function (from the "instrument" attribute) is also logged, when the function is called.  The span of
        // a task isn't.
        let metadata = attrs.metadata();
        if *metadata.level() > Level::INFO {
            let mut fields = Self::fields(ctx.span_scope(id));
            fields.message = format!("{}()", metadata.name());
            write_line(*metadata.level(), metadata.target(), &fields.to_string());
        }
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
        if let Some(span) = ctx.span(id)
            && let Some(fields) = span.extensions_mut().get_mut::<Fields>()
        {
            values.record(fields);
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let mut fields = Self::fields(ctx.event_scope(event));
        event.record(&mut fields);
        let level = *event.metadata().level();
        write_line(level, event.metadata().target(), &fields.to_string());

        // Errors and warnings are also displayed.
        if level <= Level::WARN {
            display(&fields.message);
        }
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<EarlyLine>();
    assert_send_sync_static::<Fields>();
    assert_send_sync_static::<Log>();
    assert_send_sync_static::<LogLayer>();
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_timestamp() {
        for (nanoseconds, expected) in [(482_193_999, "482193"), (482_000_000, "482000"), (500_000_000, "500000"), (70, "000000"), (0, "000000")] {
            let time = DateTime::from_timestamp(1_797_325_287, nanoseconds).unwrap().with_timezone(&chrono::FixedOffset::west_opt(5 * 3600).unwrap());
            assert_eq!(timestamp(&time), format!("2026-12-15 04:01:27.{expected} -0500"));
        }
    }

    #[test]
    fn test_fields() {
        let mut fields = Fields::default();
        fields.set("message", String::from("Hello."));
        assert_eq!(fields.to_string(), "Hello.");

        // The connection and the session come first.  A later value replaces an earlier one.
        fields.set("name", String::from("\"A B\""));
        fields.set("session", String::from("7"));
        fields.set("conn", String::from("12"));
        fields.set("conn", String::from("13"));
        assert_eq!(fields.to_string(), "conn=13 session=7 name=\"A B\" Hello.");

        fields.set("session", String::new());
        assert_eq!(fields.to_string(), "conn=13 name=\"A B\" Hello.");

        // A message stays on its line.
        fields.set("message", String::from("caf\u{e9}\n[2026-12-16] fake\x1b[2J"));
        assert_eq!(fields.to_string(), "conn=13 name=\"A B\" caf\u{e9}\\n[2026-12-16] fake\\u{1b}[2J");
    }
}
