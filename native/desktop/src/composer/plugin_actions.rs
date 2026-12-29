//! Real workbench plugin slot actions (`composer.action`, `menu.item` for composer /
//! session / project menus, `statusbar.item`) plus shared `when` evaluation and
//! `PluginSlotSubject` builders aligned with `src/shared/plugin-slots.ts` and
//! `src/shared/plugin-slot-content.ts`.

use gpui::{
    Anchor, AnyElement, ClickEvent, Context, Div, ElementId, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::tooltip::Tooltip;
use serde_json::{Value, json};

use crate::{
    Workbench,
    artifacts_live::LiveKind,
    market_live::slots::{Entry, SlotItemLead, SlotItemTarget},
    ui::{Theme, col, icon, row},
};

use super::ComposerMenu;

/// Matches `PLUGIN_SLOT_LIMITS.text` in `src/shared/plugin-slots.ts`.
pub(crate) const PLUGIN_SLOT_TEXT_LIMIT: usize = 150_000;
const COMPOSER_ACTIONS_FIT: usize = 2;
const STATUSBAR_LINES_FIT: usize = 2;

fn statusbar_fit(width: f32, count: usize, items: &[f32], overflow: f32) -> (usize, f32) {
    // Leave at least half of the tray for the workspace and usage warnings.
    for n in (0..=items.len()).rev() {
        let more = n < count;
        let gaps = (n + usize::from(more)).saturating_sub(1);
        let used =
            items[..n].iter().sum::<f32>() + gaps as f32 * 4. + if more { overflow } else { 0. };
        if used <= width * 0.5 {
            return (n, used);
        }
    }
    (0, overflow)
}

/// Facts checked against an entry's `when` conditions (`slotShows` in `plugin-slots.ts`).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SlotFacts<'a> {
    pub(crate) from: Option<&'a str>,
    pub(crate) on: Option<&'a str>,
    pub(crate) types: Option<&'a str>,
    pub(crate) in_menu: Option<&'a str>,
}

impl<'a> SlotFacts<'a> {
    pub(crate) const fn message(from: &'a str) -> Self {
        Self {
            from: Some(from),
            on: Some("message"),
            types: None,
            in_menu: None,
        }
    }

    pub(crate) const fn selection(from: &'a str) -> Self {
        Self {
            from: Some(from),
            on: Some("selection"),
            types: None,
            in_menu: None,
        }
    }

    pub(crate) const fn artifact(artifact_type: &'a str) -> Self {
        Self {
            from: None,
            on: None,
            types: Some(artifact_type),
            in_menu: None,
        }
    }

    pub(crate) const fn menu(place: &'a str) -> Self {
        Self {
            from: None,
            on: None,
            types: None,
            in_menu: Some(place),
        }
    }
}

fn meets_condition(name: &str, value: &str, fact: &str) -> bool {
    match name {
        "types" => {
            if let Some(prefix) = value.strip_suffix('*')
                && prefix.ends_with('/')
            {
                fact.starts_with(prefix)
            } else {
                value == fact
            }
        }
        "languages" => value.eq_ignore_ascii_case(fact),
        _ => value == fact,
    }
}

/// Evaluates `Entry::when` against `facts`, failing closed on unsatisfied or unknown conditions.
pub(crate) fn slot_matches_when(entry: &Entry, facts: &SlotFacts<'_>) -> bool {
    entry.when.iter().all(|(name, values)| {
        let fact = match name.as_str() {
            "from" => facts.from,
            "on" => facts.on,
            "types" => facts.types,
            "in" => facts.in_menu,
            _ => None,
        };
        let Some(fact) = fact else {
            return false;
        };
        values
            .iter()
            .any(|value| meets_condition(name, value, fact))
    })
}

/// Evaluates a `menu.item` entry for a menu place (`"composer"`, `"message"`, `"session"`, `"project"`).
/// Enforces `PLUGIN_SLOTS['menu.item'].needs = ['in']`.
pub(crate) fn menu_item_matches(entry: &Entry, place: &str) -> bool {
    entry.when.contains_key("in") && slot_matches_when(entry, &SlotFacts::menu(place))
}

