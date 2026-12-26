use std::cell::OnceCell;

use gpui::{
    App, BoxShadow, ClickEvent, Context, Deferred, Div, ElementId, FocusHandle, FontWeight, Hsla,
    IntoElement, KeyDownEvent, MouseButton, ScrollHandle, Stateful, Window, deferred, div,
    linear_color_stop, linear_gradient, point, prelude::*, px, relative, rgba, transparent_black,
};

use crate::{
    Page, Pane, Workbench,
    ui::{Theme, col, icon, row},
};

// The Q4 example was captured on a light canvas. The stage itself is live.
const THUMBNAIL_ASPECT: f32 = 1280. / 800.;
const COVER_PANEL_HEIGHT: f32 = 266.;
const COVER_INSET: f32 = 0.07;
const COVER_TOP: f32 = 18.;
const STRIP_HEIGHT: f32 = 54.;
const STRIP_GAP: f32 = 14.;
const STRIP_THUMB_WIDTH: f32 = 74.;
const NOTES_HEIGHT: f32 = 102.;
const NOTES_GAP: f32 = 12.;
const NARROW_WIDTH: f32 = 640.;

const SLIDE_PAPER_FROM: u32 = 0xffffffff;
const SLIDE_PAPER_TO: u32 = 0xf7f6f2ff;
const SLIDE_DARK_FROM: u32 = 0x1c1b20ff;
const SLIDE_DARK_TO: u32 = 0x141316ff;

const SLIDE_TITLE_LIGHT: u32 = 0x111113ff;
const SLIDE_TITLE_DARK: u32 = 0xf7f7f9ff;
const SLIDE_SUB_LIGHT: u32 = 0x575554ff;
const SLIDE_SUB_DARK: u32 = 0xb8b7bdff;
const SLIDE_MUTED_LIGHT: u32 = 0x7a7875ff;
const SLIDE_MUTED_DARK: u32 = 0x86858dff;

const PILL_NEUTRAL_BG_LIGHT: u32 = 0xecebe8ff;
const PILL_NEUTRAL_FG_LIGHT: u32 = 0x242427ff;
const PILL_NEUTRAL_BG_DARK: u32 = 0x2a2a2dff;
const PILL_NEUTRAL_FG_DARK: u32 = 0xe7e7ebff;

const DECK_FOX_LIGHT: u32 = 0xf15618ff;
const DECK_FOX_DARK: u32 = 0xff6b2cff;
const DECK_FOX_MID: u32 = 0xfb8e3eff;
const DECK_FOX_END_LIGHT: u32 = SLIDE_PAPER_TO;
const DECK_FOX_END_DARK: u32 = SLIDE_DARK_TO;
const DECK_PILL_BG_LIGHT: u32 = 0xf7e1d8ff;
const DECK_PILL_FG_LIGHT: u32 = 0xd84e17ff;
const DECK_PILL_BG_DARK: u32 = 0x432219ff;
const DECK_PILL_FG_DARK: u32 = 0xff8b57ff;

const VIZ_CARD_LIGHT: u32 = 0xf3f1edff;
const VIZ_CARD_DARK: u32 = 0x212026ff;
const VIZ_TRACK_LIGHT: u32 = 0xe7e5e0ff;
const VIZ_TRACK_DARK: u32 = 0x2d2c33ff;
const VIZ_BASE_LIGHT: u32 = 0xcfcac2ff;
const VIZ_BASE_DARK: u32 = 0x45444dff;
const VIZ_SHIELD_LIGHT: u32 = 0x2a78d6ff;
const VIZ_SHIELD_DARK: u32 = 0x5b9affff;

const THEATER_STAGE_BG: u32 = 0x0d0d10ff;
const THEATER_BAR_BG: u32 = 0x1b1b20eb;
const THEATER_BORDER: u32 = 0xffffff22;
const THEATER_TEXT: u32 = 0xf2f2f5ff;
const THEATER_MUTED: u32 = 0x9e9ea8ff;

const SLIDE_COUNT: usize = 7;
const SLIDE_ASPECT: f32 = 16.0 / 9.0;
const BASE_SLIDE_W: f32 = 376.0;
const ACTUAL_SLIDE_W: f32 = 672.0;
const ZOOM_STEPS: [u16; 6] = [75, 90, 100, 115, 130, 150];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ViewerMode {
    #[default]
    View,
    Comment,
    Edit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum FitMode {
    #[default]
    Auto,
    Screen,
    Width,
    Actual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenMenu {
    Mode,
    TopMore,
    DockFit,
    DockMore,
}

#[derive(Default)]
pub(crate) struct DeckState {
    current: usize,
    mode: ViewerMode,
    fit: FitMode,
    zoom_offset: i8,
    grid: bool,
    grid_picked: usize,
    hide_strip: bool,
    show_notes: bool,
    presenting: bool,
    menu: Option<OpenMenu>,
    resolved_threads: [bool; 2],
    open_thread: Option<usize>,
    focus: OnceCell<FocusHandle>,
    stage_scroll: ScrollHandle,
    strip_scroll: ScrollHandle,
    grid_scroll: ScrollHandle,
}

struct ReviewThread {
    id: usize,
    slide: usize,
    x_pct: f32,
    y_pct: f32,
    author: &'static str,
    anchor_en: &'static str,
    anchor_zh: &'static str,
    body_en: &'static str,
    body_zh: &'static str,
}

const REVIEW_THREADS: [ReviewThread; 2] = [
    ReviewThread {
        id: 1,
        slide: 1,
        x_pct: 0.78,
        y_pct: 0.44,
        author: "Alex Chen",
        anchor_en: "Week-8 · 64.2%",
        anchor_zh: "第 8 周 · 64.2%",
        body_en: "Confirm December holiday sign-ups are excluded from the W8 denominator.",
        body_zh: "确认 12 月末节假日新注册样本是否已从第 8 周留存分母剔除。",
    },
    ReviewThread {
        id: 2,
        slide: 3,
        x_pct: 0.43,
        y_pct: 0.56,
        author: "Claude Opus 4.6",
        anchor_en: "Week 3 · UTC shield",
        anchor_zh: "第 3 周 · 时区护盾",
        body_en: "Verified against timezone audit logs: 0 false midnight resets across trips.",
        body_zh: "已与时区边界审计日志交叉核对：跨时区零点切换误清零为 0 次。",
    },
];

#[derive(Clone, Copy)]
enum SlideVisual {
    HeroOverview,
    CohortBars(&'static [(&'static str, u8, u8); 6]),
    HabitProgress(&'static [(&'static str, &'static str, u8); 4]),
    StreakHeatmap(&'static [[u8; 7]; 4]),
    ChurnKpis(&'static [(&'static str, &'static str, &'static str); 3]),
    ExportFunnel(&'static [(&'static str, &'static str, u8); 3]),
    RoadmapRows(&'static [(&'static str, &'static str, &'static str, bool); 3]),
}

