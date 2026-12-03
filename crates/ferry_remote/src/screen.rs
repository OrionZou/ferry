//! A model of what the local terminal shows, kept from the session's output, so that the
//! client can show predicted echoes on top of it and take them back exactly (see
//! [`crate::predict`]).
//!
//! It follows what full-screen programs and line editors use: printing with wrapping and
//! wide characters, cursor movement, erasing, inserting and deleting characters and lines,
//! scroll regions, colours and attributes, the alternate screen, saved cursors and the line
//! drawing character set. Output it does not follow, and a change of the terminal's size,
//! make it unsure of the screen until something redraws all of it (a full clear or the
//! alternate screen); while unsure, nothing is predicted.

use unicode_width::UnicodeWidthChar as _;
use vte::{Params, Parser, Perform};

/// A colour as SGR sets it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// Character attributes, as SGR sets them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attrs {
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    /// 0 for none, else the underline style (1 single, 2 double, 3 curly, …).
    pub underline: u8,
    pub blink: bool,
    pub inverse: bool,
    pub hidden: bool,
    pub strike: bool,
    pub fg: Color,
    pub bg: Color,
    pub underline_color: Color,
}

impl Attrs {
    /// The SGR sequence that sets exactly these attributes.
    pub fn sgr(&self) -> String {
        let mut params = vec!["0".to_owned()];
        let mut flag = |on: bool, code: &str| {
            if on {
                params.push(code.to_owned());
            }
        };
        flag(self.bold, "1");
        flag(self.dim, "2");
        flag(self.italic, "3");
        flag(self.blink, "5");
        flag(self.inverse, "7");
        flag(self.hidden, "8");
        flag(self.strike, "9");
        match self.underline {
            0 => {}
            1 => params.push("4".to_owned()),
            style => params.push(format!("4:{style}")),
        }
        let color = |params: &mut Vec<String>, color: Color, base: u8, extended: u8| match color {
            Color::Default => {}
            Color::Indexed(index) if index < 8 => params.push((base + index).to_string()),
            Color::Indexed(index) if index < 16 && base != 0 => {
                params.push((base + 60 + index - 8).to_string())
            }
            Color::Indexed(index) => params.push(format!("{extended};5;{index}")),
            Color::Rgb(r, g, b) => params.push(format!("{extended};2;{r};{g};{b}")),
        };
        color(&mut params, self.fg, 30, 38);
        color(&mut params, self.bg, 40, 48);
        color(&mut params, self.underline_color, 0, 58);
        format!("\x1b[{}m", params.join(";"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    /// The character, or `'\0'` for the second column of a wide character.
    pub ch: char,
    pub attrs: Attrs,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            attrs: Attrs::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SavedCursor {
    row: usize,
    col: usize,
    attrs: Attrs,
    pending_wrap: bool,
    origin: bool,
    charsets: [bool; 2],
    shifted_out: bool,
}

/// The screen as the terminal shows it.
pub struct Screen {
    parser: Parser,
    state: State,
}

struct State {
    cols: usize,
    rows: usize,
    grid: Vec<Vec<Cell>>,
    /// The main screen's grid and cursor while the alternate screen is in use.
    saved_main: Option<(Vec<Vec<Cell>>, SavedCursor)>,
    row: usize,
    col: usize,
    /// The cursor is past the last column: the next character wraps first.
    pending_wrap: bool,
    attrs: Attrs,
    scroll_top: usize,
    scroll_bottom: usize,
    autowrap: bool,
    origin: bool,
    insert: bool,
    cursor_visible: bool,
    /// G0 and G1 hold the line drawing set; shifted out, G1 is in use.
    charsets: [bool; 2],
    shifted_out: bool,
    saved: Option<SavedCursor>,
    tabs: Vec<bool>,
    last_char: Option<char>,
    /// The model may differ from what the terminal shows.
    unsure: bool,
    /// The lines scrolled off the top of the main screen, when kept ([`Screen::render_text`]).
    scrollback: Option<Vec<Vec<Cell>>>,
}

impl Screen {
    pub fn new(cols: u16, rows: u16) -> Self {
        let cols = usize::from(cols.max(1));
        let rows = usize::from(rows.max(1));
        Self {
            parser: Parser::new(),
            state: State {
                cols,
                rows,
                grid: vec![vec![Cell::default(); cols]; rows],
                saved_main: None,
                row: 0,
                col: 0,
                pending_wrap: false,
                attrs: Attrs::default(),
                scroll_top: 0,
                scroll_bottom: rows - 1,
                autowrap: true,
                origin: false,
                insert: false,
                cursor_visible: true,
                charsets: [false; 2],
                shifted_out: false,
                saved: None,
                tabs: default_tabs(cols),
                last_char: None,
                // What the terminal showed before is not known.
                unsure: true,
                scrollback: None,
            },
        }
    }

    /// The text `output` shows on a terminal of the given size that starts empty: the lines
    /// it scrolled off the screen, then the screen's, without trailing blanks. For output
    /// that draws on the screen by position, as a Windows pseudo console's does, which would
    /// be garbled if printed again as it is.
    pub fn render_text(output: &[u8], cols: u16, rows: u16) -> String {
        let mut screen = Self::new(cols, rows);
        screen.state.scrollback = Some(Vec::new());
        screen.feed(output);
        let state = screen.state;
        let grid = match state.saved_main {
            Some((main, _)) => main,
            None => state.grid,
        };
        let mut lines: Vec<String> = state
            .scrollback
            .unwrap_or_default()
            .iter()
            .chain(grid.iter())
            .map(|row| {
                let text: String = row
                    .iter()
                    .map(|cell| cell.ch)
                    .filter(|&c| c != '\0')
                    .collect();
                text.trim_end().to_owned()
            })
            .collect();
        while lines.last().is_some_and(|line| line.is_empty()) {
            lines.pop();
        }
        let mut text = lines.join("\r\n");
        if !text.is_empty() {
            text.push_str("\r\n");
        }
        text
    }

    /// Takes output on its way to the terminal.
    pub fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.parser.advance(&mut self.state, byte);
        }
    }

    /// The terminal changed size. How it reflowed is not known.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let cols = usize::from(cols.max(1));
        let rows = usize::from(rows.max(1));
        if cols == self.state.cols && rows == self.state.rows {
            return;
        }
        let state = &mut self.state;
        state.cols = cols;
        state.rows = rows;
        state.grid = vec![vec![Cell::default(); cols]; rows];
        state.saved_main = state
            .saved_main
            .take()
            .map(|(_, cursor)| (vec![vec![Cell::default(); cols]; rows], cursor));
        state.row = state.row.min(rows - 1);
        state.col = state.col.min(cols - 1);
        state.scroll_top = 0;
        state.scroll_bottom = rows - 1;
        state.tabs = default_tabs(cols);
        state.unsure = true;
    }

    /// Whether the model matches the terminal as far as is known.
    pub fn is_sure(&self) -> bool {
        !self.state.unsure
    }

    /// Something the model did not see was written to the terminal.
    pub fn mark_unsure(&mut self) {
        self.state.unsure = true;
    }

    pub fn is_alt_screen(&self) -> bool {
        self.state.saved_main.is_some()
    }

    pub fn cols(&self) -> usize {
        self.state.cols
    }

    pub fn cursor(&self) -> (usize, usize) {
        (self.state.row, self.state.col)
    }

    /// Whether showing a character at the cursor and putting the cursor back are exact: no
    /// wrap pending, no insert or origin mode, no line drawing set.
    pub fn is_plain(&self) -> bool {
        let state = &self.state;
        !state.pending_wrap
            && !state.insert
            && !state.origin
            && !state.charsets[usize::from(state.shifted_out)]
            && state.cursor_visible
    }

    pub fn cell(&self, row: usize, col: usize) -> Option<Cell> {
        self.state.grid.get(row)?.get(col).copied()
    }

    pub fn attrs(&self) -> Attrs {
        self.state.attrs
    }
}

fn default_tabs(cols: usize) -> Vec<bool> {
    (0..cols).map(|col| col > 0 && col % 8 == 0).collect()
}

/// The DEC special graphics set, for `ESC ( 0`.
fn line_drawing(c: char) -> char {
    match c {
        '`' => '◆',
        'a' => '▒',
        'j' => '┘',
        'k' => '┐',
        'l' => '┌',
        'm' => '└',
        'n' => '┼',
        'q' => '─',
        't' => '├',
        'u' => '┤',
        'v' => '┴',
        'w' => '┬',
        'x' => '│',
        '~' => '·',
        'f' => '°',
        'g' => '±',
        'y' => '≤',
        'z' => '≥',
        '{' => 'π',
        '|' => '≠',
        '}' => '£',
        other => other,
    }
}

impl State {
    fn blank(&self) -> Cell {
        // Erasing fills with the background colour in use.
        Cell {
            ch: ' ',
            attrs: Attrs {
                bg: self.attrs.bg,
                ..Attrs::default()
            },
        }
    }

