//! The status line and jump button share a phase, including overlapping tools.
use crate::{
    Message,
    shell::glide::bezier,
    sidebar::agent_mark_color,
    ui::{Theme, col, icon, row},
};
use gpui::{
    Animation, AnimationExt as _, AnyElement, Bounds, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    canvas, div, fill, point, px, size,
};
use std::time::{Duration, Instant};

const WRITING_STALL: Duration = Duration::from_secs(6);
const LAUNCH_PERIOD_MS: u64 = 1680;
const LAUNCH_STEPS: usize = 28;

#[derive(Default)]
pub(super) struct Activity {
    writing: Option<(usize, usize, Instant)>,
    wake: Option<gpui::Task<()>>,
}

impl Activity {
    pub(super) fn prepend(&mut self, from: usize, count: usize) {
        if let Some((row, _, _)) = &mut self.writing
            && *row >= from
        {
            *row += count;
        }
    }

    fn remaining(&mut self, row: usize, bytes: usize, now: Instant) -> Duration {
        let previous = self.writing.get_or_insert((row, bytes, now));
        if previous.0 != row || (bytes != 0 && previous.1 != bytes) {
            *previous = (row, bytes, now);
        }
        WRITING_STALL.saturating_sub(now.saturating_duration_since(previous.2))
    }

    pub(super) fn phase(
        &mut self,
        index: usize,
        session: &crate::session::Session,
        cx: &mut gpui::Context<crate::Workbench>,
    ) -> Option<Phase> {
        let phase = if session.waiting {
            Some(Phase::Waiting)
        } else if session.is_starting() {
            Some(Phase::Starting)
        } else if session.running {
            Some(Phase::running(
                &session.messages,
                session.host_info.thinking_tokens.is_some(),
            ))
        } else {
            None
        };
        let (Some(Phase::Writing), Some(Message::Assistant(text))) =
            (phase, session.messages.last())
        else {
            self.writing = None;
            self.wake = None;
            return phase;
        };
        let delay = self.remaining(session.messages.len() - 1, text.len(), Instant::now());
        if delay.is_zero() {
            self.wake = None;
            return Some(Phase::Working);
        }
        // Recheck on the existing deadline instead of creating a timer for
        // every chunk. This also works with reduced motion and no frame loop.
        if self.wake.is_none() {
            self.wake = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(track) = this.thread.sessions.get_mut(index) {
                        track.activity.wake = None;
                        cx.notify();
                    }
                });
            }));
        }
        phase
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Phase {
    Starting,
    Working,
    Thinking,
    Writing,
    Execute(usize),
    Read(usize),
    Edit(usize),
    Fetch(usize),
    Search,
    Deck,
    Waiting,
}

impl Phase {
    pub(super) fn running(messages: &[Message], estimating_thought: bool) -> Self {
        let mut phase = None;
        let mut count = 0;
        for msg in messages.iter().rev().take(64) {
            let Message::Tool {
                info: Some(info), ..
            } = msg
            else {
                break;
            };
            if !matches!(info.status.as_str(), "pending" | "in_progress") {
                continue;
            }
            let kind = match info.display_kind() {
                "delete" | "move" => "edit",
                kind => kind,
            };
            if *phase.get_or_insert(kind) == kind {
                count += 1;
            }
        }
        match phase {
            Some("read") => Self::Read(count),
            Some("edit") => Self::Edit(count),
            Some("execute") => Self::Execute(count),
            Some("search") => Self::Search,
            Some("fetch") => Self::Fetch(count),
            Some(_) => Self::Working,
            None if estimating_thought => Self::Thinking,
            None => match messages.last() {
                Some(Message::Assistant(_)) => Self::Writing,
                Some(Message::Tool {
                    title, info: None, ..
                }) if super::cards::is_thought_title(title) => Self::Thinking,
                Some(Message::Deck) => Self::Deck,
                _ => Self::Working,
            },
        }
    }