struct SlideSpec {
    number: usize,
    section: &'static str,
    short_title: &'static str,
    title_1: &'static str,
    title_2: &'static str,
    subtitle: &'static str,
    pills: [&'static str; 2],
    accent_pill: &'static str,
    bar_split: f32,
    visual: SlideVisual,
    notes_en: &'static str,
    notes_zh: &'static str,
}

const COHORT_DATA: [(&str, u8, u8); 6] = [
    ("W1", 94, 88),
    ("W2", 84, 74),
    ("W3", 78, 66),
    ("W4", 73, 60),
    ("W6", 68, 55),
    ("W8", 64, 52),
];

const HABIT_DATA: [(&str, &str, u8); 4] = [
    ("Read 20p", "7 / 7 · 100%", 100),
    ("Deep work", "7 / 7 · 100%", 100),
    ("Strength", "6 / 7 · 86%", 86),
    ("Journaling", "5 / 7 · 71%", 71),
];

const HEATMAP_DATA: [[u8; 7]; 4] = [
    [2, 2, 1, 0, 2, 2, 3],
    [2, 3, 2, 2, 3, 2, 3],
    [3, 2, 4, 3, 3, 2, 3],
    [3, 3, 2, 3, 3, 3, 3],
];

const CHURN_KPIS: [(&str, &str, &str); 3] = [
    ("61%", "Grace recovery", "Logged before 09:00"),
    ("-38%", "Weekend drop", "Sat–Sun flexible goal"),
    ("2.4x", "Day-14 survival", "Paired anchor ritual"),
];

const EXPORT_FUNNEL: [(&str, &str, u8); 3] = [
    ("Weekly recap opened", "4,240 users · 88%", 88),
    ("Streak card shared", "1,494 users · 31%", 31),
    ("CSV / JSON archive", "916 users · 19%", 19),
];

const ROADMAP_ROWS: [(&str, &str, &str, bool); 3] = [
    ("JAN", "Smart evening cue window", "Ready · v2.5", true),
    ("FEB", "Shared accountability rings", "In design", false),
    ("MAR", "Offline sync & widget v2", "Planned", false),
];

const SLIDES: [SlideSpec; SLIDE_COUNT] = [
    SlideSpec {
        number: 1,
        section: "OVERVIEW",
        short_title: "Q4 Habit Retention & Weekly Streaks",
        title_1: "Q4 Habit Retention",
        title_2: "& Weekly Streaks",
        subtitle: "28 of 35 check-ins hit · +16% vs last week",
        pills: ["Read 20p · 100%", "Deep work · 100%"],
        accent_pill: "24d streak",
        bar_split: 0.5,
        visual: SlideVisual::HeroOverview,
        notes_en: "Open with the +16% week-over-week jump after local-midnight streak protection shipped.",
        notes_zh: "开场强调上线本地零点连胜保护后，周打卡完成率环比提升 16%。",
    },
    SlideSpec {
        number: 2,
        section: "COHORT CURVE",
        short_title: "Week-8 Retention Lifted to 64.2%",
        title_1: "Week-8 Retention",
        title_2: "Lifted to 64.2%",
        subtitle: "Oct–Dec cohort (n = 4,820) · +11.8 pts over Q3 baseline",
        pills: ["D30 · 73.4%", "D60 · 64.2%"],
        accent_pill: "+11.8 pts vs Q3",
        bar_split: 0.64,
        visual: SlideVisual::CohortBars(&COHORT_DATA),
        notes_en: "Compare orange Q4 bars against gray Q3 baseline: early Day 10–17 churn fell by a third.",
        notes_zh: "对比橙色 Q4 与灰色 Q3 基线：第 10–17 天的早期断签流失下降了三分之一。",
    },
    SlideSpec {
        number: 3,
        section: "HABIT BREAKDOWN",
        short_title: "Daily Check-Ins by Core Habit",
        title_1: "Daily Check-Ins by",
        title_2: "Core Habit Category",
        subtitle: "28 of 35 weekly slots completed · 80.0% overall hit rate",
        pills: ["Morning · 92%", "Evening · 74%"],
        accent_pill: "28 / 35 slots",
        bar_split: 0.80,
        visual: SlideVisual::HabitProgress(&HABIT_DATA),
        notes_en: "Morning rituals stay near-perfect; evening journaling dips on Thursdays and Sundays.",
        notes_zh: "晨间锚点习惯几乎满勤；晚间记录在周四与周日出现回落，需要弹性提醒支撑。",
    },
    SlideSpec {
        number: 4,
        section: "STREAK HEATMAP",
        short_title: "24-Day Unbroken Chain & Shield",
        title_1: "24-Day Unbroken Chain",
        title_2: "& Timezone Shield",
        subtitle: "Zero UTC-offset rollover drops since v2.4 calendar patch",
        pills: ["Active · 24d", "Shields · 1 used"],
        accent_pill: "0 tz rollbacks",
        bar_split: 0.86,
        visual: SlideVisual::StreakHeatmap(&HEATMAP_DATA),
        notes_en: "Blue cell in Week 3 marks an automatic travel shield during a UTC+8 to UTC-8 flight.",
        notes_zh: "第 3 周蓝色格代表跨 UTC+8 至 UTC-8 航班期间自动触发的时区连胜护盾。",
    },
    SlideSpec {
        number: 5,
        section: "CHURN SIGNALS",
        short_title: "Why Streaks Break & Grace Lift",
        title_1: "Why Streaks Break",
        title_2: "& Grace Window Lift",
        subtitle: "2-hour morning grace window recovered 61% of missed nights",
        pills: ["2h grace · +61%", "Weekend · -38%"],
        accent_pill: "2.4x survival",
        bar_split: 0.68,
        visual: SlideVisual::ChurnKpis(&CHURN_KPIS),
        notes_en: "Letting users log last night's reading before 9 AM stopped single-miss abandonment.",
        notes_zh: "允许次日早 9 点前补记前一晚阅读打卡后，单次漏签引发的弃用显著下降。",
    },
    SlideSpec {
        number: 6,
        section: "EXPORT & SHARING",
        short_title: "Weekly Report Cards & Exports",
        title_1: "Weekly Report Cards",
        title_2: "& CSV / JSON Exports",
        subtitle: "31% of active trackers share or archive weekly summaries",
        pills: ["Open rate · 88%", "Export · 5/6 done"],
        accent_pill: "31% share rate",
        bar_split: 0.74,
        visual: SlideVisual::ExportFunnel(&EXPORT_FUNNEL),
        notes_en: "CSV & JSON export (5/6 tasks complete in pinned session) anchors power-user retention.",
        notes_zh: "置顶会话中已完成 5/6 的 CSV 与 JSON 导出功能直接服务重度数据用户的长期留存。",
    },
    SlideSpec {
        number: 7,
        section: "Q1 ROADMAP",
        short_title: "Q1 Retention Targets & Priorities",
        title_1: "Q1 Retention Targets",
        title_2: "& Shipped Priorities",
        subtitle: "Goal: 70% Week-8 retention & 30-day median streak by March",
        pills: ["Target · 70% W8", "Median · 30d"],
        accent_pill: "3 Q1 bets",
        bar_split: 0.92,
        visual: SlideVisual::RoadmapRows(&ROADMAP_ROWS),
        notes_en: "Align on January smart evening cue rollout first, then open accountability ring beta.",
        notes_zh: "先敲定 1 月晚间智能提醒时段灰度上线，随后启动 2 月同伴监督环内测。",
    },
];

#[inline]
fn hex(code: u32) -> Hsla {
    rgba(code).into()
}

#[derive(Clone, Copy)]
struct SlidePalette {
    bg_from: Hsla,
    bg_to: Hsla,
    eyebrow: Hsla,
    title: Hsla,
    sub: Hsla,
    muted: Hsla,
    pill_bg: Hsla,
    pill_fg: Hsla,
    accent_pill_bg: Hsla,
    accent_pill_fg: Hsla,
    bar_start: Hsla,
    bar_mid: Hsla,
    bar_end: Hsla,
    card_bg: Hsla,
    track_bg: Hsla,
    base_bar: Hsla,
    shield: Hsla,
}

// Generated deck pictures keep the colors from their capture, even in a dark viewer.
// Only the slide running on the stage (or in presentation mode) sees a theme change.
#[derive(Clone, Copy)]
enum SlideSurface {
    Live { dark: bool },
    Snapshot,
}

fn slide_palette(surface: SlideSurface) -> SlidePalette {
    if matches!(surface, SlideSurface::Live { dark: true }) {
        SlidePalette {
            bg_from: hex(SLIDE_DARK_FROM),
            bg_to: hex(SLIDE_DARK_TO),
            eyebrow: hex(DECK_FOX_DARK),
            title: hex(SLIDE_TITLE_DARK),
            sub: hex(SLIDE_SUB_DARK),
            muted: hex(SLIDE_MUTED_DARK),
            pill_bg: hex(PILL_NEUTRAL_BG_DARK),
            pill_fg: hex(PILL_NEUTRAL_FG_DARK),
            accent_pill_bg: hex(DECK_PILL_BG_DARK),
            accent_pill_fg: hex(DECK_PILL_FG_DARK),
            bar_start: hex(DECK_FOX_LIGHT),
            bar_mid: hex(DECK_FOX_MID),
            bar_end: hex(DECK_FOX_END_DARK),
            card_bg: hex(VIZ_CARD_DARK),
            track_bg: hex(VIZ_TRACK_DARK),
            base_bar: hex(VIZ_BASE_DARK),
            shield: hex(VIZ_SHIELD_DARK),
        }
    } else {
        SlidePalette {
            bg_from: hex(SLIDE_PAPER_FROM),
            bg_to: hex(SLIDE_PAPER_TO),
            eyebrow: hex(DECK_FOX_LIGHT),
            title: hex(SLIDE_TITLE_LIGHT),
            sub: hex(SLIDE_SUB_LIGHT),
            muted: hex(SLIDE_MUTED_LIGHT),
            pill_bg: hex(PILL_NEUTRAL_BG_LIGHT),
            pill_fg: hex(PILL_NEUTRAL_FG_LIGHT),
            accent_pill_bg: hex(DECK_PILL_BG_LIGHT),
            accent_pill_fg: hex(DECK_PILL_FG_LIGHT),
            bar_start: hex(DECK_FOX_LIGHT),
            bar_mid: hex(DECK_FOX_MID),
            bar_end: hex(DECK_FOX_END_LIGHT),
            card_bg: hex(VIZ_CARD_LIGHT),
            track_bg: hex(VIZ_TRACK_LIGHT),
            base_bar: hex(VIZ_BASE_LIGHT),
            shield: hex(VIZ_SHIELD_LIGHT),
        }
    }
}

fn mix_hsla(base: Hsla, over: Hsla, weight: f32) -> Hsla {
    let w = weight.clamp(0.0, 1.0);
    let a = gpui::Rgba::from(base);
    let b = gpui::Rgba::from(over);
    gpui::Rgba {
        r: a.r * (1.0 - w) + b.r * w,
        g: a.g * (1.0 - w) + b.g * w,
        b: a.b * (1.0 - w) + b.b * w,
        a: a.a * (1.0 - w) + b.a * w,
    }
    .into()
}

fn float_shadow(dark: bool) -> Vec<BoxShadow> {
    if dark {
        vec![
            BoxShadow::new(px(0.), px(16.), gpui::black().opacity(0.70))
                .blur_radius(px(18.))
                .spread_radius(px(-16.)),
        ]
    } else {
        vec![
            BoxShadow::new(px(0.), px(10.), gpui::black().opacity(0.14))
                .blur_radius(px(12.))
                .spread_radius(px(-10.)),
            BoxShadow::new(px(0.), px(1.), gpui::black().opacity(0.05)).blur_radius(px(1.)),
        ]
    }
}

fn outline(color: Hsla, width: f32) -> BoxShadow {
    BoxShadow::new(px(0.), px(0.), color).spread_radius(px(width))
}

fn slide_shadow(t: Theme) -> Vec<BoxShadow> {
    let mut shadows = float_shadow(t.dark);
    shadows.push(outline(t.c("shell-line-strong"), 0.5));
    shadows
}

fn selection_ring(t: Theme) -> Vec<BoxShadow> {
    vec![
        outline(t.c("control-on-tint"), 5.),
        outline(t.c("control-on"), 2.),
    ]
}

fn dock_shadow() -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: hex(0x0000001c),
            offset: point(px(0.0), px(6.0)),
            blur_radius: px(18.0),
            spread_radius: px(-6.0),
            inset: false,
        },
        BoxShadow {
            color: hex(0x0000000c),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(3.0),
            spread_radius: px(0.0),
            inset: false,
        },
    ]
}

#[derive(Clone, Copy)]
struct Cover {
    width: f32,
    height: f32,
    top: f32,
    panel_height: f32,
}

impl Cover {
    fn message(width: f32) -> Self {
        let width = (width * (1. - 2. * COVER_INSET)).max(0.);
        Self {
            width,
            height: width / THUMBNAIL_ASPECT,
            top: COVER_TOP,
            panel_height: COVER_PANEL_HEIGHT,
        }
    }

    fn tile(width: f32) -> Self {
        let width = (width - 24.).max(0.);
        let height = width / THUMBNAIL_ASPECT;
        Self {
            width,
            height,
            top: 12.,
            panel_height: height + 24.,
        }
    }
}

pub(crate) fn deck_preview(width: f32, t: Theme) -> Div {
    render_cover(Cover::tile(width), false, None, t)
}

pub(crate) fn deck_message_preview(width: f32, open: bool, hovered: bool, t: Theme) -> Div {
    render_cover(Cover::message(width), open, Some(hovered), t)
}

#[derive(IntoElement)]
struct MessagePage {
    page: Div,
    shadows: Vec<BoxShadow>,
    hovered: bool,
    theme: Theme,
}

fn message_page_motion(
    tween: &mut crate::ui::motion::Tween<1>,
    now: std::time::Instant,
    hovered: bool,
    reduced: bool,
) -> (f32, f32, bool) {
    let target = [if hovered { 1. } else { 0. }];
    let ([lift], moving) = tween.sample(target, now, 420., [0.22, 1., 0.36, 1.], reduced);
    let offset = if reduced { 0. } else { -3. * lift };
    (offset, lift, moving)
}

