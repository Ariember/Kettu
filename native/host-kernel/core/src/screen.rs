// Adapted from Pinara (`crates/pinara-core/src/terminal.rs`), licensed under GPL-3.0-only.
// Source: https://github.com/Ariember/Pinara (Copyright Ariember; see ../../LICENSE-Pinara).

//! Headless VT100/xterm terminal screen emulator with bounded scrollback, SGR color/attribute
//! tracking, grapheme cluster support, alternate screen support, wide-character reflow, and DSR
//! automatic reply generation.

mod grapheme;
mod reflow;
mod viewport;
pub use viewport::{Page, Run, page};

use std::collections::VecDeque;

#[cfg(test)]
use serde::Serialize;

use self::grapheme::{CellText, MAX_CELL_BYTES, grapheme_width, is_single_grapheme, scalar_width};

/// Minimum supported terminal columns.
pub const MIN_TERMINAL_COLS: u16 = 2;
/// Maximum supported terminal columns.
pub const MAX_TERMINAL_COLS: u16 = 400;
/// Minimum supported terminal rows.
pub const MIN_TERMINAL_ROWS: u16 = 1;
/// Maximum supported terminal rows.
pub const MAX_TERMINAL_ROWS: u16 = 160;

const MAX_PENDING_REPLIES: usize = 256;
const MAX_CSI_PARAMS_BYTES: usize = 256;
const MAX_CSI_INTERMEDIATES_BYTES: usize = 16;
const MAX_REP_COUNT: usize = 4096;

#[cfg(any(test, feature = "desktop"))]
const MAX_OSC_BYTES: usize = 4096;

/// Standard xterm 16-color ANSI palette encoded as 0xRRGGBB.
#[cfg(test)]
const XTERM_ANSI_16: [i32; 16] = [
    0x00_00_00, // 0: Black
    0xcd_00_00, // 1: Red
    0x00_cd_00, // 2: Green
    0xcd_cd_00, // 3: Yellow
    0x00_00_ee, // 4: Blue
    0xcd_00_cd, // 5: Magenta
    0x00_cd_cd, // 6: Cyan
    0xe5_e5_e5, // 7: White
    0x7f_7f_7f, // 8: Bright Black
    0xff_00_00, // 9: Bright Red
    0x00_ff_00, // 10: Bright Green
    0xff_ff_00, // 11: Bright Yellow
    0x5c_5c_ff, // 12: Bright Blue
    0xff_00_ff, // 13: Bright Magenta
    0x00_ff_ff, // 14: Bright Cyan
    0xff_ff_ff, // 15: Bright White
];

/// Terminal grid dimensions (columns x rows), clamped to Kettu's supported bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}

impl TerminalSize {
    pub const DEFAULT: Self = Self { cols: 80, rows: 24 };

    pub fn new(cols: u16, rows: u16) -> Self {
        Self {
            cols: cols.clamp(MIN_TERMINAL_COLS, MAX_TERMINAL_COLS),
            rows: rows.clamp(MIN_TERMINAL_ROWS, MAX_TERMINAL_ROWS),
        }
    }
}

impl Default for TerminalSize {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Cell foreground or background color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TerminalColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// Visual attributes for a single terminal cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellFlags(u8);

impl CellFlags {
    pub const BOLD: Self = Self(1 << 0);
    pub const DIM: Self = Self(1 << 1);
    pub const ITALIC: Self = Self(1 << 2);
    pub const UNDERLINE: Self = Self(1 << 3);
    pub const INVERSE: Self = Self(1 << 4);
    pub const STRIKETHROUGH: Self = Self(1 << 5);
    pub const HIDDEN: Self = Self(1 << 6);

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }
}

/// SGR style state applied to newly written cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellStyle {
    pub fg: TerminalColor,
    pub bg: TerminalColor,
    pub flags: CellFlags,
}

/// A single character cell in the terminal grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalCell {
    text: CellText,
    /// Display width: `1` normal, `2` wide (CJK/emoji), `0` continuation or wide-wrap padding.
    pub width: u8,
    pub style: CellStyle,
}

impl Default for TerminalCell {
    fn default() -> Self {
        Self::blank(CellStyle::default())
    }
}

impl TerminalCell {
    pub const fn blank(style: CellStyle) -> Self {
        Self {
            text: CellText::inline(' '),
            width: 1,
            style,
        }
    }

    pub const fn continuation(style: CellStyle) -> Self {
        Self {
            text: CellText::inline('\0'),
            width: 0,
            style,
        }
    }

    const fn from_char(ch: char, width: u8, style: CellStyle) -> Self {
        Self {
            text: CellText::inline(ch),
            width,
            style,
        }
    }

    fn is_blank_space(&self) -> bool {
        self.width == 1 && self.text.is_blank_space()
    }

    /// Appends this cell's displayable characters into `out`:
    /// - empty for width-0 continuation and wide-wrap padding cells,
    /// - spaces matching `width` for SGR hidden cells,
    /// - full grapheme cluster (base + combining marks/VS16/skin tone/flags/ZWJ) otherwise.
    pub fn push_text(&self, out: &mut String) {
        if self.width == 0 {
            return;
        }
        if self.style.flags.contains(CellFlags::HIDDEN) {
            for _ in 0..self.width {
                out.push(' ');
            }
            return;
        }
        self.text.push_to(out);
    }
}

/// One row in the screen or scrollback buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalRow {
    pub cells: Vec<TerminalCell>,
    /// Internal flag: `true` when this row soft-wrapped onto the following row.
    pub wrapped: bool,
}

impl TerminalRow {
    pub fn blank(cols: usize, style: CellStyle) -> Self {
        Self {
            cells: vec![TerminalCell::blank(style); cols],
            wrapped: false,
        }
    }

    pub fn clear(&mut self, style: CellStyle) {
        for cell in &mut self.cells {
            *cell = TerminalCell::blank(style);
        }
        self.wrapped = false;
    }

    pub fn resize(&mut self, cols: usize, style: CellStyle) {
        self.cells.resize(cols, TerminalCell::blank(style));
        // Avoid leaving an orphaned leading wide cell at the right margin after shrinking.
        if let Some(last) = self.cells.last_mut()
            && last.width == 2
        {
            *last = TerminalCell::blank(last.style);
        }
    }
}

/// Active terminal modes toggled by DEC private mode escape sequences.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalModes {
    pub app_cursor_keys: bool,
    pub bracketed_paste: bool,
    pub auto_wrap: bool,
    pub alt_screen: bool,
}

impl Default for TerminalModes {
    fn default() -> Self {
        Self {
            app_cursor_keys: false,
            bracketed_paste: false,
            auto_wrap: true,
            alt_screen: false,
        }
    }
}

/// Cursor position in the visible grid (0-based row and column).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TerminalCursor {
    pub row: usize,
    pub col: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParserState {
    Ground,
    Escape,
    EscapeIntermediate,
    CsiEntry,
    CsiIgnore,
    OscString,
    OscEscape,
    IgnoreString,
    IgnoreStringEscape,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExtendOutcome {
    Handled,
    NewCell,
}

#[derive(Debug, Clone)]
struct SavedCursor {
    cursor: TerminalCursor,
    style: CellStyle,
    pending_wrap: bool,
}

#[derive(Debug, Clone)]
struct SavedPrimaryScreen {
    rows: Vec<TerminalRow>,
    cursor: TerminalCursor,
    style: CellStyle,
    scroll_top: usize,
    scroll_bottom: usize,
    pending_wrap: bool,
}

#[cfg(test)]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotFrame {
    base: usize,
    cursor_x: usize,
    cursor_y: usize,
    application_cursor: bool,
    bracketed_paste: bool,
    lines: Vec<SnapshotLine>,
}

#[cfg(test)]
#[derive(Serialize)]
struct SnapshotLine {
    text: String,
    wrapped: bool,
    cells: Vec<SnapshotCell>,
}

#[cfg(test)]
#[derive(Serialize)]
struct SnapshotCell {
    chars: String,
    width: u8,
    fg: i32,
    bg: i32,
    bold: bool,
}

/// Stateful VT100/xterm terminal emulator backed by a bounded scrollback buffer.
#[derive(Debug, Clone)]
pub struct TerminalScreen {
    cols: usize,
    rows: usize,
    max_scrollback: usize,
    scrollback: VecDeque<TerminalRow>,
    grid: Vec<TerminalRow>,
    cursor: TerminalCursor,
    style: CellStyle,
    modes: TerminalModes,
    scroll_top: usize,
    scroll_bottom: usize,
    pending_wrap: bool,
    saved_cursor: Option<SavedCursor>,
    saved_primary: Option<SavedPrimaryScreen>,
    #[cfg(any(test, feature = "desktop"))]
    title: Option<String>,
    #[cfg(test)]
    cwd: Option<String>,
    last_graphic_char: Option<char>,
    last_cell: Option<TerminalCursor>,
    parser_state: ParserState,
    csi_params: Vec<u8>,
    csi_intermediates: Vec<u8>,
    #[cfg(any(test, feature = "desktop"))]
    osc_buf: Vec<u8>,
    utf8_buf: [u8; 4],
    utf8_len: usize,
    utf8_expected: usize,
    pending_replies: Vec<Vec<u8>>,
}

