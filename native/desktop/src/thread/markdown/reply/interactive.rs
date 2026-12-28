use super::*;
use fields::Control;
use gpui_component::{
    input::{InputEvent, Textarea},
    slider::{Slider, SliderEvent, SliderValue},
};

fn items(s: &str) -> impl Iterator<Item = &str> {
    s.split([',', '，', '、'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
}
fn many(s: &str) -> bool {
    matches!(
        s.to_lowercase().as_str(),
        "many" | "multi" | "multiple" | "yes" | "true" | "多选"
    )
}

// Rehydrate only answers attributable to this card. Reading an old turn must
// never enqueue a message, even when the previous reply used a submit label.
pub(super) fn restore(card: &ReplyCard, said: &str, state: &mut State) {
    let said = said.trim();
    if said.is_empty() {
        return;
    }
    let matches = match card.kind.as_str() {
        "choice" | "todo" => {
            let value = if card.kind == "todo" {
                said.strip_prefix("Completed: ")
                    .or_else(|| said.strip_prefix("已完成："))
                    .unwrap_or("")
            } else {
                said
            };
            let picked: HashSet<_> = card
                .rows
                .iter()
                .enumerate()
                .filter_map(|(i, _)| {
                    let name = card.cell(i, 0);
                    (!name.is_empty() && (name == value || items(value).any(|s| s == name)))
                        .then_some(i)
                })
                .collect();
            if picked.is_empty() {
                return;
            }
            state.picks.insert(0, picked);
            true
        }
        "ask" => {
            let mut lines = said.lines();
            let mut picks = HashMap::new();
            let mut other = HashMap::new();
            for i in 0..card.rows.len() {
                let name = card.cell(i, 0);
                let Some(answer) = lines
                    .next()
                    .and_then(|line| line.strip_prefix(name))
                    .and_then(|tail| tail.strip_prefix(' '))
                    .filter(|_| !name.is_empty())
                else {
                    return;
                };
                let mut selected = HashSet::new();
                let mut rest = answer;
                for (j, option) in items(card.cell(i, 1)).enumerate() {
                    if rest == option {
                        selected.insert(j);
                        rest = "";
                        break;
                    }
                    if multi_question(card, i)
                        && let Some(tail) = rest.strip_prefix(option).and_then(|tail| {
                            tail.strip_prefix(", ").or_else(|| tail.strip_prefix('、'))
                        })
                    {
                        selected.insert(j);
                        rest = tail;
                    }
                }
                picks.insert(i, selected);
                if !matches!(rest, "" | "You decide" | "由你决定") {
                    other.insert(i, rest.to_owned());
                }
            }
            if card.rows.is_empty() || lines.next().is_some() {
                return;
            }
            state.picks = picks;
            state.values = other;
            true
        }
        "form" => {
            let mut lines = said.lines();
            if !matches!(lines.next(), Some("Use these values" | "使用以下参数")) {
                return;
            }
            let mut values = HashMap::new();
            for (i, field) in fields::read(card).into_iter().enumerate() {
                let prefix = format!("- {}:", field.name);
                let Some(value) = lines.next().and_then(|line| line.strip_prefix(&prefix)) else {
                    return;
                };
                let Some(value) = value.trim().strip_suffix(&field.unit) else {
                    return;
                };
                let value = value.trim_end();
                let value = match field.control {
                    Control::Toggle => {
                        let Some(on) = fields::switch(value) else {
                            return;
                        };
                        on.to_string()
                    }
                    Control::Range { min, max, .. }
                        if !value.parse::<f32>().is_ok_and(|n| (min..=max).contains(&n)) =>
                    {
                        return;
                    }
                    Control::Options(opts) if !opts.iter().any(|s| s == value) => return,
                    _ => value.to_owned(),
                };
                values.insert(i, value);
            }
            if values.is_empty() || lines.next().is_some() {
                return;
            }
            state.values = values;
            true
        }
        "draft" => {
            let Some((head, body)) = said.split_once("\n\n") else {
                return;
            };
            if body.is_empty()
                || ![false, true]
                    .into_iter()
                    .any(|zh| draft_header(card, zh).join("\n") == head)
            {
                return;
            }
            state.values.insert(0, body.to_owned());
            true
        }
        _ => false,
    };
    if matches {
        state.sent = Some(said.to_owned());
    }
}

fn editor(
    v: &mut View<'_>,
    index: usize,
    label: &str,
    initial: &str,
    long: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> (Div, String) {
    let target = v.target;
    let input = v.state.editors.entry(index).or_insert_with(|| {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(if long { 3 } else { 1 }, if long { 10 } else { 3 })
                .indent_with_tab(false)
                .submit_on_enter(false)
                .default_value(initial.to_owned())
        });
        cx.subscribe_in(&input, window, move |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                if let Some(session) = this.sessions.get(target.session) {
                    session.reply_cards.changed();
                }
                if target.session == this.active {
                    this.remeasure_thread_item(target.message);
                }
                this.redraw_chat(cx);
            }
        })
        .detach();
        input
    });
    let text = input.read(cx).text().to_string();
    let node = div()
        .w_full()
        .min_w_0()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_key_down(|ev, _, cx| {
            if !ev.keystroke.is_ime_in_progress() {
                cx.stop_propagation();
            }
        })
        .child(
            Textarea::new(input)
                .aria_label(label.to_owned())
                .w_full()
                .text_size(px(v.t.ui))
                .line_height(px(v.t.ui + 7.)),
        );
    (node, text)
}

