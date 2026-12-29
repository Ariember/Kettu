use std::{cell::RefCell, ops::Range, rc::Rc, sync::Arc, time::Duration};

use gpui::{
    Animation, AnimationExt as _, AnyElement, BoxShadow, ClipboardItem, Context, Div, FontWeight,
    HighlightStyle, Hsla, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, WhiteSpace, div, linear_color_stop,
    linear_gradient, prelude::FluentBuilder as _, px,
};
use gpui_component::tooltip::Tooltip;
use unicode_script::{Script, UnicodeScript as _};

use crate::{
    Message, Pane, Workbench,
    ui::{Theme, col, icon, row},
};

use super::{
    CopiedTarget,
    markdown::{SynKind, highlight_code_tokens, thread_code_size},
    selection::{
        LinkIcon, LinkSpan, SelectableId, SelectableText, SelectionState, SourceSegment,
        link_icon_for_url, push_link_icon_pad,
    },
    turn::Phase,
};

mod access;
pub(super) mod artifact;
mod clamp;
mod edit;
mod git;
pub(crate) mod hook_failure;
mod memory;
mod permissions;
pub(crate) mod plugin_slot;
mod project_mcp;
mod quote;
mod subagent;
use crate::host::review::{Outcome, Risk};
pub(super) use edit::UserEdits;
pub(super) use plugin_slot::ToolCardSlots;
pub(super) use subagent::render_subagent;
pub(crate) use subagent::subagent_summary;

const TOOL_PREVIEW_LINES: usize = 28;
const THOUGHT_PREVIEW_LINES: usize = 12;
#[derive(Clone, Copy)]
pub(super) struct CardContext<'a> {
    pub artifacts: &'a crate::artifacts_live::State,
    pub artifact_menu: Option<&'a artifact::Menu>,
    pub images: Option<&'a super::images::ThreadImages>,
    pub entrance: Option<super::motion::Frame>,
    pub actions_opacity: f32,
    pub actions_focus: Option<&'a gpui::FocusHandle>,
    pub review: Option<crate::host::review::Card<'a>>,
    pub live_review: &'a crate::review_live::State,
    pub review_anchor: Option<&'a str>,
    pub review_ready: bool,
    pub session_ix: usize,
    pub focused: bool,
    pub msg_ix: usize,
    pub width: f32,
    pub t: Theme,
    pub copied: Option<CopiedTarget>,
    pub selection: &'a Rc<RefCell<SelectionState>>,
    pub settings: &'a crate::settings::Settings,
}

pub(super) fn with_shadows<E: gpui::Styled>(mut el: E, shadows: Vec<BoxShadow>) -> E {
    el.style().box_shadow = Some(shadows);
    el
}

pub(super) fn float_shadows(t: Theme) -> Vec<BoxShadow> {
    if t.dark {
        vec![
            BoxShadow::new(px(0.0), px(6.0), gpui::hsla(0.0, 0.0, 0.0, 0.52))
                .blur_radius(px(16.0))
                .spread_radius(px(-4.0)),
        ]
    } else {
        vec![
            BoxShadow::new(px(0.0), px(6.0), gpui::hsla(0.0, 0.0, 0.0, 0.16))
                .blur_radius(px(16.0))
                .spread_radius(px(-4.0)),
        ]
    }
}

fn blend_hsla(fg: Hsla, bg: Hsla, weight: f32) -> Hsla {
    crate::pages::kit::mix(bg, fg, weight)
}

// ---------- User Message ----------

enum UserSegment {
    Text(String),
    Quote(String),
    Code { lang: String, code: String },
}

fn split_user_segments(text: &str) -> Vec<UserSegment> {
    let mut out = Vec::new();
    let mut text_buf = String::new();
    let mut quote_buf = String::new();
    let mut in_fence: Option<(String, String)> = None;

    let flush_text = |buf: &mut String, out: &mut Vec<UserSegment>| {
        let trimmed = buf.trim_matches('\n');
        if !trimmed.is_empty() {
            out.push(UserSegment::Text(trimmed.to_string()));
        }
        buf.clear();
    };
    let flush_quote = |buf: &mut String, out: &mut Vec<UserSegment>| {
        let trimmed = buf.trim_matches('\n');
        if !trimmed.is_empty() {
            out.push(UserSegment::Quote(trimmed.to_string()));
        }
        buf.clear();
    };

    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some((lang, code_buf)) = &mut in_fence {
            if trimmed.starts_with("```") && trimmed[3..].trim().is_empty() {
                let finished_lang = std::mem::take(lang);
                let finished_code = code_buf.trim_end_matches('\n').to_string();
                in_fence = None;
                out.push(UserSegment::Code {
                    lang: finished_lang,
                    code: finished_code,
                });
            } else {
                if !code_buf.is_empty() {
                    code_buf.push('\n');
                }
                code_buf.push_str(line);
            }
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("```") {
            flush_quote(&mut quote_buf, &mut out);
            flush_text(&mut text_buf, &mut out);
            in_fence = Some((rest.trim().to_string(), String::new()));
            continue;
        }

        if let Some(q) = line
            .strip_prefix("> ")
            .or_else(|| (line == ">").then_some(""))
        {
            flush_text(&mut text_buf, &mut out);
            if !quote_buf.is_empty() {
                quote_buf.push('\n');
            }
            quote_buf.push_str(q);
            continue;
        }

        flush_quote(&mut quote_buf, &mut out);
        if !text_buf.is_empty() {
            text_buf.push('\n');
        }
        text_buf.push_str(line);
    }

    if let Some((lang, code)) = in_fence {
        out.push(UserSegment::Code { lang, code });
    }
    flush_quote(&mut quote_buf, &mut out);
    flush_text(&mut text_buf, &mut out);

    if out.is_empty() && !text.is_empty() {
        out.push(UserSegment::Text(text.to_string()));
    }
    out
}

struct UserRichSegment {
    raw_text: SharedString,
    pad_bytes: Arc<[usize]>,
    links: Arc<[LinkSpan]>,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
}

fn build_user_rich_segment(
    text: &str,
    command: Option<&str>,
    theme: Option<Theme>,
) -> UserRichSegment {
    let command_end = command.map_or(0, str::len);
    let mut mention_ranges: Vec<Range<usize>> = Vec::new();
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = command_end;
    while i < len {
        if bytes[i] == b'@'
            && (i == 0 || bytes[i - 1].is_ascii_whitespace())
            && i + 1 < len
            && !bytes[i + 1].is_ascii_whitespace()
        {
            let start = i;
            i += 1;
            while i < len && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            mention_ranges.push(start..i);
            continue;
        }
        let step = text[i..].chars().next().map_or(1, char::len_utf8);
        i += step;
    }

    let autolinks: Vec<_> = crate::links::autolink::find_autolinks(text)
        .into_iter()
        .filter(|l| {
            l.range.start >= command_end
                && !mention_ranges
                    .iter()
                    .any(|m| l.range.start < m.end && m.start < l.range.end)
        })
        .collect();

    if autolinks.is_empty() {
        let highlights = theme
            .map(|t| user_chip_highlights_from_ranges(command, &mention_ranges, t))
            .unwrap_or_default();
        return UserRichSegment {
            raw_text: text.to_owned().into(),
            pad_bytes: Arc::from([]),
            links: Arc::from([]),
            highlights,
        };
    }

    let mut buf = String::with_capacity(text.len() + autolinks.len() * 8);
    let mut pad_bytes = Vec::new();
    let mut links = Vec::with_capacity(autolinks.len());
    let mut highlights = Vec::new();

    // Map original byte ranges (command + mentions) after inserting link icon pads.
    let mut shifts: Vec<(usize, usize)> = Vec::with_capacity(autolinks.len());
    let mut cursor = 0;
    for link in autolinks {
        if link.range.start > cursor {
            buf.push_str(&text[cursor..link.range.start]);
        }
        let icon = link_icon_for_url(&link.url);
        let icon_range = if icon != LinkIcon::None {
            let r = push_link_icon_pad(&mut buf, &mut pad_bytes);
            shifts.push((link.range.start, r.len()));
            Some(r)
        } else {
            None
        };
        let link_start = icon_range.as_ref().map_or(buf.len(), |r| r.start);
        let text_start = buf.len();
        buf.push_str(&text[link.range.clone()]);
        let end = buf.len();
        links.push(LinkSpan {
            range: link_start..end,
            url: link.url.into(),
            icon_range,
            icon,
        });
        if let Some(t) = theme {
            highlights.push((
                text_start..end,
                HighlightStyle {
                    color: Some(t.c("link")),
                    ..Default::default()
                },
            ));
        }
        cursor = link.range.end;
    }
    if cursor < text.len() {
        buf.push_str(&text[cursor..]);
    }

    if let Some(t) = theme {
        let map_pos = |orig: usize| -> usize {
            let delta: usize = shifts
                .iter()
                .filter(|(at, _)| *at <= orig)
                .map(|(_, added)| *added)
                .sum();
            orig + delta
        };
        let mut chip_hl = Vec::new();
        if let Some(cmd) = command {
            let accent = t.c("control-on");
            let end = cmd.len();
            for (range, color) in [(0..1, accent.opacity(0.55)), (1..end, accent)] {
                chip_hl.push((
                    range,
                    HighlightStyle {
                        color: Some(color),
                        font_weight: Some(FontWeight::MEDIUM),
                        ..Default::default()
                    },
                ));
            }
        }
        for m in &mention_ranges {
            chip_hl.push((
                map_pos(m.start)..map_pos(m.end),
                HighlightStyle {
                    color: Some(t.c("control-on")),
                    font_weight: Some(FontWeight::MEDIUM),
                    ..Default::default()
                },
            ));
        }
        chip_hl.extend(highlights);
        chip_hl.sort_by_key(|(r, _)| r.start);
        highlights = chip_hl;
    }

    UserRichSegment {
        raw_text: buf.into(),
        pad_bytes: pad_bytes.into(),
        links: links.into(),
        highlights,
    }
}

fn user_chip_highlights_from_ranges(
    command: Option<&str>,
    mention_ranges: &[Range<usize>],
    t: Theme,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut highlights = Vec::new();
    if let Some(command) = command {
        let accent = t.c("control-on");
        let end = command.len();
        for (range, color) in [(0..1, accent.opacity(0.55)), (1..end, accent)] {
            highlights.push((
                range,
                HighlightStyle {
                    color: Some(color),
                    font_weight: Some(FontWeight::MEDIUM),
                    ..Default::default()
                },
            ));
        }
    }
    for m in mention_ranges {
        highlights.push((
            m.clone(),
            HighlightStyle {
                color: Some(t.c("control-on")),
                font_weight: Some(FontWeight::MEDIUM),
                ..Default::default()
            },
        ));
    }
    highlights
}

pub(super) fn collect_user_segments(text: &str, msg_ix: usize, out: &mut Vec<SourceSegment>) {
    for (seg_ix, seg) in split_user_segments(text).into_iter().enumerate() {
        let (raw_text, pad_bytes) = match seg {
            UserSegment::Text(s) => {
                let cmd = if seg_ix == 0 {
                    leading_command(&s)
                } else {
                    None
                };
                let rich = build_user_rich_segment(&s, cmd, None);
                (rich.raw_text, rich.pad_bytes)
            }
            UserSegment::Quote(q) => {
                let rich = build_user_rich_segment(&q, None, None);
                (rich.raw_text, rich.pad_bytes)
            }
            UserSegment::Code { code, .. } => (code.into(), Arc::from([])),
        };
        out.push(SourceSegment {
            node: SelectableId { msg_ix, seg_ix },
            raw_text,
            pad_bytes,
        });
    }
}

fn leading_command(text: &str) -> Option<&str> {
    let name = text.strip_prefix('/')?.split(char::is_whitespace).next()?;
    (name.as_bytes().first()?.is_ascii_alphabetic()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':')))
    .then_some(&text[..name.len() + 1])
}

fn draft_with_command(command: &str, draft: &str) -> String {
    if leading_command(draft) == Some(command) {
        draft.to_owned()
    } else {
        format!("{command} {}", draft.trim_start())
    }
}

#[cfg(test)]
fn user_chip_highlights(
    text: &str,
    command: Option<&str>,
    t: Theme,
) -> Vec<(Range<usize>, HighlightStyle)> {
    build_user_rich_segment(text, command, Some(t)).highlights
}

fn command_button(
    command: SharedString,
    source: SharedString,
    card: CardContext<'_>,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    let CardContext {
        session_ix,
        msg_ix,
        t,
        ..
    } = card;
    let selection = card.selection.clone();
    // Size the hit target in the same font as the command. The visible text
    // stays in its original selectable node, including the arguments.
    crate::ui::test_target(row(), "user-command")
        .id(("usr-command", msg_ix))
        .role(gpui::Role::Button)
        .aria_label(command.clone())
        .focusable()
        .tab_stop(true)
        .absolute()
        .left_0()
        .top_0()
        .max_w_full()
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .border_b_1()
        .border_color(gpui::transparent_black())
        .hover(|s| s.border_color(t.c("control-on")))
        .focus_visible(|s| {
            s.rounded(px(4.))
                .shadow(crate::ui::elevated_card_shadow(t, t.c("focus-ring-color")))
        })
        .child(div().invisible().child(command.clone()))
        .on_click(
            cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                if !event.standard_click()
                    || event.click_count() != 1
                    || this.page != crate::Page::Chat
                    || this.overlay.is_some()
                    || this.active != session_ix
                    || !this.sessions.get(session_ix).is_some_and(|s| {
                        !s.archived
                            && matches!(
                                s.messages.get(msg_ix),
                                Some(Message::User(latest)) if latest == source.as_ref()
                            )
                    })
                {
                    return;
                }
                if !event.is_keyboard() {
                    let state = selection.borrow();
                    let node = SelectableId { msg_ix, seg_ix: 0 };
                    if state.has_selection()
                        || !state
                            .hit_point(event.position(), false)
                            .is_some_and(|point| {
                                point.node == node && point.byte_ix < command.len()
                            })
                    {
                        return;
                    }
                }
                if this.composer.is_composing(cx) {
                    this.notice(t.tr("Finish composing first.", "请先完成输入法组字。"), cx);
                    return;
                }
                // Reinsert just the command, never execute a slash action here.
                let draft = draft_with_command(&command, &this.composer.value(cx));
                if this.host.is_some()
                    && draft.encode_utf16().count() > crate::host::MAX_PROMPT_UNITS
                {
                    this.notice(crate::host::draft_limit_notice(t), cx);
                    return;
                }
                this.composer.focus(window, cx);
                this.composer.set_value(draft, window, cx);
            }),
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UserEditMode {
    Hidden,
    Steered,
    Cancelled,
    LocalFork,
    HostCopyOnly,
    LiveRewind,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_user_message(
    text: &str,
    meta: Option<&crate::host::MessageTurnMeta>,
    card: CardContext<'_>,
    edits: &UserEdits,
    expanded: bool,
    edit_mode: UserEditMode,
    rewind_panel: Option<Div>,
    plugin_actions: Vec<AnyElement>,
    window: &mut gpui::Window,
    cx: &mut Context<Workbench>,
) -> Div {
    if let Some(editor) = edits.render(card, cx) {
        return editor;
    }
    let CardContext {
        session_ix,
        msg_ix,
        width,
        t,
        copied,
        selection,
        settings,
        ..
    } = card;
    let bubble_max = (width * 0.80).max(0.);
    let full_copy: SharedString = text.to_string().into();
    let segments = split_user_segments(text);
    let msg_copied = copied == Some(CopiedTarget::Message(session_ix, msg_ix));

    let mut bubble_body = col()
        .min_w_0()
        .max_w_full()
        .gap(px(6.0))
        .font(settings.ui_font())
        .text_size(px(t.prose))
        .line_height(px(t.prose * 1.55))
        .text_color(t.c("message-user-fg"));

    for (seg_ix, seg) in segments.into_iter().enumerate() {
        let node = SelectableId { msg_ix, seg_ix };
        match seg {
            UserSegment::Text(s) => {
                let command = if seg_ix == 0 {
                    leading_command(&s)
                } else {
                    None
                };
                let rich = build_user_rich_segment(&s, command, Some(t));
                let button = command.filter(|_| card.focused).map(|command| {
                    command_button(command.to_owned().into(), full_copy.clone(), card, cx)
                });
                let el = SelectableText::new(
                    ("usr-txt", ((msg_ix as u64) << 16) | (seg_ix as u64)),
                    node,
                    rich.raw_text,
                    rich.highlights,
                    None,
                    t.c("selection"),
                    selection.clone(),
                )
                .with_inline_meta(
                    rich.pad_bytes,
                    rich.links,
                    t.c("border-strong"),
                    t.c("link-hover"),
                    t.c("text-tertiary"),
                    t.c("thread-fox"),
                );
                bubble_body =
                    bubble_body.child(div().relative().min_w_0().child(el).children(button));
            }
            UserSegment::Quote(q) => {
                let rich = build_user_rich_segment(&q, None, Some(t));
                let el = SelectableText::new(
                    ("usr-qt", ((msg_ix as u64) << 16) | (seg_ix as u64)),
                    node,
                    rich.raw_text,
                    rich.highlights,
                    None,
                    t.c("selection"),
                    selection.clone(),
                )
                .with_inline_meta(
                    rich.pad_bytes,
                    rich.links,
                    t.c("border-strong"),
                    t.c("link-hover"),
                    t.c("text-tertiary"),
                    t.c("thread-fox"),
                );
                bubble_body = bubble_body.child(quote::render(q, node, el, card, window, cx));
            }
            UserSegment::Code { lang, code } => {
                let spans: Vec<(Range<usize>, HighlightStyle)> =
                    highlight_code_tokens(&lang, &code)
                        .into_iter()
                        .map(|(r, k)| (r.clone(), k.style(t)))
                        .collect();
                let code_shared: SharedString = code.into();
                let copy_code = code_shared.clone();
                let code_key = (session_ix, msg_ix, 10_000 + seg_ix);
                let code_copied = copied == Some(CopiedTarget::CodeBlock(code_key));
                let el = SelectableText::new(
                    ("usr-code", ((msg_ix as u64) << 16) | (seg_ix as u64)),
                    node,
                    code_shared,
                    spans,
                    None,
                    t.c("selection"),
                    selection.clone(),
                );

                let code_size = thread_code_size(t, settings);
                let mut code_card = col()
                    .group("user-code")
                    .w_full()
                    .min_w_0()
                    .rounded(px(8.0))
                    .bg(t.c("bg-app"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .overflow_hidden();

                code_card = code_card
                    .child(
                        row()
                            .w_full()
                            .h(px(30.))
                            .pl(px(12.))
                            .pr(px(6.))
                            .font(settings.ui_font())
                            .text_size(px(12.5))
                            .text_color(t.c("text-secondary"))
                            .child(if lang.is_empty() {
                                SharedString::from("code")
                            } else {
                                SharedString::from(lang)
                            })
                            .child(div().flex_1())
                            .child(
                                row()
                                    .id(("usr-code-cp", ((msg_ix as u64) << 16) | (seg_ix as u64)))
                                    .role(gpui::Role::Button)
                                    .aria_label(t.tr("Copy code", "复制代码"))
                                    .when(width >= 720. && !code_copied, |d| {
                                        d.opacity(0.).group_hover("user-code", |s| s.opacity(1.))
                                    })
                                    .when(card.focused, |d| {
                                        d.focusable()
                                            .tab_stop(true)
                                            .focus_visible(|s| s.opacity(1.).bg(t.c("bg-hover")))
                                    })
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(t.tr("Copy code", "复制代码"))
                                            .build(window, cx)
                                    })
                                    .gap(px(4.0))
                                    .h(px(22.0))
                                    .px(px(6.0))
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_code.to_string(),
                                        ));
                                        this.thread
                                            .mark_copied(CopiedTarget::CodeBlock(code_key), cx);
                                    }))
                                    .child(icon(
                                        if code_copied {
                                            "Tick02Icon"
                                        } else {
                                            "Copy01Icon"
                                        },
                                        12.5,
                                        if code_copied {
                                            t.c("success")
                                        } else {
                                            t.c("text-secondary")
                                        },
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .id(("usr-code-sc", ((msg_ix as u64) << 16) | (seg_ix as u64)))
                            .w_full()
                            .min_w_0()
                            .px(px(12.))
                            .pt(px(2.))
                            .pb(px(10.))
                            .overflow_x_scroll()
                            .font(settings.code_font())
                            .text_size(px(code_size))
                            .line_height(px(code_size * 1.65))
                            .text_color(t.c("text-primary"))
                            .map(|mut d| {
                                d.style().text.white_space = Some(WhiteSpace::Nowrap);
                                d
                            })
                            .child(el),
                    );

                bubble_body = bubble_body.child(code_card);
            }
        }
    }

    let copy_label = if msg_copied {
        t.tr("Copied", "已复制")
    } else {
        t.tr("Copy", "复制")
    };

    let pictures = meta.map_or(&[][..], |m| m.images.as_ref());
    let end_tag = meta
        .and_then(|m| m.turn_end.as_ref())
        .and_then(|end| super::turn_usage::render_turn_end_tag(end, t));
    let inline_edit = edit_mode == UserEditMode::Cancelled;
    let controls = CardContext {
        actions_focus: None,
        actions_opacity: if rewind_panel.is_some() {
            1.
        } else {
            card.actions_opacity
        },
        ..card
    };
    let edit = (edit_mode != UserEditMode::Hidden)
        .then(|| edit::action(controls, edit_mode, full_copy.clone(), cx));
    let (hover, inline) = if inline_edit {
        (None, edit)
    } else {
        (edit, None)
    };
    let actions = action_bar(controls)
        .justify_end()
        .children(hover)
        .when(!text.is_empty(), |d| {
            d.child(
                action_button(("usr-copy", msg_ix as u64), copy_label, controls)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        cx.write_to_clipboard(ClipboardItem::new_string(full_copy.to_string()));
                        this.thread
                            .mark_copied(CopiedTarget::Message(session_ix, msg_ix), cx);
                    }))
                    .child(super::motion::CopyGlyph {
                        copied: msg_copied,
                        t,
                    }),
            )
        })
        .children(plugin_actions);
    let footer = row()
        .when_some(card.actions_focus, |d, handle| d.track_focus(handle))
        .min_w_0()
        .max_w_full()
        .justify_end()
        .gap(px(6. * t.ui_scale()))
        .when(end_tag.is_none(), |d| d.mr(px(-6.)))
        .children(meta.and_then(|m| super::turn_usage::render_user_meta(m, controls, cx)))
        .child(actions)
        .when_some(end_tag, |d, tag| d.child(tag))
        .children(inline);

    col()
        .w_full()
        .min_w_0()
        .relative()
        .items_end()
        .when_some(card.images.filter(|_| !pictures.is_empty()), |d, images| {
            d.child(
                images
                    .gallery(session_ix, msg_ix, 0, pictures, t, cx)
                    .max_w(px(bubble_max.min(600.)))
                    .mb(px(6.)),
            )
        })
        .when(!text.is_empty(), |d| {
            d.child(
                div()
                    .max_w(px(bubble_max))
                    .min_w_0()
                    .px(px(crate::settings::themes::length(
                        "message-user-padding-x",
                        14.,
                    )))
                    .py(px(crate::settings::themes::length(
                        "message-user-padding-y",
                        8.,
                    )))
                    .rounded(px(crate::settings::themes::radius(
                        "message-user-radius",
                        12.,
                    )))
                    .border(px(crate::settings::themes::length(
                        "message-user-border-width",
                        0.,
                    )))
                    .border_color(t.c("message-user-border"))
                    .bg(t.c("message-user-bg"))
                    .child(clamp::render(bubble_body, expanded, card, window, cx)),
            )
        })
        .child(footer)
        .children(rewind_panel)
}

