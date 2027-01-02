//! Progress lines for a long import that runs in front of a person (`csr-engine setup`).
//!
//! The importer reports `ImportProgress` after every file and after every embed batch inside a
//! file. The printer decides what is worth a line: the file count up front, then at most one line
//! every [`PROGRESS_EVERY`], then the last state once. The clock is an argument (elapsed time
//! since the import began), so the cadence is a pure function of its inputs and tests use a fake
//! clock. The daemon never builds a printer: it calls the importer without a callback.

use std::io::{IsTerminal, Write};
use std::time::Duration;

/// The least time between two progress lines.
pub const PROGRESS_EVERY: Duration = Duration::from_secs(3);

/// Where an import stands: files finished (imported, vanished or failed) of the files found, and
/// the chunks written so far, including those of the file in progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportProgress {
    pub done: usize,
    pub total: usize,
    pub chunks: usize,
}

/// `12345` as `12,345`.
pub fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `  Codex: 12 of 34 rollouts, 6,410 chunks`.
pub fn progress_line(label: &str, noun: &str, p: &ImportProgress) -> String {
    format!(
        "  {label}: {} of {} {noun}, {} chunks",
        thousands(p.done),
        thousands(p.total),
        thousands(p.chunks)
    )
}

/// `  Codex: 34 rollouts to import`, printed once before the first file.
pub fn upfront_line(label: &str, noun: &str, total: usize) -> String {
    format!("  {label}: {} {noun} to import", thousands(total))
}

/// Writes progress lines. On a terminal one line is redrawn in place; otherwise each line is
/// plain text ending in a newline, so a log or a pipe stays readable.
pub struct ProgressPrinter<W: Write> {
    out: W,
    tty: bool,
    label: &'static str,
    noun: &'static str,
    started: bool,
    last_printed: Option<Duration>,
    final_printed: bool,
    line_open: bool,
}

impl ProgressPrinter<std::io::Stderr> {
    /// A printer on stderr, redrawing in place when stderr is a terminal.
    pub fn stderr(label: &'static str, noun: &'static str) -> Self {
        let stderr = std::io::stderr();
        let tty = stderr.is_terminal();
        Self::new(stderr, tty, label, noun)
    }
}

impl<W: Write> ProgressPrinter<W> {
    pub fn new(out: W, tty: bool, label: &'static str, noun: &'static str) -> Self {
        Self {
            out,
            tty,
            label,
            noun,
            started: false,
            last_printed: None,
            final_printed: false,
            line_open: false,
        }
    }

    /// Take one report. `elapsed` is the time since the import began. Writing is best effort: a
    /// closed stderr must never fail an import.
    pub fn report(&mut self, elapsed: Duration, p: ImportProgress) {
        if p.total == 0 {
            return;
        }
        if !self.started {
            self.started = true;
            self.last_printed = Some(elapsed);
            let line = upfront_line(self.label, self.noun, p.total);
            let _ = writeln!(self.out, "{line}");
        }
        let finished = p.done >= p.total;
        if finished && self.final_printed {
            return;
        }
        let due = self
            .last_printed
            .is_none_or(|last| elapsed.saturating_sub(last) >= PROGRESS_EVERY);
        if !finished && !due {
            return;
        }
        self.last_printed = Some(elapsed);
        self.final_printed = finished;
        let line = progress_line(self.label, self.noun, &p);
        if self.tty {
            let _ = write!(self.out, "\r\x1b[2K{line}");
            self.line_open = true;
            if finished {
                self.finish();
            }
        } else {
            let _ = writeln!(self.out, "{line}");
        }
        let _ = self.out.flush();
    }

    /// End the redrawn line, so the next thing printed starts on a fresh one.
    pub fn finish(&mut self) {
        if self.line_open {
            let _ = writeln!(self.out);
            self.line_open = false;
        }
        let _ = self.out.flush();
    }
}
