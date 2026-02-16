// Structured output reporter — separates presentation from business logic.
//
// Domain code emits semantic events via `Report` variants containing
// `Reportable` implementors. The `Reporter` decides how to render them
// based on its `OutputMode` (text/json/quiet).

use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::Write;

use crate::error::Error;

/// Escape a string for safe inclusion in a JSON string value.
/// Handles backslash, double-quote, and control characters (U+0000..U+001F).
#[must_use]
pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// Content provider for reporter events.
/// Domain modules implement this on their own event structs.
pub trait Reportable {
    /// Human-readable text representation.
    fn text(&self) -> Cow<'_, str>;
    /// JSONL representation. Default: `None` (suppressed in JSON mode).
    fn json(&self) -> Option<Cow<'_, str>> {
        None
    }
}

/// Convenience wrapper for plain strings.
pub struct Msg<'a>(pub &'a str);

impl Reportable for Msg<'_> {
    fn text(&self) -> Cow<'_, str> {
        Cow::Borrowed(self.0)
    }
}

/// Event categories emitted by domain code.
pub enum Report<'a> {
    /// Informational line (stdout, newline appended).
    Status(&'a dyn Reportable),
    /// Only shown in verbose mode (stdout, newline appended).
    Verbose(&'a dyn Reportable),
    /// Inline output, no newline — for "Verifying..." style.
    Inline(&'a dyn Reportable),
    /// Overwriting progress bar (\r prefix, no newline, flushed).
    Progress(&'a dyn Reportable),
    /// End of progress sequence (newline to stdout).
    ProgressDone,
    /// Operation result (stdout, newline appended).
    Complete(&'a dyn Reportable),
    /// Error output (stderr, newline appended, with optional hint).
    Error(&'a Error),
}

/// How output is rendered.
pub enum OutputMode {
    Text { verbose: bool, color: bool },
    Json,
    Quiet,
}

pub struct Reporter {
    mode: OutputMode,
}

impl Reporter {
    pub const fn new(mode: OutputMode) -> Self {
        Self { mode }
    }

    pub fn report(&self, r: Report<'_>) {
        use OutputMode::{Json, Text};
        use Report::{Complete, Error, Inline, Progress, ProgressDone, Status, Verbose};

        match (&self.mode, r) {
            (Text { .. }, Status(item)) => println!("{}", item.text()),
            (Text { verbose: true, .. }, Verbose(item)) => println!("{}", item.text()),
            (Text { .. }, Inline(item)) => {
                print!("{}", item.text());
                let _ = std::io::stdout().flush();
            }
            (Text { .. }, Progress(item)) => {
                // \x1b[2K erases the entire line so a shorter update doesn't
                // leave stale characters from the previous progress text.
                print!("\x1b[2K\r{}", item.text());
                let _ = std::io::stdout().flush();
            }
            (Text { .. }, ProgressDone) => println!(),
            (Text { .. }, Complete(item)) => println!("{}", item.text()),
            (Text { .. }, Error(e)) => {
                eprintln!("{e}");
                if let Some(hint) = error_hint(e) {
                    eprintln!("hint: {hint}");
                }
            }

            (Json, Status(item) | Complete(item)) => {
                if let Some(j) = item.json() {
                    println!("{j}");
                }
            }
            (Json, Error(e)) => {
                println!(
                    "{{\"event\":\"error\",\"message\":\"{}\"}}",
                    json_escape(&e.to_string())
                );
            }

            // Quiet suppresses everything; Json suppresses progress/inline/verbose;
            // non-verbose Text suppresses Verbose.
            _ => {}
        }
    }

    /// Convenience: report a plain string as Status.
    pub fn status(&self, msg: &str) {
        self.report(Report::Status(&Msg(msg)));
    }

    /// Convenience: report a plain string as Complete.
    pub fn complete(&self, msg: &str) {
        self.report(Report::Complete(&Msg(msg)));
    }

    /// Convenience: report a plain string as Inline.
    pub fn inline(&self, msg: &str) {
        self.report(Report::Inline(&Msg(msg)));
    }

    /// Convenience: report a plain string as Verbose.
    pub fn verbose(&self, msg: &str) {
        self.report(Report::Verbose(&Msg(msg)));
    }

    /// Convenience: report a plain string as Progress (overwrites current line).
    pub fn progress(&self, msg: &str) {
        self.report(Report::Progress(&Msg(msg)));
    }

    /// Convenience: end a progress sequence (prints newline).
    pub fn progress_done(&self) {
        self.report(Report::ProgressDone);
    }

    /// Whether this reporter is in verbose mode.
    pub const fn is_verbose(&self) -> bool {
        matches!(self.mode, OutputMode::Text { verbose: true, .. })
    }

    /// Whether this reporter uses ANSI color codes.
    pub const fn use_color(&self) -> bool {
        matches!(self.mode, OutputMode::Text { color: true, .. })
    }

    /// Whether this reporter is in JSON mode.
    pub const fn is_json(&self) -> bool {
        matches!(self.mode, OutputMode::Json)
    }
}

/// Return a recovery hint for common error scenarios.
pub fn error_hint(e: &Error) -> Option<&'static str> {
    let msg = e.to_string();
    match e {
        Error::Device(_) => {
            if msg.contains("No") && msg.contains("device found") {
                Some(
                    "Is the device connected? For maskrom mode, hold the BOOT button while powering on.",
                )
            } else if msg.contains("maskrom mode") {
                Some("Use `lf flash <firmware>` to upload a bootloader automatically.")
            } else {
                None
            }
        }
        Error::Firmware(_) => {
            if msg.contains("Invalid") && msg.contains("tag") {
                Some("Expected RKFW or RKAF firmware format.")
            } else {
                None
            }
        }
        Error::Protocol(_) => {
            if msg.contains("ADB not responding") {
                Some("Is adbd running on the device? Check that the ADB USB gadget is enabled.")
            } else {
                None
            }
        }
        _ => None,
    }
}

/// For each serial, return the shortest prefix that uniquely identifies it
/// among all the serials in the list. Returns the same length as the input;
/// entries without a serial get prefix length 0.
pub fn unique_prefix_lengths(serials: &[Option<&str>]) -> Vec<usize> {
    serials
        .iter()
        .map(|s| {
            let Some(s) = s else { return 0 };
            let others: Vec<&str> = serials
                .iter()
                .filter_map(|o| *o)
                .filter(|o| *o != *s)
                .collect();
            if others.is_empty() {
                return 1.min(s.len());
            }
            for len in 1..=s.len() {
                let prefix = &s[..len];
                if !others.iter().any(|o| o.starts_with(prefix)) {
                    return len;
                }
            }
            s.len()
        })
        .collect()
}

/// Format a serial with the unique prefix highlighted in bold cyan
/// and the remaining suffix dimmed.
pub fn format_serial(serial: &str, prefix_len: usize, color: bool) -> String {
    let prefix_len = prefix_len.min(serial.len());
    if color {
        format!(
            "\x1b[1;36m{}\x1b[0;2m{}\x1b[0m",
            &serial[..prefix_len],
            &serial[prefix_len..]
        )
    } else {
        serial.to_string()
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn unique_prefix_single_serial() {
        let serials = vec![Some("abc123")];
        let lens = unique_prefix_lengths(&serials);
        assert_eq!(lens, vec![1]);
    }

    #[test]
    fn unique_prefix_no_serial() {
        let serials: Vec<Option<&str>> = vec![None, None];
        let lens = unique_prefix_lengths(&serials);
        assert_eq!(lens, vec![0, 0]);
    }

    #[test]
    fn unique_prefix_distinct() {
        let serials = vec![Some("abc"), Some("def")];
        let lens = unique_prefix_lengths(&serials);
        assert_eq!(lens, vec![1, 1]);
    }

    #[test]
    fn unique_prefix_shared_prefix() {
        let serials = vec![Some("abc1"), Some("abc2")];
        let lens = unique_prefix_lengths(&serials);
        assert_eq!(lens, vec![4, 4]);
    }

    #[test]
    fn format_serial_with_color() {
        let s = format_serial("abc123", 3, true);
        assert!(s.contains("\x1b[1;36m"));
        assert!(s.contains("abc"));
    }

    #[test]
    fn format_serial_without_color() {
        let s = format_serial("abc123", 3, false);
        assert_eq!(s, "abc123");
    }

    #[test]
    fn json_escape_plain() {
        assert_eq!(json_escape("hello"), "hello");
    }

    #[test]
    fn json_escape_special_chars() {
        assert_eq!(json_escape(r#"a"b\c"#), r#"a\"b\\c"#);
        assert_eq!(json_escape("line1\nline2"), r"line1\nline2");
        assert_eq!(json_escape("tab\there"), r"tab\there");
        assert_eq!(json_escape("cr\rhere"), r"cr\rhere");
    }

    #[test]
    fn json_escape_control_chars() {
        assert_eq!(json_escape("\x00"), r"\u0000");
        assert_eq!(json_escape("\x1f"), r"\u001f");
    }
}
