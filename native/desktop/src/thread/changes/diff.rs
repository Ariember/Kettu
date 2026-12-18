//! Render the host's compact unified patch. No file contents are read here.
use std::{collections::VecDeque, ops::Range};

use gpui::{
    Bounds, Context, Div, HighlightStyle, Hsla, ListHorizontalSizingBehavior, Pixels, SharedString,
    StyledText, canvas, combine_highlights, div, fill, point, prelude::*, px, rgb, size,
    uniform_list,
};

use crate::{
    Workbench,
    session::FileChange,
    thread::markdown::highlight_code_tokens,
    ui::{Theme, row},
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Surface {
    Inline,
    Panel,
}

pub(super) fn preview(
    file: &FileChange,
    surface: Surface,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let frame = div().w_full().min_w_0().px(px(6.)).pt(px(12.)).pb(px(16.));
    let rows = lines(&file.preview, t);
    if rows.is_empty() {
        return frame.text_color(t.c("thread-muted")).child(t.tr(
            "No diff preview was provided for this file.",
            "该文件未提供改动预览。",
        ));
    }
    let fonts = gpui_component::Theme::global(cx);
    let size = fonts.mono_font_size;
    let height = px((size.as_f32() * 1.65).round());
    let viewport = (height * rows.len()).min(px(if surface == Surface::Inline {
        480.
    } else {
        352.
    }));
    let widest = rows
        .iter()
        .enumerate()
        .max_by_key(|(_, l)| l.code.len())
        .map(|(i, _)| i);
    let digits = rows
        .iter()
        .filter_map(|l| l.number)
        .max()
        .unwrap_or_default()
        .to_string()
        .len();
    let gutter = px(23.) + size * (digits as f32 * 0.6);
    let language = file
        .path
        .rsplit_once('.')
        .map_or("", |(_, ext)| ext)
        .to_ascii_lowercase();

    // A turn may contain many hunks. Shape and highlight only visible lines.
    frame.child(
        uniform_list("change-preview", rows.len(), move |range, _, _| {
            range
                .map(|i| rows[i].render(&language, height, gutter, surface, t))
                .collect()
        })
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(widest)
        .w_full()
        .min_w_0()
        .h(viewport)
        .font_family(fonts.mono_font_family.clone())
        .text_size(size)
        .line_height(height)
        .whitespace_nowrap(),
    )
}

struct Line {
    code: SharedString,
    number: Option<usize>,
    style: HighlightStyle,
    deleted: bool,
    emphasis: Option<Range<usize>>,
}

impl Line {
    fn render(
        &self,
        lang: &str,
        height: Pixels,
        gutter: Pixels,
        surface: Surface,
        t: Theme,
    ) -> Div {
        let mut color = self.style.color.unwrap_or_else(|| t.c("thread-faint"));
        let mut background = self.style.background_color;
        let mut number_bg = None;
        let mut emphasis = if self.deleted {
            t.c("diff-del-word")
        } else {
            t.c("diff-add-word")
        };
        // globals.css leaves .diff on @pierre/diffs' built-in hues and tint
        // ratios. The file pane uses the theme's .files-diff overrides.
        if surface == Surface::Inline && background.is_some() {
            color = Hsla::from(rgb(match (t.dark, self.deleted) {
                (true, true) => 0xff6762,
                (true, false) => 0x5ecc71,
                (false, true) => 0xff2e3f,
                (false, false) => 0x0dbe4e,
            }));
            let base = t.c("bg-code-block");
            background = Some(base.blend(color.opacity(if t.dark { 0.20 } else { 0.12 })));
            number_bg = Some(base.blend(color.opacity(if t.dark { 0.15 } else { 0.09 })));
            emphasis = color.opacity(if t.dark { 0.20 } else { 0.15 });
        }
        let stripe = div()
            .w(px(4.))
            .h_full()
            .flex_none()
            .when(background.is_some(), |d| {
                if !self.deleted {
                    return d.bg(color);
                }
                // The deletion bar repeats at an integer number of cycles per line.
                d.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let count = (bounds.size.height.as_f32() / 2.).round().max(1.) as usize;
                            let step = bounds.size.height / count as f32;
                            for i in 0..count {
                                let origin = bounds.origin + point(px(0.), step * i);
                                let bar = Bounds::new(origin, size(bounds.size.width, step * 0.5));
                                window.paint_quad(fill(bar, color));
                            }
                        },
                    )
                    .size_full(),
                )
            });
        let language = match lang {
            "py" => "python",
            "yml" => "yaml",
            _ => lang,
        };
        let tokens = highlight_code_tokens(language, &self.code)
            .into_iter()
            .map(|(range, kind)| (range, kind.style(t)));
        let word = self.emphasis.clone().map(|range| {
            (
                range,
                HighlightStyle {
                    background_color: Some(emphasis),
                    ..Default::default()
                },
            )
        });
        let body =
            StyledText::new(self.code.clone()).with_highlights(combine_highlights(tokens, word));
        row()
            .h(height)
            .w_full()
            .when_some(background, |d, bg| d.bg(bg))
            .child(stripe)
            .child(
                div()
                    .w(gutter - px(4.))
                    .when_some(number_bg, |d, bg| d.bg(bg))
                    .flex_none()
                    .pr(px(7.))
                    .text_right()
                    .text_color(color)
                    .border_r_1()
                    .border_color(t.c("bg-code-block"))
                    .child(self.number.map_or_else(String::new, |n| n.to_string())),
            )
            .child(div().flex_none().px(px(8.)).child(body))
    }
}

