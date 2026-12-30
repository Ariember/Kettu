//! The new-session heading follows features/session/new-session/greeting.ts.
//! Blank drafts are not started sessions. Archived conversations still count.
use crate::{Session, ui::Theme};
use gpui::{
    App, Context, DecorationRun, Div, FontWeight, LineLayout, ShapedRun, Task, TextAlign, Window,
    canvas, div, prelude::*, px,
};
use std::{cell::Cell, collections::HashMap, time::Duration};
use time::{OffsetDateTime, Weekday};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Moment {
    First,
    Back,
    Morning,
    Afternoon,
    Evening,
    Late,
    Monday,
    Friday,
    Weekend,
}

impl Moment {
    fn at(now: OffsetDateTime, started: Option<OffsetDateTime>) -> Self {
        let Some(start) = started else {
            return Self::First;
        };
        if now - start >= time::Duration::weeks(1) {
            return Self::Back;
        }
        match (now.hour(), now.weekday()) {
            (0..5 | 23, _) => Self::Late,
            (5..12, Weekday::Monday) => Self::Monday,
            (12..18, Weekday::Friday) => Self::Friday,
            (_, Weekday::Saturday | Weekday::Sunday) => Self::Weekend,
            (5..12, _) => Self::Morning,
            (12..18, _) => Self::Afternoon,
            _ => Self::Evening,
        }
    }

    fn lines(self) -> &'static [(&'static str, &'static str)] {
        include!(concat!(env!("OUT_DIR"), "/greetings.rs"))
    }

    fn line(self, index: usize, zh: bool, name: Option<&str>) -> gpui::SharedString {
        let pair = self.lines()[index];
        let text = if zh { pair.1 } else { pair.0 };
        if index == 0
            && matches!(
                self,
                Self::Morning | Self::Afternoon | Self::Evening | Self::Late | Self::Back
            )
            && let Some(name) = name
        {
            let separator = if zh { "，" } else { ", " };
            return format!("{text}{separator}{name}").into();
        }
        text.into()
    }
}

// The timer belongs to the rendered heading. It disappears with the last
// blank pane, and a long-running stream never needs to query the time zone.
struct Clock {
    local: Option<OffsetDateTime>,
    shown: Cell<Option<(Moment, usize)>>,
    _timer: Task<()>,
}

impl Clock {
    fn new(cx: &mut Context<Self>) -> Self {
        let local = OffsetDateTime::now_local();
        if let Err(error) = local {
            eprintln!("Cannot determine local greeting time, using a neutral heading: {error}");
        }
        let timer = cx.spawn(async |clock, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(60))
                    .await;
                if clock
                    .update(cx, |clock, cx| {
                        let now = OffsetDateTime::now_local();
                        if let Err(error) = now
                            && clock.local.is_some()
                        {
                            eprintln!("Lost the local time zone, using a neutral heading: {error}");
                        }
                        clock.local = now.ok();
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            local: local.ok(),
            shown: Cell::default(),
            _timer: timer,
        }
    }
}

#[derive(Default)]
pub(crate) struct Greetings {
    previous: HashMap<Moment, usize>,
}

impl Greetings {
    fn pick(&mut self, moment: Moment, shown: &Cell<Option<(Moment, usize)>>) -> usize {
        if let Some((last, selected)) = shown.get()
            && last == moment
        {
            return selected;
        }
        let len = moment.lines().len();
        // Choose uniformly from every line except the one on the previous visit.
        let selected = if len > 1
            && let Some(&skip) = self.previous.get(&moment)
        {
            let index = fastrand::usize(..len - 1);
            index + usize::from(index >= skip)
        } else {
            fastrand::usize(..len)
        };
        self.previous.insert(moment, selected);
        shown.set(Some((moment, selected)));
        selected
    }