fn action_bar(card: CardContext<'_>) -> Div {
    let bar = row();
    #[cfg(feature = "visual-tests")]
    let bar = {
        let index = card.msg_ix;
        bar.on_children_prepainted(move |buttons, _, _| {
            for (i, bounds) in buttons.iter().enumerate() {
                crate::visual_tests::record_target(&format!("message-action-{index}-{i}"), *bounds);
            }
        })
    };
    bar.when_some(card.actions_focus, |d, handle| d.track_focus(handle))
        .min_w_0()
        .max_w_full()
        .flex_wrap()
        .min_h(px(28. * card.t.ui_scale()))
        .gap(px(2.))
}

fn action_button(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    card: CardContext<'_>,
) -> gpui::Stateful<Div> {
    let t = card.t;
    let edge = px(28. * t.ui_scale());
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .opacity(card.actions_opacity)
        .when(card.focused, |d| {
            d.focusable()
                .tab_stop(true)
                .focus_visible(|s| s.opacity(1.).bg(t.c("thread-hover")))
        })
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .flex_none()
        .justify_center()
        .size(edge)
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|s| s.bg(t.c("thread-hover")))
        .active(|s| s.bg(t.c("bg-selected")))
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
}

// ---------- Assistant Reply Footer ----------

pub(super) fn render_assistant_footer(
    reply_markdown: SharedString,
    archived: bool,
    fork_anchor: Option<String>,
    card: CardContext<'_>,
    plugin_actions: Vec<AnyElement>,
    turn_meta_tail: Option<AnyElement>,
    cx: &mut Context<Workbench>,
) -> Div {
    let CardContext {
        session_ix,
        msg_ix,
        t,
        copied,
        ..
    } = card;
    let is_copied = copied == Some(CopiedTarget::Message(session_ix, msg_ix));
    let copy_str = reply_markdown.clone();
    let quote_str = reply_markdown;
    let copy_label = if is_copied {
        t.tr("Copied", "已复制")
    } else {
        t.tr("Copy reply", "复制回复")
    };
    let quote_label = t.tr("Quote in composer", "引用到输入框");
    let fork_label = t.tr("Fork from here", "从这里另开会话");
    let key = ((session_ix as u64) << 32) | (msg_ix as u64);

    action_bar(card)
        .w_full()
        .ml(px(-6.))
        .child(
            action_button(("ast-copy", key), copy_label, card)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_str.to_string()));
                    this.thread
                        .mark_copied(CopiedTarget::Message(session_ix, msg_ix), cx);
                }))
                .child(super::motion::CopyGlyph {
                    copied: is_copied,
                    t,
                }),
        )
        .when(!archived, |d| {
            d.child(
                action_button(("ast-quote", key), quote_label, card)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.quote_message_into_composer(
                            session_ix, msg_ix, &quote_str, window, cx,
                        );
                    }))
                    .child(icon("QuoteDownIcon", 16., t.c("icon-default"))),
            )
        })
        .when_some(fork_anchor, |d, anchor| {
            d.child(
                action_button(("ast-fork", key), fork_label, card)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if this.fork_live_reply(session_ix, anchor.clone(), cx) {
                            this.thread.clear_selection();
                        }
                    }))
                    .child(icon("GitForkIcon", 16., t.c("icon-default"))),
            )
        })
        .children(plugin_actions)
        .children(turn_meta_tail)
}

// ---------- Tool Call Card ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToolKind {
    Regular,
    Thought,
    Plan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToolStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
    Empty,
}

pub(super) struct ToolMeta {
    pub kind: ToolKind,
    pub status: ToolStatus,
    pub has_real_body: bool,
    pub is_hook_failure: bool,
    pub glyph: &'static str,
    pub verb: SharedString,
    pub target: Option<SharedString>,
    pub diff_counts: Option<(usize, usize)>,
}

fn clean_thought_preview(body: &str) -> Option<SharedString> {
    let line = body
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !matches!(*l, "Running..." | "Running…"))?;
    let stripped = line.trim_start_matches(['#', '>', '-', '*', ' ']).trim();
    (!stripped.is_empty()).then(|| stripped.to_string().into())
}

pub(super) fn is_thought_title(title: &str) -> bool {
    let trimmed = title.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower == "thinking"
        || lower == "thought"
        || lower == "reasoning"
        || lower.starts_with("thinking ")
        || lower.starts_with("thinking…")
        || lower.starts_with("thinking...")
        || lower.starts_with("thought ")
        || lower.starts_with("thought:")
        || trimmed.starts_with("思考")
        || trimmed.starts_with("推理")
}

pub(super) fn tool_has_real_body(body: &str) -> bool {
    let t = body.trim();
    !t.is_empty()
        && !matches!(
            t,
            "Running..." | "Running…" | "Failed" | "Cancelled" | "Canceled"
        )
}

pub(super) fn tool_has_expandable_body(
    title: &str,
    body: &str,
    info: Option<&crate::session::ToolInfo>,
    is_running_step: bool,
) -> bool {
    if info.is_some_and(|i| i.review.is_some()) {
        return false;
    }
    if is_thought_title(title) {
        return tool_has_real_body(body);
    }
    tool_has_real_body(body)
        || hook_failure::has_expandable_failure_detail(
            title,
            body,
            tool_is_failed(title, body, info, is_running_step),
        )
}

struct FailureSection {
    id_slot: usize,
    label: &'static str,
    raw_text: String,
    lang: &'static str,
    cappable: bool,
}

fn build_failure_sections(
    title: &str,
    body: &str,
    is_failed: bool,
    hook: Option<&hook_failure::ParsedHookFailure>,
    t: Theme,
) -> Vec<FailureSection> {
    let details = hook_failure::failed_tool_fallback_details(title, body, is_failed, hook);
    let mut sections = Vec::new();
    if let Some(cmd) = details.command {
        sections.push(FailureSection {
            id_slot: 0,
            label: t.tr("Command", "命令"),
            raw_text: cmd,
            lang: "",
            cappable: false,
        });
    }
    if let Some(td) = details.title_detail {
        sections.push(FailureSection {
            id_slot: 1,
            label: t.tr("Details", "详情"),
            raw_text: td,
            lang: "",
            cappable: false,
        });
    }
    if let Some(raw) = details.raw_input_detail {
        let (formatted, lang) = format_tool_body(&raw);
        let lang = if lang == "rust" { "" } else { lang };
        sections.push(FailureSection {
            id_slot: 2,
            label: t.tr("Details", "详情"),
            raw_text: formatted,
            lang,
            cappable: true,
        });
    }
    if let Some(raw_body) = details.body_detail {
        let (formatted, lang) = format_tool_body(&raw_body);
        let lang = if hook.is_some() && lang == "rust" {
            ""
        } else {
            lang
        };
        sections.push(FailureSection {
            id_slot: 3,
            label: t.tr("Result", "结果"),
            raw_text: formatted,
            lang,
            cappable: true,
        });
    }
    sections
}

pub(super) fn tool_selectable_texts(
    title: &str,
    body: &str,
    info: Option<&crate::session::ToolInfo>,
    is_running_step: bool,
) -> Vec<SharedString> {
    if is_thought_title(title) {
        let trimmed = body.trim();
        return if trimmed.is_empty() {
            Vec::new()
        } else {
            vec![trimmed.to_owned().into()]
        };
    }
    let failed = tool_is_failed(title, body, info, is_running_step);
    let hook = hook_failure::parse_hook_failure_message(title, body);
    let use_structured = hook.is_some()
        || (failed && !tool_has_real_body(body) && hook_failure::is_long_failed_title(title));
    if use_structured {
        let details =
            hook_failure::failed_tool_fallback_details(title, body, failed, hook.as_ref());
        let mut out = Vec::new();
        if let Some(cmd) = details.command
            && !cmd.is_empty()
        {
            out.push(cmd.into());
        }
        if let Some(td) = details.title_detail
            && !td.is_empty()
        {
            out.push(td.into());
        }
        if let Some(raw) = details.raw_input_detail {
            let (formatted, _) = format_tool_body(&raw);
            if !formatted.is_empty() {
                out.push(formatted.into());
            }
        }
        if let Some(raw_body) = details.body_detail {
            let (formatted, _) = format_tool_body(&raw_body);
            if !formatted.is_empty() {
                out.push(formatted.into());
            }
        }
        return out;
    }
    if !tool_has_real_body(body) {
        return Vec::new();
    }
    let (formatted, _) = format_tool_body(body);
    if formatted.is_empty() {
        Vec::new()
    } else {
        vec![formatted.into()]
    }
}

pub(super) fn inspect_tool(title: &str, body: &str, is_running_step: bool, t: Theme) -> ToolMeta {
    let trimmed = title.trim();
    let lower = trimmed.to_ascii_lowercase();
    let trimmed_body = body.trim();

    let kind = if is_thought_title(trimmed) {
        ToolKind::Thought
    } else if lower == "plan" || trimmed == "计划" {
        ToolKind::Plan
    } else {
        ToolKind::Regular
    };

    let hook = (kind == ToolKind::Regular)
        .then(|| hook_failure::parse_hook_failure_message(trimmed, body))
        .flatten();

    let base_real_body = tool_has_real_body(trimmed_body);
    let status = if (is_running_step
        && (trimmed_body.is_empty() || matches!(trimmed_body, "Running..." | "Running…")))
        || lower.contains("(in_progress)")
    {
        ToolStatus::Running
    } else if matches!(trimmed_body, "Cancelled" | "Canceled") || lower.contains("(cancelled)") {
        ToolStatus::Cancelled
    } else if trimmed_body == "Failed"
        || lower.contains("(failed)")
        || trimmed_body.starts_with("Error:")
        || trimmed_body.starts_with("error:")
        || hook.is_some()
    {
        ToolStatus::Failed
    } else if !base_real_body {
        ToolStatus::Empty
    } else {
        ToolStatus::Completed
    };

    if let Some(hook) = hook {
        return ToolMeta {
            kind: ToolKind::Regular,
            status,
            has_real_body: base_real_body || hook.has_expandable_detail,
            is_hook_failure: true,
            glyph: "Wrench01Icon",
            verb: hook_failure::hook_failed_label(t).into(),
            target: hook_failure::hook_failure_summary(&hook, t).map(Into::into),
            diff_counts: None,
        };
    }

    let has_real_body = base_real_body
        || (kind == ToolKind::Regular
            && status == ToolStatus::Failed
            && hook_failure::is_long_failed_title(trimmed));

    let glyph = match kind {
        ToolKind::Thought => "AiBrain01Icon",
        ToolKind::Plan => "FileEditIcon",
        ToolKind::Regular => {
            if lower.starts_with("read")
                || lower.contains("read_file")
                || trimmed.starts_with("读取")
            {
                "File01Icon"
            } else if lower.starts_with("edit")
                || lower.starts_with("write")
                || lower.starts_with("apply")
                || lower.starts_with("patch")
                || lower.contains("edit_file")
                || trimmed.starts_with("编辑")
                || trimmed.starts_with("写入")
                || trimmed.starts_with("修改")
            {
                "FileEditIcon"
            } else if lower.starts_with("delete")
                || lower.starts_with("remove")
                || trimmed.starts_with("删除")
            {
                "Delete02Icon"
            } else if lower.starts_with("search")
                || lower.starts_with("grep")
                || lower.starts_with("glob")
                || lower.starts_with("find")
                || lower.contains("batch_search")
                || trimmed.starts_with("搜索")
                || trimmed.starts_with("查找")
            {
                "Search01Icon"
            } else if lower.starts_with("run")
                || lower.starts_with("bash")
                || lower.starts_with("shell")
                || lower.starts_with("exec")
                || lower.starts_with("cargo")
                || lower.starts_with("pnpm")
                || lower.starts_with("git ")
                || lower.starts_with('$')
                || trimmed.starts_with("运行")
                || trimmed.starts_with("执行")
            {
                "ComputerTerminal01Icon"
            } else if lower.starts_with("fetch")
                || lower.starts_with("web")
                || lower.starts_with("browser")
                || lower.contains("http")
                || trimmed.starts_with("浏览")
            {
                "Globe02Icon"
            } else {
                "Wrench01Icon"
            }
        }
    };

    let (verb, target) = if kind == ToolKind::Thought {
        let label = if is_running_step {
            t.tr("Thinking…", "思考中…")
        } else {
            t.tr("Thought", "已思考")
        };
        (label.into(), clean_thought_preview(trimmed_body))
    } else if let Some((v, rest)) = trimmed.split_once(" · ") {
        (
            v.trim().to_string().into(),
            Some(rest.trim().to_string().into()),
        )
    } else if let Some((v, rest)) = trimmed.split_once(": ") {
        (
            v.trim().to_string().into(),
            Some(rest.trim().to_string().into()),
        )
    } else if let Some((v, rest)) = trimmed.split_once(' ')
        && !rest.trim().is_empty()
        && (rest.contains('/')
            || rest.contains('\\')
            || rest.contains('.')
            || rest.starts_with('`')
            || rest.starts_with('"')
            || rest.starts_with('-'))
    {
        (
            v.trim().to_string().into(),
            Some(rest.trim().trim_matches('`').to_string().into()),
        )
    } else {
        (trimmed.to_string().into(), None)
    };

    let diff_counts = if kind == ToolKind::Thought || !has_real_body {
        None
    } else {
        count_diff_lines(body)
    };

    ToolMeta {
        kind,
        status,
        has_real_body,
        is_hook_failure: false,
        glyph,
        verb,
        target,
        diff_counts,
    }
}

fn count_diff_lines(body: &str) -> Option<(usize, usize)> {
    if body.is_empty() {
        return None;
    }
    let mut adds = 0usize;
    let mut dels = 0usize;
    let mut has_hunk = false;
    for line in body.lines() {
        if line.starts_with("@@") || line.starts_with("diff --git") {
            has_hunk = true;
        } else if line.starts_with('+') && !line.starts_with("+++") {
            adds += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            dels += 1;
        }
    }
    if (has_hunk || (adds > 0 && dels > 0)) && (adds + dels > 0) {
        Some((adds, dels))
    } else {
        None
    }
}

