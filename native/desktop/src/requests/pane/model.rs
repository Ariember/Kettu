use super::*;
use crate::{
    requests::{Requests, Tokens},
    session::SessionUsage,
};

fn count_label(count: u64, zh: bool) -> String {
    if zh {
        format!("{count} 次请求")
    } else if count == 1 {
        "1 request".to_string()
    } else {
        format!("{count} requests")
    }
}

fn summary_count(data: &Requests) -> Option<u64> {
    data.log
        .summary
        .as_ref()
        .and_then(|s| s.requests)
        .or_else(|| (!data.more).then_some(data.rows.len() as u64))
}

fn heading(data: &Requests, running: bool, t: Theme) -> Option<String> {
    if data.log.source == "acp" {
        let count = summary_count(data).unwrap_or(data.rows.len() as u64);
        return Some(acp_heading(count, data.log.latest, t));
    }
    let count = count_label(summary_count(data)?, t.zh);
    let source = match data.log.source.as_str() {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "antigravity" => "Antigravity",
        "cline" => "Cline",
        "pi" => "Pi",
        "omp" => "OMP",
        _ => return Some(count),
    };
    Some(if running {
        format!("{count} · {}", t.tr("live", "实时"))
    } else if t.zh {
        format!("{count} · 读自 {source} 的会话记录")
    } else if source == "OpenCode" {
        format!("{count} · read from {source}")
    } else {
        format!("{count} · read from {source}'s session file")
    })
}

pub(super) fn content(
    root: Div,
    app: &Workbench,
    width: f32,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let data = &app.requests;
    let t = app.theme;
    let session = app.active;
    let list = data
        .log
        .list
        .as_ref()
        .expect("a model page owns its turn list");
    root.when_some(
        heading(data, app.sessions[session].running, t),
        |d, label| {
            d.child(
                div()
                    .flex_none()
                    .px(px(16.))
                    .pt(px(10.))
                    .pb(px(2.))
                    .truncate()
                    .child(label),
            )
        },
    )
    .child(
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(
                gpui::list(
                    list.clone(),
                    cx.processor(move |app, ix: usize, window, cx| {
                        if app.active != session || app.requests.owner != Some(session) {
                            return div().into_any_element();
                        }
                        let mut item = col().w_full().px(px(12.)).min_w_0();
                        if ix == 0 {
                            item = item.pt(px(6.)).child(overview(app, width, window, cx));
                        } else if let Some(range) = app.requests.log.turns.get(ix - 1) {
                            let mut open = true;
                            if app.requests.log.is_model() {
                                let first = &app.requests.rows[range.start];
                                open = app.requests.log.expanded(&first.turn, ix - 1);
                                item = item.child(turn_head(
                                    app,
                                    ix - 1,
                                    &app.requests.rows[range.clone()],
                                    open,
                                    cx,
                                ));
                            }
                            if open {
                                item = item.child(table(app, range.clone(), width, 0., cx));
                            }
                            if ix == app.requests.log.turns.len() {
                                item = item.pb(px(20.));
                            }
                        }
                        item.into_any_element()
                    }),
                )
                .size_full()
                .min_h_0(),
            )
            .child(scrollbar("requests-scrollbar", list, t)),
    )
    .into_any_element()
}