fn hunk_start(line: &str) -> Option<(usize, usize)> {
    let mut fields = line.strip_prefix("@@ ")?.split_ascii_whitespace();
    let old = fields
        .next()?
        .strip_prefix('-')?
        .split(',')
        .next()?
        .parse()
        .ok()?;
    let new = fields
        .next()?
        .strip_prefix('+')?
        .split(',')
        .next()?
        .parse()
        .ok()?;
    (fields.next()? == "@@").then_some((old, new))
}

/// First 1-based new-file line number touched by a unified diff preview.
pub(super) fn first_changed_line(preview: &str) -> Option<u32> {
    let mut new_line: Option<usize> = None;
    let mut first_hunk_new: Option<usize> = None;
    for raw in preview.lines() {
        if let Some((_, new)) = hunk_start(raw) {
            new_line = Some(new);
            first_hunk_new.get_or_insert(new.max(1));
            continue;
        }
        let Some(cur) = new_line.as_mut() else {
            continue;
        };
        if raw.starts_with('+') || raw.starts_with('-') {
            return u32::try_from((*cur).max(1)).ok();
        }
        if raw.starts_with(' ') {
            *cur = cur.saturating_add(1);
        }
    }
    first_hunk_new.and_then(|line| u32::try_from(line).ok())
}

fn lines(text: &str, t: Theme) -> Vec<Line> {
    let mut numbers = None;
    let mut rows: Vec<Line> = Vec::new();
    let mut deletions = VecDeque::<usize>::new();
    for (range, style) in diff_highlights(text, t) {
        let raw = &text[range];
        if let Some(offsets) = hunk_start(raw) {
            numbers = Some(offsets);
            deletions.clear();
            continue;
        }
        if numbers.is_none() && (raw.starts_with("--- ") || raw.starts_with("+++ ")) {
            continue;
        }
        let deleted = raw.starts_with('-');
        let added = raw.starts_with('+');
        let context = raw.starts_with(' ');
        // The adapter inserts one separator space after each patch prefix.
        // Removing only that space keeps tabs and source indentation intact.
        let code = if deleted || added || context {
            raw[1..].strip_prefix(' ').unwrap_or(&raw[1..])
        } else {
            raw
        };
        let number = numbers.as_mut().and_then(|(old, new)| {
            let number = if deleted { *old } else { *new };
            if deleted || context {
                *old = old.saturating_add(1);
            }
            if added || context {
                *new = new.saturating_add(1);
            }
            (added || deleted || context).then_some(number)
        });
        let mut emphasis = None;
        if deleted {
            deletions.push_back(rows.len());
        } else if added {
            if let Some(i) = deletions.pop_front() {
                let (before, after) = different_text(&rows[i].code, code);
                rows[i].emphasis = Some(before);
                emphasis = Some(after);
            }
        } else {
            deletions.clear();
        }
        rows.push(Line {
            code: code.to_owned().into(),
            number,
            style,
            deleted,
            emphasis,
        });
    }
    rows
}