    fn clamp_cursor(&mut self) {
        self.row = self.row.min(self.rows - 1);
        self.col = self.col.min(self.cols - 1);
    }

    fn scroll_up(&mut self, top: usize, bottom: usize, count: usize) {
        let blank = self.blank();
        let keep = top == 0 && self.saved_main.is_none();
        for _ in 0..count.min(bottom + 1 - top) {
            let line = self.grid.remove(top);
            if keep {
                if let Some(scrollback) = self.scrollback.as_mut() {
                    scrollback.push(line);
                }
            }
            self.grid.insert(bottom, vec![blank; self.cols]);
        }
    }

    fn scroll_down(&mut self, top: usize, bottom: usize, count: usize) {
        let blank = self.blank();
        for _ in 0..count.min(bottom + 1 - top) {
            self.grid.remove(bottom);
            self.grid.insert(top, vec![blank; self.cols]);
        }
    }

    fn line_feed(&mut self) {
        if self.row == self.scroll_bottom {
            self.scroll_up(self.scroll_top, self.scroll_bottom, 1);
        } else if self.row + 1 < self.rows {
            self.row += 1;
        }
    }

    fn reverse_index(&mut self) {
        if self.row == self.scroll_top {
            self.scroll_down(self.scroll_top, self.scroll_bottom, 1);
        } else if self.row > 0 {
            self.row -= 1;
        }
    }