pub(super) fn format_tool_body(body: &str) -> (String, &'static str) {
    let trimmed = body.trim();
    if ((trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']')))
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let Ok(pretty) = serde_json::to_string_pretty(&val)
    {
        return (pretty, "json");
    }
    if count_diff_lines(trimmed).is_some() {
        return (trimmed.to_string(), "diff");
    }
    (body.trim_end_matches('\n').to_string(), "rust")
}

#[derive(Clone, Copy)]
pub(super) struct ToolViewOpts<'a> {
    pub info: Option<&'a crate::session::ToolInfo>,
    pub expanded: bool,
    pub is_running_step: bool,
    pub on_rail: bool,
    pub rail_end: bool,
    pub show_all: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ToolPart {
    Read,
    Create,
    Edit,
    Delete,
    Move,
    Execute,
    Search,
    Fetch,
    Thought,
    Memory,
    Other,
}

impl ToolPart {
    fn of(kind: &str) -> Self {
        match kind {
            "read" => Self::Read,
            "edit" => Self::Edit,
            "delete" => Self::Delete,
            "move" => Self::Move,
            "execute" => Self::Execute,
            "search" => Self::Search,
            "fetch" => Self::Fetch,
            // A tool of kind "think" is a call, distinct from a thought entry.
            _ => Self::Other,
        }
    }

    fn verb(self, done: bool, t: Theme) -> &'static str {
        match (self, done) {
            (Self::Read, false) => t.tr("Read", "读取"),
            (Self::Read, true) => t.tr("Read", "读取了"),
            (Self::Create, false) => t.tr("Create", "创建"),
            (Self::Create, true) => t.tr("Created", "创建了"),
            (Self::Edit, false) => t.tr("Edit", "编辑"),
            (Self::Edit, true) => t.tr("Edited", "编辑了"),
            (Self::Delete, false) => t.tr("Delete", "删除"),
            (Self::Delete, true) => t.tr("Deleted", "删除了"),
            (Self::Move, false) => t.tr("Move", "移动"),
            (Self::Move, true) => t.tr("Moved", "移动了"),
            (Self::Execute, false) => t.tr("Run", "运行"),
            (Self::Execute, true) => t.tr("Ran", "运行了"),
            _ => "",
        }
    }
}

fn tool_glyph(kind: &str) -> &'static str {
    match kind {
        "read" => "File01Icon",
        "edit" => "FileEditIcon",
        "delete" => "Delete02Icon",
        "move" => "ArrowDataTransferHorizontalIcon",
        "search" => "Search01Icon",
        "execute" => "ComputerTerminal01Icon",
        "think" => "AiBrain01Icon",
        "fetch" => "Globe02Icon",
        "switch_mode" => "RepeatIcon",
        _ => "Wrench01Icon",
    }
}

fn tool_status(status: &str) -> ToolStatus {
    match status {
        "completed" => ToolStatus::Completed,
        "failed" => ToolStatus::Failed,
        "cancelled" => ToolStatus::Cancelled,
        _ => ToolStatus::Running,
    }
}

pub(super) fn tool_is_failed(
    title: &str,
    body: &str,
    info: Option<&crate::session::ToolInfo>,
    is_running_step: bool,
) -> bool {
    if is_thought_title(title) {
        return false;
    }
    if let Some(info) = info {
        return tool_status(&info.status) == ToolStatus::Failed;
    }
    let trimmed = title.trim();
    let lower = trimmed.to_ascii_lowercase();
    let trimmed_body = body.trim();
    let running = (is_running_step
        && (trimmed_body.is_empty() || matches!(trimmed_body, "Running..." | "Running…")))
        || lower.contains("(in_progress)");
    let cancelled =
        matches!(trimmed_body, "Cancelled" | "Canceled") || lower.contains("(cancelled)");
    !running
        && !cancelled
        && (trimmed_body == "Failed"
            || lower.contains("(failed)")
            || trimmed_body.starts_with("Error:")
            || trimmed_body.starts_with("error:")
            || hook_failure::parse_hook_failure_title(trimmed).is_some())
}

struct ToolPartCount {
    kind: ToolPart,
    count: usize,
    paths: Vec<String>,
}

impl ToolPartCount {
    fn label(&self, t: Theme) -> String {
        let n = self.count;
        match self.kind {
            ToolPart::Thought => t.tr("Thought", "思考").to_owned(),
            ToolPart::Memory if t.zh => format!("更新了 {n} 次记忆"),
            ToolPart::Memory if n == 1 => "Updated memory".into(),
            ToolPart::Memory => format!("Updated memory {n} times"),
            ToolPart::Execute if t.zh => format!("运行了 {n} 条命令"),
            ToolPart::Execute if n == 1 => "Ran a command".into(),
            ToolPart::Execute => format!("Ran {n} commands"),
            ToolPart::Search if t.zh => format!("搜索了 {n} 次"),
            ToolPart::Search if n == 1 => "Searched once".into(),
            ToolPart::Search => format!("Searched {n} times"),
            ToolPart::Fetch if t.zh => format!("获取了 {n} 个网页"),
            ToolPart::Fetch if n == 1 => "Fetched a page".into(),
            ToolPart::Fetch => format!("Fetched {n} pages"),
            ToolPart::Other if t.zh => format!("使用了 {n} 个工具"),
            ToolPart::Other if n == 1 => "Used a tool".into(),
            ToolPart::Other => format!("Used {n} tools"),
            kind => {
                let verb = kind.verb(true, t);
                if self.paths.is_empty() {
                    return if t.zh {
                        format!("{verb} {n} 个文件")
                    } else {
                        format!("{verb} {n} {}", if n == 1 { "file" } else { "files" })
                    };
                }
                let names = file_summary_names(&self.paths, t);
                let more = n - self.paths.len();
                if more == 0 {
                    format!("{verb} {names}")
                } else if t.zh {
                    format!("{verb} {names} 及另外 {more} 个文件")
                } else {
                    format!("{verb} {names} and {more} more")
                }
            }
        }
    }
}

// The first two names get just enough trailing folders to tell them apart.
fn file_summary_names(paths: &[String], t: Theme) -> String {
    let parts: Vec<Vec<_>> = paths
        .iter()
        .map(|path| path.split(['/', '\\']).filter(|p| !p.is_empty()).collect())
        .collect();
    let mut depth = 1;
    if let [a, b] = parts.as_slice() {
        while depth < a.len().max(b.len())
            && a[a.len().saturating_sub(depth)..] == b[b.len().saturating_sub(depth)..]
        {
            depth += 1;
        }
    }
    parts
        .iter()
        .map(|path| path[path.len().saturating_sub(depth)..].join("/"))
        .collect::<Vec<_>>()
        .join(t.tr(", ", "、"))
}

pub(super) struct ToolGroupSummary {
    pictures: Vec<super::images::Picture>,
    parts: Vec<ToolPartCount>,
    current: Option<String>,
    completed_count: usize,
    elapsed_ms: Option<u64>,
    pub glyphs: Vec<&'static str>,
    pub thought_count: usize,
    pub tool_count: usize,
    pub failed_count: usize,
    pub adds: usize,
    pub dels: usize,
}

impl ToolGroupSummary {
    fn completed_label(&self, t: Theme) -> Option<String> {
        let n = self.completed_count;
        (self.current.is_some() && n > 0).then(|| {
            if t.zh {
                format!("· 已完成 {n} 项")
            } else {
                format!("· {n} done")
            }
        })
    }

    pub fn label(&self, t: Theme) -> String {
        if let Some(current) = &self.current {
            return current.clone();
        }
        if !self.parts.is_empty() {
            return self
                .parts
                .iter()
                .filter(|p| p.kind != ToolPart::Thought || self.parts.len() == 1)
                .map(|p| p.label(t))
                .collect::<Vec<_>>()
                .join(" · ");
        }
        if self.thought_count > 0 && self.tool_count > 0 {
            if t.zh {
                format!("已思考 · 执行 {} 个工具", self.tool_count)
            } else if self.tool_count == 1 {
                "Thought · Used 1 tool".to_string()
            } else {
                format!("Thought · Used {} tools", self.tool_count)
            }
        } else if self.thought_count > 0 {
            if t.zh {
                format!("已思考 {} 步", self.thought_count)
            } else {
                format!("Thought ({} steps)", self.thought_count)
            }
        } else if t.zh {
            format!("已执行 {} 个工具", self.tool_count)
        } else {
            format!("Used {} tools", self.tool_count)
        }
    }
}

// Prefer work in progress to queued calls. Between calls, only the live tail
// keeps naming the last one to finish. Thread order breaks ties and missing times.
fn current_call(run: &[Message], latest: bool, t: Theme) -> Option<String> {
    let (priority, _, title, body, info) = run
        .iter()
        .filter_map(|msg| {
            let Message::Tool {
                title,
                body,
                info: Some(info),
                ..
            } = msg
            else {
                return None;
            };
            if info.review.is_some() {
                return None;
            }
            let (priority, at) = match info.status.as_str() {
                "in_progress" => (2, info.started_at),
                "pending" => (1, info.started_at),
                _ if latest => (0, info.ended_at),
                _ => return None,
            };
            Some((priority, at, title, body, info))
        })
        .reduce(|prev, next| {
            if prev.0 > next.0
                || (prev.0 == next.0 && matches!((prev.1, next.1), (Some(a), Some(b)) if a > b))
            {
                prev
            } else {
                next
            }
        })?;
    let meta = described_tool(title, body, info, t);
    let mut text = meta.verb.to_string();
    if let Some(target) = meta.target {
        text.push(' ');
        text.push_str(&target);
    }
    if priority == 0
        && let Some(Message::Tool {
            title,
            body,
            info: None,
            ..
        }) = run.last()
        && is_thought_title(title)
        && let Some(heading) = clean_thought_preview(body)
    {
        text.push_str(" · ");
        text.push_str(&heading);
    }
    // A command can include a whole script. Bound the label before layout.
    let text = text.lines().next()?.trim();
    (!text.is_empty()).then(|| text.chars().take(500).collect())
}

fn tool_elapsed_ms(info: &crate::session::ToolInfo) -> Option<u64> {
    let start = info.started_at?;
    match info.ended_at {
        Some(end) => end.checked_sub(start),
        None if matches!(info.status.as_str(), "pending" | "in_progress") => {
            Some(elapsed_turn_ms(start.try_into().ok()?))
        }
        None => None,
    }
}

// The live stopwatch pauses between calls and counts concurrent work once.
// The finished summary instead reports the sum of the individual durations.
fn group_elapsed_ms(run: &[Message], ongoing: bool) -> Option<u64> {
    let mut total = 0u64;
    let mut intervals = Vec::new();
    for msg in run {
        let Message::Tool {
            info: Some(info), ..
        } = msg
        else {
            return None;
        };
        let start = info.started_at?;
        if ongoing {
            intervals.push((start, start.checked_add(tool_elapsed_ms(info)?)?));
        } else {
            total = total.checked_add(info.ended_at?.checked_sub(start)?)?;
        }
    }
    intervals.sort_unstable();
    let mut until = 0;
    for (start, end) in intervals {
        total += end.saturating_sub(start.max(until));
        until = until.max(end);
    }
    Some(total)
}

fn tool_duration(ms: u64, live: bool) -> String {
    match ms {
        0..1000 if !live => format!("{}ms", ms.max(1)),
        0..60_000 => format!("{}.{}s", ms / 1000, ms / 100 % 10),
        60_000..3_600_000 => format!("{}m {:02}s", ms / 60_000, ms / 1000 % 60),
        3_600_000..86_400_000 => format!("{}h {:02}m", ms / 3_600_000, ms / 60_000 % 60),
        _ => format!("{}d {}h", ms / 86_400_000, ms / 3_600_000 % 24),
    }
}

pub(super) fn summarize_tool_group<'a>(
    messages: &'a [Message],
    run_start: usize,
    run_end: usize,
    running: bool,
    t: Theme,
) -> ToolGroupSummary {
    use std::collections::HashSet;

    let end = run_end.saturating_add(1).min(messages.len());
    let run = messages.get(run_start..end).unwrap_or_default();
    let current = running
        .then(|| current_call(run, end == messages.len(), t))
        .flatten();
    let mut summary = ToolGroupSummary {
        pictures: Vec::new(),
        parts: Vec::new(),
        elapsed_ms: group_elapsed_ms(run, current.is_some()),
        current,
        completed_count: 0,
        glyphs: Vec::with_capacity(3),
        thought_count: 0,
        tool_count: 0,
        failed_count: 0,
        adds: 0,
        dels: 0,
    };
    let structured = run
        .iter()
        .any(|m| matches!(m, Message::Tool { info: Some(_), .. }));
    // A file created in this run is still "Created" if a later call edits it.
    let created: HashSet<_> = run
        .iter()
        .filter_map(|m| match m {
            Message::Tool {
                info: Some(info), ..
            } if info.kind == "edit" => Some(&info.changes),
            _ => None,
        })
        .flatten()
        .filter(|c| c.created)
        .map(|c| c.path.as_str())
        .collect();
    let mut seen = HashSet::new();
    let mut add = |kind: ToolPart, path: Option<&'a str>| {
        let path = path.filter(|p| !p.is_empty());
        if let Some(path) = path
            && !seen.insert((kind, path))
        {
            return;
        }
        let part = match summary.parts.iter_mut().find(|p| p.kind == kind) {
            Some(part) => part,
            None => {
                summary.parts.push(ToolPartCount {
                    kind,
                    count: 0,
                    paths: Vec::new(),
                });
                summary.parts.last_mut().unwrap()
            }
        };
        part.count += 1;
        if let Some(path) = path
            && part.paths.len() < 2
        {
            part.paths.push(path.to_owned());
        }
    };
    for msg in run {
        let Message::Tool {
            title, body, info, ..
        } = msg
        else {
            continue;
        };
        let (glyph, status) = if let Some(info) = info {
            summary.tool_count += 1;
            summary.pictures.extend_from_slice(&info.images);
            summary.completed_count += usize::from(info.status == "completed");
            let memory = info.review.as_ref().filter(|r| r.is_memory_step());
            let kind = if memory.is_some() {
                ToolPart::Memory
            } else {
                ToolPart::of(info.display_kind())
            };
            let file_kind = |path: &str| {
                if kind == ToolPart::Edit && created.contains(path) {
                    ToolPart::Create
                } else {
                    kind
                }
            };
            if kind == ToolPart::Edit && !info.changes.is_empty() {
                for change in &info.changes {
                    add(file_kind(&change.path), Some(&change.path));
                    summary.adds += change.additions;
                    summary.dels += change.deletions;
                }
            } else if matches!(
                kind,
                ToolPart::Edit | ToolPart::Read | ToolPart::Delete | ToolPart::Move
            ) {
                let path = info.path.as_deref();
                add(path.map_or(kind, file_kind), path);
            } else {
                add(kind, None);
            }
            if let Some(review) = memory {
                (memory::GLYPH, memory::status(review))
            } else {
                (tool_glyph(info.display_kind()), tool_status(&info.status))
            }
        } else {
            let meta = inspect_tool(title, body, false, t);
            let kind = if meta.kind == ToolKind::Thought {
                summary.thought_count += 1;
                ToolPart::Thought
            } else {
                summary.tool_count += 1;
                ToolPart::Other
            };
            if structured {
                add(kind, None);
            }
            if let Some((a, d)) = meta.diff_counts {
                summary.adds += a;
                summary.dels += d;
            }
            (meta.glyph, meta.status)
        };
        if structured {
            // stackedGlyphs keeps the three latest distinct glyphs, oldest first.
            summary.glyphs.retain(|&g| g != glyph);
            if summary.glyphs.len() == 3 {
                summary.glyphs.remove(0);
            }
            summary.glyphs.push(glyph);
        } else if summary.glyphs.len() < 3 && !summary.glyphs.contains(&glyph) {
            summary.glyphs.push(glyph);
        }
        summary.failed_count += usize::from(status == ToolStatus::Failed);
    }
    if summary.glyphs.is_empty() {
        summary.glyphs.push("Wrench01Icon");
    }
    summary
}

fn render_diff_counts(
    adds: usize,
    dels: usize,
    code_family: impl Into<SharedString>,
    t: Theme,
) -> Option<Div> {
    (adds + dels > 0).then(|| {
        row()
            .flex_none()
            .gap(px(5.0))
            .font_family(code_family)
            .text_size(px(11.5))
            .when(adds > 0, |d| {
                d.child(
                    div()
                        .text_color(t.c("code-success"))
                        .child(format!("+{adds}")),
                )
            })
            .when(dels > 0, |d| {
                d.child(
                    div()
                        .text_color(t.c("thread-del"))
                        .child(format!("−{dels}")),
                )
            })
    })
}

fn render_tool_status_badge(status: ToolStatus, t: Theme) -> Option<Div> {
    match status {
        ToolStatus::Failed => Some(
            div()
                .flex_none()
                .px(px(6.0))
                .py(px(1.0))
                .rounded(px(5.0))
                .bg(t.c("danger-tint"))
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("danger"))
                .child(t.tr("Failed", "失败")),
        ),
        ToolStatus::Cancelled => Some(
            div()
                .flex_none()
                .px(px(6.0))
                .py(px(1.0))
                .rounded(px(5.0))
                .bg(t.c("bg-subtle"))
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("thread-muted"))
                .child(t.tr("Cancelled", "已取消")),
        ),
        ToolStatus::Running | ToolStatus::Completed | ToolStatus::Empty => None,
    }
}

fn tool_tile(glyph: &'static str, large: bool, t: Theme) -> Div {
    row()
        .flex_none()
        .size(px(if large { 22. } else { 18. }))
        .rounded(px(if large { 6. } else { 5. }))
        .bg(t.c("shell-card"))
        .shadow(crate::ui::elevated_card_shadow(t, t.c("border-subtle")))
        .justify_center()
        .child(icon(glyph, 12., t.c("icon-default")))
}

fn cap_lines_prefix(text: &str, max_lines: usize) -> (&str, usize, bool) {
    let total_lines = text.lines().count().max(1);
    if total_lines <= max_lines {
        return (text, total_lines, false);
    }
    let mut cut = text.len();
    let mut seen = 0usize;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            seen += 1;
            if seen == max_lines {
                cut = idx;
                break;
            }
        }
    }
    (&text[..cut], total_lines, true)
}

#[derive(Clone, Copy)]
pub(super) struct ToolMetrics {
    pub(super) header: f32,
    pub(super) step: f32,
    pub(super) close: f32,
}

impl ToolMetrics {
    pub(super) fn new(scale: f32) -> Self {
        Self {
            // The stack has a 22 px tile, 0.5 px inset and 4 px padding.
            header: (32. * scale).max(31.),
            step: (30. * scale).max(24.),
            close: (28. * scale).max(20.),
        }
    }

