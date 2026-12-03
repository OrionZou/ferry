//! Predicted echoes: what the user types shows at once, underlined, before the session
//! echoes it, as mosh does.
//!
//! The client keeps a [`Screen`] model of the terminal from the session's output. A printable
//! key typed while the model is sure of the screen is predicted at the cursor. Predictions
//! are shown once one in the same run of typing turned out right, so a program that does not
//! echo (a password prompt, an editor's normal mode) shows nothing wrong for more than a
//! round trip. The session's output decides: a predicted cell that the output fills with the
//! same character is confirmed; one still different once the output has caught up with the
//! input (see [`EchoAck`]) was wrong, and all predictions are taken back and the next run
//! starts unshown again.
//!
//! Showing and taking back are exact because predictions are drawn only where the model says
//! what is there: before output is passed on, the predicted cells are drawn again as the model
//! has them and the cursor and attributes put back, so the terminal gets the output in the
//! state the session left it.
//!
//! In Ferry and Warp, typing at a shell prompt is already local (the input editor), and their
//! blocks are built from the output, so predictions are only made on the alternate screen
//! there, in full-screen programs.

use std::io::{self, Write};
use std::time::{Duration, Instant};

use crate::datagram::EchoAck;
use crate::screen::Screen;

/// Below this round trip, echoes come back fast enough not to predict.
const MIN_RTT_MS: f64 = 30.0;

/// The most predictions outstanding.
const MAX_PREDICTIONS: usize = 64;

/// A prediction not decided in this long is taken back.
const MAX_AGE: Duration = Duration::from_secs(5);

struct Prediction {
    row: usize,
    col: usize,
    ch: char,
    /// The input offset just after the key.
    input_end: u64,
    made: Instant,
}

pub struct Predictor {
    screen: Screen,
    /// The terminal builds blocks from the output (Ferry, Warp).
    blocks_terminal: bool,
    predictions: Vec<Prediction>,
    /// The predictions are drawn on the terminal.
    shown: bool,
    /// A prediction of this run of typing turned out right, so new ones are shown.
    confirmed: bool,
    /// A key that cannot be predicted came after the last prediction: nothing more is
    /// predicted until the outstanding ones are decided.
    stopped: bool,
}

impl Predictor {
    pub fn new(cols: u16, rows: u16) -> Self {
        let blocks_terminal = std::env::var("TERM_PROGRAM").is_ok_and(|program| {
            program == "WarpTerminal" || program.eq_ignore_ascii_case("ferry")
        });
        Self {
            screen: Screen::new(cols, rows),
            blocks_terminal,
            predictions: Vec::new(),
            shown: false,
            confirmed: false,
            stopped: false,
        }
    }

    /// Whether predictions wait for an [`EchoAck`] to be decided.
    pub fn wants_echo(&self) -> bool {
        !self.predictions.is_empty()
    }