    pub(super) fn label(self, t: Theme) -> SharedString {
        match self {
            Self::Execute(n) if t.zh => format!("正在运行 {n} 条命令").into(),
            Self::Read(n) if t.zh => format!("正在读取 {n} 个文件").into(),
            Self::Edit(n) if t.zh => format!("正在编辑 {n} 个文件").into(),
            Self::Fetch(n) if t.zh => format!("正在获取 {n} 个网页").into(),
            Self::Execute(1) => "Running a command".into(),
            Self::Read(1) => "Reading a file".into(),
            Self::Edit(1) => "Editing a file".into(),
            Self::Fetch(1) => "Fetching a page".into(),
            Self::Execute(n) => format!("Running {n} commands").into(),
            Self::Read(n) => format!("Reading {n} files").into(),
            Self::Edit(n) => format!("Editing {n} files").into(),
            Self::Fetch(n) => format!("Fetching {n} pages").into(),
            Self::Search => t.tr("Searching", "正在搜索").into(),
            Self::Thinking => t.tr("Thinking", "正在思考").into(),
            Self::Writing => t.tr("Writing", "正在回复").into(),
            Self::Deck => t.tr("Updating deck", "正在更新演示文稿").into(),
            Self::Starting => t.tr("Starting session", "正在拉起会话").into(),
            Self::Working => t.tr("Working", "处理中").into(),
            Self::Waiting => t.tr("Waiting for input", "等待回复").into(),
        }
    }

    fn period_ms(self) -> u64 {
        match self {
            Self::Thinking => 2000,
            Self::Writing => 1800,
            Self::Read(_) => 1500,
            Self::Starting => 1440,
            Self::Edit(_) | Self::Waiting => 1400,
            Self::Fetch(_) => 1200,
            Self::Search => 1600,
            _ => 960,
        }
    }

    // Match the upstream turn-dot-patterns.ts timing on the shared 60 ms beat.
    fn opacity(self, cell: usize, phase: f32) -> f32 {
        const RING: [usize; 9] = [0, 1, 2, 7, 0, 3, 6, 5, 4];
        const TWINKLE: [f32; 9] = [0., 0.53, 0.21, 0.78, 0.37, 0.91, 0.12, 0.66, 0.45];
        let x = (cell % 3) as f32;
        let y = (cell / 3) as f32;
        let ease = |p: f32| bezier(p.clamp(0., 1.), [0.42, 0., 0.58, 1.]);
        let trail = |start: f32| 1. - ((phase - start).rem_euclid(1.) / 0.4).min(1.);
        let level = match self {
            Self::Starting => trail((x - 1.).hypot(y - 1.) / 2.2),
            Self::Thinking => ease(1. - ((phase + TWINKLE[cell]).fract() - 0.15).abs() / 0.15),
            Self::Writing => {
                let p = (phase - cell as f32 * 0.05).rem_euclid(1.);
                ((0.62 - p) / 0.07).clamp(0., 1.)
            }
            Self::Read(_) => trail((y * 1.2 + x * 0.3) / 3.6),
            Self::Fetch(_) => trail((x - 1.).hypot(y - 1.) / 2.6),
            Self::Edit(_) => ease(1. - (2. * (phase + (cell % 2) as f32 * 0.5).fract() - 1.).abs()),
            Self::Search => {
                let stops = if x == 1. {
                    [0.22, 0.36, 1., 0.36, 0.22, 0.36, 1., 0.36, 0.22]
                } else {
                    [1., 0.74, 0.22, 0.22, 0.22, 0.22, 0.22, 0.74, 1.]
                };
                let step = (phase - if x == 2. { 0.5 } else { 0. }).rem_euclid(1.) * 8.;
                let i = (step as usize).min(7);
                return stops[i] + (stops[i + 1] - stops[i]) * (step - i as f32);
            }
            Self::Waiting if cell == 4 => 1.,
            Self::Waiting => 0.,
            _ if cell == 4 => 0.,
            _ => trail(RING[cell] as f32 / 8.),
        };
        (22. + 78. * level).round() / 100.
    }

    pub(super) fn dots(
        self,
        id: impl Into<gpui::ElementId>,
        t: Theme,
        edge: f32,
        color: Hsla,
    ) -> AnyElement {
        self.scaled_dots(id, t, edge, color, 1.)
    }