    pub(super) fn footer(self) -> f32 {
        self.close + 9.
    }
}

enum GroupHeader<'a> {
    Inline { open: bool, card: CardContext<'a> },
    Sticky { width: f32, t: Theme },
}

pub(super) fn render_tool_group_summary(
    run_start: usize,
    run_end: usize,
    summary: ToolGroupSummary,
    card: CardContext<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    tool_group_header(
        run_start,
        run_end,
        summary,
        GroupHeader::Inline { open: false, card },
        cx,
    )
}

pub(super) fn render_tool_group_open_header(
    run_start: usize,
    run_end: usize,
    summary: ToolGroupSummary,
    card: CardContext<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    tool_group_header(
        run_start,
        run_end,
        summary,
        GroupHeader::Inline { open: true, card },
        cx,
    )
}

pub(super) fn render_tool_group_sticky(
    session: &crate::session::Session,
    start: usize,
    end: usize,
    width: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let summary = summarize_tool_group(&session.messages, start, end, session.running, t);
    div()
        .relative()
        .w_full()
        .min_w_0()
        .h(px(ToolMetrics::new(t.ui_scale()).header))
        .child(
            // Cover the gutter as well as the text while the steps scroll
            // underneath. Let wheel events reach the underlying list.
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(-10.))
                .right(px(-10.))
                .bg(t.c("bg-app"))
                .border_b_1()
                .border_color(t.c("thread-line-strong"))
                .block_mouse_except_scroll(),
        )
        .child(tool_group_header(
            start,
            end,
            summary,
            GroupHeader::Sticky { width, t },
            cx,
        ))
}

pub(super) fn render_tool_group_close(
    start: usize,
    end: usize,
    focused: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let label = t.tr("Collapse", "收起");
    let key = "tool-group-end";
    let metrics = ToolMetrics::new(t.ui_scale());
    let button = row()
        .id((key, start))
        .min_w_0()
        .max_w_full()
        .ml(px(-6.))
        .h(px(metrics.close))
        .pl(px(6.))
        .pr(px(10.))
        .py(px(2.))
        .gap(px(8.))
        .rounded(px(8.))
        .text_size(px(12. * t.ui_scale()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("text-tertiary"))
        .when(focused, |d| {
            d.role(gpui::Role::Button)
                .aria_label(label)
                .aria_expanded(true)
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| {
                    s.bg(t.c("thread-hover"))
                        .shadow(crate::ui::elevated_card_shadow(t, t.c("focus-ring-color")))
                })
                .cursor_pointer()
                .hover(|s| s.bg(t.c("thread-hover")).text_color(t.c("text-primary")))
                .active(|s| s.bg(t.c("bg-selected")))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.toggle_tool_group(start, end, window, cx);
                }))
        })
        .child(icon("ArrowUp01Icon", 16., t.c("text-tertiary")))
        .child(div().min_w_0().truncate().child(label));

    div()
        .w_full()
        .min_w_0()
        .h(px(metrics.footer()))
        .pt(px(4.))
        .child(
            row()
                .w_full()
                .min_w_0()
                .pt(px(4.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .when(focused, |d| crate::ui::test_target(d, key))
                .child(button),
        )
}

fn tool_group_header(
    run_start: usize,
    run_end: usize,
    summary: ToolGroupSummary,
    header: GroupHeader<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let sticky = matches!(header, GroupHeader::Sticky { .. });
    let (open, focused, width, t) = match &header {
        GroupHeader::Inline { open, card } => (*open, card.focused, card.width, card.t),
        GroupHeader::Sticky { width, t } => (true, true, *width, *t),
    };
    let label = summary.label(t);
    let ongoing = summary.current.is_some();
    let completed = summary.completed_label(t);
    let thumbnails = match &header {
        GroupHeader::Inline { open: false, card } => card
            .images
            .and_then(|images| images.strip(*card, summary.pictures, cx)),
        _ => None,
    };
    let failure = (summary.failed_count > 0).then(|| {
        if t.zh {
            format!("· {} 项失败", summary.failed_count)
        } else {
            format!("· {} failed", summary.failed_count)
        }
    });
    let duration = summary
        .elapsed_ms
        .map(|ms| format!("· {}", tool_duration(ms, ongoing)));
    let mut accessible = label.clone();
    for suffix in [&completed, &failure, &duration].into_iter().flatten() {
        accessible.push(' ');
        accessible.push_str(suffix);
    }
    // Structured edits have their own changes card. Old transcripts carry
    // counts only in the body, so keep their inline badge.
    let diff = if summary.parts.is_empty() {
        let font = match header {
            GroupHeader::Inline { card, .. } => card.settings.code_family().into(),
            GroupHeader::Sticky { .. } => {
                gpui_component::Theme::global(cx).mono_font_family.clone()
            }
        };
        render_diff_counts(summary.adds, summary.dels, font, t)
    } else {
        None
    };
    let mut stack = row().flex_none().p(px(0.5));
    for (i, glyph) in summary.glyphs.into_iter().enumerate() {
        stack = stack.child(tool_tile(glyph, true, t).when(i > 0, |d| d.ml(px(-4.))));
    }
    let key = if sticky {
        "tool-group-sticky"
    } else if open {
        "tool-group-open"
    } else {
        "tool-group-summary"
    };
    crate::ui::test_target(div().w_full().min_w_0(), key).child(
        row()
            .id((
                if sticky {
                    "tool-group-sticky"
                } else {
                    "tool-group"
                },
                run_start,
            ))
            .role(gpui::Role::Button)
            .aria_label(accessible)
            .aria_expanded(open)
            .when(focused, |d| d.focusable().tab_stop(true))
            .focus_visible(|s| s.bg(t.c("thread-hover")))
            .ml(px(-6.))
            .when(open && !sticky, |d| d.mb(px(2.)))
            .when(sticky, |d| d.w(px(width + 6.)))
            // The chevron overhangs the left edge. Let the failure count
            // still reach the column's right padding before truncating.
            .max_w(px(width + 6.))
            .min_w_0()
            .min_h(px(ToolMetrics::new(t.ui_scale()).header))
            .pl(px(6.))
            .pr(px(10.))
            .py(px(4.))
            .gap(px(8.))
            .rounded(px(if sticky { 6. } else { 8. }))
            .text_size(px(t.ui))
            .line_height(px(20. * t.ui_scale()))
            .text_color(t.c("thread-quiet"))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("thread-hover")).text_color(t.c("text-primary")))
            .active(|s| s.bg(t.c("bg-selected")))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.toggle_tool_group(run_start, run_end, window, cx);
            }))
            .child(crate::ui::chevron(
                ("tool-group-chev", run_start as u64),
                open,
                16.,
                t.c("thread-faint"),
                t,
            ))
            .when(width >= 205., |d| d.child(stack))
            .child(
                row()
                    .min_w_0()
                    .gap(px(6.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(crate::ui::text_medium(&label))
                            .child(super::turn::tool_label(label.into(), ongoing, run_start, t)),
                    )
                    .when_some(diff, |d, badge| d.child(badge))
                    .when_some(completed, |d, text| {
                        d.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .when(width >= 320., |d| d.flex_none())
                                .text_color(t.c("thread-muted"))
                                .child(text),
                        )
                    })
                    .when_some(failure, |d, text| {
                        d.child(div().flex_none().text_color(t.c("danger")).child(text))
                    })
                    .when_some(duration.filter(|_| width >= 320.), |d, text| {
                        d.child(
                            div()
                                .flex_none()
                                .text_color(t.c("thread-faint"))
                                .child(text),
                        )
                    }),
            )
            .children(thumbnails),
    )
}

fn builtin_tool_label(tool: &str, t: Theme) -> Option<&'static str> {
    include!(concat!(env!("OUT_DIR"), "/tool_labels.rs"))
}

pub(super) fn described_tool(
    title: &str,
    body: &str,
    info: &crate::session::ToolInfo,
    t: Theme,
) -> ToolMeta {
    if let Some(review) = info.review.as_ref().filter(|r| r.is_memory_step()) {
        return memory::step_meta(review, t);
    }
    let status = tool_status(&info.status);
    let base_real_body = tool_has_real_body(body);
    if let Some(hook) = hook_failure::parse_hook_failure_message(title, body) {
        return ToolMeta {
            kind: ToolKind::Regular,
            status,
            has_real_body: base_real_body || hook.has_expandable_detail,
            is_hook_failure: true,
            glyph: tool_glyph(info.display_kind()),
            verb: hook_failure::hook_failed_label(t).into(),
            target: hook_failure::hook_failure_summary(&hook, t).map(Into::into),
            diff_counts: None,
        };
    }
    let done = status == ToolStatus::Completed;
    let part = ToolPart::of(info.display_kind());
    let builtin = info.mcp_display.as_deref().and_then(|display| {
        let tool = display.kettu_tool.as_deref()?;
        Some((builtin_tool_label(tool, t)?, display.memory_id.as_deref()))
    });
    let target = match part {
        ToolPart::Read | ToolPart::Edit | ToolPart::Delete | ToolPart::Move => {
            info.path.as_deref().filter(|p| !p.is_empty())
        }
        ToolPart::Execute => {
            let command = title
                .split_once(char::is_whitespace)
                .filter(|(verb, _)| verb.eq_ignore_ascii_case("run"))
                .map_or(title, |(_, command)| command.trim_start());
            Some(command.lines().next().unwrap_or_default())
        }
        _ => None,
    };
    let (verb, target) = builtin.unwrap_or_else(|| {
        let verb = if target.is_some() {
            part.verb(done, t)
        } else {
            title
        };
        (verb, target)
    });
    let diff_counts = if info.changes.is_empty() {
        None
    } else {
        Some(info.changes.iter().fold((0, 0), |(adds, dels), change| {
            (adds + change.additions, dels + change.deletions)
        }))
    };
    ToolMeta {
        kind: ToolKind::Regular,
        status,
        has_real_body: base_real_body
            || (status == ToolStatus::Failed && hook_failure::is_long_failed_title(title)),
        is_hook_failure: false,
        glyph: tool_glyph(info.display_kind()),
        verb: verb.to_owned().into(),
        target: target.map(|target| {
            if cfg!(windows)
                && part != ToolPart::Execute
                && !target.contains("://")
                && !target.starts_with('/')
            {
                target.replace('/', "\\").into()
            } else {
                target.to_owned().into()
            }
        }),
        diff_counts,
    }
}

// Keep only the current presentation while the expanded row is mounted.
// Token kinds stay independent of the theme used to draw this frame.
#[derive(Default)]
struct ToolOutput {
    source: SharedString,
    formatted: SharedString,
    lang: &'static str,
    shown: SharedString,
    lines: usize,
    preview_end: usize,
    highlight: bool,
    tokens: Vec<(Range<usize>, SynKind)>,
}

impl ToolOutput {
    fn sync(&mut self, body: &str, show_all: bool, highlight: bool) {
        // All output formats discard trailing newlines. Share ordinary logs with the copy action.
        let body = body.trim_end_matches('\n');
        let changed = self.lines == 0 || self.source.as_ref() != body;
        if changed {
            let (text, lang) = format_tool_body(body);
            self.formatted = text.into();
            self.lang = lang;
            self.source = if body == self.formatted.as_ref() {
                self.formatted.clone()
            } else {
                body.into()
            };
            let (preview, lines, _) = cap_lines_prefix(&self.formatted, TOOL_PREVIEW_LINES);
            self.preview_end = preview.len();
            self.lines = lines;
        }
        let end = if show_all {
            self.formatted.len()
        } else {
            self.preview_end
        };
        if !changed && self.shown.len() == end && self.highlight == highlight {
            return;
        }
        self.shown = if end == self.formatted.len() {
            self.formatted.clone()
        } else {
            SharedString::from(&self.formatted[..end])
        };
        self.highlight = highlight;
        self.tokens = if highlight {
            highlight_code_tokens(self.lang, &self.shown)
        } else {
            Vec::new()
        };
    }

    fn styles(&self, theme: Theme) -> Vec<(Range<usize>, HighlightStyle)> {
        self.tokens
            .iter()
            .map(|(range, kind)| (range.clone(), kind.style(theme)))
            .collect()
    }
}