/// Maps `LiveKind` to the artifact type token from `slotArtifactType()` in `plugin-slots.ts`.
pub(crate) fn artifact_slot_type(kind: LiveKind) -> &'static str {
    match kind {
        LiveKind::Document => "document",
        LiveKind::Slides => "slides",
        LiveKind::Sheet => "sheet",
        LiveKind::Canvas => "canvas",
        LiveKind::Diagram => "diagram",
        LiveKind::Web => "page",
    }
}

/// Maps a plugin icon token (`PluginViewIcon`) to a bundled Hugeicon asset name.
/// Falls back to `"PuzzleIcon"` for missing, unknown, or custom SVG tokens.
pub(crate) fn plugin_slot_icon_name(name: Option<&str>) -> &'static str {
    match name.map(str::trim) {
        Some("alert") => "Alert02Icon",
        Some("bell") => "Notification01Icon",
        Some("branch") => "GitBranchIcon",
        Some("bug") => "Bug01Icon",
        Some("calendar") => "Calendar01Icon",
        Some("chart") => "ChartLineData01Icon",
        Some("check") => "Tick02Icon",
        Some("clock") => "Clock01Icon",
        Some("code") => "CodeIcon",
        Some("comment") => "Comment01Icon",
        Some("database") => "DatabaseIcon",
        Some("file") => "File01Icon",
        Some("flag") => "Flag01Icon",
        Some("folder") => "Folder01Icon",
        Some("globe") => "GlobeIcon",
        Some("info") => "InformationCircleIcon",
        Some("link") => "Link01Icon",
        Some("list") => "ListViewIcon",
        Some("lock") => "LockIcon",
        Some("mail") => "Mail01Icon",
        Some("play") => "PlayIcon",
        Some("plus") => "PlusSignIcon",
        Some("pull-request") => "GitPullRequestIcon",
        Some("reload") => "ArrowReloadHorizontalIcon",
        Some("rocket") => "RocketIcon",
        Some("search") => "Search01Icon",
        Some("settings") => "Settings01Icon",
        Some("sparkles") => "SparklesIcon",
        Some("star") => "StarIcon",
        Some("tag") => "Tag01Icon",
        Some("tool") => "Wrench01Icon",
        Some("trash") => "Delete02Icon",
        Some("user") => "UserIcon",
        _ => "PuzzleIcon",
    }
}

/// Truncates text at `PLUGIN_SLOT_TEXT_LIMIT` UTF-16 code units without splitting any character
/// or surrogate pair, matching `wholeText()` in `features/slots/slot-actions.ts`.
pub(crate) fn truncate_slot_text(given: &str) -> (String, bool) {
    let mut utf16_units = 0usize;
    let mut cut_byte = None;
    for (byte_ix, ch) in given.char_indices() {
        let len = ch.len_utf16();
        if utf16_units + len > PLUGIN_SLOT_TEXT_LIMIT {
            cut_byte = Some(byte_ix);
            break;
        }
        utf16_units += len;
    }
    match cut_byte {
        Some(end) => (given[..end].to_owned(), true),
        None => (given.to_owned(), false),
    }
}

/// Builds `{ kind: "text", text, cut? }`, returning `None` for blank input.
pub(crate) fn text_subject(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (text, cut) = truncate_slot_text(trimmed);
    if cut {
        Some(json!({ "kind": "text", "text": text, "cut": true }))
    } else {
        Some(json!({ "kind": "text", "text": text }))
    }
}

/// Builds `{ kind: "draft", text, cut? }` (preserves empty or untrimmed draft text).
pub(crate) fn draft_subject(raw: &str) -> Value {
    let (text, cut) = truncate_slot_text(raw);
    if cut {
        json!({ "kind": "draft", "text": text, "cut": true })
    } else {
        json!({ "kind": "draft", "text": text })
    }
}

/// Builds `{ kind: "artifact", id }`.
pub(crate) fn artifact_subject(artifact_id: &str) -> Value {
    json!({ "kind": "artifact", "id": artifact_id })
}

/// Parsed `PluginSlotItem` from `Workbench::plugin_slot_items(entry)`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StatusBarLine {
    pub(crate) entry: Entry,
    pub(crate) lead: SlotItemLead,
    pub(crate) text: String,
    pub(crate) detail: Option<String>,
    pub(crate) value: Option<String>,
    pub(crate) tone: Option<String>,
    pub(crate) icon: Option<String>,
    pub(crate) progress: Option<f32>,
}