fn choice(card: &ReplyCard, v: &mut View<'_>, cx: &mut Context<Workbench>) -> (Div, String) {
    let todo = card.kind == "todo";
    let multi = todo || many(card.option("pick"));
    let checked = card
        .set
        .get("checked")
        .map(String::as_str)
        .unwrap_or_else(|| if multi { "" } else { card.option("best") });
    v.state.picks.entry(0).or_insert_with(|| {
        let mut selected = HashSet::new();
        for (i, row) in card.rows.iter().enumerate() {
            if items(checked).any(|s| s == card.cell(i, 0))
                || (!checked.is_empty() && checked == card.cell(i, 0))
                || todo
                    && row.iter().skip(1).any(|s| {
                        matches!(
                            s.to_lowercase().as_str(),
                            "done" | "completed" | "已完成" | "完成" | "✓"
                        )
                    })
            {
                selected.insert(i);
                if !multi {
                    break;
                }
            }
        }
        selected
    });
    let mut body = col().gap(px(7.));
    let mut selected = Vec::new();
    for (i, cells) in card.rows.iter().enumerate() {
        let name = card.cell(i, 0);
        let on = v.state.picks[&0].contains(&i);
        if on {
            selected.push(name);
        }
        let mut line = row()
            .w_full()
            .min_w_0()
            .gap(px(8.))
            .flex_wrap()
            .child(v.button(
                format!(
                    "{} {name}",
                    if on {
                        "✓"
                    } else if multi {
                        "□"
                    } else {
                        "○"
                    }
                ),
                Action::Pick {
                    row: 0,
                    index: i,
                    many: multi,
                },
                on,
                true,
                cx,
            ));
        if card.option("best") == name && !name.is_empty() {
            line = line.child(
                div()
                    .text_color(v.t.c("success"))
                    .child(v.t.tr("Recommended", "推荐")),
            );
        }
        let how = card.cell(i, 1);
        if todo && let Some(command) = how.strip_prefix("$ ") {
            line = line.child(v.button(
                format!("{} · {command}", v.t.tr("Copy", "复制")),
                Action::Copy(command.into()),
                false,
                true,
                cx,
            ));
        } else if todo && how.starts_with("https://") {
            line = line.child(v.button(how, Action::Link(how.into()), false, true, cx));
        } else if cells.len() > 1 {
            line = line.child(
                div()
                    .text_color(v.t.c("text-secondary"))
                    .child(cells[1..].join(" · ")),
            );
        }
        body = body.child(line);
    }
    let mut answer = selected.join(v.t.tr(", ", "、"));
    if todo && !answer.is_empty() {
        answer = format!("{}{}", v.t.tr("Completed: ", "已完成："), answer);
    }
    (body, answer)
}

fn multi_question(card: &ReplyCard, i: usize) -> bool {
    many(card.option("pick"))
        || [card.cell(i, 0), card.cell(i, 3)]
            .iter()
            .any(|s| s.contains("多选") || s.to_lowercase().contains("multiple"))
}