impl gpui::RenderOnce for MessagePage {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let now = cx.background_executor().now();
        let state = window.use_keyed_state("deck-page-lift", cx, |_, _| {
            std::cell::Cell::new(crate::ui::motion::Tween::new([0.], now))
        });
        let mut tween = state.read(cx).get();
        let (offset, lift, moving) =
            message_page_motion(&mut tween, now, self.hovered, self.theme.reduce_motion);
        state.read(cx).set(tween);
        if moving {
            window.request_animation_frame();
        }
        let mut shadows = self.shadows;
        if lift > 0. {
            let mut raised = crate::pages::kit::artifact_page_lift_shadow(self.theme);
            if lift < 1. {
                for shadow in &mut shadows {
                    shadow.color.a *= 1. - lift;
                }
                for shadow in &mut raised {
                    shadow.color.a *= lift;
                }
                shadows.extend(raised);
            } else {
                shadows = raised;
            }
        }
        crate::ui::motion::Translate {
            offset: point(px(0.), px(offset)),
            child: self.page.shadow(shadows).into_any_element(),
        }
    }
}

fn render_cover(cover: Cover, open: bool, message_hovered: Option<bool>, t: Theme) -> Div {
    let bg = t.c("shell-subtle");
    let edge = if t.dark {
        gpui::white().opacity(0.10)
    } else {
        t.c("border-subtle")
    };
    div()
        .relative()
        .flex()
        .items_start()
        .justify_center()
        .w_full()
        .min_w_0()
        .h(px(cover.panel_height))
        .pt(px(cover.top))
        .rounded(px(14.))
        .overflow_hidden()
        .font_family("Inter")
        .bg(if open {
            mix_hsla(bg, t.c("shell-ink"), 0.03)
        } else {
            bg
        })
        .when(!t.dark, |d| d.child(crate::pages::deck_card_glow(t, open)))
        .when(cover.width > 0., |d| {
            let page = render_slide_face(
                &SLIDES[0],
                cover.width,
                cover.height,
                SlideSurface::Snapshot,
                6.,
            )
            .flex_none();
            let shadows = crate::ui::elevated_card_shadow(t, edge);
            if let Some(hovered) = message_hovered {
                d.child(MessagePage {
                    page,
                    shadows,
                    hovered,
                    theme: t,
                })
            } else {
                d.child(page.shadow(shadows))
            }
        })
}

fn tracked_eyebrow(text: &str, size_px: f32, line_h: f32, track_px: f32, color: Hsla) -> Div {
    if size_px < 4. {
        return div()
            .text_size(px(size_px))
            .line_height(px(line_h))
            .font_weight(FontWeight::BOLD)
            .text_color(color)
            .whitespace_nowrap()
            .child(text.to_owned());
    }
    let space_w = size_px * 0.30;
    row().gap(px(track_px)).children(text.chars().map(|ch| {
        if ch == ' ' {
            div().w(px(space_w)).h(px(line_h))
        } else {
            div()
                .text_size(px(size_px))
                .line_height(px(line_h))
                .font_weight(FontWeight(680.0))
                .text_color(color)
                .child(ch.to_string())
        }
    }))
}

// The 1280 × 800 card captures a 16:9 slide at full height, clipping equal
// amounts from either side. Keep its type, insets and charts on the same scale.
#[derive(Clone, Copy)]
struct SlideLayout {
    scale: f32,
    inset: f32,
}

impl SlideLayout {
    fn new(width: f32, height: f32) -> Self {
        let design_width = width.max(height * SLIDE_ASPECT);
        let crop = (design_width - width) / 2.;
        Self {
            scale: design_width / BASE_SLIDE_W,
            inset: (design_width * 0.09 - crop).max(0.),
        }
    }
}

fn render_slide_face(spec: &SlideSpec, w: f32, h: f32, surface: SlideSurface, radius: f32) -> Div {
    let p = slide_palette(surface);
    let SlideLayout {
        scale: s,
        inset: pad_x,
    } = SlideLayout::new(w, h);
    let is_hero = matches!(spec.visual, SlideVisual::HeroOverview);
    let metric = |cover: f32, content: f32| if is_hero { cover * s } else { content * s };
    let pad_top = metric(36., 21.);
    let pad_bot = metric(24., 17.);
    let eyebrow_sz = metric(7.65, 8.3);
    let eyebrow_lh = metric(10., 11.);
    let eyebrow_track = metric(0.75, 0.82);
    let title_sz = metric(20.6, 16.8);
    let title_lh = metric(25.8, 19.6);
    let title_weight = if is_hero { 800. } else { 670. };
    let sub_sz = 10.2 * s;
    let sub_lh = metric(14., 13.8);
    let pill_h = metric(18.5, 18.2);
    let pill_px = metric(7.55, 7.8);
    let pill_rad = 5. * s;
    let pill_sz = metric(8.6, 8.5);
    let bar_h = (2.7 * s).max(0.65);

    let pill_chip = |label: &'static str, bg: Hsla, fg: Hsla, weight: f32| {
        row()
            .h(px(pill_h))
            .px(px(pill_px))
            .rounded(px(pill_rad))
            .bg(bg)
            .text_size(px(pill_sz))
            .line_height(px(pill_h))
            .font_weight(FontWeight(weight))
            .text_color(fg)
            .whitespace_nowrap()
            .child(label)
    };

    let pills_row = row()
        .gap(px(6. * s))
        .child(pill_chip(spec.pills[0], p.pill_bg, p.pill_fg, 600.0))
        .child(pill_chip(spec.pills[1], p.pill_bg, p.pill_fg, 600.0))
        .child(pill_chip(
            spec.accent_pill,
            p.accent_pill_bg,
            p.accent_pill_fg,
            640.0,
        ));

    let heading_line = |text: &'static str| {
        div()
            .text_size(px(title_sz))
            .line_height(px(title_lh))
            .font_weight(FontWeight(title_weight))
            .text_color(p.title)
            .whitespace_nowrap()
            .child(text)
    };

    let eyebrow_text = format!(
        "SLIDE {} OF {} · {}",
        spec.number, SLIDE_COUNT, spec.section
    );
    let header_block = col()
        .child(tracked_eyebrow(
            &eyebrow_text,
            eyebrow_sz,
            eyebrow_lh,
            eyebrow_track,
            p.eyebrow,
        ))
        .child(
            col()
                .mt(px(metric(13., 4.5)))
                .child(heading_line(spec.title_1))
                .child(heading_line(spec.title_2)),
        )
        .child(
            div()
                .mt(px(metric(14., 3.5)))
                .text_size(px(sub_sz))
                .line_height(px(sub_lh))
                .font_weight(FontWeight(420.0))
                .text_color(p.sub)
                .truncate()
                .child(spec.subtitle),
        );

    let body = if is_hero {
        col()
            .size_full()
            .px(px(pad_x))
            .pt(px(pad_top))
            .pb(px(pad_bot))
            .child(header_block)
            .child(div().mt(px(18. * s)).child(pills_row))
    } else {
        col()
            .size_full()
            .justify_between()
            .px(px(pad_x))
            .pt(px(pad_top))
            .pb(px(pad_bot))
            .child(header_block)
            .child(render_slide_visual(spec.visual, s, p))
            .child(pills_row)
    };

    let progress_bar = row()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(bar_h))
        .child(
            div()
                .h_full()
                .w(relative(spec.bar_split))
                .bg(linear_gradient(
                    90.0,
                    linear_color_stop(p.bar_start, 0.0),
                    linear_color_stop(p.bar_mid, 1.0),
                )),
        )
        .child(div().h_full().flex_1().bg(linear_gradient(
            90.0,
            linear_color_stop(p.bar_mid, 0.0),
            linear_color_stop(p.bar_end, 1.0),
        )));

    div()
        .relative()
        .w(px(w))
        .h(px(h))
        .when(radius > 0.0, |d| d.rounded(px(radius)))
        .overflow_hidden()
        .font_family("Inter")
        .line_height(relative(1.2))
        .bg(linear_gradient(
            135.0,
            linear_color_stop(p.bg_from, 0.0),
            linear_color_stop(p.bg_to, 1.0),
        ))
        .child(body)
        .child(progress_bar)
}