impl StatusBarLine {
    pub(crate) fn from_value(entry: Entry, raw: &Value) -> Option<Self> {
        let obj = raw.as_object()?;
        let text = obj.get("text")?.as_str()?.trim();
        if text.is_empty() {
            return None;
        }
        let non_empty_str = |key: &str| -> Option<String> {
            obj.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let progress = obj
            .get("progress")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .map(|v| (v as f32).clamp(0.0, 100.0));
        Some(Self {
            entry,
            lead: SlotItemLead::from_raw_value(raw),
            text: text.to_owned(),
            detail: non_empty_str("detail"),
            value: non_empty_str("value"),
            tone: non_empty_str("tone"),
            icon: non_empty_str("icon"),
            progress,
        })
    }

    pub(crate) fn glyph(&self) -> &'static str {
        plugin_slot_icon_name(self.icon.as_deref().or(self.entry.icon.as_deref()))
    }

    pub(crate) fn tooltip_text(&self) -> SharedString {
        let primary = self.detail.as_deref().unwrap_or(self.text.as_str());
        SharedString::from(format!("{primary} · {}", self.entry.plugin_name))
    }
}

fn tone_color(tone: Option<&str>, t: Theme, fallback: &'static str) -> Hsla {
    match tone {
        Some("info") => t.c("focus"),
        Some("success") => t.c("success"),
        Some("warning") => t.c("tone-amber"),
        Some("danger") => t.c("tone-red"),
        _ => t.c(fallback),
    }
}

fn entry_tooltip(entry: &Entry) -> SharedString {
    match entry
        .description
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
    {
        Some(desc) => {
            SharedString::from(format!("{} · {} — {desc}", entry.title, entry.plugin_name))
        }
        None => SharedString::from(format!("{} · {}", entry.title, entry.plugin_name)),
    }
}

