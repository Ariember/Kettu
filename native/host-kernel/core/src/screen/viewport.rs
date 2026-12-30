//! Terminal rows and styled runs in GPUI byte offsets.
use super::{CellFlags, TerminalColor, TerminalScreen};
use serde::Serialize;

pub type Run = (usize, usize, usize, i32, i32, bool);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub lines: Vec<(String, bool)>,
    pub runs: Vec<Run>,
    pub cursor_x: usize,
    pub cursor_y: usize,
    pub application_cursor: bool,
    pub bracketed_paste: bool,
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

pub fn page(screen: &TerminalScreen, start: usize, count: usize, styled: bool) -> Page {
    let end = start
        .saturating_add(count.min(256))
        .min(screen.base() + screen.rows());
    let mut lines = Vec::with_capacity(end.saturating_sub(start));
    let mut runs: Vec<Run> = Vec::new();
    for index in start..end {
        let Some(line) = screen.line(index) else {
            break;
        };
        let wrapped = index > 0 && screen.line(index - 1).is_some_and(|row| row.wrapped);
        let y = index - start;
        let mut text = String::with_capacity(screen.cols());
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
    let cursor = screen.cursor();
    let modes = screen.modes();
    Page {
        lines,
        runs,
        cursor_x: cursor.col,
        cursor_y: cursor.row,
        application_cursor: modes.app_cursor_keys,
        bracketed_paste: modes.bracketed_paste,
    }
}