fn overview(app: &Workbench, width: f32, window: &Window, cx: &mut Context<Workbench>) -> Div {
    let data = &app.requests;
    let session = app.active;
    let t = app.theme;
    let mut body = col().min_w_0();
    if data.failed || data.log.overview_failed {
        let label = if data.failed {
            t.tr(
                "Refresh failed. Showing the last available records.",
                "刷新失败，显示上次读到的记录。",
            )
        } else {
            t.tr("Couldn't read the session totals.", "读不到会话汇总。")
        };
        body = body.child(
            row()
                .gap(px(8.))
                .p(px(4.))
                .child(icon("Alert02Icon", 14., t.c("danger")))
                .child(div().flex_1().min_w_0().child(label))
                .child(retry(t, cx)),
        );
    }
    let unit = app.settings.usage_token_unit;
    if data.log.is_model() {
        let usage = app.sessions[session].host_info.usage.as_ref();
        body = body.child(totals_card(cells(data, usage, unit, t), width, t));
    } else {
        body = body.child(note(t, false));
        if data.log.cursor.is_none() {
            return body.child(totals(&data.rows, width, unit, t, false));
        }
    }
    let mut sentinel = row().pt(px(16.)).pb(px(2.)).px(px(6.)).gap(px(8.));
    if let Some(cursor) = data.log.cursor {
        if data.log.older_failed {
            let label = t.tr("Retry", "重试");
            sentinel =
                sentinel
                    .text_color(t.c("danger"))
                    .child(t.tr("Couldn't load earlier turns", "没能加载更早的轮"))
                    .child(
                        div()
                            .id("request-older-retry")
                            .role(Role::Button)
                            .aria_label(label)
                            .focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .rounded(px(6.))
                            .px(px(8.))
                            .py(px(4.))
                            .text_color(t.c("text-primary"))
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .active(|s| s.bg(t.c("bg-selected")))
                            .focus_visible(|s| s.shadow(inset(t.c("focus-ring-color"))))
                            .on_click(cx.listener(move |app, _, _, cx| {
                                app.older_requests(session, cursor, cx)
                            }))
                            .child(label),
                    );
        } else {
            // Mounting this virtual row places the sentinel near the viewport.
            if !data.loading && !data.failed {
                cx.defer_in(window, move |app, _, cx| {
                    app.older_requests(session, cursor, cx)
                });
            }
            sentinel = sentinel.child(if data.log.loading_older {
                t.tr("Loading earlier turns…", "正在加载更早的轮…")
            } else {
                t.tr(
                    "Earlier turns load as you scroll up",
                    "往上滚动加载更早的轮",
                )
            });
        }
    } else {
        sentinel = sentinel.child(t.tr("The session starts here", "会话从这里开始"));
    }
    body.child(sentinel)
}