    fn put_char(&mut self, c: char) {
        let c = if self.charsets[usize::from(self.shifted_out)] {
            line_drawing(c)
        } else {
            c
        };
        let width = c.width().unwrap_or(0);
        if width == 0 {
            // Combining characters join the previous cell's; the model keeps the base only.
            return;
        }
        if self.pending_wrap {
            if self.autowrap {
                self.col = 0;
                self.line_feed();
            }
            self.pending_wrap = false;
        }
        if width == 2 && self.col + 1 >= self.cols {
            // A wide character that does not fit wraps whole.
            if self.autowrap {
                self.grid[self.row][self.col] = self.blank();
                self.col = 0;
                self.line_feed();
            } else {
                return;
            }
        }
        if self.insert {
            let row = &mut self.grid[self.row];
            for _ in 0..width {
                row.insert(self.col, Cell::default());
                row.truncate(self.cols);
            }
        }
        let attrs = self.attrs;
        self.grid[self.row][self.col] = Cell { ch: c, attrs };
        if width == 2 {
            self.grid[self.row][self.col + 1] = Cell { ch: '\0', attrs };
        }
        self.last_char = Some(c);
        if self.col + width >= self.cols {
            self.col = self.cols - 1;
            self.pending_wrap = true;
        } else {
            self.col += width;
        }
    }

    fn erase_in_display(&mut self, mode: u16) {
        let blank = self.blank();
        match mode {
            0 => {
                self.erase_in_line(0);
                for row in self.row + 1..self.rows {
                    self.grid[row] = vec![blank; self.cols];
                }
                if self.row == 0 && self.col == 0 {
                    self.unsure = false;
                }
            }
            1 => {
                self.erase_in_line(1);
                for row in 0..self.row {
                    self.grid[row] = vec![blank; self.cols];
                }
            }
            2 | 3 => {
                self.grid = vec![vec![blank; self.cols]; self.rows];
                self.unsure = false;
            }
            _ => {}
        }
    }