pub(super) fn render_tool_message(
    title: &str,
    body: &str,
    opts: ToolViewOpts<'_>,
    card: CardContext<'_>,
    tool_slots: Option<&ToolCardSlots>,
    window: &mut gpui::Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let CardContext {
        session_ix,
        msg_ix,
        t,
        copied,
        selection,
        settings,
        ..
    } = card;
    let meta = match opts.info {
        Some(info) => described_tool(title, body, info, t),
        None => inspect_tool(title, body, opts.is_running_step, t),
    };
    let tool_kind = opts.info.map(|info| info.kind.as_str());
    let pictures = opts.info.map_or(&[][..], |info| info.images.as_slice());
    let generated = opts.info.is_some_and(|info| info.generated_images);
    let matched_slot = tool_slots.and_then(|slots| slots.match_tool(title, body, tool_kind));
    let slot_show_raw = tool_slots.is_some_and(|slots| slots.is_raw_mode((session_ix, msg_ix)));
    let active_running = meta.status == ToolStatus::Running
        || (meta.kind == ToolKind::Thought && opts.is_running_step);
    let diff_badge = meta
        .diff_counts
        .and_then(|(a, d)| render_diff_counts(a, d, settings.code_family(), t));
    let status_badge = render_tool_status_badge(meta.status, t).or_else(|| {
        let ms = tool_elapsed_ms(opts.info?)?;
        Some(
            div()
                .flex_none()
                .text_size(px(12. * t.ui_scale()))
                .text_color(t.c("thread-muted"))
                .child(tool_duration(ms, active_running)),
        )
    });
    let metrics = ToolMetrics::new(t.ui_scale());
    let row_height = if opts.on_rail {
        metrics.step
    } else {
        metrics.header
    };
    let rail_center = metrics.step * 0.5;
    let closing = card
        .entrance
        .is_some_and(|frame| frame.closing(super::motion::Part::StepDetails, msg_ix));
    let enter = |body: Div| {
        super::motion::Frame::reveal(
            card.entrance,
            super::motion::Part::StepDetails,
            msg_ix,
            body,
        )
    };

    let gallery = card
        .images
        .filter(|_| !pictures.is_empty() && (generated || opts.expanded))
        .map(|images| {
            if generated {
                images.drawn_gallery(card, pictures, cx)
            } else {
                images.gallery(session_ix, msg_ix, 0, pictures, t, cx)
            }
        })
        .or_else(|| {
            let drawing = opts.info?.drawing_placeholder()?;
            Some(super::images::ThreadImages::drawing_placeholder(
                card, drawing,
            ))
        });
    let wrap_rail = |el: Div| -> Div {
        let el = el.when_some(gallery, |el, gallery| {
            col().w_full().min_w_0().child(el).child(gallery.mt(px(6.)))
        });
        if !opts.on_rail {
            return el;
        }
        let dot = match meta.status {
            ToolStatus::Running => t.c("control-on"),
            ToolStatus::Failed => t.c("danger"),
            ToolStatus::Cancelled => t.c("text-disabled"),
            _ => t.c("thread-rail"),
        };
        let diameter = if active_running { 10. } else { 8. };
        div()
            .relative()
            .w_full()
            .min_w_0()
            .pl(px(16.))
            .when(!opts.rail_end, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(7.25))
                        .top(px(rail_center))
                        .bottom(px(-rail_center))
                        .w(px(1.5))
                        .rounded(px(1.))
                        .bg(t.c("thread-rail")),
                )
            })
            .when(active_running && !t.reduce_motion, |d| {
                d.child(super::motion::rail_pulse(msg_ix, dot, rail_center))
            })
            .child(
                div()
                    .absolute()
                    .left(px(8. - diameter / 2.))
                    .top(px(rail_center - diameter / 2.))
                    .size(px(diameter))
                    .rounded_full()
                    .bg(dot)
                    .shadow(vec![
                        BoxShadow::new(px(0.), px(0.), t.c("bg-app")).spread_radius(px(2.)),
                    ]),
            )
            .child(el)
    };

    if let Some(review) = opts
        .info
        .and_then(|i| i.review.as_ref())
        .filter(|r| r.is_memory_step())
    {
        return wrap_rail(crate::settings::themes::protected(|| {
            memory::render_step(review, &meta, opts.on_rail, row_height, card, cx)
        }));
    }

    if !opts.expanded || (!meta.has_real_body && matched_slot.is_none()) {
        let can_open = meta.has_real_body || matched_slot.is_some();
        let compact = div().w_full().min_w_0().child(
            row()
                .id(("tool-row", msg_ix as u64))
                .group("tool-step")
                .min_w_0()
                .min_h(px(row_height))
                .pl(px(if opts.on_rail { 10. } else { 6. }))
                .pr(px(10.))
                .gap(px(8.))
                .rounded(px(if opts.on_rail { 10. } else { 8. }))
                .when(!opts.on_rail, |d| {
                    d.ml(px(-6.))
                        .text_color(t.c("thread-quiet"))
                        .font_weight(FontWeight::MEDIUM)
                })
                .when(can_open, |d| {
                    d.role(gpui::Role::Button)
                        .aria_expanded(false)
                        .aria_label(title.to_owned())
                        .when(card.focused, |d| d.focusable().tab_stop(true))
                        .focus_visible(|s| s.bg(t.c("thread-hover")))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("thread-hover")).text_color(t.c("text-primary")))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.toggle_tool_expanded(msg_ix, window, cx);
                        }))
                })
                .when(!opts.on_rail && can_open, |d| {
                    d.child(div().flex_none().child(crate::ui::chevron(
                        ("tool-row-chev", msg_ix as u64),
                        false,
                        16.,
                        t.c("thread-faint"),
                        t,
                    )))
                })
                .when(!opts.on_rail && !can_open, |d| {
                    d.child(
                        row()
                            .size(px(16.))
                            .flex_none()
                            .justify_center()
                            .child(div().size(px(6.)).rounded_full().bg(t.c("thread-rail"))),
                    )
                })
                .child(tool_tile(meta.glyph, !opts.on_rail, t))
                .child(
                    row()
                        .min_w_0()
                        .gap(px(if opts.on_rail { 8. } else { 0.3 * t.ui }))
                        .text_size(px(t.ui))
                        .line_height(px(20. * t.ui_scale()))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .when(meta.target.is_some() && meta.verb.len() <= 24, |d| {
                                    d.flex_none()
                                })
                                .when(opts.on_rail, |d| d.text_color(t.c("text-primary")))
                                .when(!opts.on_rail, |d| {
                                    d.font_weight(crate::ui::text_medium(&meta.verb))
                                })
                                .child(super::turn::tool_label(
                                    meta.verb,
                                    active_running,
                                    msg_ix,
                                    t,
                                )),
                        )
                        .when_some(meta.target, |d, target| {
                            d.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .when(
                                        opts.on_rail
                                            && opts.info.is_some()
                                            && !meta.is_hook_failure,
                                        |d| {
                                            d.font(settings.code_font())
                                                .text_size(px(12. * t.ui_scale()))
                                        },
                                    )
                                    .when(opts.on_rail, |d| {
                                        d.text_color(if active_running {
                                            t.c("text-primary")
                                        } else {
                                            t.c("thread-muted")
                                        })
                                    })
                                    .child(target),
                            )
                        }),
                )
                .when_some(diff_badge, |d, badge| d.child(badge))
                .when_some(matched_slot.as_ref(), |d, matched| {
                    d.child(
                        row()
                            .flex_none()
                            .gap(px(4.))
                            .px(px(6.))
                            .py(px(1.5))
                            .rounded(px(4.))
                            .bg(t.c("bg-subtle"))
                            .child(icon("PuzzleIcon", 11., t.c("control-on")))
                            .child(
                                div()
                                    .max_w(px(100.))
                                    .truncate()
                                    .text_size(px(10.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(matched.entry.plugin_name.clone()),
                            ),
                    )
                })
                .when(opts.on_rail, |d| d.child(div().flex_1()))
                .when_some(status_badge, |d, badge| d.child(badge))
                .when_some(
                    card.images.filter(|_| !generated && !opts.expanded),
                    |d, images| d.children(images.strip(card, pictures.to_vec(), cx)),
                )
                .when(opts.on_rail && can_open, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .invisible()
                            .group_hover("tool-step", |s| s.visible())
                            .child(icon("ArrowDown01Icon", 12., t.c("thread-faint"))),
                    )
                }),
        );
        return wrap_rail(compact);
    }

    if meta.kind == ToolKind::Thought {
        let raw_thought = body.trim();
        let (slice, total_lines, over_limit) = cap_lines_prefix(raw_thought, THOUGHT_PREVIEW_LINES);
        let is_capped = over_limit && !opts.show_all && !opts.is_running_step;
        let display_body = if is_capped { slice } else { raw_thought };
        let copy_val: SharedString = raw_thought.to_string().into();
        let is_copied = copied == Some(CopiedTarget::ToolBody(session_ix, msg_ix));

        let selectable = SelectableText::new(
            ("thought-body", msg_ix as u64),
            SelectableId { msg_ix, seg_ix: 0 },
            display_body.to_string().into(),
            Vec::new(),
            None,
            t.c("selection"),
            selection.clone(),
        );

        let prose_size = t.prose * settings.prose_scale() * 0.88;

        let thought_view = col()
            .w_full()
            .min_w_0()
            .mb(px(6.))
            .rounded(px(10.))
            .bg(t.c("shell-card"))
            .shadow(crate::ui::elevated_card_shadow(t, t.c("border-subtle")))
            .overflow_hidden()
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .pr(px(8.))
                    .gap(px(8.))
                    .child(
                        row()
                            .id(("tool-row", msg_ix as u64))
                            .role(gpui::Role::Button)
                            .aria_label(meta.verb.clone())
                            .aria_expanded(!closing)
                            .when(card.focused, |d| d.focusable().tab_stop(true))
                            .focus_visible(|s| s.bg(t.c("thread-hover")))
                            .flex_1()
                            .min_w_0()
                            .pl(px(10.))
                            .min_h(px(row_height))
                            .gap(px(8.))
                            .rounded(px(10.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("thread-hover")))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.toggle_tool_expanded(msg_ix, window, cx);
                            }))
                            .when(!opts.on_rail, |d| {
                                d.child(crate::ui::chevron(
                                    ("tool-row-chev", msg_ix as u64),
                                    !closing,
                                    16.,
                                    t.c("thread-muted"),
                                    t,
                                ))
                            })
                            .child(tool_tile(meta.glyph, !opts.on_rail, t))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(t.ui))
                                    .line_height(px(20. * t.ui_scale()))
                                    .font_weight(crate::ui::text_medium(&meta.verb))
                                    .text_color(t.c("thread-ink"))
                                    .child(super::turn::tool_label(
                                        meta.verb,
                                        active_running,
                                        msg_ix,
                                        t,
                                    )),
                            )
                            .when_some(meta.target, |d, target| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(t.ui))
                                        .text_color(t.c("thread-muted"))
                                        .child(target),
                                )
                            })
                            .when(opts.on_rail, |d| {
                                d.child(div().flex_1()).child(icon(
                                    if closing {
                                        "ArrowDown01Icon"
                                    } else {
                                        "ArrowUp01Icon"
                                    },
                                    12.,
                                    t.c("thread-faint"),
                                ))
                            }),
                    )
                    .child(
                        row()
                            .id(("tool-copy", msg_ix as u64))
                            .role(gpui::Role::Button)
                            .aria_label(t.tr("Copy thought", "复制思考内容"))
                            .when(card.focused, |d| d.focusable().tab_stop(true))
                            .focus_visible(|s| s.bg(t.c("bg-hover")))
                            .tooltip(move |window, cx| {
                                Tooltip::new(t.tr("Copy thought", "复制思考内容")).build(window, cx)
                            })
                            .flex_none()
                            .gap(px(4.0))
                            .h(px(24.0))
                            .px(px(7.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .text_color(if is_copied {
                                t.c("success")
                            } else {
                                t.c("thread-faint")
                            })
                            .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy_val.to_string(),
                                ));
                                this.thread
                                    .mark_copied(CopiedTarget::ToolBody(session_ix, msg_ix), cx);
                            }))
                            .child(icon(
                                if is_copied {
                                    "Tick02Icon"
                                } else {
                                    "Copy01Icon"
                                },
                                12.5,
                                if is_copied {
                                    t.c("success")
                                } else {
                                    t.c("thread-faint")
                                },
                            ))
                            .when(is_copied, |d| d.child(t.tr("Copied", "已复制"))),
                    ),
            )
            .child(enter(
                col()
                    .w_full()
                    .min_w_0()
                    .pl(px(10.))
                    .pr(px(14.))
                    .pt(px(10.))
                    .pb(px(14.))
                    .gap(px(6.0))
                    .border_t(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .font(settings.prose_font())
                            .text_size(px(prose_size))
                            .line_height(px(prose_size * 1.55))
                            .when(
                                !display_body.chars().any(|ch| ch.script() == Script::Han),
                                |d| d.italic(),
                            )
                            .text_color(t.c("text-tertiary"))
                            .whitespace_normal()
                            .child(selectable),
                    )
                    .when(over_limit && !opts.is_running_step, |d| {
                        let rem = total_lines - THOUGHT_PREVIEW_LINES;
                        let toggle_text = if is_capped {
                            if t.zh {
                                format!("展开其余 {rem} 行思考内容")
                            } else {
                                format!("Show {rem} more lines")
                            }
                        } else {
                            t.tr("Show less", "收起部分内容").to_string()
                        };
                        d.child(
                            row()
                                .id(("thought-cap", msg_ix as u64))
                                .role(gpui::Role::Button)
                                .aria_expanded(!is_capped)
                                .aria_label(toggle_text.clone())
                                .when(card.focused, |d| d.focusable().tab_stop(true))
                                .focus_visible(|s| s.bg(t.c("thread-hover")))
                                .gap(px(4.0))
                                .h(px(22.0))
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("thread-muted"))
                                .hover(|s| s.text_color(t.c("text-primary")))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_tool_show_all(session_ix, msg_ix, cx);
                                }))
                                .child(crate::ui::chevron_down_up(
                                    ("thought-cap-chev", msg_ix as u64),
                                    !is_capped,
                                    12.0,
                                    t.c("thread-muted"),
                                    t,
                                ))
                                .child(toggle_text),
                        )
                    }),
            ));

        return wrap_rail(thought_view);
    }

    let parsed_hook = meta
        .is_hook_failure
        .then(|| hook_failure::parse_hook_failure_message(title, body))
        .flatten();
    let use_structured_failure = parsed_hook.is_some()
        || (meta.status == ToolStatus::Failed
            && !tool_has_real_body(body)
            && hook_failure::is_long_failed_title(title));
    let failure_sections = if use_structured_failure {
        build_failure_sections(
            title,
            body,
            meta.status == ToolStatus::Failed,
            parsed_hook.as_ref(),
            t,
        )
    } else {
        Vec::new()
    };

    let slot_render = matched_slot
        .as_ref()
        .map(|matched| plugin_slot::ToolCardRender {
            session_ix,
            msg_ix,
            entry: matched.entry,
            tool_name: &matched.tool,
            status: meta.status,
            session_id: tool_slots.and_then(|s| s.session_id.as_deref()),
            call_id: tool_slots.and_then(|s| s.call_id.as_deref()),
            has_raw_body: meta.has_real_body,
            show_raw: slot_show_raw,
        });
    let show_plugin_card = slot_render
        .as_ref()
        .is_some_and(|sr| !(sr.show_raw && sr.has_raw_body));

    let (copy_val, selectable, total_lines) = if use_structured_failure {
        let joined = failure_sections
            .iter()
            .map(|s| s.raw_text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        (SharedString::from(joined), None, 0)
    } else {
        let key = ((session_ix as u64) << 32) | msg_ix as u64;
        let highlight = meta.kind != ToolKind::Plan && !show_plugin_card;
        let output = window.use_keyed_state(("tool-output", key), cx, |_, _| ToolOutput::default());
        output.update(cx, |output, _| output.sync(body, opts.show_all, highlight));
        let output = output.read(cx);
        let selectable = (!show_plugin_card).then(|| {
            SelectableText::new(
                ("tool-body", msg_ix as u64),
                SelectableId { msg_ix, seg_ix: 0 },
                output.shown.clone(),
                output.styles(t),
                None,
                t.c("selection"),
                selection.clone(),
            )
        });
        (output.formatted.clone(), selectable, output.lines)
    };
    let over_limit = total_lines > TOOL_PREVIEW_LINES;
    let is_capped = over_limit && !opts.show_all;
    let is_copied = copied == Some(CopiedTarget::ToolBody(session_ix, msg_ix));

    let header = col()
        .w_full()
        .min_w_0()
        .rounded(px(10.))
        .bg(t.c("shell-card"))
        .shadow(crate::ui::elevated_card_shadow(t, t.c("border-subtle")))
        .overflow_hidden()
        .child(
            row()
                .w_full()
                .min_w_0()
                .min_h(px(row_height))
                .pl(px(10.))
                .pr(px(8.))
                .gap(px(8.))
                .child(
                    row()
                        .id(("tool-row", msg_ix as u64))
                        .role(gpui::Role::Button)
                        .aria_expanded(!closing)
                        .aria_label(title.to_owned())
                        .when(card.focused, |d| d.focusable().tab_stop(true))
                        .focus_visible(|s| s.bg(t.c("thread-hover")))
                        .flex_1()
                        .min_w_0()
                        .min_h(px(row_height))
                        .gap(px(8.))
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.toggle_tool_expanded(msg_ix, window, cx);
                        }))
                        .when(!opts.on_rail, |d| {
                            d.child(div().flex_none().mr(px(2.)).child(crate::ui::chevron(
                                ("tool-row-chev", msg_ix as u64),
                                !closing,
                                16.,
                                t.c("thread-muted"),
                                t,
                            )))
                        })
                        .child(tool_tile(meta.glyph, !opts.on_rail, t))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.))
                                .text_size(px(t.ui))
                                .line_height(px(20. * t.ui_scale()))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(t.c("text-primary"))
                                        .child(super::turn::tool_label(
                                            meta.verb,
                                            active_running,
                                            msg_ix,
                                            t,
                                        )),
                                )
                                .when_some(meta.target, |d, target| {
                                    d.child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(t.c("text-tertiary"))
                                            .child(target),
                                    )
                                }),
                        )
                        .when_some(diff_badge, |d, badge| d.child(badge))
                        .when_some(status_badge, |d, badge| d.child(badge))
                        .when(opts.on_rail, |d| {
                            d.child(icon(
                                if closing {
                                    "ArrowDown01Icon"
                                } else {
                                    "ArrowUp01Icon"
                                },
                                12.,
                                t.c("thread-faint"),
                            ))
                        }),
                )
                .when(meta.has_real_body, |d| {
                    d.child(
                        row()
                            .id(("tool-copy", msg_ix as u64))
                            .role(gpui::Role::Button)
                            .aria_label(t.tr("Copy output", "复制输出"))
                            .when(card.focused, |d| d.focusable().tab_stop(true))
                            .focus_visible(|s| s.bg(t.c("bg-hover")))
                            .tooltip(move |window, cx| {
                                Tooltip::new(t.tr("Copy output", "复制输出")).build(window, cx)
                            })
                            .flex_none()
                            .gap(px(4.0))
                            .h(px(24.0))
                            .px(px(7.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .text_color(if is_copied {
                                t.c("success")
                            } else {
                                t.c("text-secondary")
                            })
                            .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy_val.to_string(),
                                ));
                                this.thread
                                    .mark_copied(CopiedTarget::ToolBody(session_ix, msg_ix), cx);
                            }))
                            .child(icon(
                                if is_copied {
                                    "Tick02Icon"
                                } else {
                                    "Copy01Icon"
                                },
                                13.0,
                                if is_copied {
                                    t.c("success")
                                } else {
                                    t.c("text-secondary")
                                },
                            ))
                            .when(is_copied, |d| d.child(t.tr("Copied", "已复制"))),
                    )
                }),
        );
    let details = col()
        .w_full()
        .min_w_0()
        .map(|d| {
            if show_plugin_card && let Some(ref sr) = slot_render {
                d.child(plugin_slot::render_tool_card_body(sr, t, cx))
            } else if use_structured_failure {
                let mut container = col().w_full().min_w_0();
                if parsed_hook.is_some() {
                    container = container.child(
                        row()
                            .w_full()
                            .min_w_0()
                            .items_start()
                            .gap(px(6.0))
                            .px(px(12.0))
                            .py(px(7.0))
                            .bg(t.c("bg-subtle"))
                            .border_t_1()
                            .border_color(t.c("border-subtle"))
                            .child(div().flex_none().pt(px(2.0)).child(icon(
                                "InformationCircleIcon",
                                12.5,
                                t.c("text-tertiary"),
                            )))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .line_height(px(16.5))
                                    .text_color(t.c("text-secondary"))
                                    .whitespace_normal()
                                    .child(hook_failure::hook_origin_notice(t)),
                            ),
                    );
                }
                for (seg_ix, sec) in failure_sections.into_iter().enumerate() {
                    let (sec_slice, sec_total, sec_over) = if sec.cappable {
                        cap_lines_prefix(&sec.raw_text, TOOL_PREVIEW_LINES)
                    } else {
                        ("", 0, false)
                    };
                    let sec_capped = sec_over && !opts.show_all;
                    let shown_text = if sec_capped {
                        sec_slice.to_owned()
                    } else {
                        sec.raw_text.clone()
                    };
                    let sec_highlights: Vec<(Range<usize>, HighlightStyle)> = if sec.lang.is_empty()
                    {
                        Vec::new()
                    } else {
                        highlight_code_tokens(sec.lang, &shown_text)
                            .into_iter()
                            .map(|(r, k)| (r, k.style(t)))
                            .collect()
                    };
                    let sec_selectable = SelectableText::new(
                        ("tool-sec-body", ((msg_ix as u64) << 8) | (seg_ix as u64)),
                        SelectableId { msg_ix, seg_ix },
                        shown_text.into(),
                        sec_highlights,
                        None,
                        t.c("selection"),
                        selection.clone(),
                    );
                    let sec_copy_val: SharedString = sec.raw_text.into();
                    let sec_copied =
                        copied == Some(CopiedTarget::ToolSection(session_ix, msg_ix, sec.id_slot));
                    let sec_slot = sec.id_slot;
                    let sec_uid = ((msg_ix as u64) << 8) | (sec_slot as u64);

                    let mut section_box = col()
                        .w_full()
                        .min_w_0()
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .w_full()
                                .min_w_0()
                                .justify_between()
                                .px(px(12.0))
                                .py(px(5.0))
                                .bg(t.c("shell-card"))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-tertiary"))
                                        .child(sec.label),
                                )
                                .child(
                                    row()
                                        .id(("tool-sec-copy", sec_uid))
                                        .flex_none()
                                        .gap(px(4.0))
                                        .h(px(20.0))
                                        .px(px(6.0))
                                        .rounded(px(4.0))
                                        .cursor_pointer()
                                        .text_size(px(11.0))
                                        .text_color(if sec_copied {
                                            t.c("success")
                                        } else {
                                            t.c("text-tertiary")
                                        })
                                        .hover(|s| {
                                            s.bg(t.c("bg-hover")).text_color(t.c("text-primary"))
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                sec_copy_val.to_string(),
                                            ));
                                            this.thread.mark_copied(
                                                CopiedTarget::ToolSection(
                                                    session_ix, msg_ix, sec_slot,
                                                ),
                                                cx,
                                            );
                                        }))
                                        .child(icon(
                                            if sec_copied {
                                                "Tick02Icon"
                                            } else {
                                                "Copy01Icon"
                                            },
                                            11.5,
                                            if sec_copied {
                                                t.c("success")
                                            } else {
                                                t.c("text-tertiary")
                                            },
                                        ))
                                        .when(sec_copied, |d| d.child(t.tr("Copied", "已复制"))),
                                ),
                        )
                        .child(
                            div()
                                .id(("tool-sec-scroll", sec_uid))
                                .w_full()
                                .min_w_0()
                                .px(px(12.0))
                                .py(px(8.0))
                                .bg(t.c("bg-code-block"))
                                .overflow_x_scroll()
                                .font(settings.code_font())
                                .text_size(px(settings.code_px()))
                                .line_height(px(19.5))
                                .text_color(t.c("text-primary"))
                                .child(sec_selectable),
                        );

                    if sec_over {
                        let rem = sec_total - TOOL_PREVIEW_LINES;
                        let toggle_text = if sec_capped {
                            if t.zh {
                                format!("展开全部（共 {sec_total} 行，隐藏 {rem} 行）")
                            } else {
                                format!("Show all {sec_total} lines ({rem} more)")
                            }
                        } else {
                            t.tr("Show fewer lines", "收起至预览行数").to_string()
                        };
                        section_box = section_box.child(
                            row()
                                .id(("tool-sec-cap", sec_uid))
                                .w_full()
                                .h(px(28.0))
                                .px(px(12.0))
                                .gap(px(6.0))
                                .justify_center()
                                .cursor_pointer()
                                .bg(t.c("bg-code-block"))
                                .border_t_1()
                                .border_color(t.c("border-subtle"))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-secondary"))
                                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_tool_show_all(session_ix, msg_ix, cx);
                                }))
                                .child(crate::ui::chevron_down_up(
                                    ("tool-sec-cap-chev", sec_uid),
                                    !sec_capped,
                                    13.0,
                                    t.c("text-secondary"),
                                    t,
                                ))
                                .child(toggle_text),
                        );
                    }
                    container = container.child(section_box);
                }
                d.child(container)
            } else {
                d.child(
                    div()
                        .id(("tool-scroll", msg_ix as u64))
                        .w_full()
                        .min_w_0()
                        .px(px(12.0))
                        .py(px(10.0))
                        .bg(t.c("bg-code-block"))
                        .overflow_x_scroll()
                        .font(settings.code_font())
                        .text_size(px(settings.code_px()))
                        .line_height(px(19.5))
                        .text_color(t.c("text-primary"))
                        .children(selectable),
                )
            }
        })
        .when(!show_plugin_card && over_limit, |d| {
            let rem = total_lines - TOOL_PREVIEW_LINES;
            let toggle_text = if is_capped {
                if t.zh {
                    format!("展开全部（共 {total_lines} 行，隐藏 {rem} 行）")
                } else {
                    format!("Show all {total_lines} lines ({rem} more)")
                }
            } else {
                t.tr("Show fewer lines", "收起至预览行数").to_string()
            };
            d.child(
                row()
                    .id(("tool-cap", msg_ix as u64))
                    .w_full()
                    .h(px(28.0))
                    .px(px(12.0))
                    .gap(px(6.0))
                    .justify_center()
                    .cursor_pointer()
                    .bg(t.c("bg-code-block"))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-secondary"))
                    .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_tool_show_all(session_ix, msg_ix, cx);
                    }))
                    .child(crate::ui::chevron_down_up(
                        ("tool-cap-chev", msg_ix as u64),
                        !is_capped,
                        13.0,
                        t.c("text-secondary"),
                        t,
                    ))
                    .child(toggle_text),
            )
        })
        .when_some(slot_render.as_ref(), |d, sr| {
            d.child(plugin_slot::render_tool_card_footer(sr, t, cx))
        });

    wrap_rail(header.child(enter(details)).mb(px(6.)))
}