fn render_slide_visual(visual: SlideVisual, s: f32, p: SlidePalette) -> Div {
    match visual {
        SlideVisual::HeroOverview => div(),
        SlideVisual::CohortBars(points) => {
            let chart_h = 44.0 * s;
            let bar_w = 12.0 * s;
            row()
                .w_full()
                .px(px(10.0 * s))
                .py(px(6.0 * s))
                .rounded(px(7.0 * s))
                .bg(p.card_bg)
                .justify_between()
                .items_end()
                .children(points.iter().map(|&(week, q4, q3)| {
                    let h_q4 = chart_h * (f32::from(q4) / 100.0);
                    let h_q3 = chart_h * (f32::from(q3) / 100.0);
                    col()
                        .items_center()
                        .gap(px(2.5 * s))
                        .child(
                            div()
                                .text_size(px(7.8 * s))
                                .font_weight(FontWeight(650.0))
                                .text_color(p.title)
                                .child(format!("{q4}%")),
                        )
                        .child(
                            row()
                                .items_end()
                                .gap(px(2.5 * s))
                                .h(px(chart_h))
                                .child(
                                    div()
                                        .w(px(bar_w * 0.62))
                                        .h(px(h_q3))
                                        .rounded_t(px(2.5 * s))
                                        .bg(p.base_bar),
                                )
                                .child(
                                    div()
                                        .w(px(bar_w))
                                        .h(px(h_q4))
                                        .rounded_t(px(2.5 * s))
                                        .bg(p.bar_start),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(7.5 * s))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.muted)
                                .child(week),
                        )
                }))
        }
        SlideVisual::HabitProgress(items) => {
            col()
                .w_full()
                .gap(px(4.5 * s))
                .children(items.iter().map(|&(name, stat, pct)| {
                    row()
                        .w_full()
                        .gap(px(8.0 * s))
                        .child(
                            div()
                                .w(px(68.0 * s))
                                .text_size(px(8.8 * s))
                                .font_weight(FontWeight(620.0))
                                .text_color(p.title)
                                .truncate()
                                .child(name),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h(px(6.5 * s))
                                .rounded_full()
                                .overflow_hidden()
                                .bg(p.track_bg)
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(f32::from(pct) / 100.0))
                                        .rounded_full()
                                        .bg(if pct == 100 { p.bar_start } else { p.bar_mid }),
                                ),
                        )
                        .child(
                            div()
                                .w(px(64.0 * s))
                                .text_right()
                                .text_size(px(8.2 * s))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.muted)
                                .whitespace_nowrap()
                                .child(stat),
                        )
                }))
        }
        SlideVisual::StreakHeatmap(weeks) => {
            let cell_h = 10.5 * s;
            col()
                .w_full()
                .px(px(9.0 * s))
                .py(px(6.0 * s))
                .rounded(px(7.0 * s))
                .bg(p.card_bg)
                .gap(px(3.2 * s))
                .child(row().justify_between().children(
                    ["M", "T", "W", "T", "F", "S", "S"].into_iter().map(|d| {
                        div()
                            .flex_1()
                            .text_center()
                            .text_size(px(7.2 * s))
                            .font_weight(FontWeight(600.0))
                            .text_color(p.muted)
                            .child(d)
                    }),
                ))
                .children(weeks.iter().map(|wk| {
                    row().gap(px(4.0 * s)).children(wk.iter().map(|&level| {
                        let fill = match level {
                            0 => p.track_bg,
                            1 => p.bar_start.opacity(0.35),
                            2 => p.bar_start.opacity(0.68),
                            3 => p.bar_start,
                            _ => p.shield,
                        };
                        div().flex_1().h(px(cell_h)).rounded(px(2.5 * s)).bg(fill)
                    }))
                }))
        }
        SlideVisual::ChurnKpis(cards) => {
            row()
                .w_full()
                .gap(px(7.0 * s))
                .children(
                    cards
                        .iter()
                        .enumerate()
                        .map(|(idx, &(metric, label, note))| {
                            col()
                                .flex_1()
                                .px(px(8.5 * s))
                                .py(px(6.5 * s))
                                .rounded(px(7.0 * s))
                                .bg(if idx == 0 {
                                    p.accent_pill_bg
                                } else {
                                    p.card_bg
                                })
                                .gap(px(1.5 * s))
                                .child(
                                    div()
                                        .text_size(px(15.0 * s))
                                        .line_height(px(18.0 * s))
                                        .font_weight(FontWeight(760.0))
                                        .text_color(if idx == 0 {
                                            p.accent_pill_fg
                                        } else {
                                            p.title
                                        })
                                        .child(metric),
                                )
                                .child(
                                    div()
                                        .text_size(px(8.5 * s))
                                        .font_weight(FontWeight(640.0))
                                        .text_color(p.title)
                                        .truncate()
                                        .child(label),
                                )
                                .child(
                                    div()
                                        .text_size(px(7.4 * s))
                                        .text_color(p.muted)
                                        .truncate()
                                        .child(note),
                                )
                        }),
                )
        }
        SlideVisual::ExportFunnel(steps) => {
            col()
                .w_full()
                .gap(px(5.0 * s))
                .children(steps.iter().map(|&(stage, count, pct)| {
                    col()
                        .w_full()
                        .gap(px(2.0 * s))
                        .child(
                            row()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(8.5 * s))
                                        .font_weight(FontWeight(620.0))
                                        .text_color(p.title)
                                        .child(stage),
                                )
                                .child(
                                    div()
                                        .text_size(px(8.0 * s))
                                        .text_color(p.muted)
                                        .child(count),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(6.0 * s))
                                .rounded_full()
                                .overflow_hidden()
                                .bg(p.track_bg)
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(f32::from(pct) / 100.0))
                                        .rounded_full()
                                        .bg(p.bar_start),
                                ),
                        )
                }))
        }
        SlideVisual::RoadmapRows(rows) => col().w_full().gap(px(4.5 * s)).children(
            rows.iter().map(|&(month, item, status, ready)| {
                row()
                    .w_full()
                    .justify_between()
                    .px(px(8.0 * s))
                    .py(px(4.5 * s))
                    .rounded(px(6.0 * s))
                    .bg(p.card_bg)
                    .gap(px(7.0 * s))
                    .child(
                        row()
                            .gap(px(6.5 * s))
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .px(px(5.0 * s))
                                    .py(px(1.5 * s))
                                    .rounded(px(4.0 * s))
                                    .bg(if ready { p.accent_pill_bg } else { p.track_bg })
                                    .text_size(px(7.5 * s))
                                    .font_weight(FontWeight(720.0))
                                    .text_color(if ready { p.accent_pill_fg } else { p.muted })
                                    .child(month),
                            )
                            .child(
                                div()
                                    .text_size(px(8.8 * s))
                                    .font_weight(FontWeight(600.0))
                                    .text_color(p.title)
                                    .truncate()
                                    .child(item),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(7.8 * s))
                            .font_weight(FontWeight(600.0))
                            .text_color(if ready { p.eyebrow } else { p.muted })
                            .whitespace_nowrap()
                            .child(status),
                    )
            }),
        ),
    }
}

impl DeckState {
    fn zoom_pct(&self) -> u16 {
        let idx = (2_i16 + i16::from(self.zoom_offset)).clamp(0, (ZOOM_STEPS.len() - 1) as i16);
        ZOOM_STEPS[idx as usize]
    }

    fn zoom_factor(&self) -> f32 {
        f32::from(self.zoom_pct()) / 100.0
    }

    fn open_comment_count(&self) -> usize {
        self.resolved_threads.iter().filter(|&&r| !r).count()
    }

    fn select_slide(&mut self, index: usize) {
        let clamped = index.min(SLIDE_COUNT - 1);
        self.current = clamped;
        self.grid_picked = clamped;
        self.open_thread = None;
        self.strip_scroll.scroll_to_item(clamped);
    }

    fn step_slide(&mut self, delta: isize) {
        let next = (self.current as isize + delta).clamp(0, (SLIDE_COUNT - 1) as isize) as usize;
        self.select_slide(next);
    }

    fn adjust_zoom(&mut self, delta: i8) {
        let max_off = (ZOOM_STEPS.len() as i8) - 3;
        self.zoom_offset = (self.zoom_offset + delta).clamp(-2, max_off);
    }

    fn reset_view(&mut self) {
        self.fit = FitMode::Auto;
        self.zoom_offset = 0;
    }
}

impl Workbench {
    fn handle_deck_key(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        if ks.modifiers.control || ks.modifiers.alt || ks.modifiers.platform {
            return;
        }
        let key = ks.key.as_str();
        let cols = if self.deck.grid { 2_isize } else { 1_isize };

        match key {
            "escape" => {
                if self.deck.menu.is_some() {
                    self.deck.menu = None;
                } else if self.deck.open_thread.is_some() {
                    self.deck.open_thread = None;
                } else if self.deck.presenting {
                    self.deck.presenting = false;
                } else if self.deck.grid {
                    self.deck.grid = false;
                } else {
                    return;
                }
                cx.notify();
            }
            "g" => {
                self.deck.menu = None;
                self.deck.presenting = false;
                self.deck.grid = !self.deck.grid;
                self.deck.grid_picked = self.deck.current;
                cx.notify();
            }
            "v" => {
                self.deck.mode = ViewerMode::View;
                self.deck.menu = None;
                self.deck.open_thread = None;
                cx.notify();
            }
            "c" => {
                self.deck.mode = ViewerMode::Comment;
                self.deck.menu = None;
                cx.notify();
            }
            "e" => {
                self.deck.mode = ViewerMode::Edit;
                self.deck.menu = None;
                self.deck.open_thread = None;
                cx.notify();
            }
            "n" => {
                self.deck.show_notes = !self.deck.show_notes;
                self.deck.menu = None;
                cx.notify();
            }
            "p" => {
                self.deck.presenting = !self.deck.presenting;
                self.deck.grid = false;
                self.deck.menu = None;
                cx.notify();
            }
            "t" => {
                self.deck.hide_strip = !self.deck.hide_strip;
                cx.notify();
            }
            "+" | "=" => {
                self.deck.adjust_zoom(1);
                cx.notify();
            }
            "-" => {
                self.deck.adjust_zoom(-1);
                cx.notify();
            }
            "0" => {
                self.deck.reset_view();
                cx.notify();
            }
            "1" | "2" | "3" | "4" | "5" | "6" | "7" => {
                let idx = (key.as_bytes()[0] - b'1') as usize;
                self.deck.grid = false;
                self.deck.select_slide(idx);
                cx.notify();
            }
            "left" | "up" | "pageup" => {
                if self.deck.grid {
                    let delta = if key == "up" { -cols } else { -1 };
                    self.deck.grid_picked = (self.deck.grid_picked as isize + delta)
                        .clamp(0, (SLIDE_COUNT - 1) as isize)
                        as usize;
                } else {
                    self.deck.step_slide(-1);
                }
                cx.notify();
            }
            "right" | "down" | "pagedown" | "space" => {
                if key == "space" && ks.modifiers.shift {
                    self.deck.step_slide(-1);
                } else if self.deck.grid {
                    let delta = if key == "down" { cols } else { 1 };
                    self.deck.grid_picked = (self.deck.grid_picked as isize + delta)
                        .clamp(0, (SLIDE_COUNT - 1) as isize)
                        as usize;
                } else {
                    self.deck.step_slide(1);
                }
                cx.notify();
            }
            "enter" if self.deck.grid => {
                let pick = self.deck.grid_picked;
                self.deck.grid = false;
                self.deck.select_slide(pick);
                cx.notify();
            }
            "home" => {
                self.deck.select_slide(0);
                cx.notify();
            }
            "end" => {
                self.deck.select_slide(SLIDE_COUNT - 1);
                cx.notify();
            }
            _ => {}
        }
    }