    /// Passes output on to the terminal, with the predictions taken back first and drawn
    /// again after, and decides the ones the output settles.
    pub fn output(&mut self, out: &mut impl Write, data: &[u8]) -> io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        self.hide(out)?;
        out.write_all(data)?;
        self.screen.feed(data);
        self.confirm();
        self.show(out)
    }

    /// Output went to the terminal that the model did not see, such as a notice or a skip.
    pub fn lost_sync(&mut self, out: &mut impl Write) -> io::Result<()> {
        self.hide(out)?;
        self.forget();
        self.screen.mark_unsure();
        Ok(())
    }

    /// Takes the predictions back before something else is written to the terminal.
    pub fn hide(&mut self, out: &mut impl Write) -> io::Result<()> {
        if !self.shown {
            return Ok(());
        }
        let mut buffer = String::new();
        for prediction in &self.predictions {
            let cell = self
                .screen
                .cell(prediction.row, prediction.col)
                .unwrap_or_default();
            buffer.push_str(&format!(
                "\x1b[{};{}H{}{}",
                prediction.row + 1,
                prediction.col + 1,
                cell.attrs.sgr(),
                if cell.ch == '\0' { ' ' } else { cell.ch }
            ));
        }
        self.restore_cursor(&mut buffer);
        out.write_all(buffer.as_bytes())?;
        self.shown = false;
        Ok(())
    }

    fn restore_cursor(&self, buffer: &mut String) {
        let (row, col) = self.screen.cursor();
        buffer.push_str(&format!(
            "\x1b[{};{}H{}",
            row + 1,
            col + 1,
            self.screen.attrs().sgr()
        ));
    }

    /// Draws the predictions, if this run of typing has earned it, and leaves the cursor
    /// after them.
    fn show(&mut self, out: &mut impl Write) -> io::Result<()> {
        if self.shown || !self.confirmed || self.predictions.is_empty() {
            return Ok(());
        }
        let mut attrs = self.screen.attrs();
        attrs.underline = 1;
        let mut buffer = attrs.sgr();
        for prediction in &self.predictions {
            buffer.push_str(&format!(
                "\x1b[{};{}H{}",
                prediction.row + 1,
                prediction.col + 1,
                prediction.ch
            ));
        }
        buffer.push_str(&self.screen.attrs().sgr());
        out.write_all(buffer.as_bytes())?;
        self.shown = true;
        Ok(())
    }

    /// Takes typed input that was just sent, starting at input offset `offset`. `rtt_ms` is
    /// the round trip, which decides whether predicting is worth it.
    pub fn input(
        &mut self,
        out: &mut impl Write,
        input: &[u8],
        offset: u64,
        rtt_ms: Option<f64>,
    ) -> io::Result<()> {
        let worth_it = rtt_ms.is_some_and(|rtt| rtt >= MIN_RTT_MS);
        let allowed = worth_it
            && self.screen.is_sure()
            && (!self.blocks_terminal || self.screen.is_alt_screen());
        let Ok(text) = std::str::from_utf8(input) else {
            self.stop();
            return Ok(());
        };
        let mut end = offset;
        let before = self.predictions.len();
        for ch in text.chars() {
            end += ch.len_utf8() as u64;
            if ch.is_control() || !is_narrow(ch) || !allowed {
                self.stop();
                continue;
            }
            if self.stopped || self.predictions.len() >= MAX_PREDICTIONS {
                continue;
            }
            let Some((row, col)) = self.next_position() else {
                self.stop();
                continue;
            };
            self.predictions.push(Prediction {
                row,
                col,
                ch,
                input_end: end,
                made: Instant::now(),
            });
        }
        if self.predictions.len() > before && self.confirmed {
            if self.shown {
                // Draw just the new ones on top of those shown.
                self.shown = false;
            }
            self.show(out)?;
        }
        Ok(())
    }

    /// Where the next typed character would show: after the last prediction, or at the
    /// cursor. `None` where a prediction would not be exact.
    fn next_position(&self) -> Option<(usize, usize)> {
        let (row, col) = match self.predictions.last() {
            Some(last) => (last.row, last.col + 1),
            None => {
                if !self.screen.is_plain() {
                    return None;
                }
                self.screen.cursor()
            }
        };
        // Not in the last column, where the terminal would wrap; not over a wide character.
        if col + 1 >= self.screen.cols() {
            return None;
        }
        let cell = self.screen.cell(row, col)?;
        let next = self.screen.cell(row, col + 1)?;
        if cell.ch == '\0' || next.ch == '\0' || !is_narrow(cell.ch) {
            return None;
        }
        Some((row, col))
    }

    fn stop(&mut self) {
        if !self.predictions.is_empty() {
            self.stopped = true;
        }
        // A new run of typing starts unshown until one of its predictions is right.
        self.confirmed = false;
    }

    /// Confirms the predictions the output filled in as predicted.
    fn confirm(&mut self) {
        let screen = &self.screen;
        let before = self.predictions.len();
        self.predictions.retain(|prediction| {
            screen
                .cell(prediction.row, prediction.col)
                .is_none_or(|cell| cell.ch != prediction.ch)
        });
        if self.predictions.len() < before && !self.stopped {
            self.confirmed = true;
        }
        if self.predictions.is_empty() {
            self.stopped = false;
        }
    }

    /// The session has produced output up to `echo.output` after the input up to
    /// `echo.input`, and the client has output up to `next_output`: predictions for that input
    /// that the output did not confirm were wrong.
    pub fn echo_ack(
        &mut self,
        out: &mut impl Write,
        echo: EchoAck,
        next_output: u64,
    ) -> io::Result<()> {
        if next_output < echo.output {
            return Ok(());
        }
        if self
            .predictions
            .iter()
            .any(|prediction| prediction.input_end <= echo.input)
        {
            self.wrong(out)?;
        }
        Ok(())
    }

    /// Takes everything back and starts the next run of typing unshown.
    fn wrong(&mut self, out: &mut impl Write) -> io::Result<()> {
        self.hide(out)?;
        self.forget();
        Ok(())
    }

    fn forget(&mut self) {
        self.predictions.clear();
        self.shown = false;
        self.confirmed = false;
        self.stopped = false;
    }

    /// Takes back predictions too old to be decided any more.
    pub fn expire(&mut self, out: &mut impl Write) -> io::Result<()> {
        if self
            .predictions
            .first()
            .is_some_and(|prediction| prediction.made.elapsed() > MAX_AGE)
        {
            self.wrong(out)?;
        }
        Ok(())
    }

    pub fn resize(&mut self, out: &mut impl Write, cols: u16, rows: u16) -> io::Result<()> {
        self.hide(out)?;
        self.forget();
        self.screen.resize(cols, rows);
        Ok(())
    }
}

fn is_narrow(ch: char) -> bool {
    unicode_width::UnicodeWidthChar::width(ch) == Some(1)
}

#[cfg(test)]
#[path = "predict_tests.rs"]
mod tests;