// ---------- Permission Request Card ----------

fn agent_display_name(agent_mark: &str) -> &'static str {
    match agent_mark {
        crate::session::FAKE_AGENT => "Fake agent",
        "ClaudeMark" => "Claude",
        "CodexMark" => "Codex",
        "AntigravityMark" => "Google Antigravity",
        "DevinMark" => "Devin",
        "OpenCodeMark" => "OpenCode",
        "DeepSeekMark" => "DeepSeek",
        "GeminiMark" => "Gemini",
        "ClineMark" => "Cline",
        "PiMark" => "Pi",
        "CursorMark" => "Cursor",
        "CopilotMark" => "Copilot",
        "KiloMark" => "Kilo",
        "KimiMark" => "Kimi",
        "QwenMark" => "Qwen",
        "GooseMark" => "Goose",
        _ => "Agent",
    }
}

fn classify_permission_risk(title: &str, detail: &str) -> Option<bool> {
    let combined = format!("{title} {detail}").to_ascii_lowercase();
    if combined.contains("rm -rf")
        || combined.contains("delete")
        || combined.contains("force")
        || combined.contains("drop ")
        || combined.contains("reset --hard")
        || combined.contains("删除")
    {
        Some(true) // Destructive
    } else if combined.contains("run")
        || combined.contains("bash")
        || combined.contains("shell")
        || combined.contains("command")
        || combined.contains("exec")
        || combined.contains("git push")
        || combined.contains("install")
        || combined.contains("命令")
        || combined.contains("执行")
    {
        Some(false) // Risky
    } else {
        None
    }
}

fn permission_risk(title: &str, detail: &str, host: Option<Risk>) -> Option<bool> {
    match (host, classify_permission_risk(title, detail)) {
        (Some(Risk::Destructive), _) | (_, Some(true)) => Some(true),
        (Some(Risk::Risky), _) => Some(false),
        (Some(Risk::Safe), _) => None,
        (None, risk) => risk,
    }
}

pub(super) fn needs_explicit_confirmation(
    title: &str,
    detail: &str,
    review: Option<crate::host::review::Card<'_>>,
) -> bool {
    permission_risk(title, detail, review.and_then(|c| c.review.risk)) == Some(true)
        || review.is_some_and(|c| c.review.is_authorization())
        || review
            .and_then(|c| c.selected.and_then(|i| c.review.options.get(i)))
            .is_some_and(|o| matches!(o.kind, Outcome::AllowAlways | Outcome::RejectAlways))
}

// Only the unambiguous three-button request can use the compact action row.
// Questions, custom scopes and note requirements retain their named choices.
fn inline_permission_scope(card: crate::host::review::Card<'_>) -> Option<usize> {
    let review = card.review;
    if card.sending
        || card.expanded
        || review.is_authorization()
        || review.question.is_some()
        || review.options.len() != 3
    {
        return None;
    }
    let once = review.default_index(true)?;
    let deny = review.default_index(false)?;
    let always = review
        .options
        .iter()
        .position(|o| o.kind == Outcome::AllowAlways && o.selectable())?;
    if review.options.iter().any(|o| o.description.is_some())
        || !matches!(
            review.options[once].name.as_str(),
            "Allow once" | "允许一次"
        )
        || !matches!(
            review.options[deny].name.as_str(),
            "Deny" | "Reject" | "拒绝"
        )
        || !matches!(
            review.options[always].name.as_str(),
            "Always allow" | "始终允许"
        )
    {
        return None;
    }
    Some(always)
}

// Keep the selectable host detail verbatim. A localized action can replace
// its redundant prefix, never the command or the case of a path argument.
fn permission_inline_detail(title: &str, detail: &str) -> bool {
    if detail.is_empty() || detail.contains(['\n', '\r']) {
        return false;
    }
    if title == detail || title.strip_prefix("Run ") == Some(detail) {
        return true;
    }
    if let Some((verb, arg)) = title.split_once(' ')
        && let Some((command, raw_arg)) = detail.split_once(' ')
    {
        return (verb.eq_ignore_ascii_case(command) && arg == raw_arg)
            || (verb == "Delete" && detail.strip_prefix("rm -rf ") == Some(arg));
    }
    false
}

fn permission_title(agent: &str, glyph: &str, t: Theme) -> gpui::StyledText {
    let action = match glyph {
        "ComputerTerminal01Icon" => t.tr("run a command", "运行命令"),
        "FileEditIcon" => t.tr("edit a file", "编辑文件"),
        "File01Icon" => t.tr("read a file", "读取文件"),
        "Delete02Icon" => t.tr("delete a file", "删除文件"),
        "Search01Icon" => t.tr("search the project", "搜索项目"),
        "Globe02Icon" => t.tr("fetch a page", "获取网页"),
        _ => t.tr("use a tool", "使用工具"),
    };
    let connector = t.tr(" wants to ", " 想要");
    let label = format!("{agent}{connector}{action}");
    let action_range = agent.len() + connector.len()..label.len();
    let emphasis = |text: &str| HighlightStyle {
        color: Some(t.c("text-primary")),
        font_weight: Some(crate::ui::text_medium(text)),
        ..Default::default()
    };
    gpui::StyledText::new(label).with_highlights([
        (0..agent.len(), emphasis(agent)),
        (action_range, emphasis(action)),
    ])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PermissionTone {
    Deny,
    Allow,
    Confirm,
    Scope,
}

fn permission_button(
    id: (&'static str, u64),
    label: &'static str,
    glyph: &'static str,
    shortcut: Option<&'static str>,
    tone: PermissionTone,
    enabled: bool,
    t: Theme,
) -> gpui::Stateful<Div> {
    let fg = match tone {
        PermissionTone::Deny | PermissionTone::Confirm => t.c("danger"),
        PermissionTone::Allow => t.c("primary-foreground"),
        PermissionTone::Scope => t.c("success"),
    };
    let hover = match tone {
        PermissionTone::Deny | PermissionTone::Confirm => t.c("danger-tint"),
        PermissionTone::Allow => t.c("primary-hover-from"),
        PermissionTone::Scope => t.c("success-tint"),
    };
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .flex_none()
        .justify_center()
        .gap(px(6.))
        .h(px(30.))
        .pl(px(11.))
        .pr(px(if tone == PermissionTone::Scope {
            12.
        } else {
            10.
        }))
        .rounded(px(8.))
        .text_size(px(t.ui))
        .line_height(px(20.))
        .font_weight(crate::ui::text_medium(label))
        .text_color(fg)
        .when(tone == PermissionTone::Allow, |d| d.bg(t.c("primary-from")))
        .when(tone == PermissionTone::Confirm, |d| {
            d.bg(t.c("shell-card"))
                .shadow(crate::ui::elevated_card_shadow(t, t.c("border-subtle")))
        })
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(move |s| s.bg(hover))
                .active(|s| s.opacity(0.88))
        })
        .when(!enabled, |d| d.opacity(0.6))
        .child(icon(glyph, 14., fg))
        .child(label)
        .when_some(shortcut, |d, key| {
            let (key_bg, key_fg) = match tone {
                PermissionTone::Allow => (fg.opacity(0.16), fg.opacity(0.72)),
                PermissionTone::Confirm => (fg.opacity(0.08), fg),
                _ => (t.c("bg-selected"), t.c("thread-quiet")),
            };
            d.child(
                row()
                    .justify_center()
                    .min_w(px(18.))
                    .h(px(18.))
                    .px(px(4.))
                    .rounded(px(4.))
                    .bg(key_bg)
                    .text_size(px(10.))
                    .line_height(px(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(key_fg)
                    .child(key),
            )
        })
}

pub(super) fn render_review_message(
    title: &str,
    review: &crate::review_live::Review,
    session: (&'static str, Option<&str>, &str),
    card: CardContext<'_>,
    window: &mut gpui::Window,
    cx: &mut Context<Workbench>,
) -> Div {
    if review.kind == crate::review_live::ReviewKind::Artifact {
        return artifact::render(title, review, card, window, cx);
    }
    let state = card.live_review;
    let live = (card.review_anchor, card.review_ready);
    if review.kind == crate::review_live::ReviewKind::Git
        && let Some(marker) = git::render(review, card, cx)
    {
        return marker;
    }
    if review.kind == crate::review_live::ReviewKind::Memory
        && let Some(config) = review.memory.as_deref()
        && let Some(proposal) = memory::proposal(review, config, session.0, session.1, card, cx)
    {
        return proposal;
    }
    if review.kind == crate::review_live::ReviewKind::ProjectMcp {
        let (agent_mark, resolved_name, folder) = session;
        let agent_name = resolved_name.unwrap_or_else(|| agent_display_name(agent_mark));
        return project_mcp::render(
            review,
            state,
            live,
            project_mcp::SessionMeta {
                agent_mark,
                agent_name,
                folder,
            },
            card,
            cx,
        );
    }
    let (anchor, live_ready) = live;
    crate::review_live::render_card(
        title,
        review,
        state,
        crate::review_live::RenderOpts {
            session_ix: card.session_ix,
            msg_ix: card.msg_ix,
            focused: card.focused,
            width: card.width,
            t: card.t,
            code_family: card.settings.code_family(),
            anchor,
            live_ready,
        },
        cx,
    )
}

fn settled_permission_parts<'a>(
    title: &'a str,
    detail: &'a str,
    auth: Option<&'a crate::host::review::Authorization>,
) -> (&'a str, &'a str, bool) {
    let settled_title = auth.and_then(|a| a.server_name()).unwrap_or(title);
    if let Some(origin) = auth.and_then(|a| a.origin()) {
        (settled_title, origin, true)
    } else {
        (
            settled_title,
            detail.lines().next().unwrap_or("").trim(),
            false,
        )
    }
}

pub(super) fn render_permission_message(
    title: &str,
    detail: &str,
    approved: Option<bool>,
    agent_mark: &'static str,
    project: &str,
    card: CardContext<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    use gpui::Focusable as _;

    let CardContext {
        focused,
        session_ix,
        msg_ix,
        width,
        t,
        selection,
        settings,
        ..
    } = card;
    let review_card = card.review;

    if let Some(allowed) = approved {
        let status_color = if allowed {
            t.c("success")
        } else {
            t.c("danger")
        };
        let status_icon = if allowed {
            "Tick02Icon"
        } else {
            "Cancel01Icon"
        };
        let headline = review_card
            .and_then(|card| card.review.outcome_label(t))
            .unwrap_or_else(|| {
                if allowed {
                    t.tr("Allowed once", "已允许一次")
                } else {
                    t.tr("Denied", "已拒绝")
                }
                .to_owned()
            });

        let (settled_title, first_line, is_origin) = settled_permission_parts(
            title,
            detail,
            review_card.and_then(|card| card.review.authorization.as_ref()),
        );

        let settled = row()
            .w_full()
            .min_w_0()
            .min_h(px(56.))
            .pl(px(16.))
            .pr(px(10.))
            .py(px(10.))
            .gap(px(10.0))
            .rounded(px(8.))
            .bg(t.c("bg-code-block"))
            .shadow(vec![
                BoxShadow::new(px(0.), px(0.), t.c("code-block-border"))
                    .spread_radius(px(0.5))
                    .inset(),
            ])
            .child(
                div()
                    .flex_none()
                    .size(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(status_icon, 15.0, status_color)),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(0.))
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(5.0))
                            .text_size(px(t.ui))
                            .line_height(px(20.))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("thread-ink"))
                                    .child(headline),
                            )
                            .child(div().flex_none().text_color(t.c("thread-faint")).child("·"))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(t.c("thread-muted"))
                                    .truncate()
                                    .child(settled_title.to_string()),
                            ),
                    )
                    .when(!first_line.is_empty(), |d| {
                        d.child(
                            div()
                                .min_w_0()
                                .font(settings.code_font())
                                .text_size(px(12.))
                                .line_height(px(16.0))
                                .text_color(if is_origin {
                                    t.c("thread-muted")
                                } else {
                                    t.c("thread-faint")
                                })
                                .when(is_origin, |s| s.whitespace_normal())
                                .when(!is_origin, |s| s.truncate())
                                .child(first_line.to_string()),
                        )
                    }),
            );

        return div().w_full().min_w_0().child(settled);
    }

    let agent_name = agent_display_name(agent_mark);
    if let Some(review) = review_card
        && review.review.is_authorization()
    {
        return permissions::authorization(card, review, detail, agent_name, cx);
    }
    if let Some(review) = review_card
        && review.review.structured()
    {
        return permissions::form(card, review, detail, agent_name, cx);
    }
    let risk = permission_risk(title, detail, review_card.and_then(|c| c.review.risk));
    let glyph = inspect_tool(title, "", false, t).glyph;
    let (formatted, lang) = format_tool_body(detail);
    let inline = permission_inline_detail(title, &formatted);
    let highlights = if inline {
        Vec::new()
    } else {
        highlight_code_tokens(lang, &formatted)
            .into_iter()
            .map(|(range, kind)| (range, kind.style(t)))
            .collect()
    };
    // Keep the same node and source text as the thread's copy catalog.
    let has_detail = !formatted.trim().is_empty();
    let detail_text = SelectableText::new(
        ("perm-detail", msg_ix as u64),
        SelectableId { msg_ix, seg_ix: 0 },
        formatted.into(),
        highlights,
        None,
        t.c("selection"),
        selection.clone(),
    );
    let mut target = row()
        .w_full()
        .min_w_0()
        .items_start()
        .gap(px(5.))
        .text_color(t.c("text-primary"))
        .child(
            div()
                .flex_none()
                .pt(px(3.))
                .child(icon(glyph, 12., t.c("text-primary"))),
        );
    let target_text = div()
        .flex_1()
        .min_w_0()
        .font(settings.code_font())
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(settings.code_px()))
        .line_height(px(18.));
    let extra_detail = if inline {
        target = target.child(target_text.child(detail_text));
        None
    } else {
        target = target.child(target_text.child(title.to_owned()));
        has_detail.then_some(detail_text)
    };
    let mut heading = col()
        .flex_1()
        .min_w_0()
        .gap(px(2.))
        .child(
            div()
                .w_full()
                .text_size(px(t.ui))
                .line_height(px(20.))
                .text_color(t.c("thread-prose"))
                .child(
                    if review_card.is_some_and(|c| c.review.question.is_some()) {
                        gpui::StyledText::new(format!("{agent_name}{}", t.tr(" asks", " 提问")))
                    } else {
                        permission_title(agent_name, glyph, t)
                    },
                ),
        )
        .child(target)
        .when(!project.is_empty(), |d| {
            d.child(
                row()
                    .min_w_0()
                    .gap(px(5.))
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(t.c("thread-muted"))
                    .child(icon("FolderMark", 12., t.c("icon-default")))
                    .child(div().min_w_0().truncate().child(project.to_owned())),
            )
        });
    let mut risk_badge = risk.map(|destructive| {
        let (fg, label) = if destructive {
            (t.c("danger"), t.tr("Destructive", "破坏性"))
        } else {
            (t.c("warning"), t.tr("Risky", "有风险"))
        };
        row()
            .flex_none()
            .self_start()
            .mt(px(1.))
            .gap(px(3.))
            .h(px(18.))
            .pl(px(4.))
            .pr(px(6.))
            .rounded(px(4.))
            .bg(fg.opacity(if destructive { 0.08 } else { 0.12 }))
            .text_size(px(11.))
            .line_height(px(16.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .child(icon(
                if destructive {
                    "Shield01Icon"
                } else {
                    "Alert02Icon"
                },
                12.,
                fg,
            ))
            .child(label)
    });
    if width < 280.
        && let Some(badge) = risk_badge.take()
    {
        heading = heading.child(badge);
    }

    let picked = review_card.and_then(|c| c.selected.and_then(|i| c.review.options.get(i)));
    let selected = picked.is_some_and(|o| review_card.is_some_and(|c| c.review.selectable(o)));
    let manual = review_card.is_some_and(|c| c.review.requires_choice());
    let note = review_card.and_then(|c| c.note()).cloned();
    let choosing = review_card.is_some_and(|c| c.expanded);
    let choice_index = review_card.and_then(|c| c.selected);
    let accept = picked.is_none_or(|o| o.grants());
    let needs_confirm = needs_explicit_confirmation(title, detail, review_card);
    let usable = review_card.is_none_or(|c| c.review.can_answer() && !c.sending);
    let can_accept = usable
        && !(manual && choosing)
        && (selected || review_card.is_none_or(|c| c.review.default_index(true).is_some()));
    let can_deny = usable && review_card.is_none_or(|c| c.review.default_index(false).is_some());
    let painted = review_card.map(|c| c.review.clone());
    let key_target = painted.clone();
    let direct_scope = review_card.and_then(inline_permission_scope);
    // Numeric choices are staged immediately. A key or click can arrive
    // before the next paint, when the old default is no longer the selection.
    let current = move |app: &Workbench, target: Option<&Arc<crate::host::review::Review>>| {
        if !focused || !usable || app.active != session_ix || app.overlay.is_some() {
            return false;
        }
        match (app.host.as_ref(), target) {
            (None, None) => true,
            (Some(host), Some(target)) => host.review_card(session_ix, msg_ix).is_some_and(|now| {
                !now.sending
                    && Arc::ptr_eq(now.review, target)
                    && now.selected == choice_index
                    && now.expanded == choosing
            }),
            _ => false,
        }
    };
    let mut card = col()
        .id(("permission-card", msg_ix))
        .when(focused, |card| card.focusable().tab_stop(true))
        .aria_label(title.to_owned())
        .focus_visible(|s| s.shadow(crate::ui::elevated_card_shadow(t, t.c("focus-ring-color"))))
        .on_key_down(
            cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                let mods = ev.keystroke.modifiers;
                if !focused
                    || ev.is_held
                    || crate::keys::is_ime_preedit(&ev.keystroke)
                    || note.as_ref().is_some_and(|input| {
                        let state = input.read(cx);
                        state.is_composing() || state.focus_handle(cx).is_focused(window)
                    })
                    || mods.alt
                    || mods.shift
                {
                    return;
                }
                let key = ev.keystroke.key.as_str();
                if key == "enter" || (key == "escape" && !mods.control && !mods.platform) {
                    // A guarded or stale card must not delegate this key to a
                    // different request through the composer shortcut.
                    cx.stop_propagation();
                    window.prevent_default();
                }
                if !current(this, key_target.as_ref()) {
                    return;
                }
                if !mods.control
                    && !mods.platform
                    && let Some(target) = key_target.as_ref()
                {
                    let choice = key
                        .parse::<usize>()
                        .ok()
                        .filter(|n| (1..=9).contains(n))
                        .map(|n| n - 1);
                    if choice.is_some() || (key == "escape" && choosing) {
                        cx.stop_propagation();
                        window.prevent_default();
                        use crate::host::review::ChoiceAction;
                        let action = choice.map_or(ChoiceAction::Toggle, ChoiceAction::Select);
                        this.change_choice(session_ix, msg_ix, target, action, window, cx);
                        return;
                    }
                }
                let (allow, explicit) = match key {
                    "enter" if can_accept && (!needs_confirm || mods.secondary(cx)) => {
                        (accept, choice_index)
                    }
                    "escape" if can_deny && !mods.control && !mods.platform => (false, None),
                    _ => return,
                };
                this.answer_review(session_ix, msg_ix, key_target.as_ref(), allow, explicit, cx);
                this.composer.focus(window, cx);
            }),
        )
        .w_full()
        .min_w_0()
        .rounded(px(12.))
        .bg(t.c("bg-surface"))
        .shadow(crate::ui::elevated_card_shadow(t, t.c("border-default")))
        .overflow_hidden()
        .child(
            row()
                .w_full()
                .min_w_0()
                .min_h(px(68.))
                .gap(px(10.))
                .pl(px(14.))
                .pr(px(12.))
                .pt(px(12.))
                .pb(px(14.))
                .child(icon(
                    agent_mark,
                    16.,
                    crate::sidebar::agent_mark_color(agent_mark, t),
                ))
                .child(heading)
                .when_some(risk_badge, |d, badge| d.child(badge)),
        )
        .when_some(extra_detail, |d, text| {
            d.child(
                div().w_full().min_w_0().px(px(14.)).pb(px(14.)).child(
                    div()
                        .id(("perm-scroll", msg_ix as u64))
                        .w_full()
                        .min_w_0()
                        .px(px(12.))
                        .py(px(9.))
                        .rounded(px(8.))
                        .bg(t.c("bg-code-block"))
                        .shadow(vec![
                            BoxShadow::new(px(0.), px(0.), t.c("code-block-border"))
                                .spread_radius(px(0.5))
                                .inset(),
                        ])
                        .overflow_x_scroll()
                        .font(settings.code_font())
                        .text_size(px(settings.code_px()))
                        .line_height(px(18.))
                        .text_color(t.c("thread-ink"))
                        .child(text),
                ),
            )
        });

    if let Some(review) = review_card
        && direct_scope.is_none()
    {
        card = card.child(permissions::options(
            review, session_ix, msg_ix, focused, t, cx,
        ));
    }
    let compact = width < if t.zh { 380. } else { 440. };
    let denial = painted.clone();
    let deny = permission_button(
        ("perm-deny", msg_ix as u64),
        t.tr("Deny", "拒绝"),
        "Cancel01Icon",
        (!compact).then_some("Esc"),
        PermissionTone::Deny,
        can_deny,
        t,
    )
    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    .on_click(cx.listener(move |this, _, window, cx| {
        cx.stop_propagation();
        if !can_deny || !current(this, denial.as_ref()) {
            return;
        }
        this.answer_review(session_ix, msg_ix, denial.as_ref(), false, None, cx);
        this.composer.focus(window, cx);
        this.remeasure_thread_item(msg_ix);
    }));

    let confirming_scope = direct_scope.is_some() && choice_index == direct_scope;
    let label = if manual && !selected {
        t.tr("Select an option", "请选择选项")
    } else if manual && picked.is_some_and(|o| o.kind == Outcome::AllowAlways) {
        t.tr("Confirm always allow", "确认始终允许")
    } else if manual && picked.is_some_and(|o| o.kind == Outcome::RejectAlways) {
        t.tr("Confirm always deny", "确认始终拒绝")
    } else if manual {
        t.tr("Send response", "提交答复")
    } else if confirming_scope {
        t.tr("Confirm always", "确认始终允许")
    } else if selected && !accept {
        t.tr("Confirm denial", "确认拒绝")
    } else if selected && direct_scope.is_none() {
        t.tr("Confirm", "确认")
    } else {
        t.tr("Allow once", "允许一次")
    };
    let shortcut = if manual && (!can_accept || review_card.is_some_and(|c| c.note().is_some())) {
        None
    } else if needs_confirm && width >= 230. {
        Some(if cfg!(target_os = "macos") {
            "⌘↵"
        } else {
            "Ctrl ↵"
        })
    } else {
        (!compact).then_some("↵")
    };
    let allow = permission_button(
        ("perm-allow", msg_ix as u64),
        label,
        if !accept {
            "Cancel01Icon"
        } else if confirming_scope {
            "TickDouble02Icon"
        } else {
            "Tick02Icon"
        },
        shortcut,
        if needs_confirm || !accept {
            PermissionTone::Confirm
        } else {
            PermissionTone::Allow
        },
        can_accept,
        t,
    )
    .when(manual && can_accept && focused, |d| {
        d.focusable().tab_stop(true).focus_visible(|s| {
            s.shadow(crate::ui::elevated_card_shadow(t, t.c("focus-ring-color")))
        })
    })
    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    .on_click(
        cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
            cx.stop_propagation();
            if !can_accept
                || !current(this, painted.as_ref())
                || ((manual || needs_confirm) && event.click_count() > 1)
            {
                return;
            }
            this.answer_review(
                session_ix,
                msg_ix,
                painted.as_ref(),
                accept,
                choice_index,
                cx,
            );
            this.composer.focus(window, cx);
            this.remeasure_thread_item(msg_ix);
        }),
    );

    let mut actions = row()
        .w_full()
        .min_w_0()
        .flex_wrap()
        .justify_end()
        .gap(px(8.))
        .pl(px(14.))
        .pr(px(12.))
        .pt(px(8.))
        .pb(px(10.))
        .border_t(px(0.5))
        .border_color(t.c("border-subtle"))
        .when(!manual, |d| d.child(deny))
        .child(allow);
    // This button only stages a scope. An explicit Confirm click or the
    // protected shortcut submits the exact option captured by the host.
    if let Some(review) = review_card
        && let Some(always) = direct_scope
        && let Some(once) = review.review.default_index(true)
    {
        let (index, label, glyph) = if confirming_scope {
            (once, t.tr("Once instead", "改为仅一次"), "Tick02Icon")
        } else {
            (always, t.tr("Always allow", "始终允许"), "TickDouble02Icon")
        };
        let target = review.review.clone();
        actions = actions.child(
            permission_button(
                ("perm-scope", msg_ix as u64),
                label,
                glyph,
                None,
                PermissionTone::Scope,
                usable,
                t,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if current(this, Some(&target)) {
                    this.change_choice(
                        session_ix,
                        msg_ix,
                        &target,
                        crate::host::review::ChoiceAction::Select(index),
                        window,
                        cx,
                    );
                }
            })),
        );
    }
    card = card.child(actions);
    let wrapper = div().w_full().min_w_0().child(card);
    #[cfg(feature = "visual-tests")]
    let wrapper = wrapper.on_children_prepainted(move |bounds, _, _| {
        if focused && let Some(&rect) = bounds.first() {
            crate::visual_tests::record_approval(msg_ix, rect);
        }
    });
    wrapper
}