    pub(crate) fn render_deck(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let pane_w = width.max(220.0);
        let pane_h = height.max(220.0);
        let t = self.theme;
        let focus = self.deck.focus.get_or_init(|| cx.focus_handle()).clone();

        if self.deck.presenting {
            return self.render_theater_deck(pane_w, pane_h, focus, cx);
        }

        let stage_bg = mix_hsla(t.c("bg-app"), t.c("text-primary"), 0.045);
        let content = if self.deck.grid {
            self.render_deck_grid(pane_w, cx)
        } else {
            self.render_deck_stage(pane_w, pane_h, cx)
        };

        let focus_click = focus.clone();
        div()
            .id("deck-pane-root")
            .relative()
            .w(px(pane_w))
            .h(px(pane_h))
            .overflow_hidden()
            .rounded_b(px((crate::settings::themes::radius("radius-card", 12.)
                - 1.)
                .max(0.)))
            .bg(stage_bg)
            .font_family("Inter")
            .text_color(t.c("text-primary"))
            .track_focus(&focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _, window, cx| {
                    focus_click.focus(window, cx);
                }),
            )
            .on_key_down(cx.listener(Self::handle_deck_key))
            .child(content)
            .child(self.render_top_toolbar(pane_w, cx))
            .child(self.render_bottom_dock(pane_w, cx))
            .children(self.render_open_menu(pane_w, cx))
    }

    fn render_deck_stage(&self, pane_w: f32, pane_h: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let current = self.deck.current.min(SLIDE_COUNT - 1);
        let spec = &SLIDES[current];

        let side_pad = if pane_w < NARROW_WIDTH { 12. } else { 24. };
        let top_band = 24.;
        let bottom_band = 66.;
        let strip_shown = !self.deck.hide_strip;
        let strip_room = if strip_shown {
            STRIP_HEIGHT + STRIP_GAP
        } else {
            0.
        };
        let notes_room = if self.deck.show_notes {
            NOTES_HEIGHT + NOTES_GAP
        } else {
            0.
        };
        let extra_below = strip_room + notes_room;

        let avail_w = (pane_w - side_pad * 2.0).max(160.0);
        let avail_h = (pane_h - top_band - bottom_band - extra_below).max(108.0);

        let base_w = match self.deck.fit {
            FitMode::Auto => avail_w.min(avail_h * SLIDE_ASPECT).min(ACTUAL_SLIDE_W),
            FitMode::Screen => avail_w.min(avail_h * SLIDE_ASPECT),
            FitMode::Width => avail_w,
            FitMode::Actual => ACTUAL_SLIDE_W.min((pane_w * 1.45).max(320.0)),
        };
        let slide_w = (base_w * self.deck.zoom_factor()).round().max(150.0);
        let slide_h = (slide_w / SLIDE_ASPECT).round().max(84.0);

        let mut slide_box = render_slide_face(
            spec,
            slide_w,
            slide_h,
            SlideSurface::Live { dark: t.dark },
            0.0,
        )
        .id("deck-main-slide")
        .shadow(slide_shadow(t))
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            if this.deck.menu.is_some() {
                this.deck.menu = None;
                cx.notify();
            } else if this.deck.mode == ViewerMode::Edit {
                let msg = this.theme.tr(
                    "Isolated mode: direct slide authoring requires the local agent host.",
                    "隔离预览模式：直接编辑幻灯片源码需接入本地主机进程。",
                );
                this.notice(msg, cx);
            } else if this.deck.mode == ViewerMode::Comment {
                let msg = this.theme.tr(
                    "Isolated mode: creating new comment threads requires the local agent host.",
                    "隔离预览模式：新建幻灯片评论需接入本地主机进程。",
                );
                this.notice(msg, cx);
            }
        }));

        if self.deck.mode == ViewerMode::Comment || self.deck.open_thread.is_some() {
            for (t_ix, thread) in REVIEW_THREADS.iter().enumerate() {
                let resolved = self.deck.resolved_threads[t_ix];
                if thread.slide != current || (resolved && self.deck.open_thread != Some(thread.id))
                {
                    continue;
                }
                let pin_id = thread.id;
                let active = self.deck.open_thread == Some(pin_id);
                let pin_x =
                    ((slide_w * thread.x_pct).round() - 12.0).clamp(6.0, (slide_w - 30.0).max(6.0));
                let pin_y =
                    ((slide_h * thread.y_pct).round() - 12.0).clamp(6.0, (slide_h - 30.0).max(6.0));

                slide_box = slide_box.child(
                    div()
                        .id(("deck-comment-pin", pin_id))
                        .absolute()
                        .left(px(pin_x))
                        .top(px(pin_y))
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(24.0))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(if active {
                            t.c("send")
                        } else {
                            t.c("control-on")
                        })
                        .border_2()
                        .border_color(t.c("bg-surface"))
                        .shadow(float_shadow(t.dark))
                        .text_size(px(11.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(t.c("on-fill"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.deck.open_thread = if this.deck.open_thread == Some(pin_id) {
                                None
                            } else {
                                Some(pin_id)
                            };
                            cx.notify();
                        }))
                        .child(format!("{pin_id}")),
                );
            }
        }

        let mut stack = col().items_center().w_full().child(slide_box);

        if let Some(open_id) = self.deck.open_thread
            && let Some((t_ix, thread)) = REVIEW_THREADS
                .iter()
                .enumerate()
                .find(|(_, th)| th.id == open_id && th.slide == current)
        {
            stack = stack.child(self.render_comment_card(t_ix, thread, slide_w.min(avail_w), cx));
        }

        if self.deck.show_notes {
            stack = stack
                .child(div().h(px(NOTES_GAP)))
                .child(self.render_notes_card(spec, slide_w.min(avail_w), cx));
        }

        if strip_shown {
            stack = stack
                .child(div().h(px(STRIP_GAP)))
                .child(self.render_thumbnail_strip(pane_w, side_pad, cx));
        }

        let total_h = slide_h + extra_below;
        let free_v = (pane_h - top_band - bottom_band - total_h).max(0.0);
        let top_offset = (top_band + free_v * 0.5).round();

        div()
            .id("deck-stage-scroll")
            .size_full()
            .overflow_scroll()
            .track_scroll(&self.deck.stage_scroll)
            .pt(px(top_offset))
            .pb(px(bottom_band))
            .child(stack)
    }

    fn render_thumbnail_strip(&self, pane_w: f32, side_pad: f32, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let current = self.deck.current.min(SLIDE_COUNT - 1);
        let width = (pane_w - side_pad * 2.).max(80.);
        row().w_full().justify_center().child(
            row()
                .id("deck-strip-scroll")
                .w(px(width))
                .h(px(STRIP_HEIGHT))
                .px(px(6.))
                .gap(px(10.0))
                .overflow_x_scroll()
                .track_scroll(&self.deck.strip_scroll)
                .children(SLIDES.iter().enumerate().map(|(idx, slide)| {
                    let selected = idx == current;
                    let ring = div()
                        .id(("deck-strip-thumb", idx))
                        .flex_none()
                        .cursor_pointer()
                        .rounded(px(4.))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.deck.menu = None;
                            this.deck.select_slide(idx);
                            cx.notify();
                        }))
                        .when(selected, |d| d.shadow(selection_ring(t)))
                        .when(!selected, |d| {
                            d.shadow(vec![outline(t.c("border-default"), 1.)])
                                .hover(|s| s.shadow(vec![outline(t.c("border-strong"), 1.)]))
                        });

                    ring.child(render_slide_face(
                        slide,
                        STRIP_THUMB_WIDTH,
                        STRIP_THUMB_WIDTH / SLIDE_ASPECT,
                        SlideSurface::Snapshot,
                        4.,
                    ))
                })),
        )
    }

    fn render_comment_card(
        &self,
        thread_ix: usize,
        thread: &ReviewThread,
        max_w: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let resolved = self.deck.resolved_threads[thread_ix];
        let agent_icon = self
            .sessions
            .get(self.active)
            .map(|s| s.agent)
            .unwrap_or("ClaudeMark");

        col()
            .mt(px(10.0))
            .w(px(max_w.clamp(220.0, 360.0)))
            .p(px(11.0))
            .gap(px(7.0))
            .rounded(px(10.0))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("shell-line-strong"))
            .shadow(float_shadow(t.dark))
            .child(
                row()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(18.0))
                                    .rounded_full()
                                    .bg(t.c("control-on"))
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(t.c("on-fill"))
                                    .child(format!("{}", thread.id)),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-ink"))
                                    .child(thread.author),
                            )
                            .child(
                                div()
                                    .px(px(6.0))
                                    .py(px(1.5))
                                    .rounded(px(5.0))
                                    .bg(t.c("bg-subtle"))
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(thread.anchor_en, thread.anchor_zh)),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(4.0))
                            .child(
                                row()
                                    .id(("deck-comment-ask", thread.id))
                                    .px(px(7.0))
                                    .h(px(22.0))
                                    .gap(px(4.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(t.c("bg-hover"))
                                    .hover(|s| s.bg(t.c("bg-selected")))
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        let msg = this.theme.tr(
                                            "Isolated mode: sending slide threads to the agent requires the host.",
                                            "隔离预览模式：将幻灯片评论发送给智能体需接入本地主机。",
                                        );
                                        this.notice(msg, cx);
                                    }))
                                    .child(icon(agent_icon, 11.5, t.c("send")))
                                    .child(t.tr("Ask", "提问")),
                            )
                            .child(
                                row()
                                    .id(("deck-comment-resolve", thread.id))
                                    .px(px(7.0))
                                    .h(px(22.0))
                                    .gap(px(4.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .bg(t.c("shell-accent-soft"))
                                    .hover(|s| s.bg(t.c("bg-selected")))
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("control-on"))
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.deck.resolved_threads[thread_ix] = !resolved;
                                        this.deck.open_thread = None;
                                        cx.notify();
                                    }))
                                    .child(icon("Tick02Icon", 12.0, t.c("control-on")))
                                    .child(if resolved {
                                        t.tr("Reopen", "重新打开")
                                    } else {
                                        t.tr("Resolve", "解决")
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.0))
                    .text_color(t.c("shell-row"))
                    .child(t.tr(thread.body_en, thread.body_zh)),
            )
    }

    fn render_notes_card(&self, spec: &SlideSpec, width: f32, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let slide_label = if t.zh {
            format!("第 {} 页", spec.number)
        } else {
            format!("Slide {}", spec.number)
        };

        col()
            .w(px(width.max(200.0)))
            .min_h(px(NOTES_HEIGHT))
            .px(px(13.0))
            .py(px(9.0))
            .gap(px(4.0))
            .rounded(px(10.0))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("shell-line-strong"))
            .shadow(float_shadow(t.dark))
            .child(
                row()
                    .justify_between()
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("Speaker notes", "演讲者备注")),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(slide_label),
                            ),
                    )
                    .child(
                        icon_btn("deck-notes-close", 20.0, t)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.deck.show_notes = false;
                                cx.notify();
                            }))
                            .child(icon("Cancel01Icon", 12.0, t.c("text-tertiary"))),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.5))
                    .text_color(t.c("shell-row"))
                    .child(t.tr(spec.notes_en, spec.notes_zh)),
            )
    }

    fn render_deck_grid(&self, pane_w: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let narrow = pane_w < NARROW_WIDTH;
        let cols: usize = if pane_w >= 620. { 3 } else { 2 };
        let pad_x = if narrow { 12. } else { 32. };
        let gap_x = if narrow { 12. } else { 24. };
        let tile_w = ((pane_w - pad_x * 2. - gap_x * ((cols - 1) as f32)) / (cols as f32))
            .floor()
            .max(48.);
        let tile_h = tile_w / SLIDE_ASPECT;

        let mut rows_col = col().w_full().gap(px(if narrow { 20. } else { 28. }));
        let mut idx = 0;
        while idx < SLIDE_COUNT {
            let end = (idx + cols).min(SLIDE_COUNT);
            let mut r = row().w_full().items_start().gap(px(gap_x));
            for (i, spec) in SLIDES.iter().enumerate().take(end).skip(idx) {
                let picked = i == self.deck.grid_picked;
                let active_slide = i == self.deck.current;
                let slide_comments = REVIEW_THREADS
                    .iter()
                    .enumerate()
                    .filter(|&(ix, th)| th.slide == i && !self.deck.resolved_threads[ix])
                    .count();
                let frame = div()
                    .when(picked, |d| d.shadow(selection_ring(t)))
                    .when(!picked, |d| {
                        d.shadow(vec![outline(t.c("shell-line-strong"), 0.5)])
                            .hover(|s| s.shadow(vec![outline(t.c("shell-line-strong"), 1.)]))
                    })
                    .child(render_slide_face(
                        spec,
                        tile_w,
                        tile_h,
                        SlideSurface::Snapshot,
                        0.,
                    ));

                let tile = col()
                    .id(("deck-grid-item", i))
                    .w(px(tile_w))
                    .gap(px(6.0))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        this.deck.menu = None;
                        if this.deck.grid_picked == i || event.click_count() >= 2 {
                            this.deck.grid = false;
                            this.deck.select_slide(i);
                        } else {
                            this.deck.grid_picked = i;
                        }
                        cx.notify();
                    }))
                    .child(
                        row()
                            .h(px(18.0))
                            .justify_between()
                            .gap(px(5.0))
                            .child(
                                row()
                                    .gap(px(5.0))
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if picked || active_slide {
                                                t.c("control-on")
                                            } else {
                                                t.c("shell-ink")
                                            })
                                            .child(format!("{}", spec.number)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(if picked {
                                                t.c("control-on")
                                            } else {
                                                t.c("text-secondary")
                                            })
                                            .truncate()
                                            .child(spec.short_title),
                                    ),
                            )
                            .children((slide_comments > 0).then(|| {
                                row()
                                    .px(px(5.0))
                                    .h(px(16.0))
                                    .gap(px(3.0))
                                    .rounded(px(4.0))
                                    .bg(t.c("bg-surface"))
                                    .border_1()
                                    .border_color(t.c("border-subtle"))
                                    .text_size(px(10.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(icon("Comment01Icon", 10.5, t.c("control-on")))
                                    .child(format!("{slide_comments}"))
                            })),
                    )
                    .child(frame);

                r = r.child(tile);
            }
            rows_col = rows_col.child(r);
            idx = end;
        }

        div()
            .id("deck-grid-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.deck.grid_scroll)
            .pt(px(if narrow { 56. } else { 64. }))
            .pb(px(if narrow { 80. } else { 88. }))
            .px(px(pad_x))
            .child(rows_col)
    }

    fn render_top_toolbar(&self, pane_w: f32, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let open_comments = self.deck.open_comment_count();
        let (mode_icon, mode_label) = match self.deck.mode {
            ViewerMode::View => ("ViewIcon", t.tr("Viewing", "查看中")),
            ViewerMode::Comment => ("Comment01Icon", t.tr("Commenting", "评论中")),
            ViewerMode::Edit => ("PencilEdit02Icon", t.tr("Editing", "编辑中")),
        };
        let is_edit = self.deck.mode == ViewerMode::Edit;
        let mode_open = self.deck.menu == Some(OpenMenu::Mode);
        let more_open = self.deck.menu == Some(OpenMenu::TopMore);

        let pill_fg = if is_edit {
            t.c("control-on")
        } else if self.deck.mode == ViewerMode::Comment {
            t.c("text-primary")
        } else {
            t.c("text-secondary")
        };

        let pill_border = if is_edit {
            t.c("control-on").opacity(0.28)
        } else if t.dark {
            t.c("border-default")
        } else {
            t.c("border-subtle")
        };

        let mode_pill = row()
            .id("deck-mode-pill")
            .h(px(28.0))
            .px(px(9.5))
            .gap(px(5.5))
            .rounded_full()
            .cursor_pointer()
            .border_1()
            .border_color(pill_border)
            .bg(if is_edit {
                mix_hsla(t.c("bg-raised"), t.c("control-on"), 0.08)
            } else {
                t.c("bg-raised")
            })
            .hover(|s| {
                s.border_color(if is_edit {
                    t.c("control-on").opacity(0.45)
                } else if t.dark {
                    t.c("border-strong")
                } else {
                    t.c("border-default")
                })
            })
            .when(!t.dark && !mode_open, |d| {
                d.shadow(vec![BoxShadow {
                    color: hex(0x0000000a),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(2.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
            })
            .when(mode_open, |d| {
                d.shadow(vec![BoxShadow {
                    color: t.c("control-on-tint"),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(0.0),
                    spread_radius: px(3.0),
                    inset: false,
                }])
            })
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(pill_fg)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.deck.menu = if this.deck.menu == Some(OpenMenu::Mode) {
                    None
                } else {
                    Some(OpenMenu::Mode)
                };
                cx.notify();
            }))
            .child(icon(mode_icon, 14.0, pill_fg))
            .child(mode_label)
            .children(
                (self.deck.mode == ViewerMode::Comment && open_comments > 0).then(|| {
                    div()
                        .px(px(4.5))
                        .h(px(15.0))
                        .rounded_full()
                        .bg(t.c("control-on"))
                        .text_size(px(10.5))
                        .line_height(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("on-fill"))
                        .child(format!("{open_comments}"))
                }),
            )
            .child(icon("ArrowDown01Icon", 11.5, pill_fg.opacity(0.7)));

        let more_btn = row()
            .id("deck-top-more")
            .size(px(30.0))
            .justify_center()
            .rounded(px(8.0))
            .cursor_pointer()
            .bg(if more_open {
                t.c("bg-selected")
            } else {
                t.c("bg-app").opacity(0.82)
            })
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.deck.menu = if this.deck.menu == Some(OpenMenu::TopMore) {
                    None
                } else {
                    Some(OpenMenu::TopMore)
                };
                cx.notify();
            }))
            .child(icon(
                "MoreHorizontalIcon",
                15.0,
                if more_open {
                    t.c("text-primary")
                } else {
                    t.c("text-secondary")
                },
            ));

        let zoom_changed = self.deck.zoom_offset != 0 || self.deck.fit != FitMode::Auto;

        row()
            .absolute()
            .top(px(12.0))
            .left(px(14.0))
            .right(px(14.0))
            .justify_between()
            .child(if zoom_changed && !self.deck.grid && pane_w >= 300.0 {
                row()
                    .h(px(26.0))
                    .px(px(4.0))
                    .gap(px(2.0))
                    .rounded_full()
                    .bg(t.c("bg-raised"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(
                        icon_btn("deck-top-zoom-out", 20.0, t)
                            .rounded_full()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.deck.adjust_zoom(-1);
                                cx.notify();
                            }))
                            .child(icon("MinusSignIcon", 11.5, t.c("text-secondary"))),
                    )
                    .child(
                        row()
                            .id("deck-top-zoom-reset")
                            .px(px(6.0))
                            .h(px(20.0))
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.deck.reset_view();
                                cx.notify();
                            }))
                            .child(format!("{}%", self.deck.zoom_pct())),
                    )
                    .child(
                        icon_btn("deck-top-zoom-in", 20.0, t)
                            .rounded_full()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.deck.adjust_zoom(1);
                                cx.notify();
                            }))
                            .child(icon("PlusSignIcon", 11.5, t.c("text-secondary"))),
                    )
            } else {
                div()
            })
            .child(row().gap(px(8.0)).child(mode_pill).child(more_btn))
    }

    fn render_bottom_dock(&self, pane_w: f32, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let current = self.deck.current.min(SLIDE_COUNT - 1);
        let at_first = current == 0;
        let at_last = current + 1 >= SLIDE_COUNT;
        let wide = pane_w >= 540.0;

        let mut capsule = row()
            .id("deck-bottom-dock")
            .h(px(40.0))
            .px(px(6.0))
            .py(px(4.0))
            .gap(px(2.0))
            .rounded_full()
            .bg(if t.dark {
                t.c("shell-card")
            } else {
                t.c("bg-surface")
            })
            .border_1()
            .border_color(if t.dark {
                t.c("shell-line-strong")
            } else {
                t.c("border-subtle")
            })
            .when(!t.dark, |d| d.shadow(dock_shadow()));

        if self.deck.grid {
            let open_label = if t.zh {
                format!("打开第 {} 页", self.deck.grid_picked + 1)
            } else {
                format!("Open slide {}", self.deck.grid_picked + 1)
            };
            capsule = capsule
                .child(
                    row()
                        .id("deck-grid-open-picked")
                        .h(px(32.0))
                        .px(px(11.0))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(t.c("shell-accent-soft"))
                        .hover(|s| s.bg(t.c("bg-selected")))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("control-on"))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            let pick = this.deck.grid_picked;
                            this.deck.grid = false;
                            this.deck.select_slide(pick);
                            cx.notify();
                        }))
                        .child(open_label),
                )
                .child(dock_rule(t))
                .child(
                    dock_icon_btn("deck-dock-grid-exit", true, t)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.deck.grid = false;
                            cx.notify();
                        }))
                        .child(icon("GridViewIcon", 14.5, t.c("shell-ink"))),
                );
        } else {
            let prev_btn = row()
                .id("deck-dock-prev")
                .size(px(32.0))
                .justify_center()
                .rounded_full()
                .when(!at_first, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.deck.menu = None;
                            this.deck.step_slide(-1);
                            cx.notify();
                        }))
                })
                .when(at_first, |d| d.opacity(0.38).cursor_default())
                .child(icon("ArrowLeft01Icon", 14.5, t.c("text-secondary")));

            let counter = row()
                .id("deck-dock-counter")
                .min_w(px(40.0))
                .h(px(32.0))
                .px(px(4.0))
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .text_size(px(12.5))
                .font_weight(FontWeight::NORMAL)
                .text_color(t.c("shell-row"))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.deck.hide_strip = !this.deck.hide_strip;
                    cx.notify();
                }))
                .child(format!("{} / {}", current + 1, SLIDE_COUNT));

            let next_btn = row()
                .id("deck-dock-next")
                .size(px(32.0))
                .justify_center()
                .rounded_full()
                .when(!at_last, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.deck.menu = None;
                            this.deck.step_slide(1);
                            cx.notify();
                        }))
                })
                .when(at_last, |d| d.opacity(0.38).cursor_default())
                .child(icon("ArrowRight01Icon", 14.5, t.c("text-secondary")));

            capsule = capsule
                .child(prev_btn)
                .child(counter)
                .child(next_btn)
                .child(dock_rule(t));

            if wide {
                let fit_label = match self.deck.fit {
                    FitMode::Auto => t.tr("Auto", "自动"),
                    FitMode::Screen => t.tr("Fit screen", "适合屏幕"),
                    FitMode::Width => t.tr("Fit width", "适合宽度"),
                    FitMode::Actual => "100%",
                };
                capsule = capsule
                    .child(
                        row()
                            .id("deck-dock-fit")
                            .h(px(32.0))
                            .px(px(9.0))
                            .gap(px(4.0))
                            .rounded_full()
                            .cursor_pointer()
                            .bg(if self.deck.menu == Some(OpenMenu::DockFit) {
                                t.c("bg-selected")
                            } else {
                                transparent_black()
                            })
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.deck.menu = if this.deck.menu == Some(OpenMenu::DockFit) {
                                    None
                                } else {
                                    Some(OpenMenu::DockFit)
                                };
                                cx.notify();
                            }))
                            .child(fit_label)
                            .child(icon("ArrowDown01Icon", 11.5, t.c("text-tertiary"))),
                    )
                    .child(
                        dock_icon_btn("deck-dock-notes", self.deck.show_notes, t)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.deck.show_notes = !this.deck.show_notes;
                                cx.notify();
                            }))
                            .child(icon(
                                "Note01Icon",
                                14.5,
                                if self.deck.show_notes {
                                    t.c("shell-ink")
                                } else {
                                    t.c("text-secondary")
                                },
                            )),
                    );
            }

            capsule = capsule
                .child(
                    dock_icon_btn("deck-dock-grid", false, t)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.deck.menu = None;
                            this.deck.grid = true;
                            this.deck.grid_picked = this.deck.current;
                            cx.notify();
                        }))
                        .child(icon("GridViewIcon", 14.5, t.c("text-secondary"))),
                )
                .child(
                    dock_icon_btn(
                        "deck-dock-more",
                        self.deck.menu == Some(OpenMenu::DockMore),
                        t,
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.deck.menu = if this.deck.menu == Some(OpenMenu::DockMore) {
                            None
                        } else {
                            Some(OpenMenu::DockMore)
                        };
                        cx.notify();
                    }))
                    .child(icon(
                        "MoreHorizontalIcon",
                        14.5,
                        t.c("text-secondary"),
                    )),
                );
        }

        row()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(16.0))
            .justify_center()
            .child(capsule)
    }

    fn render_open_menu(&self, pane_w: f32, cx: &mut Context<Self>) -> Option<Deferred> {
        let menu = self.deck.menu?;
        let t = self.theme;

        let panel = match menu {
            OpenMenu::Mode => {
                let open_n = self.deck.open_comment_count();
                let entries: [(ViewerMode, &'static str, &str, &str, &str); 3] = [
                    (
                        ViewerMode::View,
                        "ViewIcon",
                        t.tr("Viewing", "查看中"),
                        t.tr(
                            "Click through slides and inspect retention metrics.",
                            "干净浏览每页幻灯片与留存统计指标。",
                        ),
                        "V",
                    ),
                    (
                        ViewerMode::Comment,
                        "Comment01Icon",
                        t.tr("Commenting", "评论中"),
                        t.tr(
                            "Inspect pinned review threads and resolve items.",
                            "查看幻灯片上的审阅批注并标记解决。",
                        ),
                        "C",
                    ),
                    (
                        ViewerMode::Edit,
                        "PencilEdit02Icon",
                        t.tr("Editing", "编辑中"),
                        t.tr(
                            "Authoring saves new versions when connected to the host.",
                            "连接本地主机时可直接修改元素并保存新版本。",
                        ),
                        "E",
                    ),
                ];

                floating_menu_shell("deck-menu-mode", 272.0_f32.min(pane_w - 20.0), t, cx)
                    .top(px(46.0))
                    .right(px(14.0))
                    .children(entries.into_iter().enumerate().map(
                        |(idx, (mode, ic, title, desc, key))| {
                            let active = self.deck.mode == mode;
                            let badge = if mode == ViewerMode::Comment && open_n > 0 {
                                format!("{open_n}")
                            } else {
                                key.to_string()
                            };
                            row()
                                .id(("deck-mode-item", idx))
                                .items_start()
                                .p(px(8.0))
                                .gap(px(8.0))
                                .rounded(px(8.0))
                                .cursor_pointer()
                                .bg(if active {
                                    t.c("bg-selected")
                                } else {
                                    transparent_black()
                                })
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.deck.mode = mode;
                                    this.deck.menu = None;
                                    if mode != ViewerMode::Comment {
                                        this.deck.open_thread = None;
                                    }
                                    cx.notify();
                                }))
                                .child(div().pt(px(2.0)).child(icon(ic, 15.0, t.c("text-primary"))))
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.0))
                                        .child(
                                            row()
                                                .justify_between()
                                                .child(
                                                    div()
                                                        .text_size(px(12.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(t.c("shell-ink"))
                                                        .child(title),
                                                )
                                                .child(
                                                    row()
                                                        .gap(px(5.0))
                                                        .child(
                                                            div()
                                                                .text_size(px(11.0))
                                                                .text_color(t.c("text-tertiary"))
                                                                .child(badge),
                                                        )
                                                        .children(active.then(|| {
                                                            icon(
                                                                "Tick02Icon",
                                                                13.0,
                                                                t.c("control-on"),
                                                            )
                                                        })),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .line_height(px(15.5))
                                                .text_color(t.c("text-secondary"))
                                                .whitespace_normal()
                                                .child(desc),
                                        ),
                                )
                        },
                    ))
            }
            OpenMenu::TopMore => self.render_more_menu(pane_w, true, cx),
            OpenMenu::DockMore => self.render_more_menu(pane_w, false, cx),
            OpenMenu::DockFit => self.render_fit_menu(pane_w, cx),
        };

        Some(deferred(panel).with_priority(20))
    }

    fn render_fit_menu(&self, pane_w: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let fits: [(FitMode, &str); 4] = [
            (
                FitMode::Auto,
                t.tr("Auto (reading size)", "自动（阅读尺寸）"),
            ),
            (FitMode::Screen, t.tr("Fit screen", "适合屏幕")),
            (FitMode::Width, t.tr("Fit width", "适合宽度")),
            (
                FitMode::Actual,
                t.tr("Actual size (100%)", "原始大小 (100%)"),
            ),
        ];

        floating_menu_shell("deck-menu-fit", 208.0, t, cx)
            .bottom(px(62.0))
            .left(px(((pane_w - 208.0) * 0.5).max(12.0)))
            .children(fits.into_iter().enumerate().map(|(idx, (mode, label))| {
                menu_item(
                    ("deck-fit-opt", idx),
                    t,
                    None,
                    label,
                    None,
                    self.deck.fit == mode,
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.deck.fit = mode;
                        this.deck.zoom_offset = 0;
                        this.deck.menu = None;
                        cx.notify();
                    }),
                )
            }))
    }

    fn render_more_menu(
        &self,
        pane_w: f32,
        from_top: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let menu_w = 232.0_f32.min(pane_w - 20.0);
        let id = if from_top {
            "deck-menu-top-more"
        } else {
            "deck-menu-dock-more"
        };

        let mut panel = floating_menu_shell(id, menu_w, t, cx);
        panel = if from_top {
            panel.top(px(46.0)).right(px(14.0))
        } else {
            panel
                .bottom(px(62.0))
                .left(px(((pane_w - menu_w) * 0.5).max(10.0)))
        };

        let zoom_row = row()
            .h(px(30.0))
            .px(px(8.0))
            .justify_between()
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr("Zoom", "缩放比例")),
            )
            .child(
                row()
                    .gap(px(3.0))
                    .child(
                        icon_btn("deck-menu-zoom-out", 24.0, t)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.deck.adjust_zoom(-1);
                                cx.notify();
                            }))
                            .child(icon("MinusSignIcon", 12.5, t.c("text-primary"))),
                    )
                    .child(
                        row()
                            .id("deck-menu-zoom-reset")
                            .min_w(px(44.0))
                            .h(px(24.0))
                            .px(px(5.0))
                            .justify_center()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-ink"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.deck.reset_view();
                                cx.notify();
                            }))
                            .child(format!("{}%", self.deck.zoom_pct())),
                    )
                    .child(
                        icon_btn("deck-menu-zoom-in", 24.0, t)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.deck.adjust_zoom(1);
                                cx.notify();
                            }))
                            .child(icon("PlusSignIcon", 12.5, t.c("text-primary"))),
                    ),
            );

        let fits: [(FitMode, &str); 3] = [
            (FitMode::Auto, t.tr("Fit to stage", "适应舞台尺寸")),
            (FitMode::Width, t.tr("Fit width", "适合面板宽度")),
            (
                FitMode::Actual,
                t.tr("Actual size (100%)", "原始尺寸 (100%)"),
            ),
        ];

        panel = panel
            .child(zoom_row)
            .child(menu_divider(t))
            .children(fits.into_iter().enumerate().map(|(idx, (fmode, label))| {
                menu_item(
                    ("deck-more-fit", idx),
                    t,
                    None,
                    label,
                    None,
                    self.deck.fit == fmode && self.deck.zoom_offset == 0,
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.deck.fit = fmode;
                        this.deck.zoom_offset = 0;
                        this.deck.menu = None;
                        cx.notify();
                    }),
                )
            }))
            .child(menu_divider(t))
            .child(menu_item(
                "deck-more-notes",
                t,
                Some("Note01Icon"),
                t.tr("Speaker notes", "演讲者备注"),
                Some("N"),
                self.deck.show_notes,
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.deck.show_notes = !this.deck.show_notes;
                    this.deck.menu = None;
                    cx.notify();
                }),
            ))
            .child(menu_item(
                "deck-more-strip",
                t,
                Some("GridViewIcon"),
                t.tr("Thumbnails strip", "底部缩略图栏"),
                Some("T"),
                !self.deck.hide_strip,
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.deck.hide_strip = !this.deck.hide_strip;
                    this.deck.menu = None;
                    cx.notify();
                }),
            ))
            .child(menu_item(
                "deck-more-present",
                t,
                Some("PlayIcon"),
                t.tr("Present", "演示模式"),
                Some("P"),
                self.deck.presenting,
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.deck.presenting = true;
                    this.deck.grid = false;
                    this.deck.menu = None;
                    cx.notify();
                }),
            ));

        if from_top {
            panel = panel
                .child(menu_divider(t))
                .child(menu_item(
                    "deck-more-artifacts",
                    t,
                    Some("SquareArrowExpand01Icon"),
                    t.tr("Open in Artifacts", "前往产物列表"),
                    None,
                    false,
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.deck.menu = None;
                        this.navigate(Page::Artifacts, window, cx);
                    }),
                ))
                .child(menu_item(
                    "deck-more-ask-session",
                    t,
                    Some("PlusSignIcon"),
                    t.tr("New session in project", "在当前项目新建会话"),
                    None,
                    false,
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.deck.menu = None;
                        let project = this.sessions.get(this.active).map(|s| s.project.clone());
                        this.new_session(project, window, cx);
                    }),
                ))
                .child(menu_item(
                    "deck-more-files",
                    t,
                    None,
                    t.tr("Switch pane to Files", "切换侧栏至文件树"),
                    None,
                    false,
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.deck.menu = None;
                        this.show_pane(Some(Pane::Files), cx);
                    }),
                ))
                .child(menu_divider(t))
                .child(menu_item(
                    "deck-more-pptx",
                    t,
                    Some("Download01Icon"),
                    t.tr("Export PowerPoint (.pptx)", "导出 PowerPoint (.pptx)"),
                    None,
                    false,
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.deck.menu = None;
                        let msg = this.theme.tr(
                            "Isolated mode: PowerPoint (.pptx) export requires the local agent host.",
                            "本地隔离预览模式：导出 PowerPoint (.pptx) 需连接主机进程。",
                        );
                        this.notice(msg, cx);
                    }),
                ))
                .child(menu_item(
                    "deck-more-pdf",
                    t,
                    Some("Download01Icon"),
                    t.tr("Export PDF (.pdf)", "导出 PDF (.pdf)"),
                    None,
                    false,
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.deck.menu = None;
                        let msg = this.theme.tr(
                            "Isolated mode: PDF export requires the local agent host.",
                            "本地隔离预览模式：导出 PDF 需连接主机进程。",
                        );
                        this.notice(msg, cx);
                    }),
                ))
                .child(menu_item(
                    "deck-more-share",
                    t,
                    Some("Share08Icon"),
                    t.tr("Publish on kettu.page…", "发布至 kettu.page…"),
                    None,
                    false,
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.deck.menu = None;
                        let msg = this.theme.tr(
                            "Isolated mode: kettu.page publishing is disabled without host sign-in.",
                            "本地隔离预览模式：未接入主机登录态，无法发布至 kettu.page。",
                        );
                        this.notice(msg, cx);
                    }),
                ));
        }

        panel
    }

    fn render_theater_deck(
        &self,
        pane_w: f32,
        pane_h: f32,
        focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let current = self.deck.current.min(SLIDE_COUNT - 1);
        let spec = &SLIDES[current];
        let avail_w = (pane_w - 28.0).max(160.0);
        let avail_h = (pane_h - 76.0).max(100.0);
        let slide_w = avail_w.min(avail_h * SLIDE_ASPECT).round();
        let slide_h = (slide_w / SLIDE_ASPECT).round();

        let focus_click = focus.clone();
        div()
            .id("deck-theater-root")
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .w(px(pane_w))
            .h(px(pane_h))
            .overflow_hidden()
            .bg(hex(THEATER_STAGE_BG))
            .font_family("Inter")
            .track_focus(&focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _, window, cx| {
                    focus_click.focus(window, cx);
                }),
            )
            .on_key_down(cx.listener(Self::handle_deck_key))
            .child(
                render_slide_face(
                    spec,
                    slide_w,
                    slide_h,
                    SlideSurface::Live { dark: t.dark },
                    6.0,
                )
                .shadow(float_shadow(true)),
            )
            .child(
                row()
                    .absolute()
                    .bottom(px(14.0))
                    .h(px(36.0))
                    .px(px(6.0))
                    .gap(px(4.0))
                    .rounded_full()
                    .bg(hex(THEATER_BAR_BG))
                    .border_1()
                    .border_color(hex(THEATER_BORDER))
                    .child(
                        row()
                            .id("deck-theater-prev")
                            .size(px(28.0))
                            .justify_center()
                            .rounded_full()
                            .when(current > 0, |d| {
                                d.cursor_pointer().on_click(cx.listener(
                                    |this, _: &ClickEvent, _, cx| {
                                        this.deck.step_slide(-1);
                                        cx.notify();
                                    },
                                ))
                            })
                            .when(current == 0, |d| d.opacity(0.35))
                            .child(icon("ArrowLeft01Icon", 14.5, hex(THEATER_TEXT))),
                    )
                    .child(
                        div()
                            .px(px(8.0))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hex(THEATER_TEXT))
                            .child(format!("{} / {}", current + 1, SLIDE_COUNT)),
                    )
                    .child(
                        row()
                            .id("deck-theater-next")
                            .size(px(28.0))
                            .justify_center()
                            .rounded_full()
                            .when(current + 1 < SLIDE_COUNT, |d| {
                                d.cursor_pointer().on_click(cx.listener(
                                    |this, _: &ClickEvent, _, cx| {
                                        this.deck.step_slide(1);
                                        cx.notify();
                                    },
                                ))
                            })
                            .when(current + 1 >= SLIDE_COUNT, |d| d.opacity(0.35))
                            .child(icon("ArrowRight01Icon", 14.5, hex(THEATER_TEXT))),
                    )
                    .child(
                        div()
                            .w(px(1.0))
                            .h(px(14.0))
                            .mx(px(3.0))
                            .bg(hex(THEATER_BORDER)),
                    )
                    .child(
                        row()
                            .id("deck-theater-exit")
                            .h(px(28.0))
                            .px(px(9.0))
                            .gap(px(5.0))
                            .rounded_full()
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .text_color(hex(THEATER_MUTED))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.deck.presenting = false;
                                cx.notify();
                            }))
                            .child(icon("ArrowShrink01Icon", 13.5, hex(THEATER_TEXT)))
                            .child(t.tr("Exit (Esc)", "退出 (Esc)")),
                    ),
            )
    }
}