    pub(super) fn heading(
        &mut self,
        index: usize,
        sessions: &[Session],
        name: Option<&str>,
        theme: Theme,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui::SharedString {
        let state = window.use_keyed_state(("session-heading", index), cx, |_, cx| Clock::new(cx));
        let clock = state.read(cx);
        let started = sessions
            .iter()
            .filter(|s| s.live.source.listed())
            .filter_map(|s| s.started_at)
            .max();
        let moment = match (clock.local, started) {
            (_, None) => Moment::First,
            (Some(now), _) => Moment::at(now, started),
            (None, _) => return theme.tr("What’s next?", "接着做点什么？").into(),
        };
        moment.line(self.pick(moment, &clock.shown), theme.zh, name)
    }
}

/// The start heading uses -0.025em tracking. Shape the whole line first so
/// kerning and fallback fonts survive, then offset clusters, not UTF-8 bytes.
pub(super) fn title(
    text: gpui::SharedString,
    mut font: gpui::Font,
    width: f32,
    theme: Theme,
    window: &Window,
) -> (gpui::Stateful<Div>, f32) {
    let size = px(28. * theme.ui_scale());
    let height = px(34. * theme.ui_scale());
    let spacing = size * -0.025;
    let color = theme.c("shell-ink");
    let mut style = window.text_style().to_run(text.len());
    font.weight = FontWeight::MEDIUM;
    style.font = font.clone();
    style.color = color;
    let mut runs = Vec::<gpui::TextRun>::new();
    for (i, c) in text.char_indices() {
        let weight = crate::ui::text_medium(&text[i..i + c.len_utf8()]);
        if let Some(last) = runs.last_mut()
            && last.font.weight == weight
        {
            last.len += c.len_utf8();
        } else {
            let mut run = style.clone();
            run.font.weight = weight;
            run.len = c.len_utf8();
            runs.push(run);
        }
    }
    let shaped = window
        .text_system()
        .shape_line(text.clone(), size, &runs, None);
    let mut offsets: Vec<_> = shaped
        .runs
        .iter()
        .flat_map(|run| run.glyphs.iter().map(|glyph| glyph.index))
        .collect();
    offsets.sort_unstable();
    offsets.dedup();
    let actual = shaped.width + spacing * offsets.len().saturating_sub(1) as f32;
    let heading = div()
        .id("new-session-heading")
        .role(gpui::Role::Heading)
        .mb(px(30.))
        .aria_label(text.clone());
    if actual > px(width) {
        return (
            heading
                .w(px(width))
                .h(height * 2.)
                .flex_shrink_0()
                .font(font)
                .text_size(size)
                .line_height(height)
                .text_center()
                .line_clamp(2)
                .text_color(color)
                .child(gpui::StyledText::new(text).with_runs(runs)),
            height.as_f32() * 2.,
        );
    }
    let layout = LineLayout {
        font_size: size,
        width: actual,
        ascent: shaped.ascent,
        descent: shaped.descent,
        len: text.len(),
        runs: shaped
            .runs
            .iter()
            .map(|run| ShapedRun {
                font_id: run.font_id,
                glyphs: run
                    .glyphs
                    .iter()
                    .cloned()
                    .map(|mut glyph| {
                        glyph.position.x +=
                            spacing * offsets.partition_point(|&i| i < glyph.index) as f32;
                        glyph
                    })
                    .collect(),
            })
            .collect(),
    };
    let ink = DecorationRun {
        len: text.len() as u32,
        color,
        underline: None,
        strikethrough: None,
        background_color: None,
    };
    let element = heading.w(actual).h(height).flex_shrink_0().child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                if let Err(error) = layout.paint(
                    bounds.origin,
                    height,
                    TextAlign::Left,
                    None,
                    &[ink],
                    window,
                    cx,
                ) {
                    eprintln!("Failed to paint the session heading: {error}");
                }
            },
        )
        .size_full(),
    );
    (element, height.as_f32())
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::{Date, Month};

    fn at(day: u8, hour: u8) -> OffsetDateTime {
        Date::from_calendar_date(2026, Month::December, day)
            .unwrap()
            .with_hms(hour, 0, 0)
            .unwrap()
            .assume_utc()
    }

    #[test]
    fn first_visit_and_weeklong_absence_take_precedence_over_time() {
        let now = at(14, 6);
        assert_eq!(now.weekday(), Weekday::Monday);
        assert_eq!(Moment::at(now, None), Moment::First);
        assert_eq!(Moment::at(now, Some(at(7, 6))), Moment::Back);
        assert_eq!(Moment::at(now, Some(at(7, 7))), Moment::Monday);
    }

    #[test]
    fn local_hours_and_special_days_match_the_renderer() {
        for (day, hour, expected) in [
            (14, 4, Moment::Late),
            (14, 5, Moment::Monday),
            (14, 12, Moment::Afternoon),
            (15, 5, Moment::Morning),
            (15, 17, Moment::Afternoon),
            (15, 18, Moment::Evening),
            (15, 22, Moment::Evening),
            (15, 23, Moment::Late),
            (18, 14, Moment::Friday),
            (19, 13, Moment::Weekend),
            (20, 23, Moment::Late),
        ] {
            let now = at(day, hour);
            assert_eq!(Moment::at(now, Some(now)), expected);
        }
    }

    #[test]
    fn only_the_period_greeting_and_welcome_back_name_the_user() {
        for moment in [
            Moment::Morning,
            Moment::Afternoon,
            Moment::Evening,
            Moment::Late,
            Moment::Back,
        ] {
            assert!(moment.line(0, true, Some("小林")).ends_with("，小林"));
            assert!(moment.line(0, false, Some("Sam")).ends_with(", Sam"));
            assert_eq!(moment.line(0, false, None).as_ref(), moment.lines()[0].0);
        }
        for moment in [
            Moment::First,
            Moment::Monday,
            Moment::Friday,
            Moment::Weekend,
        ] {
            assert_eq!(
                moment.line(0, true, Some("Ada")),
                moment.line(0, true, None)
            );
        }
        assert_eq!(
            Moment::Evening.line(1, false, Some("Ada")),
            Moment::Evening.line(1, false, None)
        );
    }

    #[test]
    fn repeated_renders_keep_a_line_and_reopening_changes_it() {
        let mut state = Greetings::default();
        let shown = Cell::default();
        let a = state.pick(Moment::Evening, &shown);
        assert_eq!(a, state.pick(Moment::Evening, &shown));
        let b = state.pick(Moment::Evening, &Cell::default());
        assert_ne!(a, b);
        assert_eq!(
            Moment::First.lines(),
            &[("Hi, I’m Oinas", "你好，我是 Oinas")]
        );
        assert_eq!(Moment::Weekend.lines().len(), 2);
        assert_eq!(Moment::Evening.lines().len(), 3);
    }
}
