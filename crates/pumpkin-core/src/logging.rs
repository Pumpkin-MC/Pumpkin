#![allow(clippy::print_stderr)]
#![allow(clippy::print_stdout)]

use flate2::write::GzEncoder;
use rustyline::completion::Completer;
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::history::FileHistory;
use rustyline::validate::Validator;
use rustyline::{Editor, Helper};
use std::borrow::Cow;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::sync::Arc;
use time::{Duration, OffsetDateTime};
use tracing::Subscriber;
use tracing_subscriber::Layer;
use tracing_subscriber::filter::LevelFilter;

use crate::command::CommandSender;
use crate::server::Server;

#[macro_export]
macro_rules! log_at_level {
    ($level:expr, $($arg:tt)*) => {
        match $level {
            tracing::Level::TRACE => tracing::trace!($($arg)*),
            tracing::Level::DEBUG => tracing::debug!($($arg)*),
            tracing::Level::INFO => tracing::info!($($arg)*),
            tracing::Level::WARN => tracing::warn!($($arg)*),
            tracing::Level::ERROR => tracing::error!($($arg)*),
        }
    };
}

#[macro_export]
macro_rules! plugin_log {
    ($level:expr, $plugin_name:expr, $($arg:tt)*) => {{
        let plugin_name = $plugin_name;
        match $level {
            tracing::Level::TRACE => {
                tracing::trace!(
                    target: "pumpkin_plugin",
                    plugin = plugin_name,
                    $($arg)*
                )
            },
            tracing::Level::DEBUG => {
                tracing::debug!(
                    target: "pumpkin_plugin",
                    plugin = plugin_name,
                    $($arg)*
                )
            },
            tracing::Level::INFO => {
                tracing::info!(
                    target: "pumpkin_plugin",
                    plugin = plugin_name,
                    $($arg)*
                )
            },
            tracing::Level::WARN => {
                tracing::warn!(
                    target: "pumpkin_plugin",
                    plugin = plugin_name,
                    $($arg)*
                )
            },
            tracing::Level::ERROR => {
                tracing::error!(
                    target: "pumpkin_plugin",
                    plugin = plugin_name,
                    $($arg)*
                )
            },
        }
    }};
}

const LOG_DIR: &str = "logs";
const MAX_ATTEMPTS: u32 = 1000;

/// A wrapper for our logger to hold the terminal input while no input is expected in order to
/// properly flush logs to the output while they happen instead of batched
pub struct ReadlineLogWrapper {
    readline: std::sync::Mutex<Option<Editor<PumpkinCommandCompleter, FileHistory>>>,
}

pub struct ConsoleWriter {
    printer: Option<Box<dyn rustyline::ExternalPrinter + Send>>,
    buffer: Vec<u8>,
}

impl ConsoleWriter {
    #[must_use]
    pub fn new(printer: Option<Box<dyn rustyline::ExternalPrinter + Send>>) -> Self {
        Self {
            printer,
            buffer: Vec::new(),
        }
    }
}

impl Write for ConsoleWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(ref mut printer) = self.printer {
            self.buffer.extend_from_slice(buf);
            while let Some(pos) = self.buffer.iter().position(|&b| b == b'\n') {
                let line_bytes: Vec<u8> = self.buffer.drain(..=pos).collect();
                let msg = String::from_utf8_lossy(&line_bytes).into_owned();
                if printer.print(msg).is_err() {
                    let mut stdout = io::stdout().lock();
                    let _ = stdout.write_all(line_bytes.as_slice());
                    let _ = stdout.flush();
                }
            }
            Ok(buf.len())
        } else {
            io::stdout().write(buf)
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(ref mut printer) = self.printer {
            if !self.buffer.is_empty() {
                let buffer = std::mem::take(&mut self.buffer);
                let msg = String::from_utf8_lossy(&buffer).into_owned();
                if printer.print(msg).is_err() {
                    let mut stdout = io::stdout().lock();
                    let _ = stdout.write_all(buffer.as_slice());
                    let _ = stdout.flush();
                }
            }
            Ok(())
        } else {
            io::stdout().flush()
        }
    }
}