fn dock_rule(t: Theme) -> Div {
    div().w(px(1.0)).h(px(16.0)).mx(px(3.5)).bg(if t.dark {
        t.c("shell-line-strong")
    } else {
        t.c("border-default")
    })
}

fn icon_btn(id: impl Into<ElementId>, size_px: f32, t: Theme) -> Stateful<Div> {
    row()
        .id(id)
        .size(px(size_px))
        .justify_center()
        .rounded(px(6.0))
        .cursor_pointer()
        .hover(|s| s.bg(t.c("bg-hover")))
}

fn dock_icon_btn(id: impl Into<ElementId>, active: bool, t: Theme) -> Stateful<Div> {
    row()
        .id(id)
        .size(px(32.0))
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .bg(if active {
            t.c("bg-selected")
        } else {
            transparent_black()
        })
        .hover(|s| s.bg(t.c("bg-hover")))
}

fn floating_menu_shell(
    id: impl Into<ElementId>,
    width: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    col()
        .id(id)
        .occlude()
        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
            this.deck.menu = None;
            cx.notify();
        }))
        .absolute()
        .w(px(width))
        .p(px(5.0))
        .gap(px(1.5))
        .rounded(px(12.0))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("shell-line-strong"))
        .shadow(float_shadow(t.dark))
}