    fn erase_in_line(&mut self, mode: u16) {
        let blank = self.blank();
        let (from, to) = match mode {
            0 => (self.col, self.cols),
            1 => (0, self.col + 1),
            2 => (0, self.cols),
            _ => return,
        };
        for cell in &mut self.grid[self.row][from..to.min(self.cols)] {
            *cell = blank;
        }
        self.pending_wrap = false;
    }

    fn save_cursor(&self) -> SavedCursor {
        SavedCursor {
            row: self.row,
            col: self.col,
            attrs: self.attrs,
            pending_wrap: self.pending_wrap,
            origin: self.origin,
            charsets: self.charsets,
            shifted_out: self.shifted_out,
        }
    }

    fn restore_cursor(&mut self, saved: SavedCursor) {
        self.row = saved.row;
        self.col = saved.col;
        self.attrs = saved.attrs;
        self.pending_wrap = saved.pending_wrap;
        self.origin = saved.origin;
        self.charsets = saved.charsets;
        self.shifted_out = saved.shifted_out;
        self.clamp_cursor();
    }

    fn set_alt_screen(&mut self, on: bool, clear: bool) {
        if on && self.saved_main.is_none() {
            let main = std::mem::replace(
                &mut self.grid,
                vec![vec![Cell::default(); self.cols]; self.rows],
            );
            self.saved_main = Some((main, self.save_cursor()));
            if clear {
                // A fresh, cleared screen: the model knows all of it.
                self.unsure = false;
            }
        } else if !on {
            if let Some((main, cursor)) = self.saved_main.take() {
                self.grid = main;
                self.restore_cursor(cursor);
            }
        }
    }

    fn set_private_mode(&mut self, mode: u16, on: bool) {
        match mode {
            6 => {
                self.origin = on;
                self.row = if on { self.scroll_top } else { 0 };
                self.col = 0;
            }
            7 => self.autowrap = on,
            25 => self.cursor_visible = on,
            1049 => {
                if on {
                    self.saved = Some(self.save_cursor());
                    self.set_alt_screen(true, true);
                } else {
                    self.set_alt_screen(false, false);
                    if let Some(saved) = self.saved {
                        self.restore_cursor(saved);
                    }
                }
            }
            47 | 1047 => self.set_alt_screen(on, mode == 1047),
            _ => {}
        }
    }

