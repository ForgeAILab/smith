//! The only way the plugin command writes to the user.
//!
//! A review shows text the plugin chose beside text the user relies on.
//! [`Review`] is not a writer, so there is no way around it: every line passes
//! through one place that escapes it as a whole, whichever fields it holds.

use std::io::Write;

use anyhow::Result;
use smith_config::extensions::{cut_text, display_line};

/// Longest line, in characters. Fields with a better place to be cut are
/// shorter already.
const MAX_LINE_CHARS: usize = 3000;
/// Opens every row a wrap adds.
const MARK: &str = "      ↳ ";

pub(crate) struct Review<'a> {
    output: &'a mut dyn Write,
    width: Option<usize>,
}

impl<'a> Review<'a> {
    /// `width` is the terminal's, or `None` for output that keeps whole lines.
    pub(crate) fn new(output: &'a mut dyn Write, width: Option<usize>) -> Self {
        Self { output, width }
    }

    /// Writes one line. Only its leading spaces and the text itself survive;
    /// a newline or terminal code inside it is shown, not obeyed.
    pub(crate) fn line(&mut self, line: &str) -> Result<()> {
        let line = cut_text(&display_line(line), MAX_LINE_CHARS);
        let line = match self.width {
            Some(width) => marked(&line, width),
            None => line,
        };
        writeln!(self.output, "{line}")?;
        Ok(())
    }

    /// Asks a question and leaves the cursor behind it.
    pub(crate) fn prompt(&mut self, prompt: &str) -> Result<()> {
        write!(self.output, "{} ", display_line(prompt))?;
        self.output.flush()?;
        Ok(())
    }
}

/// Wraps before the terminal would, and marks every further row, so text the
/// plugin chose cannot start a row and pass for a line of the review.
///
/// Terminals disagree about the width of emoji and other symbols. Counting
/// two columns for everything outside ASCII is never too little, so the
/// terminal has no reason to wrap by itself.
fn marked(line: &str, width: usize) -> String {
    let columns = |ch: char| if ch.is_ascii() { 1 } else { 2 };
    // One column stays free: some terminals wrap a row that is exactly full.
    let limit = width.saturating_sub(1).max(20);
    let mut out = String::with_capacity(line.len());
    let mut used = 0;
    for ch in line.chars() {
        if used + columns(ch) > limit {
            out.push('\n');
            out.push_str(MARK);
            used = MARK.chars().map(columns).sum();
        }
        used += columns(ch);
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The widest any terminal draws `row`: an emoji variation selector makes
    /// the symbol before it two columns wide.
    fn widest(row: &str) -> usize {
        use unicode_width::UnicodeWidthChar as _;
        row.chars()
            .map(|ch| match ch {
                '\u{fe0f}' => 1,
                ch => ch.width().unwrap_or(0),
            })
            .sum()
    }

    #[test]
    fn every_row_a_terminal_could_wrap_is_marked() {
        for width in [20, 44, 80, 120] {
            for pad in 0..width {
                for symbol in ["a", "界", "☁\u{fe0f}", "👩\u{200d}🚀", "e\u{301}"] {
                    let mut bytes = Vec::new();
                    let line = format!(
                        "  will load: process module p/m · sh {} digest: 0",
                        symbol.repeat(pad)
                    );
                    Review::new(&mut bytes, Some(width)).line(&line).unwrap();
                    let text = String::from_utf8(bytes).unwrap();
                    let mut rows = text.lines();
                    assert!(rows.next().unwrap().starts_with("  will load: "));
                    assert!(rows.all(|row| row.starts_with(MARK)), "{text}");
                    assert!(
                        text.lines().all(|row| widest(row) < width.max(21)),
                        "{width} {text}"
                    );
                    assert_eq!(
                        text.replace(&format!("\n{MARK}"), "").trim_end(),
                        display_line(&line)
                    );
                }
            }
        }
    }

    #[test]
    fn a_line_stays_one_line_whatever_is_in_it() {
        let mut bytes = Vec::new();
        let mut review = Review::new(&mut bytes, None);
        review.line("  a\nb\rc\u{1b}[8md").unwrap();
        review.line(&"x".repeat(10_000)).unwrap();
        review.prompt("Install?\n").unwrap();
        let text = String::from_utf8(bytes).unwrap();
        let rows = text.lines().collect::<Vec<_>>();
        assert_eq!(rows[0], "  a\\nb\\rc\\u{1b}[8md");
        assert!(rows[1].contains("characters not shown"));
        assert_eq!(rows[2..], ["Install?\\n "]);
    }
}
