//! Project only the requested rows, in the byte offsets used by GPUI.
//! Scrollback searches read plain text in pages and never construct cell objects.
use crate::screen::{CellFlags, TerminalColor, TerminalScreen, TerminalSize};
use napi::{Error, Result};
use napi_derive::napi;
use serde::Serialize;

type Run = (usize, usize, usize, i32, i32, bool);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    lines: Vec<(String, bool)>,
    runs: Vec<Run>,
    cursor_x: usize,
    cursor_y: usize,
    application_cursor: bool,
    bracketed_paste: bool,
}

// Indices 0..15 are theme roles. Explicit RGB values are offset by 256.
fn color(color: TerminalColor) -> i32 {
    match color {
        TerminalColor::Default => -1,
        TerminalColor::Indexed(index @ 0..16) => i32::from(index),
        TerminalColor::Indexed(index @ 232..) => 256 + (8 + i32::from(index - 232) * 10) * 0x010101,
        TerminalColor::Indexed(index) => {
            let n = i32::from(index - 16);
            let channel = |v| if v == 0 { 0 } else { 55 + v * 40 };
            256 + (channel(n / 36) << 16) + (channel(n / 6 % 6) << 8) + channel(n % 6)
        }
        TerminalColor::Rgb(r, g, b) => {
            256 + (i32::from(r) << 16) + (i32::from(g) << 8) + i32::from(b)
        }
    }
}

#[napi]
pub struct NativeScreen {
    screen: TerminalScreen,
}

#[napi]
impl NativeScreen {
    #[napi(constructor)]
    pub fn new(cols: u16, rows: u16, history: u32) -> Self {
        Self {
            screen: TerminalScreen::new(
                TerminalSize::new(cols, rows),
                history.min(10_000) as usize,
            ),
        }
    }

    #[napi]
    pub fn write(&mut self, data: String) -> Vec<String> {
        self.screen.process_bytes(data.as_bytes());
        self.screen
            .take_pending_replies()
            .into_iter()
            .map(|bytes| String::from_utf8(bytes).expect("terminal replies are ASCII"))
            .collect()
    }

    #[napi]
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.screen.resize(TerminalSize::new(cols, rows));
    }

    #[napi(getter)]
    pub fn base(&self) -> u32 {
        self.screen.base() as u32
    }

    #[napi]
    pub fn page(&self, start: u32, count: u32, styled: bool) -> Result<String> {
        let start = start as usize;
        let end = start
            .saturating_add(count.min(256) as usize)
            .min(self.screen.base() + self.screen.rows());
        let mut lines = Vec::with_capacity(end.saturating_sub(start));
        let mut runs: Vec<Run> = Vec::new();
        for index in start..end {
            let Some(line) = self.screen.line(index) else {
                break;
            };
            let wrapped = index > 0 && self.screen.line(index - 1).is_some_and(|row| row.wrapped);
            let y = index - start;
            let mut text = String::with_capacity(self.screen.cols());
            for cell in &line.cells {
                let left = text.len();
                cell.push_text(&mut text);
                if !styled || left == text.len() {
                    continue;
                }
                let mut fg = color(cell.style.fg);
                let mut bg = color(cell.style.bg);
                if cell.style.flags.contains(CellFlags::INVERSE) {
                    (fg, bg) = (if bg < 0 { 0 } else { bg }, if fg < 0 { 7 } else { fg });
                }
                let bold = cell.style.flags.contains(CellFlags::BOLD);
                if fg == -1 && bg == -1 && !bold {
                    continue;
                }
                if let Some(previous) = runs.last_mut()
                    && (previous.0, previous.2, previous.3, previous.4, previous.5)
                        == (y, left, fg, bg, bold)
                {
                    previous.2 = text.len();
                } else if runs.len() < 4096 {
                    runs.push((y, left, text.len(), fg, bg, bold));
                }
            }
            if !line.wrapped {
                text.truncate(text.trim_end().len());
            }
            lines.push((text, wrapped));
        }
        let cursor = self.screen.cursor();
        let modes = self.screen.modes();
        serde_json::to_string(&Page {
            lines,
            runs,
            cursor_x: cursor.col,
            cursor_y: cursor.row,
            application_cursor: modes.app_cursor_keys,
            bracketed_paste: modes.bracketed_paste,
        })
        .map_err(|_| Error::from_reason("Could not encode terminal page"))
    }
}