// Preserve UTF-8 boundaries when an edit changes part of a line.
fn different_text(a: &str, b: &str) -> (Range<usize>, Range<usize>) {
    let same = |(a, b): &(char, char)| a == b;
    let start: usize = a
        .chars()
        .zip(b.chars())
        .take_while(same)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let suffix: usize = a[start..]
        .chars()
        .rev()
        .zip(b[start..].chars().rev())
        .take_while(same)
        .map(|(c, _)| c.len_utf8())
        .sum();
    (start..a.len() - suffix, start..b.len() - suffix)
}

pub(super) fn diff_highlights(
    text: &str,
    t: Theme,
) -> impl Iterator<Item = (Range<usize>, HighlightStyle)> + '_ {
    let mut start = 0;
    let mut in_hunk = false;
    text.split_inclusive('\n').map(move |line| {
        let end = start + line.trim_end_matches(['\n', '\r']).len();
        let range = start..end;
        start += line.len();
        let (fg, bg) = if line.starts_with("@@") {
            in_hunk = true;
            (t.c("thread-muted"), None)
        } else if !in_hunk && (line.starts_with("+++ ") || line.starts_with("--- ")) {
            (t.c("thread-muted"), None)
        } else if line.starts_with('+') {
            (t.c("thread-add"), Some(t.c("diff-add")))
        } else if line.starts_with('-') {
            (t.c("thread-del"), Some(t.c("diff-del")))
        } else {
            (t.c("thread-faint"), None)
        };
        (
            range,
            HighlightStyle {
                color: Some(fg),
                background_color: bg,
                ..Default::default()
            },
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered(text: &str) -> Vec<Line> {
        lines(
            text,
            Theme {
                zh: true,
                dark: true,
                ui: 13.,
                prose: 14.,
                reduce_motion: false,
                reduce_transparency: false,
            },
        )
    }

    #[test]
    fn compact_hunks_keep_their_source_offsets_context_and_indentation() {
        let rows = rendered(
            "@@ -12,2 +18,2 @@\r\n  keep\r\n-   旧\r\n+   新\r\n@@ -44,0 +51,1 @@\n+ \tvalue\n…",
        );
        let visible = rows
            .iter()
            .map(|l| (l.number, &*l.code))
            .collect::<Vec<_>>();
        assert_eq!(
            visible,
            [
                (Some(18), "keep"),
                (Some(13), "  旧"),
                (Some(19), "  新"),
                (Some(51), "\tvalue"),
                (None, "…"),
            ]
        );
        assert!(rows[1].deleted);
        assert!(!rows[2].deleted);
        assert!(rows[3].emphasis.is_none());
    }

    #[test]
    fn only_changed_characters_receive_emphasis_and_unicode_stays_whole() {
        let rows =
            rendered("@@ -1 +1 @@\n- const value = 2\n+ const value = 3\n- 旧🦊值\n+ 旧汉字值");
        let changed = rows
            .iter()
            .map(|l| &l.code[l.emphasis.clone().unwrap()])
            .collect::<Vec<_>>();
        assert_eq!(changed, ["2", "3", "🦊", "汉字"]);
        assert_eq!(different_text("a", "ab"), (1..1, 1..2));
        assert!(
            rendered("- before\n+ after")
                .iter()
                .all(|l| l.number.is_none())
        );
        assert!(rendered("").is_empty());
    }
}