fn ask(
    card: &ReplyCard,
    v: &mut View<'_>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> (Div, String) {
    let mut body = col().gap(px(10.));
    let mut answers = Vec::new();
    for (i, _) in card.rows.iter().enumerate() {
        let question = card.cell(i, 0);
        let detail = card.cell(i, 3);
        let multi = multi_question(card, i);
        let options: Vec<_> = items(card.cell(i, 1)).collect();
        v.state.picks.entry(i).or_insert_with(|| {
            options
                .iter()
                .enumerate()
                .filter_map(|(j, option)| {
                    (items(card.cell(i, 2)).any(|s| s == *option)
                        || option.ends_with("（推荐）")
                        || option.ends_with("(recommended)"))
                    .then_some(j)
                })
                .take(if multi { usize::MAX } else { 1 })
                .collect()
        });
        let mut group = col().gap(px(6.)).child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(question.to_owned()),
        );
        if !detail.is_empty() {
            group = group.child(
                div()
                    .text_color(v.t.c("text-secondary"))
                    .child(detail.to_owned()),
            );
        }
        let previous = v.state.values.get(&i).cloned().unwrap_or_default();
        let (input, text) = editor(
            v,
            i,
            v.t.tr("Other answer", "其他回答"),
            &previous,
            false,
            window,
            cx,
        );
        let mut choices = row().flex_wrap().gap(px(6.));
        let mut answer = Vec::new();
        for (j, opt) in options.iter().enumerate() {
            let on = v.state.picks[&i].contains(&j) && (multi || text.trim().is_empty());
            if on {
                answer.push(*opt);
            }
            choices = choices.child(v.button(
                *opt,
                Action::Pick {
                    row: i,
                    index: j,
                    many: multi,
                },
                on,
                true,
                cx,
            ));
        }
        if !text.trim().is_empty() {
            answer.push(text.trim());
        }
        if answer.is_empty() {
            answer.push(v.t.tr("You decide", "由你决定"));
        }
        answers.push(format!("{question} {}", answer.join(v.t.tr(", ", "、"))));
        body = body.child(
            group
                .child(choices)
                .child(
                    div()
                        .text_color(v.t.c("text-secondary"))
                        .child(v.t.tr("Other answer (optional)", "其他回答（选填）")),
                )
                .child(input),
        );
    }
    (body, answers.join("\n"))
}

fn form(
    card: &ReplyCard,
    v: &mut View<'_>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> (Div, String) {
    let mut vars = HashMap::new();
    let mut lines = vec![v.t.tr("Use these values", "使用以下参数").to_string()];
    let mut body = col().gap(px(9.));
    let mut valid = true;
    for (i, f) in fields::read(card).into_iter().enumerate() {
        let mut val = v.state.values.get(&i).cloned().unwrap_or(f.value);
        let mut control = row().gap(px(7.)).w_full().min_w_0().flex_wrap();
        let mut label = f.name.clone();
        if !f.unit.is_empty() {
            label.push_str(&format!(" ({})", f.unit));
        }
        let mut group = col()
            .gap(px(4.))
            .child(div().font_weight(FontWeight::MEDIUM).child(label));
        let toggle = matches!(f.control, Control::Toggle);
        match f.control {
            Control::Text | Control::Number(_) => {
                let (input, text) = editor(v, i, &f.name, &val, false, window, cx);
                val = text;
                control = control.child(div().flex_1().min_w_0().child(input));
                if let Control::Number(step) = f.control {
                    if let Some(n) = val.trim().parse::<f64>().ok().filter(|n| n.is_finite()) {
                        for (name, x) in [("−", n - step), ("+", n + step)] {
                            control = control.child(v.button(
                                name,
                                Action::Set(i, x.to_string()),
                                false,
                                x.is_finite(),
                                cx,
                            ));
                        }
                    } else {
                        valid = false;
                        control = control.child(
                            div()
                                .text_color(v.t.c("danger"))
                                .child(v.t.tr("Enter a number", "请输入数字")),
                        );
                    }
                }
            }
            Control::Options(options) => {
                for opt in options {
                    control = control.child(v.button(
                        &opt,
                        Action::Set(i, opt.clone()),
                        opt == val,
                        true,
                        cx,
                    ));
                }
            }
            Control::Toggle => {
                let on = val == "true";
                control = control.child(v.button(
                    if on {
                        v.t.tr("On", "开启")
                    } else {
                        v.t.tr("Off", "关闭")
                    },
                    Action::Set(i, (!on).to_string()),
                    on,
                    true,
                    cx,
                ));
            }
            Control::Range { min, max, step } => {
                let slider = v.state.sliders.entry(i).or_insert_with(|| {
                    let input = cx.new(|_| {
                        SliderState::new()
                            .min(min)
                            .max(max)
                            .step(step)
                            .default_value(val.parse::<f32>().unwrap_or(min))
                    });
                    cx.subscribe(&input, |this, _, _: &SliderEvent, cx| this.redraw_chat(cx))
                        .detach();
                    input
                });
                if let SliderValue::Single(n) = slider.read(cx).value() {
                    val = n.to_string();
                }
                control = control
                    .child(
                        div().flex_1().min_w(px(80.)).child(
                            Slider::new(slider)
                                .horizontal()
                                .accessibility_label(f.name.clone()),
                        ),
                    )
                    .child(val.clone());
            }
        }
        vars.insert(f.key, val.clone());
        if toggle && val == "true" {
            val = v.t.tr("On", "开启").into();
        } else if toggle && val == "false" {
            val = v.t.tr("Off", "关闭").into();
        }
        lines.push(
            format!("- {}: {} {}", f.name, val, f.unit)
                .trim_end()
                .to_owned(),
        );
        group = group.child(control);
        body = body.child(group);
    }
    for out in &card.outs {
        let value = out
            .split_once('=')
            .and_then(|(_, formula)| fields::eval(formula, &vars));
        let name = out
            .split_once('=')
            .map_or(out.as_str(), |(label, _)| label)
            .trim();
        let mut result = row()
            .flex_wrap()
            .justify_between()
            .border_t_1()
            .border_color(v.t.c("border-default"))
            .pt(px(8.))
            .child(name.to_owned());
        if let Some(value) = value {
            result = result.child(div().font_weight(FontWeight::SEMIBOLD).child(value));
        } else {
            result = result.child(
                div()
                    .text_color(v.t.c("danger"))
                    .child(v.t.tr("Invalid calculation", "计算无效")),
            );
        }
        body = body.child(result);
    }
    (
        body,
        if valid {
            lines.join("\n")
        } else {
            String::new()
        },
    )
}