fn plugin_menu_row(
    id: impl Into<ElementId>,
    icon_name: &'static str,
    title: String,
    right_label: String,
    tone: Option<&str>,
    t: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Div {
    let icon_fg = tone_color(tone, t, "text-secondary");
    let right_fg = tone_color(tone, t, "text-tertiary");
    div().w_full().child(
        row()
            .id(id)
            .role(gpui::Role::MenuItem)
            .w_full()
            .h(px(30.))
            .px(px(8.))
            .gap(px(8.))
            .rounded(px(7.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.bg(t.c("bg-hover")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(on_click)
            .child(
                row()
                    .size(px(16.))
                    .flex_shrink_0()
                    .justify_center()
                    .child(icon(icon_name, 14.5, icon_fg)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(t.ui))
                    .text_color(t.c("text-primary"))
                    .child(title),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .max_w(px(96.))
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(right_fg)
                    .child(right_label),
            ),
    )
}

impl Workbench {
    fn composer_plugin_actions(&self) -> Vec<Entry> {
        let facts = SlotFacts::default();
        self.plugin_slots("composer.action")
            .filter(|entry| slot_matches_when(entry, &facts))
            .cloned()
            .collect()
    }

    fn composer_plus_plugin_items(&self) -> Vec<Entry> {
        self.plugin_slots("menu.item")
            .filter(|entry| menu_item_matches(entry, "composer"))
            .cloned()
            .collect()
    }

    fn statusbar_plugin_lines(&self) -> Vec<StatusBarLine> {
        let mut lines = Vec::new();
        for entry in self.plugin_slots("statusbar.item") {
            let items = self.plugin_slot_items(entry);
            for raw in items {
                if let Some(line) = StatusBarLine::from_value(entry.clone(), &raw) {
                    lines.push(line);
                }
            }
        }
        lines
    }

    pub(super) fn invoke_composer_plugin_slot(
        &mut self,
        index: usize,
        entry: Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composer.open_menu = None;
        self.composer.mode_highlight = None;
        let draft = if index == self.active {
            self.composer.value(cx)
        } else {
            self.sessions
                .get(index)
                .map(|s| s.draft.clone())
                .unwrap_or_default()
        };
        let mut subject = draft_subject(&draft);
        if let Some(session) = self.sessions.get(index)
            && session.is_draft()
            && !session.project.is_empty()
        {
            subject["projectPath"] = Value::String(session.project.clone());
        }
        self.invoke_plugin_slot(entry, subject, window, cx);
        cx.notify();
    }

    /// Renders `composer.action` buttons beside the composer controls (up to 2 inline;
    /// more collapse into a single `PuzzleIcon` overflow menu matching upstream `SlotButtons`).
    pub(super) fn render_composer_plugin_actions(
        &self,
        index: usize,
        focused: bool,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let actions = self.composer_plugin_actions();
        if actions.is_empty() {
            return None;
        }
        let t = self.theme;
        let wash = t.c("composer-hover-fill");
        let open = focused && self.composer.open_menu == Some(ComposerMenu::PluginActions);

        if actions.len() <= COMPOSER_ACTIONS_FIT {
            let mut strip = row().gap(px(2.)).flex_shrink_0();
            for (ix, entry) in actions.into_iter().enumerate() {
                let glyph = plugin_slot_icon_name(entry.icon.as_deref());
                let tip = entry_tooltip(&entry);
                let aria = SharedString::from(entry.title.clone());
                let btn = row()
                    .id(("composer-plug-act", ix as u64))
                    .size(px(26.))
                    .justify_center()
                    .flex_shrink_0()
                    .rounded(px(6.))
                    .role(gpui::Role::Button)
                    .aria_label(aria)
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .when(focused, |el| {
                        el.cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(move |s| s.bg(wash))
                            .hover(move |s| s.bg(wash))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.invoke_composer_plugin_slot(index, entry.clone(), window, cx);
                            }))
                    })
                    .child(icon(glyph, 15.5, t.c("composer-muted")));
                strip = strip.child(btn);
            }
            return Some(strip.into_any_element());
        }

        let more_label = t.tr("Plugin actions", "插件操作");
        let pop_w = (width - 16.).clamp(220., 280.);
        let mut panel = col()
            .id("slot-actions-list")
            .gap(px(2.))
            .max_h(px(300.))
            .overflow_y_scroll();
        for (ix, entry) in actions.into_iter().enumerate() {
            let glyph = plugin_slot_icon_name(entry.icon.as_deref());
            let title = entry.title.clone();
            let plugin = entry.plugin_name.clone();
            panel = panel.child(plugin_menu_row(
                ("composer-plug-more-item", ix as u64),
                glyph,
                title,
                plugin,
                None,
                t,
                cx.listener(move |this, _, window, cx| {
                    this.invoke_composer_plugin_slot(index, entry.clone(), window, cx);
                }),
            ));
        }

        Some(
            div()
                .relative()
                .flex_shrink_0()
                .child(
                    row()
                        .id("composer-plug-more-btn")
                        .size(px(26.))
                        .justify_center()
                        .rounded(px(6.))
                        .role(gpui::Role::Button)
                        .aria_label(more_label)
                        .tooltip(move |window, cx| Tooltip::new(more_label).build(window, cx))
                        .when(open, |el| el.bg(wash))
                        .when(focused, |el| {
                            el.cursor_pointer()
                                .focusable()
                                .tab_stop(true)
                                .hover(move |s| s.bg(wash))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_composer_menu(
                                            ComposerMenu::PluginActions,
                                            ev.position,
                                            cx,
                                        );
                                    }),
                                )
                        })
                        .child(icon(
                            "PuzzleIcon",
                            15.5,
                            if open {
                                t.c("composer-ink")
                            } else {
                                t.c("composer-muted")
                            },
                        )),
                )
                .when(open, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .child(self.render_popup_surface(
                                ComposerMenu::PluginActions,
                                "composer-menu-plugin-actions",
                                Anchor::BottomRight,
                                pop_w,
                                div().child(panel),
                                cx,
                            )),
                    )
                })
                .into_any_element(),
        )
    }

    /// Renders the `From plugins` section inside the composer `+` popover (`menu.item` with `in: ["composer"]`).
    pub(super) fn render_composer_add_plugin_section(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let items = self.composer_plus_plugin_items();
        if items.is_empty() {
            return Vec::new();
        }
        let t = self.theme;
        let mut out: Vec<AnyElement> = Vec::with_capacity(items.len() + 2);
        out.push(
            div()
                .my(px(3.))
                .h(px(1.))
                .bg(t.c("border-subtle"))
                .into_any_element(),
        );
        out.push(
            div()
                .px(px(8.))
                .py(px(3.))
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-tertiary"))
                .child(t.tr("From plugins", "来自插件"))
                .into_any_element(),
        );
        for (ix, entry) in items.into_iter().enumerate() {
            let glyph = plugin_slot_icon_name(entry.icon.as_deref());
            let title = entry.title.clone();
            let plugin = entry.plugin_name.clone();
            out.push(
                plugin_menu_row(
                    ("composer-add-plug-item", ix as u64),
                    glyph,
                    title,
                    plugin,
                    None,
                    t,
                    cx.listener(move |this, _, window, cx| {
                        this.invoke_composer_plugin_slot(index, entry.clone(), window, cx);
                    }),
                )
                .into_any_element(),
            );
        }
        out
    }

    /// Renders `statusbar.item` lines in the row under the composer, matching upstream `StatusSlot`:
    /// up to 2 lines inline when wide enough, plus a compact `PuzzleIcon + count` menu for all lines.
    pub(super) fn render_statusbar_plugin_items(
        &self,
        focused: bool,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, f32)> {
        let lines = self.statusbar_plugin_lines();
        if lines.is_empty() {
            return None;
        }
        let t = self.theme;
        let wash = t.c("composer-hover-fill");
        let open = focused && self.composer.open_menu == Some(ComposerMenu::PluginStatus);
        let scale = t.ui_scale();
        let font = self.settings.ui_font();
        let measure =
            |size, text: &str| super::tray::label_width(window, &font, size * scale, text);
        let widths: Vec<_> = lines
            .iter()
            .take(STATUSBAR_LINES_FIT)
            .map(|line| {
                let value = line
                    .value
                    .as_deref()
                    .map_or(0., |value| 4. + measure(11., value).min(56.));
                let bar = if line.progress.is_some() { 28. } else { 0. };
                (12. + 13. + 4. + measure(11.5, &line.text) + value + bar).min(150.)
            })
            .collect();
        let overflow = 12. + 13. + 3. + measure(11.5, &lines.len().to_string());
        let (inline_count, reserved) = statusbar_fit(width, lines.len(), &widths, overflow);
        let show_overflow = lines.len() > inline_count;

        let mut strip = row().gap(px(4.)).flex_shrink_0().items_center();

        for (ix, line) in lines.iter().take(inline_count).enumerate() {
            let glyph = line.glyph();
            let fg = tone_color(line.tone.as_deref(), t, "composer-muted");
            let tip = line.tooltip_text();
            let entry = line.entry.clone();
            let lead = line.lead.clone();
            let text = line.text.clone();
            let value = line.value.clone();
            let progress = line.progress;
            let bar_fg = tone_color(line.tone.as_deref(), t, "focus");

            strip = strip.child(
                row()
                    .id(("composer-status-plug", ix as u64))
                    .h(px(24. * scale))
                    .px(px(6.))
                    .gap(px(4.))
                    .max_w(px(150.))
                    .rounded_full()
                    .role(gpui::Role::Button)
                    .aria_label(SharedString::from(text.clone()))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .when(focused, |el| {
                        el.cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .hover(move |s| s.bg(wash))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.composer.open_menu = None;
                                this.invoke_plugin_slot_item(
                                    entry.clone(),
                                    SlotItemTarget::Item(lead.clone()),
                                    window,
                                    cx,
                                );
                            }))
                    })
                    .child(icon(glyph, 13., fg))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5 * scale))
                            .line_height(px(16. * scale))
                            .text_color(fg)
                            .child(text),
                    )
                    .when_some(value, |el, val| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .max_w(px(56.))
                                .truncate()
                                .text_size(px(11. * scale))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(fg)
                                .child(val),
                        )
                    })
                    .when_some(progress, |el, pct| {
                        let fill_w = (24. * (pct / 100.)).clamp(0., 24.);
                        el.child(
                            div()
                                .w(px(24.))
                                .h(px(3.))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(t.c("border-subtle"))
                                .overflow_hidden()
                                .child(div().h_full().w(px(fill_w)).rounded_full().bg(bar_fg)),
                        )
                    }),
            );
        }

        if show_overflow {
            let count = lines.len();
            let more_tip = if t.zh {
                format!("{count} 项插件状态")
            } else {
                format!("{count} plugin status items")
            };
            let pop_w = (width - 16.).clamp(236., 300.);
            let mut panel = col()
                .id("slot-status-list")
                .gap(px(2.))
                .max_h(px(320.))
                .overflow_y_scroll();
            for (ix, line) in lines.into_iter().enumerate() {
                let glyph = line.glyph();
                let entry = line.entry;
                let lead = line.lead;
                let right = line.value.unwrap_or_else(|| entry.plugin_name.clone());
                let tone = line.tone;
                panel = panel.child(plugin_menu_row(
                    ("composer-status-plug-menu", ix as u64),
                    glyph,
                    line.text,
                    right,
                    tone.as_deref(),
                    t,
                    cx.listener(move |this, _, window, cx| {
                        this.composer.open_menu = None;
                        this.invoke_plugin_slot_item(
                            entry.clone(),
                            SlotItemTarget::Item(lead.clone()),
                            window,
                            cx,
                        );
                    }),
                ));
            }
            strip = strip.child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .child(
                        row()
                            .id("composer-status-plug-all")
                            .h(px(24. * scale))
                            .px(px(6.))
                            .gap(px(3.))
                            .rounded_full()
                            .role(gpui::Role::Button)
                            .aria_label(SharedString::from(more_tip.clone()))
                            .tooltip(move |window, cx| {
                                Tooltip::new(SharedString::from(more_tip.clone())).build(window, cx)
                            })
                            .when(open, |el| el.bg(wash))
                            .when(focused, |el| {
                                el.cursor_pointer()
                                    .focusable()
                                    .tab_stop(true)
                                    .hover(move |s| s.bg(wash))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                            cx.stop_propagation();
                                            this.toggle_composer_menu(
                                                ComposerMenu::PluginStatus,
                                                ev.position,
                                                cx,
                                            );
                                        }),
                                    )
                            })
                            .child(icon("PuzzleIcon", 13., t.c("composer-muted")))
                            .child(
                                div()
                                    .text_size(px(11.5 * scale))
                                    .text_color(t.c("composer-muted"))
                                    .child(count.to_string()),
                            ),
                    )
                    .when(open, |el| {
                        el.child(div().absolute().top_0().right_0().child(
                            self.render_popup_surface(
                                ComposerMenu::PluginStatus,
                                "composer-menu-plugin-status",
                                Anchor::BottomRight,
                                pop_w,
                                div().child(panel),
                                cx,
                            ),
                        ))
                    }),
            );
        }

        Some((strip.into_any_element(), reserved))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn status_items_reserve_their_actual_width_and_overflow_trigger() {
        assert_eq!(super::statusbar_fit(350., 2, &[52., 75.], 36.), (2, 131.));
        assert_eq!(super::statusbar_fit(350., 2, &[100., 135.], 36.), (1, 140.));
        assert_eq!(super::statusbar_fit(350., 3, &[150., 150.], 36.), (0, 36.));
        assert_eq!(super::statusbar_fit(800., 3, &[150., 150.], 36.), (2, 344.));
    }

    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;

    fn entry_with_when(slot: &str, when: &[(&str, &[&str])]) -> Entry {
        let map: BTreeMap<String, Vec<String>> = when
            .iter()
            .map(|(k, vals)| {
                (
                    (*k).to_owned(),
                    vals.iter().map(|v| (*v).to_owned()).collect(),
                )
            })
            .collect();
        Entry {
            plugin_id: "p111111111111".to_owned(),
            plugin_name: "Demo".to_owned(),
            slot: slot.to_owned(),
            id: "act".to_owned(),
            key: format!("p111111111111:{slot}:act"),
            title: "Run".to_owned(),
            when: map,
            shown: true,
            ..Default::default()
        }
    }

    #[test]
    fn matches_message_artifact_and_menu_when_conditions() {
        let msg_agent = entry_with_when(
            "message.action",
            &[("from", &["agent"]), ("on", &["selection"])],
        );
        assert!(slot_matches_when(
            &msg_agent,
            &SlotFacts::selection("agent")
        ));
        assert!(!slot_matches_when(&msg_agent, &SlotFacts::message("agent")));
        assert!(!slot_matches_when(
            &msg_agent,
            &SlotFacts::selection("user")
        ));

        let open_msg = entry_with_when("message.action", &[]);
        assert!(slot_matches_when(&open_msg, &SlotFacts::message("user")));
        assert!(slot_matches_when(&open_msg, &SlotFacts::selection("agent")));

        let art_doc = entry_with_when("artifact.action", &[("types", &["document", "slides"])]);
        assert!(slot_matches_when(
            &art_doc,
            &SlotFacts::artifact(artifact_slot_type(LiveKind::Document))
        ));
        assert!(slot_matches_when(
            &art_doc,
            &SlotFacts::artifact(artifact_slot_type(LiveKind::Slides))
        ));
        assert!(!slot_matches_when(
            &art_doc,
            &SlotFacts::artifact(artifact_slot_type(LiveKind::Web))
        ));

        let art_wild = entry_with_when("artifact.action", &[("types", &["image/*"])]);
        assert!(slot_matches_when(
            &art_wild,
            &SlotFacts::artifact("image/png")
        ));
        assert!(!slot_matches_when(
            &art_wild,
            &SlotFacts::artifact("document")
        ));

        let menu_no_in = entry_with_when("menu.item", &[]);
        assert!(!menu_item_matches(&menu_no_in, "composer"));

        let menu_comp = entry_with_when("menu.item", &[("in", &["composer", "session"])]);
        assert!(menu_item_matches(&menu_comp, "composer"));
        assert!(menu_item_matches(&menu_comp, "session"));
        assert!(!menu_item_matches(&menu_comp, "project"));

        // Unknown condition fails closed.
        let menu_unknown =
            entry_with_when("menu.item", &[("in", &["project"]), ("hosts", &["a.com"])]);
        assert!(!menu_item_matches(&menu_unknown, "project"));
    }

    #[test]
    fn builds_slot_subjects_and_truncates_utf16_safely() {
        assert_eq!(text_subject("   \n\t "), None);
        assert_eq!(
            text_subject("  hello  "),
            Some(json!({ "kind": "text", "text": "hello" }))
        );
        assert_eq!(draft_subject(""), json!({ "kind": "draft", "text": "" }));
        assert_eq!(
            artifact_subject("art_1"),
            json!({ "kind": "artifact", "id": "art_1" })
        );
        assert_eq!(
            crate::sidebar::plugins::session_menu_subject("sess_1"),
            json!({ "kind": "session", "id": "sess_1" })
        );
        assert_eq!(
            crate::sidebar::plugins::project_menu_subject("/work/demo"),
            json!({ "kind": "project", "path": "/work/demo" })
        );
        assert_eq!(SlotItemLead::default().subject(), json!({ "kind": "item" }));
        assert_eq!(
            SlotItemLead::from_raw_value(&json!({ "id": "row-1" })).subject(),
            json!({ "kind": "item", "id": "row-1" })
        );

        // Surrogate-pair emoji at boundary must not exceed PLUGIN_SLOT_TEXT_LIMIT UTF-16 code units.
        let mut long = "a".repeat(PLUGIN_SLOT_TEXT_LIMIT - 1);
        long.push('🦊');
        long.push('z');
        let (cut_text, cut) = truncate_slot_text(&long);
        assert!(cut);
        assert_eq!(cut_text.encode_utf16().count(), PLUGIN_SLOT_TEXT_LIMIT - 1);
        assert_eq!(
            draft_subject(&long),
            json!({ "kind": "draft", "text": cut_text, "cut": true })
        );
    }

    #[test]
    fn parses_statusbar_items_and_clamps_progress() {
        let entry = entry_with_when("statusbar.item", &[]);
        assert!(StatusBarLine::from_value(entry.clone(), &json!({ "text": "   " })).is_none());

        let parsed = StatusBarLine::from_value(
            entry,
            &json!({
                "id": "build",
                "text": "CI passing",
                "detail": "Main branch green",
                "value": "3/3",
                "tone": "success",
                "icon": "check",
                "progress": 140,
                "open": { "view": "ci-detail", "params": { "branch": "main" } },
                "url": "https://ci.example.com/main"
            }),
        )
        .expect("valid statusbar line");
        assert_eq!(parsed.lead.id.as_deref(), Some("build"));
        assert_eq!(
            parsed.lead.open.as_ref().map(|o| o.view.as_str()),
            Some("ci-detail")
        );
        assert_eq!(
            parsed.lead.url.as_deref(),
            Some("https://ci.example.com/main")
        );
        assert_eq!(parsed.text, "CI passing");
        assert_eq!(parsed.value.as_deref(), Some("3/3"));
        assert_eq!(parsed.glyph(), "Tick02Icon");
        assert_eq!(parsed.progress, Some(100.0));
    }
}
