use super::*;
use crate::thread::images::Picture;
use gpui::StyledText;

fn path(text: &str) -> &str {
    let s = text.trim().trim_matches('`');
    s.rsplit_once("](")
        .and_then(|(_, target)| target.strip_suffix(')'))
        .unwrap_or(s)
}

pub(super) fn image_paths(card: &ReplyCard) -> impl Iterator<Item = &str> {
    card.rows
        .iter()
        .filter_map(|r| r.first().map(|s| path(s)))
        .chain(card.images().map(path))
        .filter(|s| !s.is_empty())
}

fn numeric(text: &str) -> Option<f64> {
    text.trim()
        .trim_start_matches(['$', '¥', '€'])
        .trim_end_matches('%')
        .replace(',', "")
        .replace('−', "-")
        .parse::<f64>()
        .ok()
        .filter(|x| x.is_finite())
}

fn sorted(card: &ReplyCard, sort: Option<(usize, bool)>) -> Vec<usize> {
    let mut order: Vec<_> = (0..card.rows.len()).collect();
    if let Some((column, descending)) = sort {
        let numbers: Option<Vec<_>> = order
            .iter()
            .map(|i| numeric(card.cell(*i, column)))
            .collect();
        order.sort_by(|&i, &j| {
            let comparison = if let Some(n) = &numbers {
                n[i].total_cmp(&n[j])
            } else {
                card.cell(i, column).cmp(card.cell(j, column))
            };
            if descending {
                comparison.reverse()
            } else {
                comparison
            }
        });
    }
    order
}