struct GzipRollingLoggerData {
    pub current_day_of_month: u8,
    pub last_rotate_time: time::OffsetDateTime,
    pub file: BufWriter<File>,
    latest_filename: String,
}

pub struct GzipRollingLogger {
    log_level: LevelFilter,
    data: std::sync::Mutex<GzipRollingLoggerData>,
}

impl GzipRollingLogger {
    pub fn new(
        log_level: LevelFilter,
        filename: String,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let now = time::OffsetDateTime::now_utc();
        std::fs::create_dir_all(LOG_DIR)?;

        let latest_path = PathBuf::from(LOG_DIR).join(&filename);

        // If latest.log exists, we will gzip it
        if latest_path.exists() {
            eprintln!(
                "Found existing log file at '{}', gzipping it now...",
                latest_path.display()
            );

            let new_gz_path = Self::new_filename(true)?;

            let mut file = File::open(&latest_path)?;

            let mut encoder = GzEncoder::new(
                BufWriter::new(File::create(&new_gz_path)?),
                flate2::Compression::best(),
            );

            io::copy(&mut file, &mut encoder)?;
            encoder.finish()?;

            std::fs::remove_file(&latest_path)?;
        }

        let file = BufWriter::new(File::create(&latest_path)?);

        Ok(Self {
            log_level,
            data: std::sync::Mutex::new(GzipRollingLoggerData {
                current_day_of_month: now.day(),
                last_rotate_time: now,
                latest_filename: filename,
                file,
            }),
        })
    }

    pub fn new_filename(yesterday: bool) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let mut now = OffsetDateTime::now_utc();

        if yesterday {
            now -= Duration::days(1);
        }

        let date_format = format!("{}-{:02}-{:02}", now.year(), now.month() as u8, now.day());

        let log_path = PathBuf::from(LOG_DIR);

        let mut oldest_log = None;

        for id in 1..=MAX_ATTEMPTS {
            let filename = log_path.join(format!("{date_format}-{id}.log.gz"));

            if !filename.exists() {
                return Ok(filename);
            }

            let Ok(modified_time) = filename.metadata().and_then(|m| m.modified()) else {
                continue;
            };

            if let Some((_, old_time)) = oldest_log {
                if modified_time < old_time {
                    oldest_log = Some((filename, modified_time));
                }

                continue;
            }

            oldest_log = Some((filename, modified_time));
        }

        if let Some((path, _)) = oldest_log {
            eprintln!(
                "Max log ids ({MAX_ATTEMPTS}) used for {date_format}; overwriting oldest log file: {}",
                path.display()
            );
            return Ok(path);
        }

        Err(format!(
            "Failed to find a unique log filename for date {date_format} after {MAX_ATTEMPTS} attempts.",
        )
        .into())
    }

    fn rotate_log(&self) -> Result<(), Box<dyn std::error::Error>> {
        let now = time::OffsetDateTime::now_utc();
        let mut data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let new_gz_path = Self::new_filename(true)?;
        let latest_path = PathBuf::from(LOG_DIR).join(&data.latest_filename);

        // Flush and drop the current file
        data.file.flush()?;
        drop(std::mem::replace(
            &mut data.file,
            BufWriter::new(File::create("/dev/null")?),
        ));

        let mut file = File::open(&latest_path)?;
        let mut encoder = GzEncoder::new(
            BufWriter::new(File::create(&new_gz_path)?),
            flate2::Compression::best(),
        );
        io::copy(&mut file, &mut encoder)?;
        encoder.finish()?;

        data.current_day_of_month = now.day();
        data.last_rotate_time = now;
        data.file = BufWriter::new(File::create(&latest_path)?);
        Ok(())
    }
}