    pub(super) fn scaled_dots(
        self,
        id: impl Into<gpui::ElementId>,
        t: Theme,
        edge: f32,
        color: Hsla,
        scale: f32,
    ) -> AnyElement {
        let grid = move |phase: f32| {
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let jump = edge == 16.;
                    let step = if jump { 5. * scale } else { edge / 3. };
                    for i in 0..9 {
                        let pulse = i == 4 && self == Self::Waiting;
                        let alpha =
                            if jump && i == 4 && matches!(self, Self::Working | Self::Execute(_)) {
                                1.
                            } else if t.reduce_motion && !pulse {
                                0.22
                            } else {
                                self.opacity(i, phase)
                            };
                        let beat = if pulse {
                            1. - (2. * phase - 1.).abs()
                        } else {
                            0.
                        };
                        let diameter = px(if jump {
                            3.2 * scale * (1. + 0.45 * beat)
                        } else {
                            step * 0.7
                        });
                        let offset =
                            |v: usize| px(edge / 2. + step * (v as f32 - 1.)) - diameter / 2.;
                        let origin = bounds.origin + point(offset(i % 3), offset(i / 3));
                        let dot = Bounds::new(origin, size(diameter, diameter));
                        window.paint_quad(
                            fill(dot, color.opacity(alpha)).corner_radii(diameter / 2.),
                        );
                    }
                },
            )
            .size_full()
        };
        let base = div().size(px(edge)).flex_none();
        if t.reduce_motion {
            return base.child(grid(0.)).into_any_element();
        }
        // Three cycles keep periods such as 1400 ms exact without drifting off beat.
        let beat = if self == Self::Waiting { 50 } else { 60 };
        let cycles = if self.period_ms().is_multiple_of(beat) {
            1
        } else {
            3
        };
        let duration = self.period_ms() * cycles;
        base.with_animation(
            id,
            Animation::new(Duration::from_millis(duration))
                .repeat_synced()
                .with_steps((duration / beat) as usize),
            move |el, p| el.child(grid((p * cycles as f32).fract())),
        )
        .into_any_element()
    }
}

pub(super) fn glint(label: SharedString, t: Theme) -> AnyElement {
    shimmer(label, "thread-status-shimmer", 1620, t)
}

pub(super) fn tool_label(label: SharedString, running: bool, index: usize, t: Theme) -> AnyElement {
    // A tool may supply a long command as its name. Keep glints to short labels.
    if !running || t.reduce_motion || label.is_empty() || label.len() > 96 {
        return label.into_any_element();
    }
    shimmer(label, ("tool-glint", index), 1400, t)
}

fn shimmer_opacity(index: usize, count: usize, progress: f32) -> f32 {
    // Let the band just clear the first and last characters at the loop seam.
    let radius = 0.4 * count as f32;
    let centre = progress * (count as f32 - 1. + 2. * radius) - radius;
    let weight = (1. - (index as f32 - centre).abs() / radius).max(0.);
    // Smooth both the peak and the edges. Keep some ink even on dark themes.
    0.8 * weight * weight * (3. - 2. * weight)
}

fn shimmer(label: SharedString, id: impl Into<gpui::ElementId>, ms: u64, t: Theme) -> AnyElement {
    let shine = t.c("thread-shimmer");
    let count = label.chars().count();
    div()
        .min_w_0()
        .truncate()
        .with_animation(
            id,
            Animation::new(Duration::from_millis(ms)).repeat_synced(),
            move |el, progress| {
                let highlights =
                    label
                        .char_indices()
                        .enumerate()
                        .filter_map(|(i, (offset, ch))| {
                            let alpha = shimmer_opacity(i, count, progress);
                            (alpha > 0.).then(|| {
                                (
                                    offset..offset + ch.len_utf8(),
                                    gpui::HighlightStyle {
                                        color: Some(shine.opacity(alpha)),
                                        ..Default::default()
                                    },
                                )
                            })
                        });
                el.child(gpui::StyledText::new(label.clone()).with_highlights(highlights))
            },
        )
        .into_any_element()
}

pub(crate) fn render_working_dots(
    id: impl Into<gpui::ElementId>,
    t: Theme,
    edge: f32,
    color: Hsla,
) -> AnyElement {
    Phase::Working.dots(id, t, edge, color)
}

pub(crate) fn render_edit_dots(
    id: impl Into<gpui::ElementId>,
    t: Theme,
    edge: f32,
    color: Hsla,
) -> AnyElement {
    Phase::Edit(1).dots(id, t, edge, color)
}

pub(crate) fn render_thinking_dots(
    id: impl Into<gpui::ElementId>,
    t: Theme,
    edge: f32,
    color: Hsla,
) -> AnyElement {
    Phase::Thinking.dots(id, t, edge, color)
}

pub(crate) fn render_starting_dots(
    id: impl Into<gpui::ElementId>,
    t: Theme,
    edge: f32,
    color: Hsla,
) -> AnyElement {
    Phase::Starting.dots(id, t, edge, color)
}