fn cells(
    data: &Requests,
    usage: Option<&SessionUsage>,
    unit: TokenUnit,
    t: Theme,
) -> [(&'static str, String); 5] {
    let summary = data.log.summary.as_ref();
    let totals = summary
        .and_then(|s| s.tokens.clone())
        .or_else(|| {
            let tokens = usage?.tokens.as_ref()?;
            Some(Tokens {
                input: Some(tokens.input),
                cache_read: tokens.cache_read,
                cache_write: tokens.cache_write,
                output: Some(tokens.output),
                reasoning: tokens.thought,
            })
        })
        .unwrap_or_default();
    let cost = summary.and_then(|s| s.cost_usd);
    let final_cell = if data.log.source == "codex" || (cost.is_none() && totals.reasoning.is_some())
    {
        (
            t.tr("Reasoning", "推理"),
            amount(totals.reasoning, unit, t.zh),
        )
    } else {
        (
            t.tr("Cost", "费用"),
            cost.map(|value| format!("≈ {} API", crate::usage_live::format_cost(value)))
                .unwrap_or_else(|| "—".into()),
        )
    };
    [
        (
            t.tr("Requests", "请求"),
            summary_count(data).map(exact).unwrap_or_else(|| "—".into()),
        ),
        (
            t.tr("Input", "输入"),
            amount(totals.input_total(), unit, t.zh),
        ),
        (t.tr("Cached", "缓存命中"), share(totals.hit())),
        (t.tr("Output", "输出"), amount(totals.output, unit, t.zh)),
        final_cell,
    ]
}

fn share(hit: Option<f64>) -> String {
    hit.map(|value| format!("{}%", (value * 100.).round() as u64))
        .unwrap_or_else(|| "—".into())
}

fn amount(value: Option<u64>, unit: TokenUnit, zh: bool) -> String {
    value
        .map(|n| tokens(n, unit, zh))
        .unwrap_or_else(|| "—".into())
}

fn elapsed(rows: &[Row]) -> Option<u64> {
    let first = rows.first()?;
    let start = first.started_at.or(first.sent_at)?;
    let last = rows.last()?;
    let end = last
        .sent_at?
        .checked_add(i64::try_from(last.elapsed.unwrap_or_default()).ok()?)?;
    u64::try_from(end.checked_sub(start)?).ok()
}

fn turn_head(
    app: &Workbench,
    index: usize,
    rows: &[Row],
    open: bool,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let t = app.theme;
    let session = app.active;
    let first = &rows[0];
    let key = first.turn.clone();
    let log = &app.requests.log;
    let ordinal = first
        .turn_index
        .or_else(|| (!app.requests.more).then_some(index + 1));
    let name = match ordinal {
        Some(n) if t.zh => format!("第 {n} 轮"),
        Some(n) => format!("Turn {n}"),
        None => t.tr("Earlier turn", "更早的一轮").to_owned(),
    };
    let prompt = if first.turn_prompt.is_empty() {
        String::new()
    } else if t.zh {
        format!("你：{}", first.turn_prompt)
    } else {
        format!("You: {}", first.turn_prompt)
    };
    let running = index + 1 == log.turns.len() && app.sessions[session].running;
    let mut meta = count_label(rows.len() as u64, t.zh);
    if running {
        meta.push_str(t.tr(" · running", " · 进行中"));
    } else if let Some(ms) = elapsed(rows).filter(|ms| *ms > 0) {
        meta.push_str(" · ");
        meta.push_str(&duration(ms, false, t.zh));
    }
    test_target(row(), &format!("request-group-{index}"))
        .id(SharedString::from(format!("request-group-{session}-{key}")))
        .role(Role::Button)
        .aria_label(format!("{name} {prompt} {meta}"))
        .aria_expanded(open)
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .w_full()
        .min_w_0()
        .gap(px(8.))
        .pt(px(14.))
        .pb(px(6.))
        .px(px(6.))
        .rounded(px(5.))
        .overflow_hidden()
        .hover(|s| s.bg(t.c("bg-hover")))
        .active(|s| s.bg(t.c("bg-selected")))
        .focus_visible(|s| s.shadow(inset(t.c("focus-ring-color"))))
        .child(
            div()
                .flex_none()
                .text_size(px(t.ui - 0.5))
                .font_weight(crate::ui::ui_medium(t))
                .text_color(t.c("text-primary"))
                .child(name),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.c("text-secondary"))
                .child(prompt),
        )
        .child(div().min_w_0().truncate().child(meta))
        .child(crate::ui::chevron(
            ("request-group-chevron", index),
            open,
            13.,
            t.c("text-tertiary"),
            t,
        ))
        .on_click(cx.listener(move |app, _, _, cx| {
            let data = &mut app.requests;
            if app.active != session
                || data.owner != Some(session)
                || data
                    .log
                    .turns
                    .get(index)
                    .is_none_or(|r| data.rows[r.start].turn != key)
            {
                return;
            }
            data.log.open.insert(key.clone(), !open);
            if let Some(list) = &data.log.list {
                list.remeasure_items(index + 1..index + 2);
            }
            cx.notify();
        }))
}

pub(super) fn counts(request: &Row, live: bool, app: &Workbench) -> ([String; 4], Option<f64>) {
    let t = app.theme;
    let unit = app.settings.usage_token_unit;
    let mut shown = request.tokens.clone();
    if live
        && shown.input_total().is_none()
        && let Some(last) = app.sessions[app.active]
            .host_info
            .usage
            .as_ref()
            .and_then(|u| u.last_request.as_ref())
    {
        shown.input = last.input;
        shown.cache_read = last.cache_read;
        shown.cache_write = last.cache_write;
    }
    let hit = shown.hit();
    (
        [
            amount(shown.input_total(), unit, t.zh),
            if live {
                "…".to_string()
            } else {
                amount(shown.output, unit, t.zh)
            },
            share(hit),
            duration(request.elapsed.unwrap_or_default(), live, t.zh),
        ],
        hit,
    )
}

pub(super) fn description(request: &Row, t: Theme) -> String {
    let kind = request
        .actions
        .iter()
        .map(String::as_str)
        .find(|s| !matches!(*s, "reply" | "thinking"))
        .or_else(|| {
            request
                .actions
                .iter()
                .any(|s| s == "reply")
                .then_some("reply")
        })
        .or_else(|| request.actions.first().map(String::as_str));
    let label = request.tool_name.as_deref().unwrap_or_else(|| match kind {
        Some("thinking") => t.tr("Thinking", "思考"),
        Some("reply") => t.tr("Reply", "回复"),
        Some("read") => t.tr("Read", "读取"),
        Some("search") => t.tr("Search", "搜索"),
        Some("edit") => t.tr("Edit", "编辑"),
        Some("run") => t.tr("Run", "运行"),
        Some("web") => t.tr("Web", "网页"),
        Some("agent") => t.tr("Agent", "智能体"),
        Some(_) => t.tr("Tool", "工具"),
        None if request.status == "failed" => t.tr("Failed", "失败"),
        None => "…",
    });
    if request.single_tool && request.tools > 1 {
        format!("{label} ×{}", request.tools)
    } else {
        label.to_owned()
    }
}