fn draft_header(card: &ReplyCard, zh: bool) -> Vec<String> {
    let mut lines = vec![
        if zh {
            "采用这份草稿"
        } else {
            "Use this draft"
        }
        .to_owned(),
    ];
    for (key, en, cn) in [
        ("to", "To", "收件人"),
        ("cc", "Cc", "抄送"),
        ("subject", "Subject", "主题"),
    ] {
        let val = card.option(key);
        if !val.is_empty() {
            let label = if zh { cn } else { en };
            lines.push(format!("{label}: {val}"));
        }
    }
    lines
}

fn draft(
    card: &ReplyCard,
    v: &mut View<'_>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> (Div, String) {
    let mut body = col().gap(px(6.));
    let mut answer = draft_header(card, v.t.zh);
    for line in answer.iter().skip(1) {
        body = body.child(
            div()
                .text_color(v.t.c("text-secondary"))
                .child(line.clone()),
        );
    }
    let previous = v.state.values.get(&0).unwrap_or(&card.raw).clone();
    let (editor, text) = editor(v, 0, v.t.tr("Draft", "草稿"), &previous, true, window, cx);
    body = body.child(editor);
    let mut actions = row().gap(px(6.)).flex_wrap();
    for tone in items(card.option("tone")) {
        actions = actions.child(v.button(
            tone,
            Action::Submit(format!("{tone}\n\n{text}")),
            false,
            !text.trim().is_empty(),
            cx,
        ));
    }
    if text.trim().is_empty() {
        return (body, String::new());
    }
    answer.push(String::new());
    answer.push(text);
    (body.child(actions), answer.join("\n"))
}

pub(super) fn render(
    card: &ReplyCard,
    v: &mut View<'_>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let (body, answer) = match card.kind.as_str() {
        "choice" | "todo" => choice(card, v, cx),
        "ask" => ask(card, v, window, cx),
        "draft" => draft(card, v, window, cx),
        _ => form(card, v, window, cx),
    };
    let mut buttons = row().flex_wrap().gap(px(7.)).justify_end();
    if matches!(card.kind.as_str(), "form" | "draft" | "ask") {
        buttons = buttons.child(v.button(v.t.tr("Reset", "重置"), Action::Reset, false, true, cx));
    }
    let submit = if card.option("submit").is_empty() {
        v.t.tr("Reply", "发送回答")
    } else {
        card.option("submit")
    };
    let enabled = !answer.trim().is_empty();
    body.child(buttons.child(v.button(submit, Action::Submit(answer), false, enabled, cx)))
}