fn launch_halo(phase: f32) -> (f32, f32) {
    let p = phase.clamp(0., 1.);
    if p >= 0.78 {
        return (1., 0.);
    }
    let active = p / 0.78;
    let grow = bezier(active, [0.22, 1., 0.36, 1.]);
    let scale = 0.74 + 0.26 * grow;
    let alpha = if active < 0.20 {
        0.28 * bezier(active / 0.20, [0.25, 0.1, 0.25, 1.])
    } else {
        0.28 * (1. - bezier((active - 0.20) / 0.80, [0.4, 0., 0.2, 1.]))
    };
    (scale, alpha)
}

fn launch_bar(phase: f32) -> (f32, f32) {
    let p = (phase.clamp(0., 1.) / 0.88).clamp(0., 1.);
    let end = bezier(p, [0.22, 0.85, 0.36, 1.]).clamp(0., 1.);
    let start = bezier(((p - 0.22) / 0.78).clamp(0., 1.), [0.42, 0., 0.58, 1.]).clamp(0., end);
    (start, end)
}

fn session_starting_subtitle(agent_name: &str, preparing_worktree: bool, t: Theme) -> SharedString {
    let generic = agent_name.is_empty() || agent_name == "The agent" || agent_name == "智能体";
    if preparing_worktree {
        if generic {
            t.tr(
                "Preparing worktree and session",
                "正在准备 Worktree 与会话环境",
            )
            .into()
        } else if t.zh {
            format!("正在准备 Worktree 与 {agent_name} 会话").into()
        } else {
            format!("Preparing worktree and {agent_name}").into()
        }
    } else if generic {
        t.tr(
            "Initializing session, almost ready",
            "正在初始化会话环境，马上就好",
        )
        .into()
    } else if t.zh {
        format!("正在初始化 {agent_name}，马上就好").into()
    } else {
        format!("Initializing {agent_name}, almost ready").into()
    }
}

