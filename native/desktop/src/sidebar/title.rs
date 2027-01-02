use super::{SidebarState, Theme};
use gpui::{App, Div, HighlightStyle, SharedString, StyledText, div, prelude::*};
use icu_segmenter::GraphemeClusterSegmenter;
use std::time::{Duration, Instant};

const ERASE: Duration = Duration::from_millis(145);
const REVEAL: Duration = Duration::from_millis(255);

struct Label {
    text: SharedString,
    boundaries: Vec<usize>,
}

impl Label {
    fn new(text: &str) -> Self {
        Self {
            text: text.to_owned().into(),
            boundaries: GraphemeClusterSegmenter::new().segment_str(text).collect(),
        }
    }

    fn frame(&self, visible: f32) -> StyledText {
        let last = self.boundaries.len().saturating_sub(2).max(1) as f32;
        let spans = self.boundaries.windows(2).enumerate().map(|(i, range)| {
            let opacity = glyph_opacity(visible, i as f32 / last);
            (
                range[0]..range[1],
                HighlightStyle {
                    fade_out: Some(1. - opacity),
                    ..Default::default()
                },
            )
        });
        StyledText::new(self.text.clone()).with_highlights(spans)
    }
}

fn glyph_opacity(visible: f32, position: f32) -> f32 {
    let x = (visible * 2. - position).clamp(0., 1.);
    x * x * (3. - 2. * x)
}

pub(super) struct Change {
    old: Label,
    new: Label,
    start: Instant,
}

impl SidebarState {
    pub(crate) fn animate_title(&mut self, id: usize, old: &str, new: &str, t: Theme, cx: &App) {
        if t.reduce_motion || old == new || new.trim().is_empty() {
            return;
        }
        self.title_changes.insert(
            id,
            Change {
                old: Label::new(old),
                new: Label::new(new),
                start: cx.background_executor().now(),
            },
        );
    }

    pub(crate) fn prune_title_changes(&mut self, t: Theme, cx: &App) {
        if self.title_changes.is_empty() {
            return;
        }
        let now = cx.background_executor().now();
        self.title_changes.retain(|_, change| {
            !t.reduce_motion && now.saturating_duration_since(change.start) < ERASE + REVEAL
        });
    }

    pub(crate) fn session_title(&self, id: usize, title: String, cx: &App) -> Div {
        let slot = div().min_w_0().truncate();
        let Some(change) = self
            .title_changes
            .get(&id)
            .filter(|change| change.new.text.as_ref() == title)
        else {
            return slot.child(title);
        };
        let elapsed = cx
            .background_executor()
            .now()
            .saturating_duration_since(change.start);
        let (label, visible) = if elapsed < ERASE {
            (&change.old, 1. - elapsed.div_duration_f32(ERASE))
        } else if elapsed < ERASE + REVEAL {
            (&change.new, (elapsed - ERASE).div_duration_f32(REVEAL))
        } else {
            return slot.child(title);
        };
        // Animate opacity only. A clipped row must not keep the window repainting.
        slot.on_children_prepainted(move |bounds, window, _| {
            if let Some(rect) = bounds.first()
                && rect.intersects(&window.content_mask().bounds)
            {
                #[cfg(feature = "visual-tests")]
                crate::visual_tests::record_target(&format!("title-transition-{id}"), *rect);
                window.request_animation_frame();
            }
        })
        .child(label.frame(visible))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_wipe_preserves_graphemes_and_fades_from_the_edge() {
        let label = Label::new("图👩‍💻e\u{301}");
        assert_eq!(label.boundaries.len(), 4);
        assert_eq!(glyph_opacity(1., 1.), 1.);
        assert_eq!(glyph_opacity(0., 0.), 0.);
        assert!(glyph_opacity(0.5, 0.) > glyph_opacity(0.5, 1.));
    }
}
