use super::*;

pub(super) fn sessions(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();
    let menu = this.settings.open_menu;
    let cap = this.settings.tool_loop_abort_cap;
    let label = |value: Option<u8>| match value {
        None => t.setting("general.toolLoopAbortCap.off").to_owned(),
        Some(n) => t
            .setting("general.toolLoopAbortCap.option")
            .replace("{{count}}", &n.to_string()),
    };
    col()
        .child(setting_row(
            t,
            "agents-tool-loop-abort-cap",
            flashed,
            false,
            t.setting("general.toolLoopAbortCap.name"),
            Some(t.setting("general.toolLoopAbortCap.description")),
            select_trigger(t, "menu-tool-loop-cap", menu, None, &label(cap), cx),
        ))
        .when(menu == Some("menu-tool-loop-cap"), |el| {
            let options = [None, Some(6), Some(8), Some(12), Some(20)].map(|n| (n, label(n)));
            let refs = options
                .each_ref()
                .map(|(n, title)| (*n, title.as_str(), None));
            el.child(inline_select_menu(
                t,
                "option-tool-loop-cap",
                cap,
                &refs,
                cx,
                |this, n, _, _| {
                    this.settings.tool_loop_abort_cap = n;
                },
            ))
        })
}

pub(super) fn idle(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    if !this.settings.idle_compact {
        return div();
    }
    let t = this.theme;
    let policy = this.settings.idle_compact_policy;
    let menu = this.settings.open_menu;
    let mut body = col().gap(px(10.));
    for (id, key, values, current, percent) in [
        (
            "menu-idle-min-percent",
            "minPercent",
            &[30u8, 40, 50, 60, 70, 80, 90][..],
            policy.compact_min_percent,
            true,
        ),
        (
            "menu-idle-lead-minutes",
            "leadMinutes",
            &[2, 5, 10, 15][..],
            policy.compact_lead_minutes,
            false,
        ),
    ] {
        let Some(current) = current else { continue };
        let label = |n: u8| {
            if percent {
                format!("{n}%")
            } else {
                t.setting("agents.idle.compact.leadMinutes.option")
                    .replace("{{minutes}}", &n.to_string())
            }
        };
        body = body.child(
            row()
                .gap(px(14.))
                .justify_between()
                .child(row_label(
                    t,
                    t.setting(&format!("agents.idle.compact.{key}.name")),
                    Some(t.setting(&format!("agents.idle.compact.{key}.description"))),
                ))
                .child(select_trigger(t, id, menu, None, &label(current), cx)),
        );
        if menu == Some(id) {
            let options: Vec<_> = values.iter().copied().map(|n| (n, label(n))).collect();
            let refs: Vec<_> = options
                .iter()
                .map(|(v, text)| (*v, text.as_str(), None))
                .collect();
            body = body.child(inline_select_menu(
                t,
                "idle-compact-option",
                current,
                &refs,
                cx,
                move |this, n, _, _| {
                    if percent {
                        this.settings.idle_compact_policy.compact_min_percent = Some(n);
                    } else {
                        this.settings.idle_compact_policy.compact_lead_minutes = Some(n);
                    }
                },
            ));
        }
    }
    if let Some(enabled) = policy.compact_short_cache {
        body = body.child(
            row()
                .gap(px(14.))
                .justify_between()
                .child(row_label(
                    t,
                    t.setting("agents.idle.compact.shortCache.name"),
                    Some(t.setting("agents.idle.compact.shortCache.description")),
                ))
                .child(switch_btn(
                    t,
                    "sw-idle-compact-short",
                    enabled,
                    false,
                    cx,
                    move |this, _, cx| {
                        this.settings.idle_compact_policy.compact_short_cache = Some(!enabled);
                        cx.notify();
                    },
                )),
        );
    }
    body
}