// ---------- Thread Separator Marker ----------

pub(super) fn render_marker_message(text: &str, msg_ix: usize, t: Theme) -> AnyElement {
    let border = t.c("border-default");
    // Match upstream Marker(variant="separator", className="text-xs"):
    // faded 1px rules on both sides of muted centered text.
    let left_rule = div()
        .h(px(1.0))
        .min_w_0()
        .flex_1()
        .mr(px(4.0))
        .bg(linear_gradient(
            90.0,
            linear_color_stop(border.opacity(0.0), 0.0),
            linear_color_stop(border, 0.6),
        ));
    let right_rule = div()
        .h(px(1.0))
        .min_w_0()
        .flex_1()
        .ml(px(4.0))
        .bg(linear_gradient(
            90.0,
            linear_color_stop(border, 0.4),
            linear_color_stop(border.opacity(0.0), 1.0),
        ));
    let label = crate::ui::test_target(
        div().min_w_0().flex_shrink(1.0).child(
            div()
                .min_w_0()
                .text_center()
                .text_size(px(12.0 * t.ui_scale()))
                .line_height(px(16.0 * t.ui_scale()))
                .text_color(t.c("text-tertiary"))
                .child(text.to_owned()),
        ),
        &format!("thread-marker-label-{msg_ix}"),
    );
    crate::ui::test_target(
        div().w_full().min_w_0().child(
            row()
                .id(("thread-marker", msg_ix))
                .w_full()
                .min_w_0()
                .min_h(px(16.0 * t.ui_scale()))
                .items_center()
                .gap(px(8.0))
                .child(left_rule)
                .child(label)
                .child(right_rule),
        ),
        &format!("thread-marker-{msg_ix}"),
    )
    .into_any_element()
}

// ---------- Deck Artifact Card ----------

pub(super) fn render_deck_message(
    msg_ix: usize,
    width: f32,
    deck_open: bool,
    deck_hovered: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    // The 6px rim and 1px border are outside the preview on each side.
    // The panel's inset stroke does not take space from its page.
    let preview_width = (width - 14.).max(0.);
    let panel = div()
        .relative()
        .w_full()
        .min_w_0()
        .rounded(px(14.0))
        .overflow_hidden()
        .child(crate::deck::deck_message_preview(
            preview_width,
            deck_open,
            deck_hovered,
            t,
        ))
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(14.))
                .border_1()
                .border_color(t.c("border-subtle")),
        );

    let (card_bg, card_border, shadow) = if deck_open {
        (
            blend_hsla(t.c("shell-ink"), t.c("bg-surface"), 0.045),
            t.c("shell-edge-active"),
            vec![
                BoxShadow::new(
                    px(0.),
                    px(1.),
                    gpui::black().opacity(if t.dark { 0.30 } else { 0.06 }),
                )
                .blur_radius(px(1.))
                .inset(),
            ],
        )
    } else {
        (
            t.c("bg-surface"),
            t.c("border-subtle"),
            crate::pages::kit::artifact_card_shadow(t, false),
        )
    };
    let meta_parts = if t.zh {
        ["幻灯片", "已创建", "v1", "6 分钟前"]
    } else {
        ["Slides", "Created", "v1", "6 min ago"]
    };
    let mut meta_text = row().min_w_0().gap(px(6.)).overflow_hidden();
    for (idx, part) in meta_parts.iter().enumerate() {
        if idx > 0 {
            meta_text = meta_text.child(
                div()
                    .flex_none()
                    .text_color(t.c("shell-muted").opacity(0.55))
                    .child("·"),
            );
        }
        // The time stays legible while the kind and version can truncate.
        meta_text = meta_text.child(
            div()
                .min_w_0()
                .truncate()
                .when(idx + 1 == meta_parts.len(), |d| d.flex_none())
                .child(*part),
        );
    }

    let card = col()
        .id(("deck-card", msg_ix as u64))
        .w_full()
        .min_w_0()
        .relative()
        .p(px(6.0))
        .rounded(px(20.0))
        .bg(card_bg)
        .border_1()
        .border_color(card_border)
        .shadow(shadow)
        .cursor_pointer()
        .when(!deck_open, |d| {
            d.hover(|s| {
                s.border_color(t.c("shell-line-strong"))
                    .shadow(crate::pages::kit::artifact_card_shadow(t, true))
            })
        })
        .on_hover(cx.listener(move |this, is_hovered: &bool, _, cx| {
            let active_pointer = this.thread.selection.borrow().pointer_moved;
            let next = (active_pointer && *is_hovered).then_some(msg_ix);
            if this.thread.deck_hovered != next {
                this.thread.deck_hovered = next;
                cx.notify();
            }
        }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.show_pane(Some(Pane::Deck), cx);
        }))
        .child(
            div()
                .w_full()
                .min_w_0()
                .pt(px(8.))
                .pb(px(10.))
                .pl(px(10.0))
                .pr(px(46.))
                .child(
                    col()
                        .w_full()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(14.0))
                                .line_height(px(21.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-strong"))
                                .truncate()
                                .child(t.tr("Q4 Retention Deck", "第四季度留存率演示文稿")),
                        )
                        .child(
                            row()
                                .min_w_0()
                                .gap(px(7.))
                                .text_size(px(12.5))
                                .line_height(px(18.0))
                                .text_color(t.c("shell-muted"))
                                .child(
                                    div()
                                        .flex_none()
                                        .w(px(16.0))
                                        .h(px(16.0))
                                        .rounded(px(5.0))
                                        .bg(t.c("kind-slides-tint"))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon(
                                            "Presentation01Icon",
                                            11.0,
                                            t.c("shell-faint"),
                                        )),
                                )
                                .child(meta_text),
                        ),
                ),
        )
        .when(deck_hovered, |d| {
            d.child(
                div()
                    .id(("deck-more", msg_ix as u64))
                    .group("deck-more")
                    .absolute()
                    .top(px(11.))
                    .right(px(11.))
                    .w(px(26.0))
                    .h(px(26.0))
                    .rounded(px(999.0))
                    .bg(t.c("shell-chip"))
                    .hover(|s| s.bg(t.c("shell-chip-hover")))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.show_pane(Some(Pane::Deck), cx);
                        let msg = this.theme.tr(
                            "Opened slide deck preview. Export to PowerPoint/PDF and kettu.page publishing require the agent host.",
                            "已打开演示文稿预览；导出 PowerPoint/PDF 与发布至 kettu.page 需接入主机服务。",
                        );
                        this.notice(msg, cx);
                    }))
                    .child(
                        icon("MoreHorizontalIcon", 15., t.c("shell-muted"))
                            .group_hover("deck-more", |s| s.text_color(t.c("shell-ink"))),
                    ),
            )
        })
        .child(panel);

    div().w_full().min_w_0().child(card)
}

// ---------- Turn Dots, Status Bar & Jump Button ----------

fn elapsed_turn_ms(start: i64) -> u64 {
    let now = (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64;
    now.saturating_sub(start).max(0) as u64
}

fn turn_duration(seconds: u64, t: Theme) -> String {
    let minutes = seconds / 60;
    if minutes >= 60 {
        format!(
            "{} {} {} {}",
            minutes / 60,
            t.tr("h", "小时"),
            minutes % 60,
            t.tr("m", "分")
        )
    } else if minutes > 0 {
        format!(
            "{minutes} {} {} {}",
            t.tr("m", "分"),
            seconds % 60,
            t.tr("s", "秒")
        )
    } else {
        format!("{seconds} {}", t.tr("s", "秒"))
    }
}

struct TurnClock {
    _timer: gpui::Task<()>,
}

fn turn_clock(start: i64, t: Theme) -> Div {
    // Keying the timer to a painted, visible clock drops it when the request
    // resolves or scrolls away. Resuming reads host time, never a tick counter.
    div()
        .relative()
        .flex_none()
        .child(turn_duration(elapsed_turn_ms(start) / 1000, t))
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    if !window.is_visible() || !bounds.intersects(&window.content_mask().bounds) {
                        return;
                    }
                    window.use_keyed_state(
                        ("turn-clock", start as u64),
                        cx,
                        |_, cx: &mut Context<TurnClock>| {
                            let timer = cx.spawn(async move |clock, cx| {
                                loop {
                                    let delay = 1005 - elapsed_turn_ms(start) % 1000;
                                    cx.background_executor()
                                        .timer(Duration::from_millis(delay))
                                        .await;
                                    if clock.update(cx, |_, cx| cx.notify()).is_err() {
                                        break;
                                    }
                                }
                            });
                            TurnClock { _timer: timer }
                        },
                    );
                },
            )
            .absolute()
            .inset_0(),
        )
}

pub(super) fn render_turn_progress(
    phase: Phase,
    after_sent: bool,
    waiting: Option<&'static str>,
    t: Theme,
    info: &crate::session::HostInfo,
) -> AnyElement {
    let label = waiting
        .map(SharedString::from)
        .unwrap_or_else(|| phase.label(t));
    let marker = if waiting.is_some() {
        div()
            .flex_none()
            .size(px(8.))
            .m(px(2.))
            .rounded_full()
            .bg(t.c("thread-fox"))
            .shadow(vec![
                BoxShadow::new(px(0.), px(0.), t.c("thread-fox-halo")).spread_radius(px(3.)),
            ])
            .into_any_element()
    } else {
        phase.dots("status-turn-dots", t, 12., t.c("thread-fox"))
    };
    let label_el = if t.reduce_motion || waiting.is_some() || phase == Phase::Starting {
        div()
            .min_w_0()
            .truncate()
            .child(label.clone())
            .into_any_element()
    } else {
        super::turn::glint(label.clone(), t)
    };
    let status = crate::ui::test_target(row(), "turn-progress")
        .id("turn-status")
        .role(gpui::Role::Status)
        .aria_label(label)
        .w_full()
        .min_w_0()
        .h(px(20. * t.ui_scale()))
        .mt(px(if after_sent { 22. } else { 16. }))
        .gap(px(8.))
        .text_size(px(12.5 * t.ui_scale()))
        .line_height(px(20. * t.ui_scale()))
        .text_color(t.c("thread-muted"))
        .child(marker)
        .when_some(info.turn_started_at, |d, start| {
            d.child(turn_clock(start, t))
                .child(div().flex_none().text_color(t.c("thread-faint")).child("·"))
        })
        .child(label_el)
        .when(waiting.is_none(), |d| {
            d.when_some(info.generation_details(t.zh), |d, details| {
                d.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(t.c("thread-faint"))
                        .child(format!("·  {details}")),
                )
            })
        });
    if t.reduce_motion {
        return status.into_any_element();
    }
    status
        .with_animation(
            "turn-status-enter",
            Animation::new(Duration::from_millis(180)),
            |el, p| el.opacity(crate::shell::glide::bezier(p, [0.25, 0.1, 0.25, 1.])),
        )
        .into_any_element()
}