fn menu_divider(t: Theme) -> Div {
    div()
        .w_full()
        .h(px(1.0))
        .my(px(3.0))
        .bg(t.c("border-subtle"))
}

fn menu_item(
    id: impl Into<ElementId>,
    t: Theme,
    lead_icon: Option<&'static str>,
    label: &str,
    shortcut: Option<&'static str>,
    checked: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    row()
        .id(id)
        .h(px(28.0))
        .px(px(8.0))
        .justify_between()
        .gap(px(8.0))
        .rounded(px(7.0))
        .cursor_pointer()
        .hover(|s| s.bg(t.c("bg-hover")))
        .on_click(on_click)
        .child(
            row()
                .gap(px(7.0))
                .min_w_0()
                .flex_1()
                .children(lead_icon.map(|ic| icon(ic, 14.0, t.c("text-secondary"))))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("shell-ink"))
                        .truncate()
                        .child(label.to_owned()),
                ),
        )
        .child(
            row()
                .gap(px(5.0))
                .children(shortcut.map(|k| {
                    div()
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary"))
                        .child(k)
                }))
                .children(checked.then(|| icon("Tick02Icon", 13.0, t.c("control-on")))),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_pictures_keep_the_capture_palette_while_the_live_slide_changes() {
        let snapshot = slide_palette(SlideSurface::Snapshot);
        let day = slide_palette(SlideSurface::Live { dark: false });
        let night = slide_palette(SlideSurface::Live { dark: true });
        assert_eq!(snapshot.bg_from, hex(SLIDE_PAPER_FROM));
        assert_eq!(snapshot.bg_to, day.bg_to);
        assert_eq!(snapshot.title, day.title);
        assert_eq!(snapshot.pill_bg, day.pill_bg);
        assert_eq!(night.bg_from, hex(SLIDE_DARK_FROM));
        assert_ne!(night.title, snapshot.title);
        assert_ne!(night.pill_bg, snapshot.pill_bg);
    }

    #[test]
    fn message_page_lift_reverses_without_jumping_and_respects_reduced_motion() {
        use std::time::{Duration, Instant};

        let start = Instant::now();
        let mut tween = crate::ui::motion::Tween::new([0.], start);
        let mut motion = |ms, hover, reduced| {
            message_page_motion(
                &mut tween,
                start + Duration::from_millis(ms),
                hover,
                reduced,
            )
        };
        assert_eq!(motion(0, true, false), (0., 0., true));
        let (offset, _, _) = motion(120, true, false);
        assert!(offset < 0. && offset > -3.);
        assert_eq!(motion(120, false, false).0, offset);
        assert_eq!(motion(540, false, false), (0., 0., false));
        motion(600, true, false);
        assert_eq!(motion(1020, true, false), (-3., 1., false));
        assert_eq!(motion(1020, true, true), (0., 1., false));
    }

    #[test]
    fn message_cover_clips_the_bottom_only_when_the_full_page_no_longer_fits() {
        let small = Cover::message(420.);
        let large = Cover::message(500.);
        assert_eq!(small.top, 18.);
        assert_eq!(small.panel_height, 266.);
        assert_eq!(large.panel_height, small.panel_height);
        assert!((small.width - 361.2).abs() < 0.01);
        assert!(small.top + small.height < small.panel_height);
        assert!((large.height - 268.75).abs() < 0.01);
        assert!(large.top + large.height > large.panel_height);
        let tile = Cover::tile(500.);
        assert_eq!(tile.width, 476.);
        assert_eq!(tile.panel_height, tile.height + 24.);
    }

    #[test]
    fn taller_cover_crops_the_sides_without_shrinking_slide_content() {
        let stage = SlideLayout::new(640., 360.);
        let cover = SlideLayout::new(576., 360.);
        let thumb = SlideLayout::new(STRIP_THUMB_WIDTH, STRIP_THUMB_WIDTH / SLIDE_ASPECT);
        assert_eq!(stage.scale, cover.scale);
        assert!((stage.inset - 57.6).abs() < 0.01);
        assert!((cover.inset - (stage.inset - 32.)).abs() < 0.01);
        assert!((thumb.inset / STRIP_THUMB_WIDTH - 0.09).abs() < 0.001);
        assert!((thumb.scale / stage.scale - STRIP_THUMB_WIDTH / 640.).abs() < 0.001);
    }

    #[test]
    fn selected_thumbnail_ring_fits_inside_the_strip_without_changing_image_size() {
        for dark in [false, true] {
            let t = Theme {
                dark,
                zh: false,
                ui: 13.,
                prose: 14.,
                reduce_motion: false,
                reduce_transparency: false,
            };
            let ring = selection_ring(t);
            assert_eq!(ring[0].spread_radius, px(5.));
            assert_eq!(ring[0].color, t.c("control-on-tint"));
            assert_eq!(ring[1].spread_radius, px(2.));
            assert_eq!(ring[1].color, t.c("control-on"));
            let room = px((STRIP_HEIGHT - STRIP_THUMB_WIDTH / SLIDE_ASPECT) / 2.);
            assert!(ring.iter().all(|shadow| shadow.spread_radius < room));
        }
    }
}