pub(super) fn render_session_starting(
    session_ix: usize,
    agent_mark: &'static str,
    agent_name: SharedString,
    preparing_worktree: bool,
    content_width: f32,
    t: Theme,
) -> AnyElement {
    let scale = t.ui_scale();
    let title = Phase::Starting.label(t);
    let subtitle = session_starting_subtitle(agent_name.as_ref(), preparing_worktree, t);
    let aria: SharedString = format!("{title} · {subtitle}").into();
    let fox = t.c("thread-fox");

    let emblem_size = 38. * scale;
    let well_size = 28. * scale;
    let mark_size = 15. * scale;
    let halo: AnyElement = if t.reduce_motion {
        div()
            .size(px(34. * scale))
            .rounded_full()
            .bg(t.c("thread-fox-halo"))
            .into_any_element()
    } else {
        // Stepped 60 ms beat synced with the progress sweep: 1 quad paint, no layout work.
        div()
            .size_full()
            .with_animation(
                ("session-launch-halo", session_ix),
                Animation::new(Duration::from_millis(LAUNCH_PERIOD_MS))
                    .repeat_synced()
                    .with_steps(LAUNCH_STEPS),
                move |el, phase| {
                    let (ratio, alpha) = launch_halo(phase);
                    el.child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                if alpha <= 0.002 {
                                    return;
                                }
                                let diameter = bounds.size.width.min(bounds.size.height) * ratio;
                                let radius = diameter / 2.;
                                let origin = bounds.center() - point(radius, radius);
                                let ring = Bounds::new(origin, size(diameter, diameter));
                                window.paint_quad(
                                    fill(ring, fox.opacity(alpha)).corner_radii(radius),
                                );
                            },
                        )
                        .size_full(),
                    )
                },
            )
            .into_any_element()
    };

    let emblem = div()
        .relative()
        .size(px(emblem_size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(halo),
        )
        .child(
            div()
                .relative()
                .size(px(well_size))
                .rounded_full()
                .bg(t.c(if t.dark { "bg-subtle" } else { "bg-surface" }))
                .border_1()
                .border_color(t.c("thread-line"))
                .flex()
                .items_center()
                .justify_center()
                .child(icon(agent_mark, mark_size, agent_mark_color(agent_mark, t))),
        );

    let bar_fill: AnyElement = if t.reduce_motion {
        div()
            .h_full()
            .w_1_3()
            .mx_auto()
            .rounded_full()
            .bg(fox.opacity(0.4))
            .into_any_element()
    } else {
        div()
            .size_full()
            .with_animation(
                ("session-launch-bar", session_ix),
                Animation::new(Duration::from_millis(LAUNCH_PERIOD_MS))
                    .repeat_synced()
                    .with_steps(LAUNCH_STEPS),
                move |el, phase| {
                    let (start, end) = launch_bar(phase);
                    el.child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                let span = end - start;
                                if span <= 0.004 || bounds.size.width <= px(0.) {
                                    return;
                                }
                                let x = bounds.origin.x + bounds.size.width * start;
                                let remaining = (bounds.right() - x).max(px(0.));
                                let width = (bounds.size.width * span).max(px(4.)).min(remaining);
                                if width <= px(0.) {
                                    return;
                                }
                                let rect = Bounds::new(
                                    point(x, bounds.origin.y),
                                    size(width, bounds.size.height),
                                );
                                window.paint_quad(
                                    fill(rect, fox.opacity(0.85))
                                        .corner_radii(bounds.size.height / 2.),
                                );
                            },
                        )
                        .size_full(),
                    )
                },
            )
            .into_any_element()
    };

    let progress_track = div()
        .w_full()
        .h(px(2.5))
        .rounded_full()
        .bg(t.c("thread-line"))
        .overflow_hidden()
        .child(bar_fill);

    let card_width = content_width.min(344.);
    let card = col()
        .id(("session-launching", session_ix))
        .role(gpui::Role::Status)
        .aria_label(aria)
        .w(px(card_width))
        .max_w_full()
        .px(px(18.))
        .py(px(15.))
        .gap(px(11.))
        .rounded(px(14.))
        .border_1()
        .border_color(t.c("thread-line-strong"))
        .bg(if t.dark {
            t.c("bg-surface")
        } else {
            t.c("bg-subtle").opacity(0.65)
        })
        .child(
            row().w_full().min_w_0().gap(px(12.)).child(emblem).child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.5 * scale))
                            .line_height(px(19. * scale))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("thread-ink"))
                            .child(title),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12. * scale))
                            .line_height(px(16. * scale))
                            .text_color(t.c("thread-muted"))
                            .child(subtitle),
                    ),
            ),
        )
        .child(progress_track);

    let card: AnyElement = if t.reduce_motion {
        card.into_any_element()
    } else {
        card.with_animation(
            ("session-launch-enter", session_ix),
            Animation::new(Duration::from_millis(180)),
            |el, p| el.opacity(bezier(p, [0.25, 0.1, 0.25, 1.])),
        )
        .into_any_element()
    };

    div()
        .size_full()
        .min_h_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .px(px(16.))
        .pb(px(28.))
        .child(crate::ui::test_target(div().max_w_full(), "session-launching").child(card))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shimmer_crosses_short_labels_smoothly_and_clears_the_loop_seam() {
        for count in [1, 4, 7, 24] {
            let mut previous_peak = 0;
            for i in 0..count {
                let sample = |frame: usize| shimmer_opacity(i, count, frame as f32 / 84.);
                assert!(sample(0) < 0.001 && sample(84) < 0.001);
                let mut peak = 0;
                // A 1400 ms tool glint spans 84 frames at 60 Hz.
                for frame in 1..=84 {
                    assert!((sample(frame) - sample(frame - 1)).abs() < 0.07);
                    if sample(frame) > sample(peak) {
                        peak = frame;
                    }
                }
                assert!(peak > previous_peak && (0.7..0.9).contains(&sample(peak)));
                previous_peak = peak;
            }
        }
    }

    #[test]
    fn writing_timeout_tracks_prose_growth_not_redraws_or_older_pages() {
        let now = Instant::now();
        let mut activity = Activity::default();
        let at = |ms| now + Duration::from_millis(ms);
        assert_eq!(activity.remaining(2, 8, now), WRITING_STALL);
        assert_eq!(activity.remaining(2, 8, at(5999)), Duration::from_millis(1));
        activity.prepend(0, 100);
        assert_eq!(activity.remaining(102, 8, at(6000)), Duration::ZERO);
        assert_eq!(activity.remaining(102, 9, at(6500)), WRITING_STALL);
        assert_eq!(activity.remaining(102, 0, at(12500)), Duration::ZERO);
        assert_eq!(activity.remaining(104, 9, at(12500)), WRITING_STALL);
    }

    #[test]
    fn working_dots_travel_clockwise_with_a_dim_centre_and_fading_tail() {
        for (step, cell) in [0, 1, 2, 5, 8, 7, 6, 3].into_iter().enumerate() {
            let phase = step as f32 / 8.;
            assert_eq!(Phase::Working.opacity(cell, phase), 1.);
            assert_eq!(Phase::Working.opacity(4, phase), 0.22);
        }
        assert_eq!(Phase::Working.opacity(3, 0.), 0.76);
        assert_eq!(Phase::Working.opacity(0, 0.5), 0.22);
    }

    #[test]
    fn phase_patterns_keep_their_distinct_peaks() {
        assert_eq!(Phase::Starting.opacity(4, 0.), 1.);
        assert_eq!(Phase::Thinking.opacity(0, 0.15), 1.);
        assert_eq!(Phase::Read(1).opacity(3, 1.2 / 3.6), 1.);
        assert_eq!(Phase::Edit(1).opacity(0, 0.5), 1.);
        assert_eq!(Phase::Edit(1).opacity(1, 0.5), 0.22);
        assert_eq!(Phase::Search.opacity(1, 0.25), 1.);
        assert_eq!(Phase::Search.opacity(2, 0.5), 1.);
        assert_eq!(Phase::Fetch(1).opacity(4, 0.), 1.);
        assert_eq!(Phase::Writing.opacity(8, 0.4), 1.);
        assert_eq!(Phase::Waiting.opacity(4, 0.5), 1.);
    }

    #[test]
    fn phases_follow_live_work_without_counting_completed_or_previous_steps() {
        let tool = |kind: &str, status: &str| Message::Tool {
            title: String::new(),
            body: String::new(),
            expanded: false,
            info: Some(std::sync::Arc::new(crate::session::ToolInfo {
                kind: kind.to_owned(),
                status: status.to_owned(),
                path: None,
                changes: vec![],
                ..Default::default()
            })),
        };
        let mut messages = vec![tool("edit", "pending"), Message::User("go".into())];
        assert_eq!(Phase::running(&messages, false), Phase::Working);
        assert_eq!(Phase::running(&messages, true), Phase::Thinking);
        messages.extend([
            tool("edit", "in_progress"),
            tool("read", "in_progress"),
            tool("delete", "pending"),
            tool("move", "completed"),
        ]);
        assert_eq!(Phase::running(&messages, false), Phase::Edit(2));
        messages.push(Message::Assistant("hi".into()));
        assert_eq!(Phase::running(&messages, false), Phase::Writing);
    }

    #[test]
    fn session_launch_curves_stay_bounded_smooth_and_clear_the_loop_seam() {
        let mut max_alpha = 0.0_f32;
        let mut max_span = 0.0_f32;
        for step in 0..=LAUNCH_STEPS {
            let phase = step as f32 / LAUNCH_STEPS as f32;
            let (scale, alpha) = launch_halo(phase);
            assert!((0.74..=1.0).contains(&scale), "scale={scale}");
            assert!((0.0..=0.281).contains(&alpha), "alpha={alpha}");
            max_alpha = max_alpha.max(alpha);

            let (start, end) = launch_bar(phase);
            assert!(
                (0.0..=1.0).contains(&start) && (0.0..=1.0).contains(&end) && start <= end,
                "bar=({start}, {end})"
            );
            max_span = max_span.max(end - start);
        }
        assert!(max_alpha > 0.2);
        assert!(max_span > 0.3);
        assert_eq!(launch_halo(0.0).1, 0.0);
        assert_eq!(launch_halo(0.8), (1.0, 0.0));
        assert_eq!(launch_halo(1.0), (1.0, 0.0));
        assert_eq!(launch_bar(0.0), (0.0, 0.0));
        assert_eq!(launch_bar(0.9), (1.0, 1.0));
        assert_eq!(launch_bar(1.0), (1.0, 1.0));
    }

    #[test]
    fn starting_phase_labels_and_subtitles_cover_both_languages_and_worktree() {
        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme { zh: true, ..en };
        assert_eq!(Phase::Starting.label(en), "Starting session");
        assert_eq!(Phase::Starting.label(zh), "正在拉起会话");
        assert_eq!(
            session_starting_subtitle("Codex", false, zh),
            "正在初始化 Codex，马上就好"
        );
        assert_eq!(
            session_starting_subtitle("Codex", false, en),
            "Initializing Codex, almost ready"
        );
        assert_eq!(
            session_starting_subtitle("Codex", true, zh),
            "正在准备 Worktree 与 Codex 会话"
        );
        assert_eq!(
            session_starting_subtitle("Codex", true, en),
            "Preparing worktree and Codex"
        );
        assert_eq!(
            session_starting_subtitle("智能体", false, zh),
            "正在初始化会话环境，马上就好"
        );
        assert_eq!(
            session_starting_subtitle("The agent", true, en),
            "Preparing worktree and session"
        );
    }
}