pub(super) fn render_jump_to_latest(
    phase: Option<Phase>,
    unseen_ended: bool,
    failed: bool,
    hovered: bool,
    focus: gpui::FocusHandle,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let ended = phase.is_none() && unseen_ended;
    let failure = ended && failed;
    let state = match phase {
        Some(p) => Some(p.label(t)),
        None if failure => Some(t.tr("Stopped with an error", "出错停止").into()),
        None if ended => Some(t.tr("New reply", "有新回复").into()),
        None => None,
    };
    let action = t.tr("Jump to latest", "跳到最新");
    let label = state.as_ref().map_or_else(
        || action.to_owned(),
        |state| format!("{action}{}{state}", t.tr(", ", "，")),
    );
    let tip = state.map_or_else(|| action.to_owned(), |state| format!("{state} · {action}"));

    let pill = with_shadows(
        div()
            .id("thread-jump-latest")
            .role(gpui::Role::Button)
            .aria_label(label)
            .track_focus(&focus)
            .tab_stop(true)
            .size(px(34. * t.ui_scale()))
            .rounded(px(999.0))
            .bg(t.c("thread-card"))
            .border(px(0.5))
            .border_color(t.c(if t.dark {
                "shell-line-strong"
            } else {
                "border-default"
            }))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(t.c("bg-app")).border_color(t.c("border-strong")))
            .focus_visible(|s| s.border_color(t.c("focus")))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_hover(cx.listener(|this, is_hovered, _, cx| {
                let next = this.thread.selection.borrow().pointer_moved && *is_hovered;
                if this.thread.jump_hovered != next {
                    this.thread.jump_hovered = next;
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if focus.is_focused(window) {
                    window.focus(this.thread.focus_handle.as_ref().unwrap_or(&this.focus), cx);
                }
                this.jump_thread_to_bottom(cx);
            }))
            .child(super::motion::JumpMark {
                phase,
                hovered,
                ended,
                failure,
                t,
            }),
        float_shadows(t),
    );

    crate::ui::test_target(div(), "jump-to-latest")
        .absolute()
        .left_0()
        .right_0()
        .bottom(px(12.0))
        .flex()
        .justify_center()
        .child(super::motion::jump(pill, t.reduce_motion, failure))
}

pub(super) fn selection_pill_origin(
    span: super::selection::AnchorSpan,
    pill_size: gpui::Size<gpui::Pixels>,
    viewport: gpui::Bounds<gpui::Pixels>,
) -> gpui::Point<gpui::Pixels> {
    let pad_x = px(8.0);
    let pad_y = px(6.0);
    let gap_y = px(6.0);
    let center_x = (span.left + span.right) * 0.5;
    let min_x = viewport.left() + pad_x;
    let max_x = (viewport.right() - pill_size.width - pad_x).max(min_x);
    let x = (center_x - pill_size.width * 0.5).clamp(min_x, max_x);

    let min_y = viewport.top() + pad_y;
    let max_y = (viewport.bottom() - pill_size.height - pad_y).max(min_y);
    let above_y = span.top - pill_size.height - gap_y;
    let y = if above_y >= min_y {
        above_y.clamp(min_y, max_y)
    } else {
        (span.bottom + gap_y).clamp(min_y, max_y)
    };
    gpui::point(x, y)
}

pub(super) fn render_selection_toolbar(
    session_ix: usize,
    archived: bool,
    max_width: gpui::Pixels,
    t: Theme,
    copied: bool,
    plugin_pills: Vec<AnyElement>,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    let quote_tip = t.tr("Quote in composer", "引用到输入框");
    let copy_label = if copied {
        t.tr("Copied", "已复制")
    } else {
        t.tr("Copy", "复制")
    };

    with_shadows(
        row()
            .id("thread-selection-toolbar")
            .h(px(30.0))
            .max_w(max_width.max(px(80.0)))
            .px(px(4.0))
            .gap(px(2.0))
            .rounded(px(8.0))
            .bg(t.c("tooltip-bg"))
            .when(t.dark, |d| d.border_1().border_color(t.c("border-strong")))
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("tooltip-fg"))
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .when(!archived, |d| {
                d.child(
                    row()
                        .id("thread-selection-quote-pill")
                        .role(gpui::Role::Button)
                        .aria_label(quote_tip)
                        .tooltip(move |window, cx| Tooltip::new(quote_tip).build(window, cx))
                        .gap(px(4.0))
                        .h(px(22.0))
                        .px(px(7.0))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("tooltip-fg").opacity(0.14)))
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.quote_thread_selection(session_ix, window, cx);
                        }))
                        .child(icon("QuoteDownIcon", 13.0, t.c("tooltip-fg")))
                        .child(t.tr("Quote", "引用")),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(1.0))
                        .h(px(14.0))
                        .mx(px(1.0))
                        .bg(t.c("tooltip-fg").opacity(0.18)),
                )
            })
            .child(
                row()
                    .id("thread-selection-copy-pill")
                    .role(gpui::Role::Button)
                    .aria_label(copy_label)
                    .gap(px(4.0))
                    .h(px(22.0))
                    .px(px(7.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("tooltip-fg").opacity(0.14)))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.copy_thread_selection(cx);
                    }))
                    .child(icon(
                        if copied { "Tick02Icon" } else { "Copy01Icon" },
                        13.0,
                        if copied {
                            t.c("success")
                        } else {
                            t.c("tooltip-fg")
                        },
                    ))
                    .child(copy_label),
            )
            .children(plugin_pills),
        float_shadows(t),
    )
}

#[cfg(test)]
mod message_card_tests {
    use super::*;

    const THEME: Theme = Theme {
        dark: false,
        zh: false,
        ui: 13.,
        prose: 14.,
        reduce_motion: false,
        reduce_transparency: false,
    };

    #[test]
    fn leading_commands_are_inline_and_paths_stay_plain() {
        for text in [
            "/",
            "/usr/local/bin",
            "/code.rs",
            "/home\\项目",
            " /tool-storm",
            "/12",
        ] {
            assert_eq!(leading_command(text), None);
        }
        let text = "/tool-storm --count 40 @文件";
        let command = leading_command(text);
        assert_eq!(command, Some("/tool-storm"));
        for theme in [
            THEME,
            Theme {
                dark: true,
                ..THEME
            },
        ] {
            let spans = user_chip_highlights(text, command, theme);
            assert_eq!(spans.len(), 3);
            assert_eq!(&text[spans[0].0.clone()], "/");
            assert_eq!(&text[spans[1].0.clone()], "tool-storm");
            assert_eq!(&text[spans[2].0.clone()], "@文件");
            let accent = theme.c("control-on");
            assert_eq!(spans[0].1.color, Some(accent.opacity(0.55)));
            assert_eq!(spans[1].1.color, Some(accent));
            assert!(
                spans
                    .iter()
                    .all(|(_, style)| style.background_color.is_none())
            );
        }

        // Autolinks in user messages keep chips intact and copy without icon pads.
        let with_url =
            "/check @docs 请看 https://artex.ariember.com/api/health 和 localhost:3000。";
        let cmd = leading_command(with_url);
        let rich = build_user_rich_segment(with_url, cmd, Some(THEME));
        let urls: Vec<&str> = rich.links.iter().map(|l| l.url.as_ref()).collect();
        assert_eq!(
            urls,
            vec![
                "https://artex.ariember.com/api/health",
                "http://localhost:3000/",
            ]
        );
        let mut segs = Vec::new();
        collect_user_segments(with_url, 0, &mut segs);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].raw_text, rich.raw_text);
        assert_eq!(segs[0].pad_bytes, rich.pad_bytes);
        let sel = SelectionState {
            anchor: Some(crate::thread::selection::TextPoint {
                node: SelectableId {
                    msg_ix: 0,
                    seg_ix: 0,
                },
                byte_ix: 0,
            }),
            head: Some(crate::thread::selection::TextPoint {
                node: SelectableId {
                    msg_ix: 0,
                    seg_ix: 0,
                },
                byte_ix: segs[0].raw_text.len(),
            }),
            ..Default::default()
        };
        assert_eq!(sel.extract_selected_text(&segs), with_url);
    }

    #[test]
    fn command_reuse_preserves_the_draft_and_respects_token_boundaries() {
        let command = "/approvals";
        assert_eq!(draft_with_command(command, ""), "/approvals ");
        assert_eq!(
            draft_with_command(command, "  草稿\n🦊"),
            "/approvals 草稿\n🦊"
        );
        assert_eq!(
            draft_with_command(command, "/approvals\n草稿"),
            "/approvals\n草稿"
        );
        assert_eq!(
            draft_with_command(command, "/approvals-extra"),
            "/approvals /approvals-extra"
        );
        assert_eq!(
            draft_with_command("/clear", "still here"),
            "/clear still here"
        );
    }

    #[test]
    fn approval_elapsed_time_uses_whole_seconds_and_localized_units() {
        let zh = Theme { zh: true, ..THEME };
        assert_eq!(turn_duration(0, zh), "0 秒");
        assert_eq!(turn_duration(59, THEME), "59 s");
        assert_eq!(turn_duration(60, THEME), "1 m 0 s");
        assert_eq!(turn_duration(671, zh), "11 分 11 秒");
        assert_eq!(turn_duration(3599, THEME), "59 m 59 s");
        assert_eq!(turn_duration(3600, zh), "1 小时 0 分");
        assert_eq!(turn_duration(3690, THEME), "1 h 1 m");
    }

    #[test]
    fn settled_authorization_shows_safe_server_and_complete_origin() {
        assert_eq!(
            settled_permission_parts("Run command", "echo hi\nmore", None),
            ("Run command", "echo hi", false)
        );
        let auth = crate::host::review::Authorization {
            server: "Linear".into(),
            origin: Some("https://auth.linear.app:8443".into()),
            can_open: false,
        };
        assert_eq!(
            settled_permission_parts("Generic", "Sign in", Some(&auth)),
            ("Linear", "https://auth.linear.app:8443", true)
        );
        let unsafe_auth = crate::host::review::Authorization {
            server: "Linear".into(),
            origin: Some("https://auth.linear.app/cb?token=canary".into()),
            can_open: false,
        };
        assert_eq!(
            settled_permission_parts("Generic", "Sign in", Some(&unsafe_auth)),
            ("Linear", "Sign in", false)
        );
    }
}

#[cfg(test)]
mod tool_summary_tests {
    use super::*;
    use crate::session::{FileChange, ToolInfo};

    const THEME: Theme = Theme {
        dark: false,
        zh: false,
        ui: 13.,
        prose: 14.,
        reduce_motion: false,
        reduce_transparency: false,
    };

    fn step(kind: &str, path: Option<&str>, status: &str, changes: Vec<FileChange>) -> Message {
        Message::Tool {
            title: "Agent title".into(),
            body: "Output".into(),
            expanded: false,
            info: Some(Arc::new(ToolInfo {
                kind: kind.into(),
                status: status.into(),
                path: path.map(str::to_owned),
                changes,
                ..Default::default()
            })),
        }
    }

    #[test]
    fn tool_output_updates_text_and_tokens_after_equal_length_replacements() {
        let mut output = ToolOutput::default();
        output.sync(r#"{"test":1}"#, false, true);
        assert_eq!(output.formatted.as_ref(), "{\n  \"test\": 1\n}");
        output.sync(r#"{"next":2}"#, false, true);
        assert_eq!(output.formatted.as_ref(), "{\n  \"next\": 2\n}");
        assert_eq!(output.shown, output.formatted);
        assert_eq!(output.tokens, highlight_code_tokens("json", &output.shown));
        assert!(!output.tokens.is_empty());
        output.sync(r#"{"next":2}"#, false, false);
        assert!(output.tokens.is_empty());
    }

    #[test]
    fn tool_output_preview_keeps_the_full_copy_and_highlights_only_visible_text() {
        let body = "let value = 123;\n".repeat(TOOL_PREVIEW_LINES + 2);
        let full = body.trim_end();
        let preview = full
            .lines()
            .take(TOOL_PREVIEW_LINES)
            .collect::<Vec<_>>()
            .join("\n");
        let mut output = ToolOutput::default();
        output.sync(&body, false, true);
        let previous = output.formatted.clone();
        for show_all in [false, true, false] {
            output.sync(&body, show_all, true);
            assert_eq!(previous.as_ptr(), output.formatted.as_ptr());
            let shown = if show_all { full } else { &preview };
            assert_eq!(output.shown.as_ref(), shown);
            assert_eq!(output.lines, TOOL_PREVIEW_LINES + 2);
            assert_eq!(output.formatted.as_ref(), full);
            assert_eq!(output.tokens, highlight_code_tokens("rust", shown));
        }
    }

    #[test]
    fn tool_group_progress_selects_the_latest_active_call_and_then_the_latest_finish() {
        let call = |title: &str, status: &str, started_at, ended_at| Message::Tool {
            title: title.into(),
            body: "Output".into(),
            expanded: false,
            info: Some(Arc::new(ToolInfo {
                kind: "execute".into(),
                status: status.into(),
                started_at,
                ended_at,
                ..Default::default()
            })),
        };
        let mut steps = vec![
            call("Run failed", "failed", Some(5), Some(205)),
            call("Run cancelled", "cancelled", Some(5), Some(105)),
            call("Run first", "completed", Some(5), Some(505)),
            call("Run second", "in_progress", Some(30), None),
            call("Run third", "in_progress", Some(25), None),
            call("Run queued", "pending", Some(50), None),
        ];
        let live = |steps: &[Message]| summarize_tool_group(steps, 0, 5, true, THEME);
        assert_eq!(live(&steps).label(THEME), "Run second");
        assert_eq!(
            live(&steps).completed_label(THEME).as_deref(),
            Some("· 1 done")
        );
        assert_eq!(live(&steps).failed_count, 1);
        steps[3] = call("Run second", "completed", Some(30), Some(1530));
        steps[4] = call("Run third", "completed", Some(25), Some(625));
        assert_eq!(live(&steps).label(THEME), "Run queued");
        steps[5] = call("Run queued", "completed", Some(50), Some(450));
        assert_eq!(live(&steps).label(THEME), "Ran second");
        assert_eq!(live(&steps).completed_count, 4);
        assert_eq!(live(&steps).elapsed_ms, Some(1525));
        steps.push(Message::Assistant("Next".into()));
        assert_eq!(live(&steps).label(THEME), "Ran 6 commands");
        assert!(live(&steps).completed_label(THEME).is_none());
        assert_eq!(live(&steps).elapsed_ms, Some(3300));
    }

    #[test]
    fn tool_group_switches_from_live_progress_to_categories_without_inventing_times() {
        let zh = Theme { zh: true, ..THEME };
        let memory = || Message::Tool {
            title: "Read memory".into(),
            body: "Contents".into(),
            expanded: false,
            info: Some(Arc::new(ToolInfo {
                kind: "execute".into(),
                mcp_display: Some(Box::new(crate::session::McpDisplay {
                    kettu_tool: Some("read_memory".into()),
                    memory_id: Some("gpui-windows".into()),
                })),
                status: "completed".into(),
                ..Default::default()
            })),
        };
        let steps = [
            step("execute", None, "completed", vec![]),
            memory(),
            memory(),
            memory(),
            step("execute", None, "failed", vec![]),
        ];
        let live = summarize_tool_group(&steps, 0, 4, true, zh);
        assert_eq!(
            current_call(&steps[..4], true, zh).unwrap(),
            "读取记忆 gpui-windows"
        );
        assert_eq!(
            current_call(&steps[..4], true, THEME).unwrap(),
            "Read memory gpui-windows"
        );
        assert_eq!(live.label(zh), "运行 Agent title");
        assert_eq!(live.completed_label(zh).as_deref(), Some("· 已完成 4 项"));
        assert_eq!(live.failed_count, 1);
        assert_eq!(live.elapsed_ms, None);
        let done = summarize_tool_group(&steps, 0, 4, false, zh);
        assert_eq!(done.label(zh), "运行了 2 条命令 · 使用了 3 个工具");
        assert_eq!(done.glyphs, ["Wrench01Icon", "ComputerTerminal01Icon"]);
        assert_eq!(done.failed_count, 1);
        assert_eq!(tool_duration(612, false), "612ms");
        assert_eq!(tool_duration(612, true), "0.6s");
        assert_eq!(tool_duration(2049, false), "2.0s");
        assert_eq!(tool_duration(65_000, false), "1m 05s");
    }

    #[test]
    fn grouped_tools_keep_distinct_files_last_glyphs_and_explicit_failures() {
        let read = |path| step("read", path, "completed", vec![]);
        let steps = [
            read(Some("a/src/index.ts")),
            read(Some(r"b\src\index.ts")),
            read(None),
            step("search", None, "completed", vec![]),
            step("search", None, "completed", vec![]),
            step("think", None, "failed", vec![]),
            step("edit", Some("src/clock.ts"), "completed", vec![]),
            step("execute", None, "completed", vec![]),
            read(Some("a/src/index.ts")),
        ];
        let summary = summarize_tool_group(&steps, 0, steps.len() - 1, false, THEME);
        assert_eq!(
            summary.label(THEME),
            "Read a/src/index.ts, b/src/index.ts and 1 more · Searched 2 times · Used a tool · Edited clock.ts · Ran a command"
        );
        assert_eq!(
            summary.label(Theme { zh: true, ..THEME }),
            "读取了 a/src/index.ts、b/src/index.ts 及另外 1 个文件 · 搜索了 2 次 · 使用了 1 个工具 · 编辑了 clock.ts · 运行了 1 条命令"
        );
        assert_eq!(summary.failed_count, 1);
        assert_eq!(
            summary.glyphs,
            ["FileEditIcon", "ComputerTerminal01Icon", "File01Icon"]
        );
    }

    #[test]
    fn a_created_file_remains_created_across_subsequent_edits() {
        let change = |path: &str, created| FileChange {
            path: path.into(),
            created,
            additions: 1,
            deletions: 0,
            preview: String::new(),
        };
        let steps = [
            step(
                "edit",
                None,
                "completed",
                vec![change("src/a.ts", true), change("src/b.ts", false)],
            ),
            step("edit", None, "completed", vec![change("src/a.ts", false)]),
        ];
        let summary = summarize_tool_group(&steps, 0, 1, false, THEME);
        assert_eq!(summary.label(THEME), "Created a.ts · Edited b.ts");
        assert_eq!(summary.glyphs, ["FileEditIcon"]);
        assert_eq!(summary.adds, 3);
    }
}