    fn sgr(&mut self, params: &Params) {
        let mut items: Vec<&[u16]> = params.iter().collect();
        if items.is_empty() {
            items.push(&[0]);
        }
        let mut index = 0;
        while index < items.len() {
            let item = items[index];
            let code = item.first().copied().unwrap_or(0);
            let attrs = &mut self.attrs;
            match code {
                0 => *attrs = Attrs::default(),
                1 => attrs.bold = true,
                2 => attrs.dim = true,
                3 => attrs.italic = true,
                4 => attrs.underline = item.get(1).map_or(1, |style| *style as u8),
                5 | 6 => attrs.blink = true,
                7 => attrs.inverse = true,
                8 => attrs.hidden = true,
                9 => attrs.strike = true,
                21 => attrs.underline = 2,
                22 => {
                    attrs.bold = false;
                    attrs.dim = false;
                }
                23 => attrs.italic = false,
                24 => attrs.underline = 0,
                25 => attrs.blink = false,
                27 => attrs.inverse = false,
                28 => attrs.hidden = false,
                29 => attrs.strike = false,
                30..=37 => attrs.fg = Color::Indexed((code - 30) as u8),
                39 => attrs.fg = Color::Default,
                40..=47 => attrs.bg = Color::Indexed((code - 40) as u8),
                49 => attrs.bg = Color::Default,
                59 => attrs.underline_color = Color::Default,
                90..=97 => attrs.fg = Color::Indexed((code - 90 + 8) as u8),
                100..=107 => attrs.bg = Color::Indexed((code - 100 + 8) as u8),
                38 | 48 | 58 => {
                    // Either `38:5:n` / `38:2::r:g:b` in one item, or `38;5;n` across items.
                    let (color, used) = if item.len() > 1 {
                        (extended_color(&item[1..]), 0)
                    } else {
                        let rest: Vec<u16> = items[index + 1..]
                            .iter()
                            .map(|item| item.first().copied().unwrap_or(0))
                            .collect();
                        match rest.first() {
                            Some(5) => (extended_color(&rest[..rest.len().min(2)]), 2),
                            Some(2) => (extended_color(&rest[..rest.len().min(4)]), 4),
                            _ => (None, 0),
                        }
                    };
                    index += used;
                    if let Some(color) = color {
                        match code {
                            38 => attrs.fg = color,
                            48 => attrs.bg = color,
                            _ => attrs.underline_color = color,
                        }
                    }
                }
                _ => {}
            }
            index += 1;
        }
    }
}

/// `5;n` or `2;r;g;b` (also `2;;r;g;b` with a colour space).
fn extended_color(values: &[u16]) -> Option<Color> {
    match values {
        [5, index, ..] => Some(Color::Indexed(*index as u8)),
        [2, _, r, g, b, ..] if values.len() >= 5 => Some(Color::Rgb(*r as u8, *g as u8, *b as u8)),
        [2, r, g, b] => Some(Color::Rgb(*r as u8, *g as u8, *b as u8)),
        _ => None,
    }
}

fn param(params: &Params, index: usize, default: u16) -> u16 {
    params
        .iter()
        .nth(index)
        .and_then(|item| item.first().copied())
        .filter(|value| *value != 0)
        .unwrap_or(default)
}

impl Perform for State {
    fn print(&mut self, c: char) {
        self.put_char(c);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x08 => {
                if self.pending_wrap {
                    self.pending_wrap = false;
                } else if self.col > 0 {
                    self.col -= 1;
                }
            }
            0x09 => {
                self.pending_wrap = false;
                let next = (self.col + 1..self.cols).find(|col| self.tabs[*col]);
                self.col = next.unwrap_or(self.cols - 1);
            }
            0x0a..=0x0c => {
                self.pending_wrap = false;
                self.line_feed();
            }
            0x0d => {
                self.pending_wrap = false;
                self.col = 0;
            }
            0x0e => self.shifted_out = true,
            0x0f => self.shifted_out = false,
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        if ignore {
            self.unsure = true;
            return;
        }
        let private = intermediates.first() == Some(&b'?');
        if private {
            if matches!(action, 'h' | 'l') {
                for item in params.iter() {
                    if let Some(&mode) = item.first() {
                        self.set_private_mode(mode, action == 'h');
                    }
                }
            }
            return;
        }
        if !intermediates.is_empty() {
            // Cursor style (`SP q`), keyboard protocols and the like: no effect on the cells.
            return;
        }
        let n = |index: usize| usize::from(param(params, index, 1));
        let (top, bottom) = (self.scroll_top, self.scroll_bottom);
        match action {
            'A' => {
                let limit = if self.row >= top { top } else { 0 };
                self.row = self.row.saturating_sub(n(0)).max(limit);
            }
            'B' | 'e' => {
                let limit = if self.row <= bottom {
                    bottom
                } else {
                    self.rows - 1
                };
                self.row = (self.row + n(0)).min(limit);
            }
            'C' | 'a' => self.col = (self.col + n(0)).min(self.cols - 1),
            'D' => self.col = self.col.saturating_sub(n(0)),
            'E' => {
                self.row = (self.row + n(0)).min(bottom.max(self.row));
                self.col = 0;
            }
            'F' => {
                self.row = self.row.saturating_sub(n(0)).max(top.min(self.row));
                self.col = 0;
            }
            'G' | '`' => self.col = (n(0) - 1).min(self.cols - 1),
            'H' | 'f' => {
                let base = if self.origin { top } else { 0 };
                self.row = (base + n(0) - 1).min(if self.origin { bottom } else { self.rows - 1 });
                self.col = (n(1) - 1).min(self.cols - 1);
            }
            'd' => {
                let base = if self.origin { top } else { 0 };
                self.row = (base + n(0) - 1).min(self.rows - 1);
            }
            'I' => {
                for _ in 0..n(0) {
                    self.execute(0x09);
                }
            }
            'Z' => {
                for _ in 0..n(0) {
                    self.col = (0..self.col).rev().find(|col| self.tabs[*col]).unwrap_or(0);
                }
            }
            'J' => self.erase_in_display(param(params, 0, 0)),
            'K' => self.erase_in_line(param(params, 0, 0)),
            'X' => {
                let blank = self.blank();
                let end = (self.col + n(0)).min(self.cols);
                for cell in &mut self.grid[self.row][self.col..end] {
                    *cell = blank;
                }
            }
            '@' => {
                let blank = self.blank();
                let row = &mut self.grid[self.row];
                for _ in 0..n(0).min(self.cols - self.col) {
                    row.insert(self.col, blank);
                    row.truncate(self.cols);
                }
            }
            'P' => {
                let blank = self.blank();
                let row = &mut self.grid[self.row];
                for _ in 0..n(0).min(self.cols - self.col) {
                    row.remove(self.col);
                    row.push(blank);
                }
            }
            'L' => {
                if (top..=bottom).contains(&self.row) {
                    self.scroll_down(self.row, bottom, n(0));
                    self.col = 0;
                }
            }
            'M' => {
                if (top..=bottom).contains(&self.row) {
                    self.scroll_up(self.row, bottom, n(0));
                    self.col = 0;
                }
            }
            'S' => self.scroll_up(top, bottom, n(0)),
            'T' => self.scroll_down(top, bottom, n(0)),
            'b' => {
                if let Some(c) = self.last_char {
                    for _ in 0..n(0).min(self.cols * self.rows) {
                        self.put_char(c);
                    }
                }
            }
            'r' => {
                let top = usize::from(param(params, 0, 1)) - 1;
                let bottom =
                    (usize::from(param(params, 1, self.rows as u16)) - 1).min(self.rows - 1);
                if top < bottom {
                    self.scroll_top = top;
                    self.scroll_bottom = bottom;
                    self.row = if self.origin { top } else { 0 };
                    self.col = 0;
                }
            }
            's' => self.saved = Some(self.save_cursor()),
            'u' => {
                if let Some(saved) = self.saved {
                    self.restore_cursor(saved);
                }
            }
            'g' => match param(params, 0, 0) {
                0 => {
                    if let Some(tab) = self.tabs.get_mut(self.col) {
                        *tab = false;
                    }
                }
                3 => self.tabs.iter_mut().for_each(|tab| *tab = false),
                _ => {}
            },
            'h' | 'l' => {
                for item in params.iter() {
                    if item.first() == Some(&4) {
                        self.insert = action == 'h';
                    }
                }
            }
            'm' => self.sgr(params),
            // Reports and window operations change nothing on the screen.
            'n' | 'c' | 't' | 'q' | 'p' => {}
            _ => self.unsure = true,
        }
        if !matches!(
            action,
            'm' | 'n' | 'c' | 't' | 'q' | 'p' | 'h' | 'l' | 'g' | 's'
        ) {
            self.pending_wrap = false;
        }
        self.clamp_cursor();
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        match (intermediates, byte) {
            ([], b'7') => self.saved = Some(self.save_cursor()),
            ([], b'8') => {
                if let Some(saved) = self.saved {
                    self.restore_cursor(saved);
                }
            }
            ([], b'D') => {
                self.pending_wrap = false;
                self.line_feed();
            }
            ([], b'E') => {
                self.pending_wrap = false;
                self.col = 0;
                self.line_feed();
            }
            ([], b'M') => {
                self.pending_wrap = false;
                self.reverse_index();
            }
            ([], b'H') => {
                if let Some(tab) = self.tabs.get_mut(self.col) {
                    *tab = true;
                }
            }
            ([], b'c') => {
                let (cols, rows) = (self.cols as u16, self.rows as u16);
                let mut fresh = Screen::new(cols, rows).state;
                fresh.unsure = false;
                *self = fresh;
            }
            ([b'('], set) => self.charsets[0] = set == b'0',
            ([b')'], set) => self.charsets[1] = set == b'0',
            // Keypad modes and other charsets: no effect on the cells.
            ([], b'=' | b'>') | ([b'*' | b'+'], _) => {}
            // Double-width lines and screen alignment are not modelled.
            ([b'#'], _) => self.unsure = true,
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "screen_tests.rs"]
mod tests;