impl TerminalScreen {
    pub fn new(size: TerminalSize, max_scrollback: usize) -> Self {
        let clamped = TerminalSize::new(size.cols, size.rows);
        let cols = usize::from(clamped.cols);
        let rows = usize::from(clamped.rows);
        let grid = (0..rows)
            .map(|_| TerminalRow::blank(cols, CellStyle::default()))
            .collect();
        Self {
            cols,
            rows,
            max_scrollback,
            scrollback: VecDeque::new(),
            grid,
            cursor: TerminalCursor::default(),
            style: CellStyle::default(),
            modes: TerminalModes::default(),
            scroll_top: 0,
            scroll_bottom: rows.saturating_sub(1),
            pending_wrap: false,
            saved_cursor: None,
            saved_primary: None,
            #[cfg(any(test, feature = "desktop"))]
            title: None,
            #[cfg(test)]
            cwd: None,
            last_graphic_char: None,
            last_cell: None,
            parser_state: ParserState::Ground,
            csi_params: Vec::with_capacity(32),
            csi_intermediates: Vec::with_capacity(8),
            #[cfg(any(test, feature = "desktop"))]
            osc_buf: Vec::with_capacity(64),
            utf8_buf: [0; 4],
            utf8_len: 0,
            utf8_expected: 0,
            pending_replies: Vec::new(),
        }
    }

    pub fn size(&self) -> TerminalSize {
        TerminalSize {
            cols: self.cols as u16,
            rows: self.rows as u16,
        }
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn cursor(&self) -> TerminalCursor {
        self.cursor
    }

    pub fn modes(&self) -> TerminalModes {
        self.modes
    }

    #[cfg(any(test, feature = "desktop"))]
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    #[cfg(test)]
    pub fn cwd(&self) -> Option<&str> {
        self.cwd.as_deref()
    }

    /// Number of scrollback history lines above the active viewport (`0` in alternate screen).
    pub fn base(&self) -> usize {
        self.scrollback_len()
    }

    fn scrollback_len(&self) -> usize {
        if self.modes.alt_screen {
            0
        } else {
            self.scrollback.len()
        }
    }

    /// Returns row at absolute line index (`0..base() + rows()`).
    pub fn line(&self, abs_line: usize) -> Option<&TerminalRow> {
        let sb_len = self.scrollback_len();
        if abs_line < sb_len {
            self.scrollback.get(abs_line)
        } else {
            self.grid.get(abs_line - sb_len)
        }
    }

    /// Drains any queued terminal responses (e.g. DSR cursor position reports `CSI 6 n`).
    pub fn take_pending_replies(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.pending_replies)
    }

    /// Resizes the terminal grid cleanly without panicking.
    pub fn resize(&mut self, new_size: TerminalSize) {
        let clamped = TerminalSize::new(new_size.cols, new_size.rows);
        let new_cols = usize::from(clamped.cols);
        let new_rows = usize::from(clamped.rows);
        if new_cols == self.cols && new_rows == self.rows {
            return;
        }
        self.last_cell = None;

        if new_cols != self.cols && !self.modes.alt_screen {
            self.reflow(new_cols, new_rows);
            self.cols = new_cols;
            self.rows = new_rows;
            self.scroll_top = 0;
            self.scroll_bottom = new_rows.saturating_sub(1);
            return;
        }

        for row in &mut self.grid {
            row.resize(new_cols, CellStyle::default());
        }

        if new_rows > self.rows {
            let add = new_rows - self.rows;
            if !self.modes.alt_screen {
                // Pull recent scrollback lines back into view when growing vertically.
                let pull = add.min(self.scrollback.len());
                for _ in 0..pull {
                    if let Some(mut row) = self.scrollback.pop_back() {
                        row.resize(new_cols, CellStyle::default());
                        self.grid.insert(0, row);
                        self.cursor.row = self.cursor.row.saturating_add(1);
                    }
                }
            }
            while self.grid.len() < new_rows {
                self.grid
                    .push(TerminalRow::blank(new_cols, CellStyle::default()));
            }
        } else if new_rows < self.rows {
            let drop_count = self.rows - new_rows;
            let trim_from_top = self
                .cursor
                .row
                .saturating_sub(new_rows.saturating_sub(1))
                .min(drop_count);
            for _ in 0..trim_from_top {
                if !self.grid.is_empty() {
                    let row = self.grid.remove(0);
                    if !self.modes.alt_screen {
                        self.push_scrollback(row);
                    }
                    self.cursor.row = self.cursor.row.saturating_sub(1);
                }
            }
            self.grid.truncate(new_rows);
            while self.grid.len() < new_rows {
                self.grid
                    .push(TerminalRow::blank(new_cols, CellStyle::default()));
            }
        }

        self.cols = new_cols;
        self.rows = new_rows;
        self.scroll_top = 0;
        self.scroll_bottom = new_rows.saturating_sub(1);
        self.cursor.row = self.cursor.row.min(new_rows.saturating_sub(1));
        self.cursor.col = self.cursor.col.min(new_cols.saturating_sub(1));
        self.pending_wrap = false;
    }