/// Removes ANSI colour codes and control characters so a message cannot corrupt the log file or
/// start a record of its own.
fn sanitize_log_message(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let mut it = s.chars();

    while let Some(c) = it.next() {
        if c == '\x1b' {
            for c_seq in it.by_ref() {
                if c_seq.is_ascii_alphabetic() {
                    break;
                }
            }
        } else if c.is_control() {
            result.push(' ');
        } else {
            result.push(c);
        }
    }
    result
}

impl<S> Layer<S> for GzipRollingLogger
where
    S: Subscriber,
{
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let metadata = event.metadata();
        let level = metadata.level();

        // Check if we should log this event based on level
        let should_log = match *level {
            tracing::Level::ERROR => self.log_level >= LevelFilter::ERROR,
            tracing::Level::WARN => self.log_level >= LevelFilter::WARN,
            tracing::Level::INFO => self.log_level >= LevelFilter::INFO,
            tracing::Level::DEBUG => self.log_level >= LevelFilter::DEBUG,
            tracing::Level::TRACE => self.log_level >= LevelFilter::TRACE,
        };

        if !should_log {
            return;
        }

        let now = time::OffsetDateTime::now_utc();

        if let Ok(mut data) = self.data.lock() {
            // Format the event
            let mut visitor = StringVisitor::default();
            event.record(&mut visitor);
            let message = visitor.0;

            let clean_message = sanitize_log_message(&message);

            // Write to file
            let _ = writeln!(data.file, "[{level}] {clean_message}");
            let _ = data.file.flush();

            // Check if we need to rotate
            if data.current_day_of_month != now.day() {
                drop(data);
                if let Err(e) = self.rotate_log() {
                    eprintln!("Failed to rotate log: {e}");
                }
            }
        }
    }
}

#[derive(Default)]
struct StringVisitor(String);

impl tracing::field::Visit for StringVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
            // Remove quotes if present
            if self.0.starts_with('"') && self.0.ends_with('"') {
                self.0 = self.0[1..self.0.len() - 1].to_string();
            }
        }
    }
}

impl ReadlineLogWrapper {
    #[must_use]
    pub const fn new(rl: Option<Editor<PumpkinCommandCompleter, FileHistory>>) -> Self {
        Self {
            readline: std::sync::Mutex::new(rl),
        }
    }

    pub fn take_readline(&self) -> Option<Editor<PumpkinCommandCompleter, FileHistory>> {
        self.readline
            .lock()
            .map_or_else(|_| None, |mut result| result.take())
    }

    // This isn't really dead code. It is just only used by the lib and not the bin for this
    // crate, and as such creates a compiler warning.
    #[allow(dead_code)]
    pub fn return_readline(&self, rl: Editor<PumpkinCommandCompleter, FileHistory>) {
        if let Ok(mut result) = self.readline.lock() {
            let _ = result.insert(rl);
        }
    }
}

#[derive(Clone, Default)]
pub struct PumpkinCommandCompleter {
    pub server: Arc<std::sync::RwLock<Option<Arc<Server>>>>,
    pub rt: Arc<std::sync::OnceLock<tokio::runtime::Handle>>,
}

impl PumpkinCommandCompleter {
    #[must_use]
    pub fn new() -> Self {
        Self {
            server: Arc::new(std::sync::RwLock::new(None)),
            rt: Arc::new(std::sync::OnceLock::new()),
        }
    }
}