pub(super) fn table(card: &ReplyCard, v: &View<'_>, cx: &mut Context<Workbench>) -> Div {
    let t = v.t;
    let cols = card
        .rows
        .iter()
        .map(Vec::len)
        .max()
        .unwrap_or_default()
        .max(card.head.len())
        .max(1);
    let order = sorted(card, (!v.plain).then_some(v.state.sort).flatten());
    let size = if v.state.expanded {
        48
    } else {
        card.option("fold")
            .parse::<usize>()
            .ok()
            .filter(|i| *i > 0)
            .unwrap_or(12)
            .min(24)
    };
    let last = order.len().saturating_sub(1) / size;
    let page = v.state.page.min(last);
    let bar_cols = card
        .option("bar")
        .split([',', '，'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    let mut head = row().w_full().gap(px(8.));
    let mut bars = HashMap::new();
    let mut states = HashSet::new();
    let cell = || div().flex_1().min_w_0();
    for i in 0..cols {
        let name = card.head.get(i).map_or("", String::as_str);
        if !v.plain
            && (matches!(
                name.to_lowercase().as_str(),
                "state" | "status" | "result" | "状态" | "结果"
            ) || !name.is_empty() && card.option("status") == name)
        {
            states.insert(i);
        }
        if !v.plain && bar_cols.contains(&name) {
            let peak = order
                .iter()
                .filter_map(|&index| numeric(card.cell(index, i)))
                .map(f64::abs)
                .fold(0., f64::max);
            if peak > 0. {
                bars.insert(i, peak);
            }
        }
        let arrow = match v.state.sort {
            Some((col, desc)) if col == i => {
                if desc {
                    " ↓"
                } else {
                    " ↑"
                }
            }
            _ => "",
        };
        if v.plain || !card.done {
            head = head.child(
                cell()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name.to_owned()),
            );
            continue;
        }
        head = head.child(cell().when(!name.is_empty(), |d| {
            d.child(v.button(
                format!("{name}{arrow}"),
                Action::Sort(i),
                !arrow.is_empty(),
                card.done,
                cx,
            ))
        }));
    }
    let mut grid = col()
        .w_full()
        .min_w(px(cols as f32 * 84.))
        .when(card.head.iter().any(|s| !s.is_empty()), |d| {
            d.child(head.pb(px(6.)))
        });
    for &index in order.iter().skip(page * size).take(size) {
        let mut line = row()
            .w_full()
            .gap(px(8.))
            .py(px(7.))
            .items_start()
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .hover(|s| s.bg(t.c("bg-hover")));
        for col in 0..cols {
            let text = card.cell(index, col);
            let mut body = if states.contains(&col)
                && let Some(badge) = info::state_badge(text, t)
            {
                cell().child(badge)
            } else {
                cell().child(info::inline(text, t))
            };
            if let Some(peak) = bars.get(&col)
                && let Some(val) = numeric(text)
            {
                body = body.child(
                    div()
                        .mt(px(3.))
                        .h(px(3.))
                        .rounded(px(2.))
                        .bg(t.c("focus"))
                        .w(gpui::relative((val.abs() / peak) as f32)),
                );
            }
            line = line.child(body);
        }
        grid = grid.child(line);
    }
    let mut body = col().w_full().min_w_0().child(
        div()
            .id(("reply-grid", v.target.id))
            .w_full()
            .overflow_x_scroll()
            .child(grid),
    );
    if last > 0 {
        body = body.child(
            row()
                .justify_end()
                .gap(px(7.))
                .pt(px(6.))
                .child(v.button(
                    t.tr("Previous", "上一页"),
                    Action::Page(page.saturating_sub(1)),
                    false,
                    page > 0,
                    cx,
                ))
                .child(format!("{} / {}", page + 1, last + 1))
                .child(v.button(
                    t.tr("Next", "下一页"),
                    Action::Page(page + 1),
                    false,
                    page < last,
                    cx,
                )),
        );
    }
    body
}

pub(super) fn code(
    card: &ReplyCard,
    v: &View<'_>,
    ctx: &MarkdownRenderCtx<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = v.t;
    let lang = card
        .set
        .get("lang")
        .or_else(|| card.set.get("language"))
        .map_or("", String::as_str);
    let tokens =
        super::super::highlight_code_tokens(&super::super::normalize_lang(lang), &card.raw);
    let text = StyledText::new(card.raw.clone())
        .with_highlights(tokens.into_iter().map(|(range, s)| (range, s.style(t))));
    let mut body = col().w_full().min_w_0().gap(px(6.));
    let file = card.option("file");
    if !file.is_empty() && !card.title().is_empty() {
        body = body.child(v.button(file, Action::Link(file.to_owned()), false, card.done, cx));
    }
    let size = super::super::thread_code_size(t, ctx.settings);
    body = body.child(
        div()
            .w_full()
            .min_w_0()
            .p(px(10.))
            .bg(t.c("bg-code-block"))
            .rounded(px(8.))
            .text_size(px(size))
            .line_height(px(size * 1.6))
            .font(ctx.settings.code_font())
            .child(text),
    );
    for (i, notes) in card.rows.iter().enumerate() {
        body = body.child(
            row()
                .items_start()
                .gap(px(8.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("focus"))
                        .child(card.cell(i, 0).to_owned()),
                )
                .child(
                    div()
                        .flex_1()
                        .child(notes.get(1..).unwrap_or_default().join(" · ")),
                ),
        );
    }
    body
}

pub(super) fn references(
    card: &ReplyCard,
    v: &View<'_>,
    ctx: &MarkdownRenderCtx<'_>,
    node: SelectableId,
    pictures: &[Picture],
    cx: &mut Context<Workbench>,
) -> Div {
    let t = v.t;
    let mut body = col().w_full().min_w_0().gap(px(6.));
    let gallery = card.kind == "gallery";
    if gallery
        && let Some(images) = ctx.images
        && !pictures.is_empty()
    {
        body =
            body.child(images.gallery(ctx.session_ix, node.msg_ix, node.seg_ix, pictures, t, cx));
    }
    let files = card.kind == "files";
    let mut total = (0u64, 0u64);
    for (i, cells) in card.rows.iter().enumerate() {
        let first = card.cell(i, 0);
        let second = card.cell(i, 1);
        let (label, target, detail) =
            if card.kind == "links" && !first.contains("://") && !second.is_empty() {
                (first, path(second), 2)
            } else {
                (first.trim_matches('`'), path(first), 1)
            };
        let label = if label.is_empty() { target } else { label };
        let mut line = row().w_full().flex_wrap().gap(px(7.)).child(v.button(
            label,
            Action::Link(target.to_owned()),
            false,
            card.done && !target.is_empty(),
            cx,
        ));
        let mut start = detail;
        if card.kind == "links" {
            if let Ok(url) = url::Url::parse(target)
                && let Some(host) = url.host_str()
                && !label.contains(host)
            {
                line = line.child(
                    div()
                        .text_color(t.c("text-secondary"))
                        .child(host.to_owned()),
                );
            }
            if let Some(state) = cells.get(detail)
                && let Some(badge) = info::state_badge(state, t)
            {
                line = line.child(badge);
                start += 1;
            }
        }
        if files {
            let mut counts = false;
            for (pos, part) in second.split(['+', '−', '-', '–']).enumerate().skip(1) {
                if let Ok(n) = part.trim().parse::<u64>() {
                    let added = pos == 1 && second.trim().starts_with('+');
                    let (role, text) = if added {
                        total.0 = total.0.saturating_add(n);
                        ("thread-add", format!("+{n}"))
                    } else {
                        total.1 = total.1.saturating_add(n);
                        ("thread-del", format!("−{n}"))
                    };
                    counts = true;
                    line = line.child(div().text_color(t.c(role)).child(text));
                }
            }
            if counts {
                start = 2;
            }
        }
        if let Some(rest) = cells.get(start..)
            && !rest.is_empty()
        {
            line = line.child(
                div()
                    .min_w_0()
                    .text_color(t.c("text-secondary"))
                    .child(info::inline(&rest.join(" · "), t)),
            );
        }
        body = body.child(line);
    }
    if files && total != (0, 0) {
        body = body.child(
            row()
                .gap(px(8.))
                .justify_end()
                .child(
                    div()
                        .text_color(t.c("thread-add"))
                        .child(format!("+{}", total.0)),
                )
                .child(
                    div()
                        .text_color(t.c("thread-del"))
                        .child(format!("−{}", total.1)),
                ),
        );
    }
    if gallery && pictures.is_empty() && card.done {
        body = body.child(
            div()
                .text_color(t.c("text-secondary"))
                .child(t.tr("No local image to preview.", "没有可预览的本地图片。")),
        );
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reply_card_table_uses_numeric_order_and_stable_ties() {
        let c = reply_cards::parse("table", "|n|\n|10|\n|2|\n|2|", true);
        assert_eq!(sorted(&c, Some((0, false))), vec![1, 2, 0]);
        assert_eq!(sorted(&c, Some((0, true))), vec![0, 1, 2]);
    }
}