pub(super) fn actions(line: Div, request: &Row, prompt: String, t: Theme) -> Div {
    let glyphs = row()
        .gap(px(3.))
        .flex_none()
        .children(request.actions.iter().map(|kind| {
            let name = match kind.as_str() {
                "thinking" => "AiBrain01Icon",
                "read" => "File01Icon",
                "search" => "Search01Icon",
                "edit" => "FileEditIcon",
                "run" => "ComputerTerminal01Icon",
                "web" => "Globe02Icon",
                "agent" => "Robot01Icon",
                "reply" => "Message01Icon",
                _ => "Wrench01Icon",
            };
            icon(name, 13., t.c("text-tertiary"))
        }));
    line.when(!request.actions.is_empty(), |d| d.child(glyphs))
        .child(div().min_w_0().truncate().child(prompt))
        .when(!request.single_tool && request.tools > 1, |d| {
            d.child(
                div()
                    .flex_none()
                    .px(px(5.))
                    .rounded(px(5.))
                    .bg(t.c("bg-subtle"))
                    .text_color(t.c("text-tertiary"))
                    .text_size(px(t.ui - 2.))
                    .line_height(px(15.))
                    .child(format!("+{}", request.tools - 1)),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::requests::RequestPage;

    #[test]
    fn model_totals_use_the_session_overview_even_while_only_the_latest_page_is_loaded() {
        let mut data = Requests::default();
        let token = data.begin(0, Default::default());
        let page: RequestPage = serde_json::from_str(
            r#"{
            "rows":[
                {"id":"r1","turn":"last","prompt":"model","records":1,"tools":4,
                 "actions":["thinking","tool","run","reply"],"toolName":"manage_task",
                 "sent":[],"received":[],"status":"done","startedAt":1000,"sentAt":1500,
                 "elapsed":12000,"tokens":{"input":100,"output":80}},
                {"id":"r2","turn":"last","prompt":"model","records":1,"tools":0,
                 "actions":["thinking","reply"],"sent":[],"received":[],"status":"done",
                 "sentAt":26000,"elapsed":15000,"tokens":{}}
            ],
            "source":"antigravity","more":true,
            "summary":{"requests":109,"tokens":{"input":739000,"cacheRead":27000000,
            "cacheWrite":210000,"output":108000,"reasoning":55000}}
        }"#,
        )
        .unwrap();
        data.receive(0, token, Some(page));
        let t = Theme {
            zh: true,
            dark: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        assert_eq!(
            heading(&data, false, t).as_deref(),
            Some("109 次请求 · 读自 Antigravity 的会话记录")
        );
        assert_eq!(
            heading(&data, true, t).as_deref(),
            Some("109 次请求 · 实时")
        );
        assert_eq!(
            cells(&data, None, TokenUnit::Compact, t).map(|(_, value)| value),
            ["109", "2794.9万", "97%", "10.8万", "5.5万"]
        );
        assert_eq!(description(&data.rows[0], t), "manage_task");
        assert_eq!(description(&data.rows[1], t), "回复");
        assert_eq!(elapsed(&data.rows), Some(40_000));
        assert_eq!(data.rows[0].tokens.hit(), None);
        data.log.summary.as_mut().unwrap().cost_usd = Some(2.57);
        let en = Theme { zh: false, ..t };
        assert_eq!(
            cells(&data, None, TokenUnit::Compact, en)[4],
            ("Cost", "≈ $2.57 API".to_string())
        );
        data.log.source = "codex".into();
        assert_eq!(
            cells(&data, None, TokenUnit::Compact, en)[4],
            ("Reasoning", "55K".to_string())
        );
    }
}