impl Helper for PumpkinCommandCompleter {}
impl Highlighter for PumpkinCommandCompleter {
    fn highlight<'l>(&self, line: &'l str, _pos: usize) -> Cow<'l, str> {
        line.find(' ').map_or_else(
            || Cow::Owned(format!("\x1b[1;36m{line}\x1b[0m")),
            |first_space| {
                let (cmd, args) = line.split_at(first_space);
                Cow::Owned(format!("\x1b[1;36m{cmd}\x1b[0m{args}"))
            },
        )
    }

    fn highlight_hint<'h>(&self, hint: &'h str) -> Cow<'h, str> {
        Cow::Owned(format!("\x1b[90m{hint}\x1b[0m"))
    }
}
impl Hinter for PumpkinCommandCompleter {
    type Hint = String;
    fn hint(&self, line: &str, pos: usize, ctx: &rustyline::Context<'_>) -> Option<Self::Hint> {
        if line.is_empty() || pos < line.len() {
            return None;
        }

        if let Ok((_, candidates)) = self.complete(line, pos, ctx)
            && let Some(first) = candidates.first()
        {
            let last_word = line.split_whitespace().last().unwrap_or("");
            if first.starts_with('<') {
                return line.ends_with(' ').then(|| first.clone());
            }

            if let Some(stripped) = first.strip_prefix(last_word) {
                return Some(stripped.to_string());
            }
        }
        None
    }
}

impl Validator for PumpkinCommandCompleter {}

impl Completer for PumpkinCommandCompleter {
    type Candidate = String;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        _ctx: &rustyline::Context<'_>,
    ) -> rustyline::Result<(usize, Vec<Self::Candidate>)> {
        let Some(server) = self
            .server
            .try_read()
            .ok()
            .and_then(|server| server.clone())
        else {
            return Ok((0, Vec::new()));
        };
        let dispatcher = server.command_dispatcher.load();
        let source = CommandSender::Console.into_source(&server);
        let cmd = dispatcher.strip_command_prefix(&line[..pos]);
        if cmd.trim().is_empty() {
            let names = dispatcher
                .get_all_permitted_commands(&source)
                .into_keys()
                .map(str::to_owned)
                .collect();
            return Ok((pos, names));
        }

        let suggestions = dispatcher.suggest_with_range(cmd, &source);
        let start = pos - cmd.len() + suggestions.range.start;
        let candidates = suggestions
            .suggestions
            .into_iter()
            .map(|suggestion| suggestion.text.cached_text().clone())
            .collect();
        Ok((start, candidates))
    }
}

#[cfg(test)]
mod tests {
    use super::sanitize_log_message;

    #[test]
    fn console_completion_respects_slash_commands_across_unload() {
        use super::{Completer, FileHistory, PumpkinCommandCompleter};
        use crate::command::argument_builder::{ArgumentBuilder, command, literal};
        use crate::test_support::TestServer;

        let server = TestServer::new();
        server.register_test_command(command("tool", "").then(literal("regular")));
        let helper = PumpkinCommandCompleter::new();
        *helper.server.write().unwrap() = Some(server.clone());
        let history = FileHistory::new();
        let ctx = rustyline::Context::new(&history);
        let complete = |line: &str| helper.complete(line, line.len(), &ctx).unwrap();

        let (start, candidates) = complete("/tool r");
        assert_eq!(start, "/tool ".len());
        assert_eq!(candidates, ["regular"]);

        let scope = server.register_test_command(command("//tool", "").then(literal("plugin")));
        for input in ["/tool ", "//tool "] {
            assert_eq!(complete(input), (input.len(), vec!["plugin".to_owned()]));
        }
        assert!(server.command_dispatcher.close(&scope).is_some());
        assert!(complete("//tool ").1.is_empty());
        assert!(complete("/tool r").1.is_empty());
        assert_eq!(complete("tool r").1, ["regular"]);
    }

    #[test]
    fn a_message_cannot_start_another_log_record() {
        assert_eq!(
            sanitize_log_message("waves\n[INFO] forged record"),
            "waves [INFO] forged record"
        );
        assert_eq!(sanitize_log_message("waves\r\nrecord"), "waves  record");
    }

    #[test]
    fn ansi_colour_codes_are_removed() {
        assert_eq!(sanitize_log_message("\x1b[32mgreen\x1b[0m"), "green");
    }
}
