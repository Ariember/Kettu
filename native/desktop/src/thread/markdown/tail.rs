//! Keep the measured block boundaries of a variable-height reply. A reader can
//! scroll independently of the last blocks that change as more text arrives.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gpui::{Bounds, Div, Pixels};

use super::MarkdownRenderCtx;

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(super) struct Prefix {
    pub blocks: usize,
    pub segments: usize,
    pub code: usize,
    pub height: Pixels,
}

#[derive(Clone, Copy, PartialEq)]
struct CodeLayout {
    started_live: bool,
    streaming: bool,
    command_bars: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Layout {
    card_revision: u64,
    mermaid_revision: u64,
    cards_off: bool,
    width: Pixels,
    viewport: Pixels,
    fonts: [&'static str; 7],
    sizes: [f32; 4],
    zoom_pct: u16,
    code_ligatures: bool,
    wrap: bool,
    expand_code: bool,
    code: CodeLayout,
    images: Option<u32>,
    dark: bool,
    zh: bool,
}

impl Layout {
    fn for_layout(ctx: &MarkdownRenderCtx<'_>) -> Option<Self> {
        let (width, viewport) = ctx.tail_layout?;
        let selection = ctx.selection.borrow();
        if selection.dragging
            || selection.find_marks.is_some()
            || selection.has_selection()
            || ctx
                .code_wrap
                .iter()
                .any(|&(s, m, _)| (s, m) == (ctx.session_ix, ctx.msg_ix))
            || ctx
                .code_fold_overrides
                .keys()
                .any(|&(s, m, _)| (s, m) == (ctx.session_ix, ctx.msg_ix))
        {
            return None;
        }
        let settings = ctx.settings;
        Some(Self {
            card_revision: ctx.card_revision,
            mermaid_revision: ctx.mermaid_revision,
            cards_off: settings.reply_cards == "off",
            width,
            viewport,
            fonts: [
                settings.prose_family(),
                settings.code_family(),
                settings.ui_family(),
                settings.display_family(),
                settings.font_family("proseCjk", ""),
                settings.font_family("codeCjk", ""),
                settings.font_family("uiCjk", ""),
            ],
            sizes: [
                ctx.theme.prose,
                ctx.prose_size(),
                settings.code_px(),
                ctx.theme.ui,
            ],
            zoom_pct: settings.zoom_pct,
            code_ligatures: settings.code_ligatures,
            wrap: settings.wrap_code_blocks,
            expand_code: settings.expand_long_code_blocks,
            code: CodeLayout {
                started_live: ctx.started_live,
                streaming: ctx.is_streaming_tail,
                command_bars: ctx.command_bars,
            },
            images: ctx.images.map(|images| images.revision),
            dark: ctx.theme.dark,
            zh: ctx.theme.zh,
        })
    }
}

#[derive(Default)]
struct Measured {
    live: Cell<Option<(Layout, Prefix)>>,
    index: RefCell<Option<(Layout, Vec<Prefix>)>>,
}

#[derive(Clone, Default)]
pub(super) struct Measurements(Rc<Measured>);

impl Measurements {
    #[cfg(feature = "visual-tests")]
    pub fn skipped(&self) -> usize {
        self.0.live.get().map_or(0, |(_, prefix)| prefix.blocks)
    }

    pub fn retain_prefix(&self, kept: usize) {
        if let Some((_, rows)) = self.0.index.borrow_mut().as_mut() {
            rows.truncate(kept);
        }
        if self
            .0
            .live
            .get()
            .is_some_and(|(_, prefix)| prefix.blocks > kept)
        {
            self.0.live.set(None);
        }
    }

    pub fn prepare(&self, ctx: &MarkdownRenderCtx<'_>, blocks: usize) -> Pass {
        let following = ctx.is_streaming_tail && ctx.scroll_offset.is_none();
        let layout = (blocks >= 24 || (ctx.is_streaming_tail && blocks > 2))
            .then(|| Layout::for_layout(ctx))
            .flatten();
        let mut index = self.0.index.borrow_mut();
        if let Some((old, rows)) = index.as_mut()
            && let Some(next) = layout
            && next.code != old.code
        {
            // Completing a reply or closing a fence can change wrapping and
            // command bars. Text before the first code block is still valid.
            rows.truncate(rows.partition_point(|row| row.code == 0));
            old.code = next.code;
        }
        if index
            .as_ref()
            .is_some_and(|(old, rows)| Some(*old) != layout || rows.len() > blocks)
        {
            *index = None;
        }
        if !following {
            self.0.live.set(None);
            if let Some((layout, rows)) = index.as_ref()
                && let Some(&last) = rows.last()
            {
                let (prefix, end, suffix) =
                    visible_blocks(rows, layout.viewport, ctx.scroll_offset);
                // Lay out the visible range and the changed tail in the same
                // pass. A spacer occupies the measured blocks between them.
                let gap = end < rows.len();
                return Pass {
                    prefix,
                    end: if gap { end } else { blocks },
                    suffix,
                    resume: (gap && rows.len() < blocks).then_some(last),
                    layout: (rows.len() < blocks).then_some(*layout),
                    following,
                    measured: self.clone(),
                    counters: Vec::new(),
                };
            }
        }
        let mut prefix = self
            .0
            .live
            .get()
            .filter(|(old, prefix)| {
                Some(*old) == layout && prefix.blocks <= blocks.saturating_sub(2)
            })
            .map(|(_, prefix)| prefix)
            .unwrap_or_default();
        if prefix.blocks == 0 {
            self.0.live.set(None);
            // Jumping back to the end can reuse the index built while reading.
            if following && let Some((layout, rows)) = index.as_ref() {
                let stable = rows.len().min(blocks.saturating_sub(2));
                if stable > 0 {
                    prefix = visible_blocks(&rows[..stable], layout.viewport, None).0;
                    self.0.live.set(Some((*layout, prefix)));
                }
            }
        }
        Pass {
            prefix,
            end: blocks,
            suffix: Pixels::ZERO,
            resume: None,
            following,
            layout,
            measured: self.clone(),
            counters: Vec::new(),
        }
    }
}

fn visible_blocks(
    rows: &[Prefix],
    viewport: Pixels,
    offset: Option<Pixels>,
) -> (Prefix, usize, Pixels) {
    let height = rows.last().unwrap().height;
    let top = offset
        .unwrap_or(height - viewport)
        .clamp(Pixels::ZERO, (height - viewport).max(Pixels::ZERO));
    // Keep an extra screen on both sides for changes in the list anchor and row padding.
    let start = rows.partition_point(|row| row.height <= top - viewport);
    let end = (rows.partition_point(|row| row.height < top + viewport * 2.) + 1).min(rows.len());
    let prefix = start.checked_sub(1).map(|i| rows[i]).unwrap_or_default();
    (prefix, end, height - rows[end - 1].height)
}

pub(super) struct Pass {
    pub prefix: Prefix,
    pub end: usize,
    pub suffix: Pixels,
    pub resume: Option<Prefix>,
    following: bool,
    layout: Option<Layout>,
    measured: Measurements,
    counters: Vec<(usize, usize)>,
}

impl Pass {
    pub fn rendered(&mut self, segments: usize, code: usize) {
        if self.layout.is_some() {
            self.counters.push((segments, code));
        }
    }

    pub fn measure(self, container: Div) -> Div {
        let Some(layout) = self.layout else {
            return container;
        };
        container.on_children_prepainted(move |children, _, _| {
            let spacers =
                usize::from(self.prefix.blocks > 0) + usize::from(self.suffix > Pixels::ZERO);
            if children.len() != self.counters.len() + spacers || children.is_empty() {
                return;
            }
            if self.following
                && let Some(next) = advance(self.prefix, &children, &self.counters, layout.viewport)
            {
                self.measured.0.live.set(Some((layout, next)));
            }
            let (start, skipped) = match self.resume {
                Some(resume) => (resume.blocks, self.end - self.prefix.blocks),
                None => (self.prefix.blocks, 0),
            };
            let mut index = self.measured.0.index.borrow_mut();
            let (previous, rows) = index.get_or_insert_with(|| (layout, Vec::new()));
            if *previous != layout || rows.len() < start {
                return;
            }
            rows.truncate(start);
            let top = children[0].top();
            rows.extend(
                children[skipped + spacers..]
                    .iter()
                    .zip(&self.counters[skipped..])
                    .enumerate()
                    .map(|(index, (child, &(segments, code)))| Prefix {
                        blocks: start + index + 1,
                        segments,
                        code,
                        height: child.bottom() - top,
                    }),
            );
        })
    }
}

fn advance(
    previous: Prefix,
    children: &[Bounds<Pixels>],
    counters: &[(usize, usize)],
    viewport: Pixels,
) -> Option<Prefix> {
    let spacer = usize::from(previous.blocks != 0);
    if children.len() != counters.len() + spacer || counters.len() < 3 {
        return None;
    }
    let rows = &children[spacer..];
    // The last two blocks can be reparsed, shrink or disappear. Keep two
    // screens of stable content above them, including all intervening gaps.
    let stable = &rows[..rows.len() - 2];
    let limit = stable.last()?.bottom() - viewport * 2.;
    let cut = stable.partition_point(|row| row.bottom() <= limit);
    let index = cut.checked_sub(1)?;
    let (segments, code) = counters[index];
    Some(Prefix {
        blocks: previous.blocks + cut,
        segments,
        code,
        height: stable[index].bottom() - children.first()?.top(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thread::selection::{SelectableId, TextPoint};
    use crate::{settings::Settings, ui::Theme};
    use gpui::{point, px, size};

    fn row(y: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(y)), size(px(470.), px(height)))
    }

    #[test]
    fn completed_reply_keeps_absolute_counters_and_both_spacers() {
        let rows: Vec<_> = (1..=100)
            .map(|blocks| Prefix {
                blocks,
                height: px(blocks as f32 * 20.),
                segments: blocks * 3,
                code: blocks / 4,
            })
            .collect();
        let (prefix, end, suffix) = visible_blocks(&rows, px(100.), Some(px(800.)));
        assert_eq!(prefix, rows[34]);
        assert_eq!(end, 50);
        assert_eq!(suffix, px(1000.));
        assert_eq!(
            visible_blocks(&rows, px(100.), Some(px(0.))),
            (Prefix::default(), 10, px(1800.))
        );
        assert_eq!(
            visible_blocks(&rows, px(100.), None),
            (rows[89], 100, px(0.))
        );
    }

    #[test]
    fn preserve_heights_gaps_and_original_indices_across_multiple_chunks() {
        let first = advance(
            Prefix::default(),
            &[
                row(-230., 40.),
                row(-180., 60.),
                row(-110., 60.),
                row(-40., 40.),
                row(10., 50.),
                row(70., 70.),
            ],
            &[(3, 0), (4, 1), (7, 1), (10, 1), (11, 1), (12, 1)],
            px(50.),
        )
        .unwrap();
        assert_eq!(
            first,
            Prefix {
                blocks: 2,
                segments: 4,
                code: 1,
                height: px(110.)
            }
        );
        let second = advance(
            first,
            &[
                row(-300., 110.),
                row(-180., 60.),
                row(-110., 40.),
                row(-60., 50.),
                row(0., 70.),
                row(80., 10.),
                row(100., 15.),
            ],
            &[(7, 1), (10, 1), (11, 1), (12, 1), (13, 2), (14, 2)],
            px(50.),
        )
        .unwrap();
        assert_eq!(
            second,
            Prefix {
                blocks: 4,
                segments: 10,
                code: 1,
                height: px(230.)
            }
        );
    }

    #[test]
    fn never_count_unstable_tail_height_as_overscan() {
        let rows = [
            row(0., 10.),
            row(20., 10.),
            row(40., 3500.),
            row(3550., 4000.),
        ];
        assert_eq!(
            advance(
                Prefix::default(),
                &rows,
                &[(1, 0), (2, 0), (3, 1), (4, 2)],
                px(50.)
            ),
            None
        );
        assert_eq!(advance(Prefix::default(), &rows, &[(1, 0)], px(50.)), None);
    }

    #[test]
    fn actual_selection_resizes_and_changed_prefixes_restore_the_whole_reply() {
        let settings = Settings::default();
        let wrap_overrides = std::collections::HashSet::new();
        let fold_overrides = std::collections::HashMap::new();
        let mermaid_source = std::collections::HashSet::new();
        let mut ctx = MarkdownRenderCtx {
            card_revision: 0,
            mermaid_revision: 0,
            stage_width: 470.,
            session_ix: 0,
            msg_ix: 1,
            images: None,
            settings: &settings,
            theme: Theme {
                dark: true,
                zh: false,
                ui: 13.,
                prose: 14.,
                reduce_motion: true,
                reduce_transparency: false,
            },
            is_streaming_tail: true,
            started_live: true,
            command_bars: false,
            tail_layout: Some((px(470.), px(50.))),
            scroll_offset: None,
            code_wrap: &wrap_overrides,
            code_fold_overrides: &fold_overrides,
            mermaid_source: &mermaid_source,
            unclosed_fence: false,
            selection: Default::default(),
            copied: None,
        };
        let cache = Measurements::default();
        let prefix = Prefix {
            blocks: 3,
            segments: 5,
            code: 1,
            height: px(300.),
        };
        let seed = (Layout::for_layout(&ctx).unwrap(), prefix);
        cache.0.live.set(Some(seed));
        cache.retain_prefix(3);
        let anchor = TextPoint {
            node: SelectableId {
                msg_ix: 1,
                seg_ix: 6,
            },
            byte_ix: 0,
        };
        ctx.selection.borrow_mut().anchor = Some(anchor);
        ctx.selection.borrow_mut().head = Some(anchor);
        assert_eq!(cache.prepare(&ctx, 8).prefix, prefix);
        ctx.selection.borrow_mut().head = Some(TextPoint {
            byte_ix: 1,
            ..anchor
        });
        assert_eq!(cache.prepare(&ctx, 8).prefix.blocks, 0);
        ctx.selection.borrow_mut().clear();
        cache.0.live.set(Some(seed));
        cache.retain_prefix(2);
        assert_eq!(cache.prepare(&ctx, 8).prefix.blocks, 0);
        cache.0.live.set(Some(seed));
        ctx.theme.prose += 2.;
        assert_eq!(cache.prepare(&ctx, 8).prefix.blocks, 0);
        ctx.theme.prose -= 2.;
        let mut ui = Settings::default();
        ui.fonts.insert("ui".into(), "Manrope".into());
        ctx.settings = &ui;
        cache
            .0
            .live
            .set(Some((Layout::for_layout(&ctx).unwrap(), prefix)));
        let mut heading = Settings::default();
        heading.fonts.insert("ui".into(), "Manrope".into());
        heading.set_test_theme_heading_font("inter");
        ctx.settings = &heading;
        assert_eq!(ctx.settings.display_family(), "Inter");
        assert_eq!(cache.prepare(&ctx, 8).prefix.blocks, 0);
        let mut themed = Settings::default();
        themed.set_test_theme_prose_font("source-serif-4");
        ctx.settings = &themed;
        assert_eq!(ctx.prose_size(), ctx.theme.prose * 1.1);
        cache
            .0
            .live
            .set(Some((Layout::for_layout(&ctx).unwrap(), prefix)));
        assert_eq!(cache.prepare(&ctx, 8).prefix, prefix);
        let mut manual = Settings::default();
        manual.set_test_theme_prose_font("source-serif-4");
        manual.fonts.insert("prose".into(), "Source Serif 4".into());
        ctx.settings = &manual;
        assert_eq!(ctx.settings.prose_family(), "Source Serif 4");
        assert_eq!(ctx.prose_size(), ctx.theme.prose);
        assert_eq!(cache.prepare(&ctx, 8).prefix.blocks, 0);
        ctx.settings = &settings;
        cache.0.live.set(Some(seed));
        ctx.started_live = false;
        assert_eq!(cache.prepare(&ctx, 8).prefix.blocks, 0);
        ctx.started_live = true;
        cache.0.live.set(Some(seed));
        ctx.tail_layout = Some((px(460.), px(50.)));
        assert_eq!(cache.prepare(&ctx, 8).prefix.blocks, 0);
        ctx.tail_layout = Some((px(470.), px(50.)));
        cache.0.live.set(Some(seed));
        let mut ligatures = Settings::default();
        ligatures.code_ligatures = !settings.code_ligatures;
        ctx.settings = &ligatures;
        assert_eq!(cache.prepare(&ctx, 8).prefix.blocks, 0);
        cache.0.live.set(Some(seed));
        let mut expanded_settings = Settings::default();
        expanded_settings.expand_long_code_blocks = true;
        ctx.settings = &expanded_settings;
        assert_eq!(cache.prepare(&ctx, 8).prefix.blocks, 0);
        ctx.settings = &settings;
        cache.0.live.set(Some(seed));
        let other_msg_folds = std::collections::HashMap::from([((0, 2, 0), true)]);
        ctx.code_fold_overrides = &other_msg_folds;
        assert_eq!(cache.prepare(&ctx, 8).prefix, prefix);
        let same_msg_folds = std::collections::HashMap::from([((0, 1, 0), true)]);
        ctx.code_fold_overrides = &same_msg_folds;
        assert_eq!(cache.prepare(&ctx, 8).prefix.blocks, 0);
        ctx.code_fold_overrides = &fold_overrides;
        cache.0.live.set(Some(seed));
        ctx.tail_layout = None;
        assert_eq!(cache.prepare(&ctx, 8).prefix.blocks, 0);
    }
}