    /// Feeds raw PTY output bytes into the VT100/UTF-8 state machine.
    pub fn process_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.process_byte(byte);
        }
    }

    /// Produces a JSON snapshot of an absolute line slice `[start .. start + count)` from the
    /// combined scrollback and visible screen buffer.
    #[cfg(test)]
    pub fn snapshot(&self, start: usize, count: usize) -> serde_json::Value {
        let total = self.scrollback_len() + self.rows;
        let slice_start = start.min(total);
        let slice_end = start.saturating_add(count).min(total);
        let mut lines = Vec::with_capacity(slice_end - slice_start);

        for abs_idx in slice_start..slice_end {
            let Some(row) = self.line(abs_idx) else {
                continue;
            };
            // xterm semantics: `wrapped` is true when this line continues the previous line.
            let wrapped = abs_idx > 0 && self.line(abs_idx - 1).is_some_and(|prev| prev.wrapped);
            let mut text = String::with_capacity(self.cols);
            let mut cells = Vec::with_capacity(self.cols);

            for cell in &row.cells {
                let mut chars = String::new();
                cell.push_text(&mut chars);
                text.push_str(&chars);
                let (fg, bg) = resolve_cell_colors(cell.style);
                let bold = cell.style.flags.contains(CellFlags::BOLD);
                cells.push(SnapshotCell {
                    chars,
                    width: cell.width,
                    fg,
                    bg,
                    bold,
                });
            }

            while cells.len() < self.cols {
                cells.push(SnapshotCell {
                    chars: " ".to_string(),
                    width: 1,
                    fg: -1,
                    bg: -1,
                    bold: false,
                });
            }
            cells.truncate(self.cols);

            let trimmed_len = text.trim_end_matches(' ').len();
            text.truncate(trimmed_len);

            lines.push(SnapshotLine {
                text,
                wrapped,
                cells,
            });
        }

        let frame = SnapshotFrame {
            base: self.base(),
            cursor_x: self.cursor.col,
            cursor_y: self.cursor.row,
            application_cursor: self.modes.app_cursor_keys,
            bracketed_paste: self.modes.bracketed_paste,
            lines,
        };
        serde_json::to_value(frame).unwrap_or(serde_json::Value::Null)
    }

    fn push_reply(&mut self, reply: Vec<u8>) {
        if self.pending_replies.len() < MAX_PENDING_REPLIES {
            self.pending_replies.push(reply);
        }
    }

    #[cfg(any(test, feature = "desktop"))]
    fn finish_osc(&mut self) {
        let data = std::mem::take(&mut self.osc_buf);
        self.dispatch_osc(&data);
    }

    #[cfg(not(any(test, feature = "desktop")))]
    fn finish_osc(&mut self) {}

    #[cfg(any(test, feature = "desktop"))]
    fn abort_osc(&mut self) {
        self.osc_buf.clear();
    }

    #[cfg(not(any(test, feature = "desktop")))]
    fn abort_osc(&mut self) {}

    #[cfg(any(test, feature = "desktop"))]
    fn push_osc_byte(&mut self, byte: u8) {
        if self.osc_buf.len() < MAX_OSC_BYTES {
            self.osc_buf.push(byte);
        } else {
            // Discard overlong OSC payloads instead of parsing truncated paths/titles.
            self.osc_buf.clear();
            self.parser_state = ParserState::IgnoreString;
        }
    }

    #[cfg(not(any(test, feature = "desktop")))]
    fn push_osc_byte(&mut self, _byte: u8) {}

    fn process_byte(&mut self, byte: u8) {
        // Handle incomplete UTF-8 sequences in ground state first.
        if self.parser_state == ParserState::Ground && self.utf8_expected > 0 {
            if (byte & 0b1100_0000) == 0b1000_0000 {
                self.utf8_buf[self.utf8_len] = byte;
                self.utf8_len += 1;
                if self.utf8_len == self.utf8_expected {
                    let raw = self.utf8_buf;
                    let len = self.utf8_len;
                    self.utf8_len = 0;
                    self.utf8_expected = 0;
                    if let Ok(s) = std::str::from_utf8(&raw[..len]) {
                        for ch in s.chars() {
                            self.put_char(ch);
                        }
                    } else {
                        self.put_char('\u{FFFD}');
                    }
                }
                return;
            }
            // Invalid continuation: emit replacement and reprocess current byte.
            self.utf8_len = 0;
            self.utf8_expected = 0;
            self.put_char('\u{FFFD}');
        }

        match self.parser_state {
            ParserState::Ground => match byte {
                0x1b => self.parser_state = ParserState::Escape,
                0x00..=0x1f => self.execute_control(byte),
                0x20..=0x7e => self.put_char(byte as char),
                0x7f => {}
                0xc2..=0xdf => {
                    self.utf8_buf[0] = byte;
                    self.utf8_len = 1;
                    self.utf8_expected = 2;
                }
                0xe0..=0xef => {
                    self.utf8_buf[0] = byte;
                    self.utf8_len = 1;
                    self.utf8_expected = 3;
                }
                0xf0..=0xf4 => {
                    self.utf8_buf[0] = byte;
                    self.utf8_len = 1;
                    self.utf8_expected = 4;
                }
                _ => self.put_char('\u{FFFD}'),
            },
            ParserState::Escape => self.dispatch_escape_byte(byte),
            ParserState::EscapeIntermediate => match byte {
                0x30..=0x7e => self.parser_state = ParserState::Ground,
                0x20..=0x2f | 0x7f => {}
                0x18 | 0x1a => self.parser_state = ParserState::Ground,
                0x1b => self.parser_state = ParserState::Escape,
                0x00..=0x17 | 0x19 | 0x1c..=0x1f => self.execute_control(byte),
                _ => self.parser_state = ParserState::Ground,
            },
            ParserState::CsiEntry => match byte {
                0x40..=0x7e => {
                    let params = std::mem::take(&mut self.csi_params);
                    let intermediates = std::mem::take(&mut self.csi_intermediates);
                    self.parser_state = ParserState::Ground;
                    self.dispatch_csi(&params, &intermediates, byte);
                }
                0x30..=0x3f => {
                    if !self.csi_intermediates.is_empty()
                        || self.csi_params.len() >= MAX_CSI_PARAMS_BYTES
                    {
                        self.csi_params.clear();
                        self.csi_intermediates.clear();
                        self.parser_state = ParserState::CsiIgnore;
                    } else {
                        self.csi_params.push(byte);
                    }
                }
                0x20..=0x2f => {
                    if self.csi_intermediates.len() < MAX_CSI_INTERMEDIATES_BYTES {
                        self.csi_intermediates.push(byte);
                    } else {
                        self.csi_params.clear();
                        self.csi_intermediates.clear();
                        self.parser_state = ParserState::CsiIgnore;
                    }
                }
                0x18 | 0x1a => {
                    self.csi_params.clear();
                    self.csi_intermediates.clear();
                    self.parser_state = ParserState::Ground;
                }
                0x1b => {
                    self.csi_params.clear();
                    self.csi_intermediates.clear();
                    self.parser_state = ParserState::Escape;
                }
                0x00..=0x17 | 0x19 | 0x1c..=0x1f => {
                    // C0 controls can interleave inside CSI sequences.
                    self.execute_control(byte);
                }
                0x7f => {}
                _ => {
                    self.csi_params.clear();
                    self.csi_intermediates.clear();
                    self.parser_state = ParserState::CsiIgnore;
                }
            },
            ParserState::CsiIgnore => match byte {
                0x40..=0x7e | 0x18 | 0x1a => self.parser_state = ParserState::Ground,
                0x1b => self.parser_state = ParserState::Escape,
                0x00..=0x17 | 0x19 | 0x1c..=0x1f => self.execute_control(byte),
                _ => {}
            },
            ParserState::OscString => match byte {
                0x07 => {
                    self.parser_state = ParserState::Ground;
                    self.finish_osc();
                }
                0x18 | 0x1a => {
                    self.abort_osc();
                    self.parser_state = ParserState::Ground;
                }
                0x1b => self.parser_state = ParserState::OscEscape,
                _ => self.push_osc_byte(byte),
            },
            ParserState::OscEscape => {
                if byte == b'\\' {
                    self.parser_state = ParserState::Ground;
                    self.finish_osc();
                } else {
                    self.abort_osc();
                    self.dispatch_escape_byte(byte);
                }
            }
            ParserState::IgnoreString => match byte {
                0x07 | 0x18 | 0x1a => self.parser_state = ParserState::Ground,
                0x1b => self.parser_state = ParserState::IgnoreStringEscape,
                _ => {}
            },
            ParserState::IgnoreStringEscape => {
                if byte == b'\\' {
                    self.parser_state = ParserState::Ground;
                } else {
                    self.dispatch_escape_byte(byte);
                }
            }
        }
    }

    fn dispatch_escape_byte(&mut self, byte: u8) {
        match byte {
            b'[' => {
                self.csi_params.clear();
                self.csi_intermediates.clear();
                self.parser_state = ParserState::CsiEntry;
            }
            b']' => {
                self.abort_osc();
                self.parser_state = ParserState::OscString;
            }
            b'P' | b'_' | b'^' | b'X' => {
                // DCS (ESC P), APC (ESC _), PM (ESC ^), SOS (ESC X)
                self.parser_state = ParserState::IgnoreString;
            }
            0x20..=0x2f => {
                self.parser_state = ParserState::EscapeIntermediate;
            }
            b'7' => {
                self.save_cursor();
                self.parser_state = ParserState::Ground;
            }
            b'8' => {
                self.restore_cursor();
                self.parser_state = ParserState::Ground;
            }
            b'D' => {
                self.line_feed();
                self.parser_state = ParserState::Ground;
            }
            b'E' => {
                self.cursor.col = 0;
                self.pending_wrap = false;
                self.last_cell = None;
                self.line_feed();
                self.parser_state = ParserState::Ground;
            }
            b'M' => {
                self.reverse_index();
                self.parser_state = ParserState::Ground;
            }
            b'c' => {
                self.reset();
                self.parser_state = ParserState::Ground;
            }
            0x18 | 0x1a => self.parser_state = ParserState::Ground,
            0x1b => self.parser_state = ParserState::Escape,
            0x00..=0x17 | 0x19 | 0x1c..=0x1f => {
                self.execute_control(byte);
                self.parser_state = ParserState::Escape;
            }
            0x7f => self.parser_state = ParserState::Escape,
            _ => self.parser_state = ParserState::Ground,
        }
    }

    fn execute_control(&mut self, byte: u8) {
        match byte {
            0x08 => {
                // Backspace (BS)
                self.pending_wrap = false;
                self.last_cell = None;
                self.cursor.col = self.cursor.col.saturating_sub(1);
            }
            0x09 => {
                // Tab (HT) -- advance to next 8-column stop
                self.pending_wrap = false;
                self.last_cell = None;
                let next = ((self.cursor.col / 8) + 1) * 8;
                self.cursor.col = next.min(self.cols.saturating_sub(1));
            }
            0x0a..=0x0c => {
                // LF, VT, FF
                self.line_feed();
            }
            0x0d => {
                // Carriage return (CR)
                self.cursor.col = 0;
                self.pending_wrap = false;
                self.last_cell = None;
            }
            0x07 => {
                // BEL -- no-op
            }
            _ => {}
        }
    }

    fn try_extend_last_cell(&mut self, ch: char) -> ExtendOutcome {
        let Some(anchor) = self.last_cell else {
            return ExtendOutcome::NewCell;
        };
        let Some((is_ascii, prev_width, cell_style, candidate_result)) =
            self.grid.get(anchor.row).and_then(|row| {
                let cell = row.cells.get(anchor.col)?;
                if cell.width == 0 {
                    return None;
                }
                if ch.is_ascii() && cell.text.is_ascii() {
                    return Some((true, cell.width, cell.style, None));
                }
                let mut buf = [0u8; MAX_CELL_BYTES];
                let cand = cell.text.candidate_with(ch, &mut buf).map(|s| {
                    let joins = is_single_grapheme(s);
                    let new_width = if joins {
                        grapheme_width(s, cell.width)
                    } else {
                        cell.width
                    };
                    (joins, new_width)
                });
                Some((false, cell.width, cell.style, cand))
            })
        else {
            return ExtendOutcome::NewCell;
        };

        if is_ascii {
            return ExtendOutcome::NewCell;
        }

        let Some((joins, new_width)) = candidate_result else {
            // Cell hit MAX_CELL_BYTES: drop excess zero-width combining marks without inserting
            // spaces or delimiters, and let non-zero-width characters start a fresh cell so
            // visible text (and downstream secret redaction patterns) stay intact.
            return if scalar_width(ch) == 0 {
                ExtendOutcome::Handled
            } else {
                ExtendOutcome::NewCell
            };
        };

        if !joins {
            return ExtendOutcome::NewCell;
        }

        if new_width == prev_width {
            if let Some(cell) = self
                .grid
                .get_mut(anchor.row)
                .and_then(|row| row.cells.get_mut(anchor.col))
            {
                cell.text.push_char(ch);
            }
            return ExtendOutcome::Handled;
        }

        // Grapheme widened from width 1 to width 2 (e.g. VS16, skin tone on narrow base, keycap).
        if anchor.col + 1 < self.cols {
            self.clear_wide_overlap(anchor.row, anchor.col + 1);
            if let Some(row) = self.grid.get_mut(anchor.row) {
                row.cells[anchor.col].text.push_char(ch);
                row.cells[anchor.col].width = 2;
                row.cells[anchor.col + 1] = TerminalCell::continuation(cell_style);
            }
            if anchor.col + 2 >= self.cols {
                self.cursor.col = self.cols.saturating_sub(1);
                self.pending_wrap = true;
            } else {
                self.cursor.col = anchor.col + 2;
                self.pending_wrap = false;
            }
            return ExtendOutcome::Handled;
        }

        // Widening at the rightmost column (`anchor.col == cols - 1`).
        if !self.modes.auto_wrap {
            if let Some(cell) = self
                .grid
                .get_mut(anchor.row)
                .and_then(|row| row.cells.get_mut(anchor.col))
            {
                cell.text.push_char(ch);
            }
            return ExtendOutcome::Handled;
        }

        // Move the widened cluster to column 0 of the next row and leave wide-wrap padding in the
        // old rightmost cell so reflow and logical-line redaction remain continuous.
        let mut moved = if let Some(row) = self.grid.get_mut(anchor.row) {
            row.wrapped = true;
            std::mem::replace(
                &mut row.cells[anchor.col],
                TerminalCell::continuation(CellStyle::default()),
            )
        } else {
            return ExtendOutcome::Handled;
        };
        moved.text.push_char(ch);
        moved.width = 2;

        self.cursor.col = 0;
        self.pending_wrap = false;
        self.line_feed();

        let row_idx = self.cursor.row.min(self.rows.saturating_sub(1));
        self.clear_wide_overlap(row_idx, 0);
        if self.cols > 1 {
            self.clear_wide_overlap(row_idx, 1);
        }
        if let Some(row) = self.grid.get_mut(row_idx) {
            row.cells[0] = moved;
            if self.cols > 1 {
                row.cells[1] = TerminalCell::continuation(cell_style);
            }
        }
        self.last_cell = Some(TerminalCursor {
            row: row_idx,
            col: 0,
        });
        if self.cols <= 2 {
            self.cursor.col = self.cols.saturating_sub(1);
            self.pending_wrap = true;
        } else {
            self.cursor.col = 2;
            self.pending_wrap = false;
        }
        ExtendOutcome::Handled
    }

    fn put_char(&mut self, ch: char) {
        if matches!(self.try_extend_last_cell(ch), ExtendOutcome::Handled) {
            return;
        }
        let width = usize::from(scalar_width(ch));
        if width == 0 {
            return;
        }
        self.last_graphic_char = Some(ch);

        if self.pending_wrap {
            if self.modes.auto_wrap {
                if let Some(row) = self.grid.get_mut(self.cursor.row) {
                    row.wrapped = true;
                }
                self.cursor.col = 0;
                self.line_feed();
            } else {
                self.cursor.col = self.cols.saturating_sub(1);
            }
            self.pending_wrap = false;
        }

        if width == 2 && self.cursor.col + 1 >= self.cols {
            if self.modes.auto_wrap {
                if let Some(row) = self.grid.get_mut(self.cursor.row) {
                    row.wrapped = true;
                    if let Some(last) = row.cells.get_mut(self.cursor.col)
                        && last.is_blank_space()
                    {
                        *last = TerminalCell::continuation(last.style);
                    }
                }
                self.cursor.col = 0;
                self.line_feed();
            } else {
                return;
            }
        }

        let row_idx = self.cursor.row.min(self.rows.saturating_sub(1));
        let col_idx = self.cursor.col.min(self.cols.saturating_sub(1));
        self.clear_wide_overlap(row_idx, col_idx);
        if width == 2 && col_idx + 1 < self.cols {
            self.clear_wide_overlap(row_idx, col_idx + 1);
        }

        if let Some(row) = self.grid.get_mut(row_idx) {
            row.cells[col_idx] = TerminalCell::from_char(ch, width as u8, self.style);
            if width == 2 && col_idx + 1 < self.cols {
                row.cells[col_idx + 1] = TerminalCell::continuation(self.style);
            }
        }
        self.last_cell = Some(TerminalCursor {
            row: row_idx,
            col: col_idx,
        });

        if col_idx + width >= self.cols {
            self.cursor.col = self.cols.saturating_sub(1);
            self.pending_wrap = true;
        } else {
            self.cursor.col = col_idx + width;
        }
    }

    fn clear_wide_overlap(&mut self, row_idx: usize, col_idx: usize) {
        let Some(row) = self.grid.get_mut(row_idx) else {
            return;
        };
        let Some((cell_width, cell_style)) = row.cells.get(col_idx).map(|c| (c.width, c.style))
        else {
            return;
        };
        if cell_width == 0 && col_idx > 0 && row.cells[col_idx - 1].width == 2 {
            // Overwriting trailing continuation cell -> clear leading wide cell.
            let lead_style = row.cells[col_idx - 1].style;
            row.cells[col_idx - 1] = TerminalCell::blank(lead_style);
            row.cells[col_idx] = TerminalCell::blank(cell_style);
        } else if cell_width == 2 && col_idx + 1 < row.cells.len() {
            // Overwriting leading wide cell -> clear trailing continuation cell.
            let trail_style = row.cells[col_idx + 1].style;
            row.cells[col_idx + 1] = TerminalCell::blank(trail_style);
        }
    }

    fn line_feed(&mut self) {
        self.pending_wrap = false;
        self.last_cell = None;
        if self.cursor.row == self.scroll_bottom {
            self.scroll_up(1);
        } else if self.cursor.row + 1 < self.rows {
            self.cursor.row += 1;
        }
    }

    fn reverse_index(&mut self) {
        self.pending_wrap = false;
        self.last_cell = None;
        if self.cursor.row == self.scroll_top {
            self.scroll_down(1);
        } else if self.cursor.row > 0 {
            self.cursor.row -= 1;
        }
    }

    fn scroll_up(&mut self, count: usize) {
        self.last_cell = None;
        let count = count.max(1);
        let top = self.scroll_top.min(self.rows.saturating_sub(1));
        let bottom = self.scroll_bottom.min(self.rows.saturating_sub(1));
        if top > bottom {
            return;
        }
        let region_len = bottom - top + 1;
        let n = count.min(region_len);
        for _ in 0..n {
            let removed = self.grid.remove(top);
            if top == 0 && bottom + 1 == self.rows && !self.modes.alt_screen {
                self.push_scrollback(removed);
            }
            self.grid
                .insert(bottom, TerminalRow::blank(self.cols, self.style));
        }
    }

    fn scroll_down(&mut self, count: usize) {
        self.last_cell = None;
        let count = count.max(1);
        let top = self.scroll_top.min(self.rows.saturating_sub(1));
        let bottom = self.scroll_bottom.min(self.rows.saturating_sub(1));
        if top > bottom {
            return;
        }
        if top > 0
            && let Some(prev) = self.grid.get_mut(top - 1)
        {
            prev.wrapped = false;
        }
        let region_len = bottom - top + 1;
        let n = count.min(region_len);
        for _ in 0..n {
            self.grid.remove(bottom);
            self.grid
                .insert(top, TerminalRow::blank(self.cols, self.style));
        }
    }

    fn push_scrollback(&mut self, row: TerminalRow) {
        if self.max_scrollback == 0 {
            return;
        }
        if self.scrollback.len() >= self.max_scrollback {
            self.scrollback.pop_front();
        }
        self.scrollback.push_back(row);
    }

    fn save_cursor(&mut self) {
        self.saved_cursor = Some(SavedCursor {
            cursor: self.cursor,
            style: self.style,
            pending_wrap: self.pending_wrap,
        });
    }

    fn restore_cursor(&mut self) {
        if let Some(saved) = self.saved_cursor.clone() {
            self.cursor = TerminalCursor {
                row: saved.cursor.row.min(self.rows.saturating_sub(1)),
                col: saved.cursor.col.min(self.cols.saturating_sub(1)),
            };
            self.style = saved.style;
            self.pending_wrap = saved.pending_wrap;
            self.last_cell = None;
        }
    }

    fn enter_alt_screen(&mut self) {
        if self.modes.alt_screen {
            return;
        }
        self.saved_primary = Some(SavedPrimaryScreen {
            rows: self.grid.clone(),
            cursor: self.cursor,
            style: self.style,
            scroll_top: self.scroll_top,
            scroll_bottom: self.scroll_bottom,
            pending_wrap: self.pending_wrap,
        });
        for row in &mut self.grid {
            row.clear(CellStyle::default());
        }
        self.cursor = TerminalCursor::default();
        self.scroll_top = 0;
        self.scroll_bottom = self.rows.saturating_sub(1);
        self.pending_wrap = false;
        self.last_cell = None;
        self.modes.alt_screen = true;
    }

    fn leave_alt_screen(&mut self) {
        if !self.modes.alt_screen {
            return;
        }
        self.modes.alt_screen = false;
        self.last_cell = None;
        if let Some(saved) = self.saved_primary.take() {
            let target = self.size();
            self.grid = saved.rows;
            self.cols = self
                .grid
                .first()
                .map_or(usize::from(target.cols), |r| r.cells.len());
            self.rows = self.grid.len();
            self.cursor = saved.cursor;
            self.style = saved.style;
            self.scroll_top = saved.scroll_top;
            self.scroll_bottom = saved.scroll_bottom;
            self.pending_wrap = saved.pending_wrap;
            self.resize(target);
        }
    }

    fn reset(&mut self) {
        self.leave_alt_screen();
        for row in &mut self.grid {
            row.clear(CellStyle::default());
        }
        self.cursor = TerminalCursor::default();
        self.style = CellStyle::default();
        self.modes = TerminalModes::default();
        self.scroll_top = 0;
        self.scroll_bottom = self.rows.saturating_sub(1);
        self.pending_wrap = false;
        self.saved_cursor = None;
        self.last_graphic_char = None;
        self.last_cell = None;
    }

    fn soft_reset(&mut self) {
        let alt_screen = self.modes.alt_screen;
        self.modes = TerminalModes {
            alt_screen,
            ..TerminalModes::default()
        };
        self.style = CellStyle::default();
        self.scroll_top = 0;
        self.scroll_bottom = self.rows.saturating_sub(1);
        self.pending_wrap = false;
        self.saved_cursor = None;
        self.last_graphic_char = None;
        self.last_cell = None;
    }

    fn dispatch_csi(&mut self, raw_params: &[u8], intermediates: &[u8], final_byte: u8) {
        let s = String::from_utf8_lossy(raw_params);
        let (private_prefix, body) = if let Some(rest) = s.strip_prefix('?') {
            (Some('?'), rest)
        } else if let Some(rest) = s.strip_prefix('>') {
            (Some('>'), rest)
        } else if let Some(rest) = s.strip_prefix('<') {
            (Some('<'), rest)
        } else if let Some(rest) = s.strip_prefix('=') {
            (Some('='), rest)
        } else {
            (None, s.as_ref())
        };

        // Malformed parameter bytes containing non-digit/delimiter chars after prefix are ignored.
        if body
            .bytes()
            .any(|b| !b.is_ascii_digit() && b != b';' && b != b':')
        {
            return;
        }

        if !intermediates.is_empty() {
            if private_prefix.is_none()
                && intermediates == b"!"
                && final_byte == b'p'
                && body.is_empty()
            {
                // DECSTR: Soft Terminal Reset (`CSI ! p`)
                self.soft_reset();
            }
            return;
        }

        if private_prefix == Some('?') {
            let params = parse_csi_params(body);
            match final_byte {
                b'h' => {
                    for p in params {
                        match p {
                            1 => self.modes.app_cursor_keys = true,
                            7 => self.modes.auto_wrap = true,
                            47 | 1047 | 1049 => self.enter_alt_screen(),
                            1048 => self.save_cursor(),
                            2004 => self.modes.bracketed_paste = true,
                            _ => {}
                        }
                    }
                }
                b'l' => {
                    for p in params {
                        match p {
                            1 => self.modes.app_cursor_keys = false,
                            7 => self.modes.auto_wrap = false,
                            47 | 1047 | 1049 => self.leave_alt_screen(),
                            1048 => self.restore_cursor(),
                            2004 => self.modes.bracketed_paste = false,
                            _ => {}
                        }
                    }
                }
                b'n' => {
                    // DECXCPR: Extended Cursor Position Report (`CSI ? 6 n`)
                    if params.first().copied() == Some(6) {
                        let reply =
                            format!("\x1b[?{};{}R", self.cursor.row + 1, self.cursor.col + 1);
                        self.push_reply(reply.into_bytes());
                    }
                }
                _ => {}
            }
            return;
        }

        if private_prefix.is_some() {
            return;
        }

        if final_byte == b'm' {
            self.apply_sgr(body);
            return;
        }

        let params = parse_csi_params(body);
        let p0 = params.first().copied().unwrap_or(0);
        let p1 = params.get(1).copied().unwrap_or(0);
        let n = p0.max(1);

        match final_byte {
            b'A' => {
                // CUU: Cursor Up
                self.pending_wrap = false;
                self.last_cell = None;
                self.cursor.row = self.cursor.row.saturating_sub(n);
            }
            b'B' => {
                // CUD: Cursor Down
                self.pending_wrap = false;
                self.last_cell = None;
                self.cursor.row = self
                    .cursor
                    .row
                    .saturating_add(n)
                    .min(self.rows.saturating_sub(1));
            }
            b'C' => {
                // CUF: Cursor Forward
                self.pending_wrap = false;
                self.last_cell = None;
                self.cursor.col = self
                    .cursor
                    .col
                    .saturating_add(n)
                    .min(self.cols.saturating_sub(1));
            }
            b'D' => {
                // CUB: Cursor Backward
                self.pending_wrap = false;
                self.last_cell = None;
                self.cursor.col = self.cursor.col.saturating_sub(n);
            }
            b'E' => {
                // CNL: Cursor Next Line
                self.pending_wrap = false;
                self.last_cell = None;
                self.cursor.row = self
                    .cursor
                    .row
                    .saturating_add(n)
                    .min(self.rows.saturating_sub(1));
                self.cursor.col = 0;
            }
            b'F' => {
                // CPL: Cursor Preceding Line
                self.pending_wrap = false;
                self.last_cell = None;
                self.cursor.row = self.cursor.row.saturating_sub(n);
                self.cursor.col = 0;
            }
            b'G' | b'`' => {
                // CHA: Cursor Horizontal Absolute (1-based)
                self.pending_wrap = false;
                self.last_cell = None;
                self.cursor.col = p0.saturating_sub(1).min(self.cols.saturating_sub(1));
            }
            b'd' => {
                // VPA: Vertical Line Position Absolute (1-based)
                self.pending_wrap = false;
                self.last_cell = None;
                self.cursor.row = p0.saturating_sub(1).min(self.rows.saturating_sub(1));
            }
            b'H' | b'f' => {
                // CUP / HVP: Cursor Position (1-based row;col)
                self.pending_wrap = false;
                self.last_cell = None;
                let r = p0.saturating_sub(1).min(self.rows.saturating_sub(1));
                let c = p1.saturating_sub(1).min(self.cols.saturating_sub(1));
                self.cursor.row = r;
                self.cursor.col = c;
            }
            b'J' => {
                // ED: Erase in Display
                self.pending_wrap = false;
                self.last_cell = None;
                let style = self.style;
                match p0 {
                    0 => {
                        let r = self.cursor.row;
                        let c = self.cursor.col.min(self.cols);
                        self.clear_wide_overlap(r, c);
                        if let Some(row) = self.grid.get_mut(r) {
                            for cell in &mut row.cells[c..] {
                                *cell = TerminalCell::blank(style);
                            }
                            row.wrapped = false;
                        }
                        for row in &mut self.grid[r.saturating_add(1).min(self.rows)..] {
                            row.clear(style);
                        }
                    }
                    1 => {
                        let r = self.cursor.row;
                        let c = self.cursor.col.saturating_add(1).min(self.cols);
                        if c < self.cols {
                            self.clear_wide_overlap(r, c.saturating_sub(1));
                        }
                        for row in &mut self.grid[..r.min(self.rows)] {
                            row.clear(style);
                        }
                        if let Some(row) = self.grid.get_mut(r) {
                            for cell in &mut row.cells[..c] {
                                *cell = TerminalCell::blank(style);
                            }
                        }
                    }
                    2 => {
                        for row in &mut self.grid {
                            row.clear(style);
                        }
                    }
                    3 if !self.modes.alt_screen => self.scrollback.clear(),
                    _ => {}
                }
            }
            b'K' => {
                // EL: Erase in Line
                self.pending_wrap = false;
                self.last_cell = None;
                let style = self.style;
                let r = self.cursor.row;
                match p0 {
                    0 => {
                        let c = self.cursor.col.min(self.cols);
                        self.clear_wide_overlap(r, c);
                        if let Some(row) = self.grid.get_mut(r) {
                            for cell in &mut row.cells[c..] {
                                *cell = TerminalCell::blank(style);
                            }
                            row.wrapped = false;
                        }
                    }
                    1 => {
                        let c = self.cursor.col.saturating_add(1).min(self.cols);
                        if c < self.cols {
                            self.clear_wide_overlap(r, c.saturating_sub(1));
                        }
                        if let Some(row) = self.grid.get_mut(r) {
                            for cell in &mut row.cells[..c] {
                                *cell = TerminalCell::blank(style);
                            }
                        }
                    }
                    2 => {
                        if let Some(row) = self.grid.get_mut(r) {
                            row.clear(style);
                        }
                    }
                    _ => {}
                }
            }
            b'X' => {
                // ECH: Erase Characters
                self.pending_wrap = false;
                self.last_cell = None;
                let style = self.style;
                let r = self.cursor.row;
                let start = self.cursor.col.min(self.cols);
                let end = start.saturating_add(n).min(self.cols);
                self.clear_wide_overlap(r, start);
                if end > start {
                    self.clear_wide_overlap(r, end - 1);
                }
                if let Some(row) = self.grid.get_mut(r) {
                    for cell in &mut row.cells[start..end] {
                        *cell = TerminalCell::blank(style);
                    }
                }
            }
            b'@' => {
                // ICH: Insert Blank Characters
                self.pending_wrap = false;
                self.last_cell = None;
                let style = self.style;
                let r = self.cursor.row;
                let col = self.cursor.col.min(self.cols);
                let count = n.min(self.cols.saturating_sub(col));
                if count == 0 {
                    return;
                }
                self.clear_wide_overlap(r, col);
                if let Some(row) = self.grid.get_mut(r) {
                    row.cells[col..].rotate_right(count);
                    for cell in &mut row.cells[col..col + count] {
                        *cell = TerminalCell::blank(style);
                    }
                    if let Some(last) = row.cells.last_mut()
                        && last.width == 2
                    {
                        *last = TerminalCell::blank(last.style);
                    }
                }
            }
            b'P' => {
                // DCH: Delete Characters
                self.pending_wrap = false;
                self.last_cell = None;
                let style = self.style;
                let r = self.cursor.row;
                let col = self.cursor.col.min(self.cols);
                let count = n.min(self.cols.saturating_sub(col));
                if count == 0 {
                    return;
                }
                self.clear_wide_overlap(r, col);
                self.clear_wide_overlap(r, col + count - 1);
                if let Some(row) = self.grid.get_mut(r) {
                    row.cells[col..].rotate_left(count);
                    let tail = self.cols - count;
                    for cell in &mut row.cells[tail..] {
                        *cell = TerminalCell::blank(style);
                    }
                }
            }
            b'L' => {
                // IL: Insert Lines within scroll region
                self.pending_wrap = false;
                self.last_cell = None;
                if self.cursor.row >= self.scroll_top && self.cursor.row <= self.scroll_bottom {
                    if self.cursor.row > 0
                        && let Some(prev) = self.grid.get_mut(self.cursor.row - 1)
                    {
                        prev.wrapped = false;
                    }
                    let count = n.min(
                        self.scroll_bottom
                            .saturating_sub(self.cursor.row)
                            .saturating_add(1),
                    );
                    for _ in 0..count {
                        self.grid.remove(self.scroll_bottom);
                        self.grid
                            .insert(self.cursor.row, TerminalRow::blank(self.cols, self.style));
                    }
                }
            }
            b'M' => {
                // DL: Delete Lines within scroll region
                self.pending_wrap = false;
                self.last_cell = None;
                if self.cursor.row >= self.scroll_top && self.cursor.row <= self.scroll_bottom {
                    if self.cursor.row > 0
                        && let Some(prev) = self.grid.get_mut(self.cursor.row - 1)
                    {
                        prev.wrapped = false;
                    }
                    let count = n.min(
                        self.scroll_bottom
                            .saturating_sub(self.cursor.row)
                            .saturating_add(1),
                    );
                    for _ in 0..count {
                        self.grid.remove(self.cursor.row);
                        self.grid.insert(
                            self.scroll_bottom,
                            TerminalRow::blank(self.cols, self.style),
                        );
                    }
                }
            }
            b'S' => self.scroll_up(n),
            b'T' => self.scroll_down(n),
            b'r' => {
                // DECSTBM: Set Top and Bottom Margins (1-based)
                let top = if p0 == 0 { 0 } else { p0.saturating_sub(1) };
                let bottom = if p1 == 0 {
                    self.rows.saturating_sub(1)
                } else {
                    p1.saturating_sub(1).min(self.rows.saturating_sub(1))
                };
                if top < bottom {
                    self.scroll_top = top;
                    self.scroll_bottom = bottom;
                } else {
                    self.scroll_top = 0;
                    self.scroll_bottom = self.rows.saturating_sub(1);
                }
                self.cursor = TerminalCursor::default();
                self.pending_wrap = false;
                self.last_cell = None;
            }
            b's' => self.save_cursor(),
            b'u' => self.restore_cursor(),
            b'I' => {
                // CHT: Cursor Forward Tabulation (`n` 8-column tab stops)
                self.pending_wrap = false;
                self.last_cell = None;
                let next = (self.cursor.col / 8).saturating_add(n).saturating_mul(8);
                self.cursor.col = next.min(self.cols.saturating_sub(1));
            }
            b'Z' => {
                // CBT: Cursor Backward Tabulation (`n` 8-column tab stops)
                self.pending_wrap = false;
                self.last_cell = None;
                if self.cursor.col > 0 {
                    let stop_idx = ((self.cursor.col - 1) / 8).saturating_sub(n - 1);
                    self.cursor.col = stop_idx.saturating_mul(8);
                }
            }
            b'b' => {
                // REP: Repeat last printed graphic character `n` times (clamped against DoS)
                self.last_cell = None;
                if let Some(ch) = self.last_graphic_char {
                    let max_repeat = self.cols.saturating_mul(self.rows).min(MAX_REP_COUNT);
                    let count = n.min(max_repeat);
                    for _ in 0..count {
                        self.last_cell = None;
                        self.put_char(ch);
                    }
                }
            }
            b'n' => {
                // DSR: Device Status Report
                if p0 == 6 {
                    let reply = format!("\x1b[{};{}R", self.cursor.row + 1, self.cursor.col + 1);
                    self.push_reply(reply.into_bytes());
                } else if p0 == 5 {
                    self.push_reply(b"\x1b[0n".to_vec());
                }
            }
            _ => {}
        }
    }

    fn apply_sgr(&mut self, body: &str) {
        if body.is_empty() {
            self.style = CellStyle::default();
            return;
        }
        let parts: Vec<&str> = body.split(';').collect();
        let mut i = 0;
        while i < parts.len() {
            let part = parts[i];
            if part.contains(':') {
                self.apply_sgr_colon_param(part);
                i += 1;
                continue;
            }
            let code = parse_csi_u16(part);
            match code {
                0 => self.style = CellStyle::default(),
                1 => self.style.flags.insert(CellFlags::BOLD),
                2 => self.style.flags.insert(CellFlags::DIM),
                3 => self.style.flags.insert(CellFlags::ITALIC),
                4 => self.style.flags.insert(CellFlags::UNDERLINE),
                7 => self.style.flags.insert(CellFlags::INVERSE),
                8 => self.style.flags.insert(CellFlags::HIDDEN),
                9 => self.style.flags.insert(CellFlags::STRIKETHROUGH),
                22 => {
                    self.style.flags.remove(CellFlags::BOLD);
                    self.style.flags.remove(CellFlags::DIM);
                }
                23 => self.style.flags.remove(CellFlags::ITALIC),
                24 => self.style.flags.remove(CellFlags::UNDERLINE),
                27 => self.style.flags.remove(CellFlags::INVERSE),
                28 => self.style.flags.remove(CellFlags::HIDDEN),
                29 => self.style.flags.remove(CellFlags::STRIKETHROUGH),
                30..=37 => self.style.fg = TerminalColor::Indexed((code - 30) as u8),
                39 => self.style.fg = TerminalColor::Default,
                40..=47 => self.style.bg = TerminalColor::Indexed((code - 40) as u8),
                49 => self.style.bg = TerminalColor::Default,
                90..=97 => self.style.fg = TerminalColor::Indexed((code - 90 + 8) as u8),
                100..=107 => self.style.bg = TerminalColor::Indexed((code - 100 + 8) as u8),
                38 | 48 => {
                    let is_fg = code == 38;
                    if let Some(mode_part) = parts.get(i + 1) {
                        let mode = parse_csi_u16(mode_part);
                        if mode == 5
                            && let Some(idx_part) = parts.get(i + 2)
                        {
                            let idx = parse_csi_u16(idx_part).min(255) as u8;
                            let color = TerminalColor::Indexed(idx);
                            if is_fg {
                                self.style.fg = color;
                            } else {
                                self.style.bg = color;
                            }
                            i += 2;
                        } else if mode == 2 && i + 4 < parts.len() {
                            let r = parse_csi_u16(parts[i + 2]).min(255) as u8;
                            let g = parse_csi_u16(parts[i + 3]).min(255) as u8;
                            let b = parse_csi_u16(parts[i + 4]).min(255) as u8;
                            let color = TerminalColor::Rgb(r, g, b);
                            if is_fg {
                                self.style.fg = color;
                            } else {
                                self.style.bg = color;
                            }
                            i += 4;
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn apply_sgr_colon_param(&mut self, part: &str) {
        let sub: Vec<&str> = part.split(':').collect();
        let code = sub.first().copied().map_or(0, parse_csi_u16);
        match code {
            4 => {
                let style_id = sub
                    .get(1)
                    .copied()
                    .filter(|s| !s.is_empty())
                    .map_or(1, parse_csi_u16);
                if style_id == 0 {
                    self.style.flags.remove(CellFlags::UNDERLINE);
                } else {
                    self.style.flags.insert(CellFlags::UNDERLINE);
                }
            }
            38 | 48 => {
                let is_fg = code == 38;
                let mode = sub.get(1).copied().map_or(0, parse_csi_u16);
                if mode == 5
                    && let Some(idx_str) = sub.get(2)
                {
                    let idx = parse_csi_u16(idx_str).min(255) as u8;
                    let color = TerminalColor::Indexed(idx);
                    if is_fg {
                        self.style.fg = color;
                    } else {
                        self.style.bg = color;
                    }
                } else if mode == 2 && sub.len() >= 5 {
                    // ITU T.416 supports both `38:2:r:g:b` (5 parts) and `38:2:cs:r:g:b` (6+ parts).
                    let (r_idx, g_idx, b_idx) = if sub.len() >= 6 { (3, 4, 5) } else { (2, 3, 4) };
                    let r = parse_csi_u16(sub[r_idx]).min(255) as u8;
                    let g = parse_csi_u16(sub[g_idx]).min(255) as u8;
                    let b = parse_csi_u16(sub[b_idx]).min(255) as u8;
                    let color = TerminalColor::Rgb(r, g, b);
                    if is_fg {
                        self.style.fg = color;
                    } else {
                        self.style.bg = color;
                    }
                }
            }
            _ => {}
        }
    }

    #[cfg(any(test, feature = "desktop"))]
    fn dispatch_osc(&mut self, data: &[u8]) {
        let text = String::from_utf8_lossy(data);
        let Some((code, payload)) = text.split_once(';') else {
            return;
        };
        match code {
            "0" | "2" => {
                let trimmed = payload.trim();
                if !trimmed.is_empty() {
                    self.title = Some(trimmed.to_string());
                }
            }
            #[cfg(test)]
            "7" => {
                if let Some(cwd) = parse_osc7_cwd(payload) {
                    self.cwd = Some(cwd);
                }
            }
            #[cfg(test)]
            "9" => {
                if let Some(raw_cwd) = payload.strip_prefix("9;")
                    && let Some(cwd) = parse_osc9_cwd(raw_cwd)
                {
                    self.cwd = Some(cwd);
                }
            }
            _ => {}
        }
    }
}

/// Parses an ASCII unsigned CSI parameter, saturating at `u16::MAX` to avoid overflows and wrap-to-0.
fn parse_csi_u16(part: &str) -> u16 {
    let mut value: u16 = 0;
    for b in part.bytes() {
        if !b.is_ascii_digit() {
            return 0;
        }
        value = value.saturating_mul(10).saturating_add(u16::from(b - b'0'));
    }
    value
}

fn parse_csi_params(text: &str) -> Vec<usize> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split(';')
        .map(|part| usize::from(parse_csi_u16(part)))
        .collect()
}

/// Converts a `TerminalColor` into an xterm 0xRRGGBB integer, or `-1` for the default color.
#[cfg(test)]
fn xterm_color_rgb(color: TerminalColor) -> i32 {
    match color {
        TerminalColor::Default => -1,
        TerminalColor::Rgb(r, g, b) => (i32::from(r) << 16) | (i32::from(g) << 8) | i32::from(b),
        TerminalColor::Indexed(idx) => {
            if idx < 16 {
                XTERM_ANSI_16[usize::from(idx)]
            } else if idx >= 232 {
                let v = i32::from(8 + (idx - 232) * 10);
                (v << 16) | (v << 8) | v
            } else {
                let n = idx - 16;
                let r = xterm_cube_channel(n / 36);
                let g = xterm_cube_channel((n / 6) % 6);
                let b = xterm_cube_channel(n % 6);
                (r << 16) | (g << 8) | b
            }
        }
    }
}

#[cfg(test)]
const fn xterm_cube_channel(step: u8) -> i32 {
    if step == 0 {
        0
    } else {
        55 + 40 * (step as i32)
    }
}

#[cfg(test)]
fn resolve_cell_colors(style: CellStyle) -> (i32, i32) {
    let mut fg = xterm_color_rgb(style.fg);
    let mut bg = xterm_color_rgb(style.bg);
    if style.flags.contains(CellFlags::INVERSE) {
        let next_fg = if bg < 0 { XTERM_ANSI_16[0] } else { bg };
        let next_bg = if fg < 0 { XTERM_ANSI_16[7] } else { fg };
        fg = next_fg;
        bg = next_bg;
    }
    (fg, bg)
}

#[cfg(test)]
fn has_windows_drive(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'/' || bytes[2] == b'\\')
}

#[cfg(test)]
fn percent_decode_osc_path(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
fn normalize_osc_cwd_path(decoded: &str) -> Option<String> {
    let trimmed = decoded.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = trimmed
        .strip_prefix('/')
        .filter(|rest| has_windows_drive(rest))
        .unwrap_or(trimmed);
    if has_windows_drive(candidate) {
        Some(candidate.replace('/', "\\"))
    } else {
        Some(candidate.to_string())
    }
}

#[cfg(test)]
fn parse_osc7_cwd(payload: &str) -> Option<String> {
    let trimmed = payload.trim();
    let prefix = trimmed.as_bytes().get(..7)?;
    if !prefix.eq_ignore_ascii_case(b"file://") {
        return None;
    }
    // `prefix` matched 7 ASCII bytes, so byte offset 7 is a valid UTF-8 char boundary.
    let rest = trimmed.get(7..)?;
    let raw_path = if rest.starts_with('/') || has_windows_drive(rest) {
        std::borrow::Cow::Borrowed(rest)
    } else {
        let (_, after_host) = rest.split_once('/')?;
        std::borrow::Cow::Owned(format!("/{after_host}"))
    };
    let decoded = percent_decode_osc_path(&raw_path);
    normalize_osc_cwd_path(&decoded)
}

#[cfg(test)]
fn parse_osc9_cwd(raw_cwd: &str) -> Option<String> {
    let trimmed = raw_cwd.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed);
    normalize_osc_cwd_path(unquoted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot_lines(snap: &serde_json::Value) -> &[serde_json::Value] {
        match snap["lines"].as_array() {
            Some(lines) => lines,
            None => panic!("expected snapshot lines array"),
        }
    }

    fn line_cells(line: &serde_json::Value) -> &[serde_json::Value] {
        match line["cells"].as_array() {
            Some(cells) => cells,
            None => panic!("expected line cells array"),
        }
    }

    fn row_text(screen: &TerminalScreen, abs_line: usize) -> String {
        let Some(row) = screen.line(abs_line) else {
            panic!("missing line {abs_line}");
        };
        let mut out = String::new();
        for cell in &row.cells {
            cell.push_text(&mut out);
        }
        out.trim_end_matches(' ').to_string()
    }

    fn cell_text(screen: &TerminalScreen, abs_line: usize, col: usize) -> String {
        let Some(cell) = screen.line(abs_line).and_then(|r| r.cells.get(col)) else {
            panic!("missing cell ({abs_line}, {col})");
        };
        let mut out = String::new();
        cell.push_text(&mut out);
        out
    }

    #[test]
    fn size_clamping_respects_kettu_bounds_and_minimum_grid() {
        assert_eq!(TerminalSize::new(0, 0), TerminalSize { cols: 2, rows: 1 });
        assert_eq!(
            TerminalSize::new(500, 300),
            TerminalSize {
                cols: 400,
                rows: 160
            }
        );

        let mut screen = TerminalScreen::new(TerminalSize::new(2, 1), 10);
        screen.process_bytes("你好a".as_bytes());
        assert_eq!(screen.base(), 2);
        let snap = screen.snapshot(0, 10);
        let lines = snapshot_lines(&snap);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["text"], "你");
        assert_eq!(lines[0]["wrapped"], false);
        assert_eq!(lines[1]["text"], "好");
        assert_eq!(lines[1]["wrapped"], true);
        assert_eq!(lines[2]["text"], "a");
        assert_eq!(lines[2]["wrapped"], true);
        for line in lines {
            assert_eq!(line_cells(line).len(), 2);
        }
    }

    #[test]
    fn utf8_and_control_sequences_survive_byte_chunking() {
        let mut screen = TerminalScreen::new(TerminalSize::new(40, 6), 50);
        let payload = concat!(
            "\x1b]0;Kettu Shell\x07",
            "\x1b]7;file://localhost/tmp/work%20dir\x1b\\",
            "\x1b[1;32m你好\x1b[0m ",
            "\x1b[38;2;12;34;56mRGB\x1b[0m ",
            "\x1b[38:2::255:128:0;48;5;232mITU\x1b[0m\r\n",
            "\x1b[7mINV\x1b[0m\x1b[8mSEC\x1b[0m"
        );
        for b in payload.as_bytes() {
            screen.process_bytes(&[*b]);
        }

        assert_eq!(screen.title(), Some("Kettu Shell"));
        assert_eq!(screen.cwd(), Some("/tmp/work dir"));

        let snap = screen.snapshot(0, 2);
        let lines = snapshot_lines(&snap);
        assert_eq!(lines[0]["text"], "你好 RGB ITU");
        let row0_cells = line_cells(&lines[0]);
        assert_eq!(row0_cells.len(), 40);
        assert_eq!(row0_cells[0]["chars"], "你");
        assert_eq!(row0_cells[0]["width"], 2);
        assert_eq!(row0_cells[0]["fg"], 0x00_cd_00);
        assert_eq!(row0_cells[0]["bg"], -1);
        assert_eq!(row0_cells[0]["bold"], true);
        assert_eq!(row0_cells[1]["chars"], "");
        assert_eq!(row0_cells[1]["width"], 0);

        // CJK wide chars + space use cols 0..5, so "RGB" starts at col 5.
        assert_eq!(row0_cells[5]["chars"], "R");
        assert_eq!(row0_cells[5]["fg"], 0x0c_22_38);
        assert_eq!(row0_cells[5]["bold"], false);

        // "RGB " uses cols 5..9, so "ITU" starts at col 9.
        assert_eq!(row0_cells[9]["chars"], "I");
        assert_eq!(row0_cells[9]["fg"], 0xff_80_00);
        assert_eq!(row0_cells[9]["bg"], 0x08_08_08);

        // Verify 6x6x6 xterm color cube mapping (index 67 -> RGB(95, 135, 175)).
        assert_eq!(xterm_color_rgb(TerminalColor::Indexed(67)), 0x5f_87_af);

        // Row 1: inverse swaps default fg/bg; hidden renders as spaces (trimmed on right).
        assert_eq!(lines[1]["text"], "INV");
        let row1_cells = line_cells(&lines[1]);
        assert_eq!(row1_cells[0]["fg"], 0x00_00_00);
        assert_eq!(row1_cells[0]["bg"], 0xe5_e5_e5);
        assert_eq!(row1_cells[3]["chars"], " ");
    }

    #[test]
    fn snapshot_slices_scrollback_wrapped_and_wide_wrap_padding() {
        let mut screen = TerminalScreen::new(TerminalSize::new(5, 2), 20);
        screen.process_bytes("ABCD你好\r\nend  ".as_bytes());
        // Row 0 (scrollback): "ABCD" + wide-wrap padding at col 4
        // Row 1 (grid 0): two CJK wide chars (wrapped from row 0)
        // Row 2 (grid 1): "end" (not wrapped, trailing spaces right-trimmed)
        assert_eq!(screen.base(), 1);

        let full = screen.snapshot(0, 10);
        assert_eq!(full["base"], 1);
        assert_eq!(full["cursorX"], 4);
        assert_eq!(full["cursorY"], 1);
        let lines = snapshot_lines(&full);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["text"], "ABCD");
        assert_eq!(lines[0]["wrapped"], false);
        assert_eq!(lines[0]["cells"][4]["width"], 0);
        assert_eq!(lines[0]["cells"][4]["chars"], "");
        assert_eq!(lines[1]["text"], "你好");
        assert_eq!(lines[1]["wrapped"], true);
        assert_eq!(lines[2]["text"], "end");
        assert_eq!(lines[2]["wrapped"], false);

        // Partial slice starting at a wrapped line still reports wrapped=true.
        let partial = screen.snapshot(1, 1);
        let p_lines = snapshot_lines(&partial);
        assert_eq!(p_lines.len(), 1);
        assert_eq!(p_lines[0]["text"], "你好");
        assert_eq!(p_lines[0]["wrapped"], true);

        // Out-of-bounds slice returns empty array without panicking.
        let empty = screen.snapshot(99, 5);
        assert!(snapshot_lines(&empty).is_empty());
    }

    #[test]
    fn modes_alt_screen_dsr_and_resize_reflow() {
        let mut screen = TerminalScreen::new(TerminalSize::new(10, 3), 20);
        screen.process_bytes(b"\x1b[?1h\x1b[?2004hhello\x1b[6n\x1b[?6n\x1b[5n");

        let snap = screen.snapshot(0, 3);
        assert_eq!(snap["applicationCursor"], true);
        assert_eq!(snap["bracketedPaste"], true);
        assert_eq!(snap["cursorX"], 5);
        assert_eq!(snap["cursorY"], 0);

        let replies = screen.take_pending_replies();
        assert_eq!(
            replies,
            vec![
                b"\x1b[1;6R".to_vec(),
                b"\x1b[?1;6R".to_vec(),
                b"\x1b[0n".to_vec()
            ]
        );
        assert!(screen.take_pending_replies().is_empty());

        // Alternate screen hides scrollback and restores primary after resize.
        screen.process_bytes(b"\r\nl1\r\nl2\r\nl3");
        assert_eq!(screen.base(), 1);
        screen.process_bytes(b"\x1b[?1049hALT");
        assert_eq!(screen.base(), 0);
        assert_eq!(screen.snapshot(0, 3)["lines"][0]["text"], "ALT");
        screen.resize(TerminalSize::new(4, 2));
        screen.process_bytes(b"\x1b[?1049l");
        assert!(screen.base() >= 1);

        // Narrow reflow to minimum size and widen back safely.
        screen.resize(TerminalSize::new(2, 1));
        assert_eq!(screen.cols(), 2);
        assert_eq!(screen.rows(), 1);
        screen.resize(TerminalSize::new(12, 4));
        assert_eq!(screen.cols(), 12);
        assert_eq!(screen.rows(), 4);
    }

    #[test]
    fn graphemes_combining_vs16_skin_tone_flags_zwj_and_chunking() {
        let payload = concat!(
            "e\u{0301}",                                                    // col 0 (w1)
            "你\u{0301}",                                                   // col 1..3 (w2)
            "\u{26A0}\u{FE0F}",                                             // col 3..5 (w2, VS16)
            "\u{26A0}\u{FE0E}",                                             // col 5 (w1, VS15)
            "\u{1F44D}\u{1F3FD}",                   // col 6..8 (w2, skin tone)
            "\u{261D}\u{1F3FD}",                    // col 8..10 (w2, narrow+tone)
            "\u{1F1E8}\u{1F1F3}\u{1F1FA}\u{1F1F8}", // col 10..14 (two flags)
            "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}", // col 14..16 (ZWJ)
            "\u{1F3F3}\u{FE0F}\u{200D}\u{1F308}",   // col 16..18 (VS16+ZWJ)
            "1\u{FE0F}\u{20E3}",                    // col 18..20 (keycap)
            "x"                                     // col 20 (w1)
        );

        let mut whole = TerminalScreen::new(TerminalSize::new(30, 3), 10);
        whole.process_bytes(payload.as_bytes());

        // Byte-by-byte chunking across UTF-8 and grapheme boundaries must match single-slice input.
        let mut chunked = TerminalScreen::new(TerminalSize::new(30, 3), 10);
        for &b in payload.as_bytes() {
            chunked.process_bytes(&[b]);
        }

        assert_eq!(row_text(&whole, 0), payload);
        assert_eq!(row_text(&chunked, 0), payload);
        assert_eq!(whole.cursor(), TerminalCursor { row: 0, col: 21 });
        assert_eq!(chunked.cursor(), whole.cursor());

        let expected_cells: &[(usize, &str, u8)] = &[
            (0, "e\u{0301}", 1),
            (1, "你\u{0301}", 2),
            (2, "", 0),
            (3, "\u{26A0}\u{FE0F}", 2),
            (4, "", 0),
            (5, "\u{26A0}\u{FE0E}", 1),
            (6, "\u{1F44D}\u{1F3FD}", 2),
            (7, "", 0),
            (8, "\u{261D}\u{1F3FD}", 2),
            (9, "", 0),
            (10, "\u{1F1E8}\u{1F1F3}", 2),
            (11, "", 0),
            (12, "\u{1F1FA}\u{1F1F8}", 2),
            (13, "", 0),
            (
                14,
                "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}",
                2,
            ),
            (15, "", 0),
            (16, "\u{1F3F3}\u{FE0F}\u{200D}\u{1F308}", 2),
            (17, "", 0),
            (18, "1\u{FE0F}\u{20E3}", 2),
            (19, "", 0),
            (20, "x", 1),
        ];
        for &(col, text, width) in expected_cells {
            assert_eq!(cell_text(&chunked, 0, col), text);
            assert_eq!(
                chunked
                    .line(0)
                    .and_then(|r| r.cells.get(col))
                    .map(|c| c.width),
                Some(width)
            );
        }
    }

    #[test]
    fn vs16_right_margin_wrap_and_grapheme_reflow_preserve_clusters() {
        // VS16 widening at col 4 of a 5-col grid wraps with wide-wrap padding and stays joinable.
        let mut screen = TerminalScreen::new(TerminalSize::new(5, 3), 20);
        screen.process_bytes("abcd\u{26A0}\u{FE0F}\u{1F1E8}\u{1F1F3}z".as_bytes());
        assert_eq!(row_text(&screen, 0), "abcd");
        assert_eq!(screen.line(0).map(|r| r.wrapped), Some(true));
        assert_eq!(
            screen.line(0).and_then(|r| r.cells.get(4)).map(|c| c.width),
            Some(0)
        );
        assert_eq!(row_text(&screen, 1), "\u{26A0}\u{FE0F}\u{1F1E8}\u{1F1F3}z");

        // Widen back: reflow rejoins logical line without stale padding or split clusters.
        screen.resize(TerminalSize::new(16, 3));
        assert_eq!(
            row_text(&screen, 0),
            "abcd\u{26A0}\u{FE0F}\u{1F1E8}\u{1F1F3}z"
        );
        assert_eq!(screen.line(0).map(|r| r.wrapped), Some(false));

        // Narrow to minimum 2 cols and widen again.
        screen.resize(TerminalSize::new(2, 3));
        screen.resize(TerminalSize::new(16, 3));
        assert_eq!(
            row_text(&screen, 0),
            "abcd\u{26A0}\u{FE0F}\u{1F1E8}\u{1F1F3}z"
        );
    }

    #[test]
    fn combining_flood_bounds_memory_and_preserves_redaction_and_hidden() {
        let mut screen = TerminalScreen::new(TerminalSize::new(40, 4), 10);
        let mut flood = String::from("token=abc");
        for _ in 0..5000 {
            flood.push('\u{0301}');
        }
        flood.push_str("def\r\n\x1b[8mS\x1b[0m\u{0301}ok\r\n");
        for _ in 0..40 {
            flood.push_str("\u{1F468}\u{200D}");
        }
        flood.push('\u{1F468}');
        screen.process_bytes(flood.as_bytes());

        // Row 0: cell at col 8 ('c' + combining marks) is strictly bounded and injects no space.
        let cell8 = cell_text(&screen, 0, 8);
        assert!(cell8.len() <= MAX_CELL_BYTES);
        assert!(cell8.starts_with('c'));
        let line0 = row_text(&screen, 0);
        assert!(line0.starts_with("token=abc"));
        assert!(line0.ends_with("def"));
        assert!(!line0.contains(' '));

        // Row 1: hidden cell extended after SGR reset must stay hidden (renders as space, not 'S').
        assert_eq!(cell_text(&screen, 1, 0), " ");
        assert_eq!(row_text(&screen, 1), " ok");

        // Row 2: oversized ZWJ chain caps each cell without dropping subsequent visible emojis.
        let mut emoji_count = 0usize;
        if let Some(row) = screen.line(2) {
            for cell in &row.cells {
                let mut text = String::new();
                cell.push_text(&mut text);
                assert!(text.len() <= MAX_CELL_BYTES);
                emoji_count += text.chars().filter(|&ch| ch == '\u{1F468}').count();
            }
        }
        assert!(emoji_count > 10);
    }

    #[test]
    fn osc7_non_ascii_and_untrusted_csi_huge_params_do_not_panic_or_hang() {
        let mut screen = TerminalScreen::new(TerminalSize::new(12, 4), 10);

        // Non-ASCII OSC 7 payloads must never panic when checking the `file://` prefix.
        screen.process_bytes("\x1b]7;你好世界\x07".as_bytes());
        assert_eq!(screen.cwd(), None);
        screen.process_bytes("\x1b]7;file:/你\x07".as_bytes());
        assert_eq!(screen.cwd(), None);
        screen.process_bytes("\x1b]7;FILE://localhost/tmp/中文%20dir\x1b\\".as_bytes());
        assert_eq!(screen.cwd(), Some("/tmp/中文 dir"));
        screen.process_bytes("\x1b]9;9;\"C:/Users/me\"\x07".as_bytes());
        assert_eq!(screen.cwd(), Some("C:\\Users\\me"));

        // Overlong OSC payload is ignored instead of parsing truncated content.
        let mut long_osc = String::from("\x1b]7;file://localhost/");
        for _ in 0..5000 {
            long_osc.push('a');
        }
        long_osc.push('\x07');
        screen.process_bytes(long_osc.as_bytes());
        assert_eq!(screen.cwd(), Some("C:\\Users\\me"));

        // Huge CSI parameters must saturate without integer overflow, huge loops, or style reset.
        let huge = "999999999999999999999999999";
        let max_u64 = "18446744073709551615";
        let seq = format!(
            "\x1b[1;{huge}mA\x1b[{max_u64}B\x1b[{max_u64}C\x1b[{huge}A\x1b[{huge}D\
             \x1b[{huge}E\x1b[{huge}F\x1b[{huge}G\x1b[{huge}d\x1b[{huge};{huge}H\
             \x1b[{max_u64}X\x1b[{huge}@\x1b[{huge}P\x1b[{huge}L\x1b[{huge}M\
             \x1b[{huge}S\x1b[{huge}T\x1b[{huge}I\x1b[{huge}Z\x1b[{huge}b"
        );
        screen.process_bytes(seq.as_bytes());
        assert!(screen.cursor().row < screen.rows());
        assert!(screen.cursor().col < screen.cols());
        assert!(screen.style.flags.contains(CellFlags::BOLD));
    }
}
