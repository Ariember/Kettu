use super::{ArchivedTask, Group, Item, Request, TaskArchiveRequest, filter};
use crate::{
    Workbench,
    admin_live::{
        storage::render_checkbox,
        view::{banner, card, danger_btn, ghost_btn, group_head, secondary_btn, state_card},
    },
    settings::controls::segmented_small,
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, FontWeight, MouseButton, Role, SharedString, div, prelude::*, px};
use gpui_component::input::Input;
use serde_json::json;
use time::{Date, OffsetDateTime, UtcOffset};

fn local_time(timestamp: i64) -> Option<OffsetDateTime> {
    let utc = OffsetDateTime::from_unix_timestamp_nanos(i128::from(timestamp) * 1_000_000).ok()?;
    Some(utc.to_offset(UtcOffset::local_offset_at(utc).unwrap_or(UtcOffset::UTC)))
}

fn date_group(t: Theme, date: Date, today: Date) -> String {
    let days = (today - date).whole_days();
    if days <= 0 {
        return t.setting("archived.date.today").to_owned();
    }
    if days == 1 {
        return t.setting("archived.date.yesterday").to_owned();
    }
    if days <= i64::from(today.weekday().number_days_from_monday()) {
        return t.setting("archived.date.earlierThisWeek").to_owned();
    }
    let same_year = date.year() == today.year();
    if same_year && date.month() == today.month() {
        return t.setting("archived.date.earlierThisMonth").to_owned();
    }
    let month = if t.zh {
        format!("{}月", u8::from(date.month()))
    } else {
        date.month().to_string()
    };
    if same_year {
        month
    } else if t.zh {
        format!("{}年{month}", date.year())
    } else {
        format!("{month} {}", date.year())
    }
}

fn when(t: Theme, at: i64, today: Date, group: Group) -> String {
    let Some(date) = local_time(at) else {
        return "—".into();
    };
    if group == Group::Date && (today - date.date()).whole_days() <= 1 {
        return format!("{:02}:{:02}", date.hour(), date.minute());
    }
    if group == Group::Project {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let elapsed = now.saturating_sub(at / 1000);
        if elapsed < 60 {
            return t.tr("just now", "刚刚").to_owned();
        }
        if elapsed < 3600 {
            let n = elapsed / 60;
            return if t.zh {
                format!("{n} 分钟前")
            } else {
                format!("{n} min ago")
            };
        }
        if elapsed < 86400 {
            let n = elapsed / 3600;
            return if t.zh {
                format!("{n} 小时前")
            } else {
                format!("{n} h ago")
            };
        }
        if elapsed < 172800 {
            return t.tr("yesterday", "昨天").to_owned();
        }
        if elapsed < 604800 {
            let n = elapsed / 86400;
            return if t.zh {
                format!("{n} 天前")
            } else {
                format!("{n} days ago")
            };
        }
    }
    if t.zh {
        format!("{}月{}日", u8::from(date.month()), date.day())
    } else {
        format!("{:.3} {}", date.month().to_string(), date.day())
    }
}

pub(super) fn project_name(t: Theme, label: &str) -> &str {
    if label.is_empty() {
        t.tr("No project", "无项目")
    } else {
        label
    }
}

fn title(t: Theme, item: &Item) -> String {
    if item.title.trim().is_empty() {
        t.tr("Untitled session", "未命名会话").to_owned()
    } else {
        item.title.clone()
    }
}

pub(super) fn restored_notice(t: Theme, item: &Item) -> String {
    if item.parent.is_empty() {
        t.setting("archived.restored")
            .replace("{{project}}", project_name(t, &item.project_name))
    } else {
        t.setting("archived.restoredUnder")
            .replace("{{title}}", &item.parent)
    }
}

fn query_field(t: Theme, search: &super::Search, busy: bool, cx: &mut Context<Workbench>) -> Div {
    div().child(
        row()
            .h(px(32.))
            .gap(px(8.))
            .px(px(10.))
            .rounded(px(8.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(icon("Search01Icon", 15., t.c("shell-muted")))
            .child(
                Input::new(&search.input)
                    .disabled(busy)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .px_0()
                    .py_0()
                    .w_full(),
            )
            .when(!search.input.read(cx).value().is_empty(), |el| {
                el.child(
                    row()
                        .id("archive-clear-query")
                        .role(Role::Button)
                        .aria_label(SharedString::from(t.setting("page.clearSearch")))
                        .size(px(20.))
                        .rounded(px(5.))
                        .justify_center()
                        .when(!busy, |el| {
                            el.focusable()
                                .tab_stop(true)
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("shell-hover")))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(search) = &this.live_admin.library.search {
                                        search.input.update(cx, |state, cx| {
                                            state.set_value("", window, cx);
                                            state.focus(window, cx);
                                        });
                                    }
                                }))
                        })
                        .child(icon("Cancel01Icon", 12., t.c("shell-muted"))),
                )
            }),
    )
}

fn filtered(this: &Workbench, cx: &Context<Workbench>) -> bool {
    let lib = &this.live_admin.library;
    lib.agent != 0
        || lib.project != 0
        || lib
            .search
            .as_ref()
            .is_some_and(|s| !s.input.read(cx).value().trim().is_empty())
}

fn no_match(t: Theme, query: &str, project: Option<&str>, agent: Option<&str>) -> String {
    let key = match (!query.is_empty(), project.is_some(), agent.is_some()) {
        (true, true, true) => "archived.noMatchQueryProjectAgent",
        (true, true, false) => "archived.noMatchQueryProject",
        (true, false, true) => "archived.noMatchQueryAgent",
        (true, false, false) => "archived.noMatchQuery",
        (false, true, true) => "archived.noMatchProjectAgent",
        _ => "archived.noMatchGeneric",
    };
    t.setting(key)
        .replace("{{query}}", query)
        .replace("{{project}}", project.unwrap_or_default())
        .replace("{{agent}}", agent.unwrap_or_default())
}

fn no_match_state(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let lib = &this.live_admin.library;
    let query = lib
        .search
        .as_ref()
        .map(|s| s.input.read(cx).value().to_string())
        .unwrap_or_default();
    let project = filter::selected(lib, t, true);
    let agent = filter::selected(lib, t, false);
    let text = no_match(t, query.trim(), project.as_deref(), agent.as_deref());
    col()
        .items_center()
        .py(px(64.))
        .px(px(16.))
        .text_center()
        .child(
            row()
                .size(px(44.))
                .justify_center()
                .rounded(px(12.))
                .bg(t.c("bg-hover"))
                .child(icon("Archive01Icon", 20., t.c("shell-muted"))),
        )
        .child(
            div()
                .mt(px(12.))
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("shell-ink"))
                .child(t.setting("archived.noMatchTitle")),
        )
        .child(
            div()
                .mt(px(4.))
                .mb(px(16.))
                .text_size(px(t.ui - 0.5))
                .text_color(t.c("shell-muted"))
                .child(text),
        )
        .child(
            row()
                .gap(px(8.))
                .flex_wrap()
                .child(secondary_btn(
                    t,
                    "archive-reset-empty",
                    t.setting("archived.clearFilters"),
                    None,
                    false,
                    cx,
                    |this, window, cx| this.clear_archive_filters(window, cx),
                ))
                .child(
                    ghost_btn(
                        t,
                        "archive-search-empty",
                        t.setting("archived.searchConversations"),
                        cx,
                        |this, window, cx| this.open_archive_content(window, cx),
                    )
                    .child(icon("ArrowRight01Icon", 13., t.c("shell-muted"))),
                ),
        )
}

fn controls(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let lib = &this.live_admin.library;
    let Some(search) = &lib.search else {
        return div();
    };
    let busy = lib
        .pending
        .as_ref()
        .is_some_and(|(_, _, cmd)| !matches!(cmd, Request::List(_)))
        || lib.review.is_some()
        || lib.removal.is_some();
    let active = filtered(this, cx);
    let count = lib.catalog.total_archived;
    let count_label = if active {
        t.setting("archived.filteredCount")
            .replace("{{shown}}", &lib.catalog.total.to_string())
            .replace("{{total}}", &count.to_string())
    } else {
        let sessions = t
            .setting(if !t.zh && count == 1 {
                "archived.count_one"
            } else {
                "archived.count_other"
            })
            .replace("{{count}}", &count.to_string());
        if lib.catalog.group == Group::Project {
            let projects = lib.catalog.projects.len();
            let project_count = t
                .setting(if !t.zh && projects == 1 {
                    "archived.projectCount_one"
                } else {
                    "archived.projectCount_other"
                })
                .replace("{{count}}", &projects.to_string());
            t.setting("archived.countInProjects")
                .replace("{{projects}}", &project_count)
                .replace("{{sessions}}", &sessions)
        } else {
            sessions
        }
    };
    let bar = row()
        .flex_wrap()
        .gap(px(8.))
        .child(
            query_field(t, search, busy, cx)
                .flex_1()
                .flex_basis(px(200.))
                .min_w_0(),
        )
        .child(filter::trigger(this, true, cx))
        .child(filter::trigger(this, false, cx))
        .child(segmented_small(
            t,
            "archive-group",
            lib.catalog.group,
            &[
                (Group::Date, t.setting("archived.byDate")),
                (Group::Project, t.setting("archived.byProject")),
            ],
            cx,
            |this, group, _, cx| {
                if !this.archive_project_busy() && this.live_admin.library.catalog.group != group {
                    let label = if group == Group::Project {
                        "project"
                    } else {
                        "date"
                    };
                    this.archive_request(
                        Request::Group,
                        json!({"request":"group","group":label}),
                        cx,
                    );
                }
            },
        ));
    col().gap(px(8.)).child(bar).child(
        row()
            .gap(px(6.))
            .min_h(px(18.))
            .text_size(px(t.ui - 1.))
            .text_color(t.c("shell-muted"))
            .child(count_label)
            .when(active, |el| {
                el.child("·").child(
                    ghost_btn(
                        t,
                        "archive-clear",
                        t.setting("archived.clearFilters"),
                        cx,
                        |this, window, cx| this.clear_archive_filters(window, cx),
                    )
                    .h(px(18.))
                    .px_0()
                    .text_color(t.c("control-on"))
                    .hover(|s| s.underline()),
                )
            }),
    )
}

fn delete_review(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let lib = &this.live_admin.library;
    let Some(review) = &lib.review else {
        return div();
    };
    let items: Vec<_> = lib
        .catalog
        .items
        .iter()
        .filter(|item| review.keys.contains(&item.key))
        .collect();
    let count = items.len();
    let (headline, detail, label) = if let [item] = items.as_slice() {
        let body = match (&item.bot, item.sub_sessions) {
            (Some(_), 0) => "archived.deleteOneBotWorkBody",
            (Some(_), 1) if !t.zh => "archived.deleteOneBotWorkBodyWithSubs_one",
            (Some(_), _) => "archived.deleteOneBotWorkBodyWithSubs_other",
            (_, 0) => "archived.deleteOneBody",
            (_, 1) if !t.zh => "archived.deleteOneBodyWithSubs_one",
            _ => "archived.deleteOneBodyWithSubs_other",
        };
        (
            t.setting("archived.deleteOneTitle")
                .replace("{{title}}", &title(t, item)),
            t.setting(body)
                .replace("{{bot}}", item.bot.as_deref().unwrap_or(""))
                .replace("{{count}}", &item.sub_sessions.to_string()),
            t.setting("archived.deleteOneConfirm").to_owned(),
        )
    } else {
        let bots = items
            .iter()
            .filter_map(|item| item.bot.as_deref())
            .collect::<Vec<_>>();
        let body = if bots.is_empty() {
            "archived.deleteManyBody"
        } else if bots.len() == count && bots.iter().all(|bot| *bot == bots[0]) {
            "archived.deleteManyBotWorkSingleBotBody"
        } else if bots.len() == 1 && !t.zh {
            "archived.deleteManyBotWorkMixedBody_one"
        } else {
            "archived.deleteManyBotWorkMixedBody_other"
        };
        (
            t.setting("archived.deleteManyTitle")
                .replace("{{count}}", &count.to_string()),
            t.setting(body)
                .replace("{{count}}", &bots.len().to_string())
                .replace("{{bot}}", bots.first().copied().unwrap_or(""))
                .replace(
                    "{{bots}}",
                    &bots.join(t.setting("archived.botOwnerListSep")),
                ),
            t.setting("archived.deleteManyConfirm")
                .replace("{{count}}", &count.to_string()),
        )
    };
    let mut detail = detail;
    let skipped = lib
        .catalog
        .items
        .iter()
        .filter(|item| item.bot.is_some() && !item.deletable && lib.selected.contains(&item.key))
        .count();
    if skipped > 0 {
        detail.push(' ');
        detail.push_str(
            &t.setting(if !t.zh && skipped == 1 {
                "archived.deleteBotWorkRunningSkipped_one"
            } else {
                "archived.deleteBotWorkRunningSkipped_other"
            })
            .replace("{{count}}", &skipped.to_string()),
        );
    }
    let mut actions = row().gap(px(6.)).flex_wrap();
    for (index, id) in review.bots.iter().enumerate() {
        if let Some(bot) = this.live_bots.bots.iter().find(|bot| &bot.id == id) {
            let bot_id = id.clone();
            let label = t
                .setting("archived.openBotRecordAria")
                .replace("{{bot}}", &bot.name);
            actions = actions.child(
                secondary_btn(
                    t,
                    ("archive-bot-work", index),
                    t.setting("archived.openBotRecord"),
                    Some("ArrowRight01Icon"),
                    false,
                    cx,
                    move |this, window, cx| {
                        this.open_archived_bot_record(bot_id.clone(), window, cx)
                    },
                )
                .aria_label(SharedString::from(label)),
            );
        }
    }
    let actions = actions
        .child(ghost_btn(
            t,
            "archive-cancel-delete",
            t.tr("Cancel", "取消"),
            cx,
            |this, _, cx| this.cancel_archive_delete(cx),
        ))
        .child(danger_btn(
            t,
            "archive-delete-confirm",
            &label,
            true,
            count == 0,
            cx,
            |this, _, cx| this.delete_settings_archives(cx),
        ));
    banner(t, true, true, &headline, Some(&detail), actions)
}

fn selection(this: &Workbench, busy: bool, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let lib = &this.live_admin.library;
    let all: Vec<_> = lib.catalog.items.iter().map(|item| item.key).collect();
    let keys: Vec<_> = all
        .iter()
        .copied()
        .filter(|key| lib.selected.contains(key))
        .collect();
    let deletable: Vec<_> = lib
        .catalog
        .items
        .iter()
        .filter(|item| item.deletable && lib.selected.contains(&item.key))
        .map(|item| item.key)
        .collect();
    let full = all.len() == keys.len();
    let toggle = if full {
        t.setting("archived.clearSelection").to_owned()
    } else {
        t.setting("archived.selectAll")
            .replace("{{count}}", &all.len().to_string())
    };
    row()
        .flex_wrap()
        .gap(px(6.))
        .text_size(px(t.ui - 0.5))
        .text_color(t.c("shell-muted"))
        .child(
            t.setting("archived.selectedCount")
                .replace("{{count}}", &keys.len().to_string()),
        )
        .child(div().flex_1())
        .child(ghost_btn(
            t,
            "archive-select-all",
            &toggle,
            cx,
            move |this, _, cx| {
                this.live_admin.library.toggle_selection(&all);
                cx.notify()
            },
        ))
        .child(secondary_btn(
            t,
            "archive-restore-selected",
            t.setting("archived.restore"),
            None,
            busy,
            cx,
            move |this, _, cx| this.restore_settings_archives(keys.clone(), cx),
        ))
        .child(danger_btn(
            t,
            "archive-delete-selected",
            t.setting("archived.delete"),
            false,
            busy || deletable.is_empty(),
            cx,
            move |this, _, cx| this.review_settings_archives(deletable.clone(), cx),
        ))
}

fn entry(
    this: &Workbench,
    item: &Item,
    today: Date,
    busy: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let key = item.key;
    let t = this.theme;
    let lib = &this.live_admin.library;
    let query = lib
        .search
        .as_ref()
        .map(|s| s.input.read(cx).value().to_string())
        .unwrap_or_default();
    let selecting = !lib.selected.is_empty();
    let selected = lib.selected.contains(&key);
    let title = title(t, item);
    let compact = this.settings.body_width < 560.;
    let mark = crate::host::live::mark(&item.agent);
    let lead = row()
        .relative()
        .size(px(18.))
        .flex_shrink_0()
        .justify_center()
        .when(!selecting, |el| {
            el.child(
                div()
                    .group_hover("archive-row", |s| s.invisible())
                    .child(icon(mark, 16., t.c("shell-muted"))),
            )
        })
        .child(
            render_checkbox(
                t,
                ("archive-check", key),
                selected,
                busy,
                &t.setting("archived.selectRow").replace("{{title}}", &title),
                cx,
                move |this, _, cx| {
                    this.live_admin.library.toggle_selection(&[key]);
                    cx.notify();
                },
            )
            .absolute()
            .inset_0()
            .when(!selecting, |el| {
                el.opacity(0.)
                    .group_hover("archive-row", |s| s.opacity(1.))
                    .focus_visible(|s| s.opacity(1.))
            }),
        );
    let info = row()
        .id(("archived-open", key))
        .role(Role::Button)
        .aria_label(SharedString::from(
            t.setting(if selecting {
                "archived.toggleRow"
            } else {
                "archived.openRow"
            })
            .replace("{{title}}", &title),
        ))
        .flex_1()
        .min_w_0()
        .h_full()
        .gap(px(10.))
        .when(!busy, |el| {
            el.focusable()
                .tab_stop(true)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.live_admin.library.selected.is_empty() {
                        this.archive_transcript(key, false, cx);
                    } else {
                        this.live_admin.library.toggle_selection(&[key]);
                        cx.notify();
                    }
                }))
        })
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink"))
                .font_weight(FontWeight::MEDIUM)
                .child(crate::search::archive_highlight(&title, &query, t)),
        )
        .when_some(item.bot.as_ref().or(item.main_bot.as_ref()), |el, label| {
            el.child(
                div()
                    .max_w(px(110.))
                    .truncate()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(if item.main_bot.is_some() {
                        format!("{} · {}", label, t.tr("Main", "主对话"))
                    } else {
                        label.clone()
                    }),
            )
        })
        .when(!compact && !item.parent.is_empty(), |el| {
            el.child(
                row()
                    .min_w_0()
                    .max_w(px(136.))
                    .gap(px(3.))
                    .child(icon("ArrowRight01Icon", 12., t.c("shell-muted")))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(crate::search::archive_highlight(&item.parent, &query, t)),
                    ),
            )
        })
        .when(item.sub_sessions > 0, |el| {
            el.child(
                div().truncate().child(
                    t.setting(if item.sub_sessions == 1 && !t.zh {
                        "archived.subSessions_one"
                    } else {
                        "archived.subSessions_other"
                    })
                    .replace("{{count}}", &item.sub_sessions.to_string()),
                ),
            )
        })
        .child(div().flex_1())
        .when(!compact && !item.branch.is_empty(), |el| {
            el.child(
                row()
                    .min_w_0()
                    .max_w(px(112.))
                    .gap(px(4.))
                    .child(icon("GitBranchIcon", 12., t.c("shell-muted")))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(crate::search::archive_highlight(&item.branch, &query, t)),
                    ),
            )
        })
        .when(lib.catalog.group == Group::Date, |el| {
            el.child(
                div()
                    .max_w(px(if compact { 70. } else { 140. }))
                    .truncate()
                    .text_size(px(t.ui - 0.5))
                    .child(crate::search::archive_highlight(
                        project_name(t, &item.project_name),
                        &query,
                        t,
                    )),
            )
        });
    let delete_label = t.setting(if !item.deletable && item.bot.is_some() {
        "archived.deleteBotWorkRunning"
    } else {
        "archived.delete"
    });
    let actions = row()
        .absolute()
        .right_0()
        .h_full()
        .gap(px(4.))
        .justify_end()
        .invisible()
        .group_hover("archive-row", |s| s.visible())
        .child(
            secondary_btn(
                t,
                ("archive-restore", key),
                t.setting("archived.restore"),
                Some("Undo02Icon"),
                busy,
                cx,
                move |this, _, cx| this.restore_settings_archives(vec![key], cx),
            )
            .h(px(26.))
            .px(px(8.))
            .text_size(px(t.ui - 1.)),
        )
        .child(
            row()
                .id(("archive-delete", key))
                .role(Role::Button)
                .aria_label(SharedString::from(delete_label))
                .size(px(26.))
                .justify_center()
                .rounded(px(6.))
                .when(!busy && item.deletable, |el| {
                    el.focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("danger-tint")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.review_settings_archives(vec![key], cx)
                        }))
                })
                .when(busy || !item.deletable, |el| el.opacity(0.45))
                .child(icon("Delete02Icon", 15., t.c("danger"))),
        );
    let stamp = row()
        .relative()
        .h_full()
        .flex_shrink_0()
        .min_w(px(if selecting {
            46.
        } else if t.zh {
            106.
        } else {
            124.
        }))
        .justify_end()
        .child(
            div()
                .when(!selecting, |el| {
                    el.group_hover("archive-row", |s| s.invisible())
                })
                .child(when(t, item.archived_at, today, lib.catalog.group)),
        )
        .when(!selecting, |el| el.child(actions));
    row()
        .group("archive-row")
        .px(px(10.))
        .h(px(38.))
        .gap(px(10.))
        .min_w_0()
        .rounded(px(8.))
        .text_size(px(t.ui - 1.))
        .text_color(t.c("shell-muted"))
        .hover(|s| s.bg(t.c("bg-hover")))
        .when(selected, |el| el.bg(t.c("control-on-tint")))
        .child(lead)
        .child(info)
        .child(stamp)
}

fn grouped(this: &Workbench, busy: bool, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let library = &this.live_admin.library;
    let now = OffsetDateTime::now_local()
        .unwrap_or_else(|_| OffsetDateTime::now_utc())
        .date();
    let mut grouped: Vec<(String, String, Vec<&Item>)> = Vec::new();
    for item in &library.catalog.items {
        let (key, label) = if library.catalog.group == Group::Project {
            (
                format!("p{}", item.project),
                project_name(t, &item.project_name).to_owned(),
            )
        } else {
            let name = local_time(item.archived_at)
                .map_or_else(|| "—".to_owned(), |at| date_group(t, at.date(), now));
            (name.clone(), name)
        };
        if let Some((_, _, items)) = grouped.iter_mut().find(|(id, _, _)| *id == key) {
            items.push(item);
        } else {
            grouped.push((key, label, vec![item]));
        }
    }
    let mut groups = col().gap(px(16.));
    let project = library.catalog.group == Group::Project;
    let selecting = !library.selected.is_empty();
    for (i, (key, label, items)) in grouped.into_iter().enumerate() {
        let collapsed = project && library.collapsed.contains(&key);
        let keys = items.iter().map(|item| item.key).collect::<Vec<_>>();
        let all = keys.iter().all(|key| library.selected.contains(key));
        let heading = row()
            .id(("archive-collapse", i))
            .role(if project { Role::Button } else { Role::Heading })
            .aria_label(SharedString::from(label.clone()))
            .min_w_0()
            .gap(px(6.))
            .text_size(px(t.ui))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t.c("shell-ink"))
            .when(project, |el| {
                el.focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .aria_expanded(!collapsed)
                    .rounded(px(6.))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .child(icon(
                        if collapsed {
                            "ArrowRight01Icon"
                        } else {
                            "ArrowDown01Icon"
                        },
                        12.,
                        t.c("shell-muted"),
                    ))
                    .child(icon("Folder01Icon", 14., t.c("shell-muted")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let groups = &mut this.live_admin.library.collapsed;
                        if !groups.remove(&key) {
                            groups.insert(key.clone());
                        }
                        cx.notify();
                    }))
            })
            .child(div().min_w_0().truncate().child(label.clone()));
        let head = row()
            .gap(px(if selecting { 10. } else { 8. }))
            .pl(px(if selecting { 15. } else { 2. }))
            .h(px(24.))
            .when(selecting, |el| {
                el.child(render_checkbox(
                    t,
                    ("archive-check-group", i),
                    all,
                    busy,
                    &t.setting("archived.selectGroup")
                        .replace("{{group}}", &label),
                    cx,
                    move |this, _, cx| {
                        this.live_admin.library.toggle_selection(&keys);
                        cx.notify();
                    },
                ))
            })
            .child(heading)
            .child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(items.len().to_string()),
            );
        let mut section = col().child(head);
        if !collapsed {
            let mut list = card(t, false).mt(px(6.)).p(px(4.));
            for item in items {
                list = list.child(entry(this, item, now, busy, cx));
            }
            section = section.child(list);
        }
        groups = groups.child(section);
    }
    groups
}

fn render_archived_task_row(
    task: &ArchivedTask,
    idx: usize,
    today: Date,
    restoring: bool,
    busy: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    let tid_open = task.id.clone();
    let tid_restore = task.id.clone();
    let dot_color = match task.status.as_str() {
        "done" => t.c("success"),
        "running" => t.c("info"),
        "dropped" => t.c("danger"),
        _ => t.c("shell-muted"),
    };
    let proj_label = project_name(t, &task.project_name).to_owned();
    let time_label = when(t, task.archived_at, today, Group::Project);
    let step_meta = if task.step_total > 0 {
        format!(
            "{} · {}/{}",
            task.workflow_name, task.step_done, task.step_total
        )
    } else {
        task.workflow_name.clone()
    };

    row()
        .id(("archive-task-row", idx))
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(10.))
        .px(px(10.))
        .py(px(8.))
        .rounded(px(8.))
        .hover(|s| s.bg(t.c("shell-hover")))
        .child(
            row()
                .id(("archive-task-open", idx))
                .flex_1()
                .min_w_0()
                .gap(px(8.))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_archived_task_from_settings(tid_open.clone(), window, cx);
                }))
                .child(div().size(px(8.)).rounded_full().bg(dot_color).flex_none())
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-ink"))
                                .child(task.title.clone()),
                        )
                        .when(!step_meta.is_empty(), |el| {
                            el.child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 1.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(step_meta),
                            )
                        }),
                ),
        )
        .child(
            row()
                .flex_none()
                .gap(px(10.))
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(proj_label),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(time_label),
                )
                .child(secondary_btn(
                    t,
                    SharedString::from(format!("archive-task-restore-{}", task.id)),
                    if restoring {
                        t.tr("Restoring…", "正在恢复…")
                    } else {
                        t.setting("archived.restore")
                    },
                    Some("Undo02Icon"),
                    busy || restoring,
                    cx,
                    move |this, _, cx| {
                        this.restore_settings_archived_task(tid_restore.clone(), cx);
                    },
                )),
        )
}

fn render_archived_tasks_section(this: &Workbench, cx: &mut Context<Workbench>) -> Option<Div> {
    let t = this.theme;
    let lib = &this.live_admin.library;
    let loading = matches!(&lib.tasks_pending, Some((_, _, TaskArchiveRequest::List)));
    let restoring_id = match &lib.tasks_pending {
        Some((_, _, TaskArchiveRequest::Restore(id))) => Some(id.as_str()),
        _ => None,
    };
    let tasks_busy = lib.tasks_pending.is_some();

    if lib.archived_tasks.is_empty() && !lib.archived_tasks_failed && !loading {
        return None;
    }

    let today = OffsetDateTime::now_utc().date();
    let mut section = col().gap(px(8.)).child(group_head(
        t,
        true,
        t.tr("Archived tasks", "已归档任务"),
        Some(lib.archived_tasks.len()),
        None,
    ));

    if lib.archived_tasks_failed {
        section = section.child(banner(
            t,
            this.settings.narrow_page,
            true,
            t.tr("Could not load archived tasks", "未能加载已归档任务"),
            None,
            row().child(secondary_btn(
                t,
                "archive-tasks-retry",
                t.tr("Retry", "重试"),
                Some("RefreshIcon"),
                tasks_busy,
                cx,
                |this, _, cx| this.load_settings_archived_tasks(cx),
            )),
        ));
    }

    if !lib.archived_tasks.is_empty() {
        let mut list = card(t, false).p(px(4.));
        for (idx, task) in lib.archived_tasks.iter().enumerate() {
            let restoring = restoring_id == Some(task.id.as_str());
            list = list.child(render_archived_task_row(
                task, idx, today, restoring, tasks_busy, t, cx,
            ));
        }
        section = section.child(list);
    } else if loading {
        section = section.child(state_card(
            t,
            "Archive01Icon",
            t.tr("Loading archived tasks…", "正在载入已归档任务…"),
            "",
            None,
        ));
    }

    Some(section)
}

pub(in crate::admin_live) fn render(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let lib = &this.live_admin.library;
    let busy = this.archive_project_busy() || lib.dirty;
    if let Some(transcript) = &lib.transcript
        && let Some(item) = lib.item(transcript.key)
    {
        return transcript_view(this, item, transcript, busy, cx);
    }
    let has_projects = !this.sidebar.projects.meta.archived_projects.is_empty();
    let tasks_section = render_archived_tasks_section(this, cx);
    let has_tasks = tasks_section.is_some();
    let show = lib.catalog.total_archived > 0 || filtered(this, cx) || busy || lib.failed;
    if !show && has_projects && !has_tasks {
        return this.archive_preferences(div(), cx);
    }
    let mut body = col().gap(px(12.)).mt(px(20.));
    if let Some(section) = tasks_section {
        body = body.child(section);
    }
    if show {
        if has_projects || has_tasks {
            body = body.child(group_head(
                t,
                true,
                t.setting("archived.sessionsHeading"),
                Some(lib.catalog.total_archived),
                None,
            ));
        }
        body = body.child(controls(this, cx));
    }
    if lib.review.is_some() {
        body = body.child(delete_review(this, cx));
    }
    if lib.failed {
        body = body.child(banner(
            t,
            this.settings.narrow_page,
            true,
            t.tr("Could not update archived sessions", "未能更新归档会话"),
            None,
            row().child(secondary_btn(
                t,
                "archive-retry",
                t.tr("Retry", "重试"),
                Some("RefreshIcon"),
                busy,
                cx,
                |this, _, cx| this.load_settings_archives(false, cx),
            )),
        ));
    }
    if lib.catalog.items.is_empty() {
        if !lib.failed && (show || !has_tasks) {
            body = body.child(if busy {
                state_card(
                    t,
                    "Archive01Icon",
                    t.tr("Loading archived sessions…", "正在载入已归档会话…"),
                    "",
                    None,
                )
            } else if filtered(this, cx) {
                no_match_state(this, cx)
            } else {
                state_card(
                    t,
                    "Archive01Icon",
                    t.setting("archived.emptyTitle"),
                    t.setting("archived.emptyHint"),
                    None,
                )
            });
        }
    } else {
        body = body.child(grouped(this, busy, cx));
        if lib.catalog.more {
            body = body.child(row().justify_center().child(secondary_btn(
                t,
                "archive-more",
                t.tr("Load more", "加载更多"),
                None,
                busy,
                cx,
                |this, _, cx| this.load_settings_archives(true, cx),
            )));
        }
    }
    if !lib.catalog.items.is_empty() {
        body = body.child(
            row()
                .flex_wrap()
                .gap(px(4.))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(t.setting("archived.searchConversationsPrompt"))
                .child(ghost_btn(
                    t,
                    "archive-search-all",
                    t.setting("archived.searchConversations"),
                    cx,
                    |this, window, cx| this.open_archive_content(window, cx),
                )),
        );
    }
    if !lib.selected.is_empty() {
        body = body.child(selection(this, busy, cx));
    }
    this.archive_preferences(body, cx)
}

pub(in crate::admin_live) fn project_toggle(
    this: &Workbench,
    index: usize,
    handle: &str,
    name: &str,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let library = &this.live_admin.library;
    if this.is_remote_workspace() {
        return div();
    }
    let disabled = this.archive_project_busy() || library.catalog.revision == 0;
    let expanded = library.projects.contains_key(handle);
    let label = t
        .setting(if expanded {
            "archived.collapseProject"
        } else {
            "archived.expandProject"
        })
        .replace("{{name}}", name);
    let handle = handle.to_owned();
    div().child(
        row()
            .id(("archive-project-toggle", index))
            .role(Role::Button)
            .aria_label(SharedString::from(label))
            .size(px(24.))
            .rounded(px(6.))
            .justify_center()
            .when(!disabled, |el| {
                el.focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.archive_project_sessions(&handle, cx)
                        }),
                    )
            })
            .when(disabled, |el| el.opacity(0.45))
            .child(icon(
                if expanded {
                    "ArrowDown01Icon"
                } else {
                    "ArrowRight01Icon"
                },
                14.,
                t.c("shell-muted"),
            )),
    )
}

pub(in crate::admin_live) fn project_sessions(
    this: &Workbench,
    handle: &str,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let lib = &this.live_admin.library;
    if let Some(review) = lib
        .removal
        .as_ref()
        .filter(|review| review.handle == handle)
        && let Some(project) = this
            .sidebar
            .projects
            .meta
            .archived_projects
            .iter()
            .find(|project| project.handle == handle)
    {
        let title = if t.zh {
            format!("移除 {}？", project.name)
        } else {
            format!("Remove {}?", project.name)
        };
        let mut detail = match (t.zh, review.sessions) {
            (true, 0) => "它在 Kettu 里没有会话。".to_owned(),
            (true, n) => format!("它的 {n} 个会话会从 Kettu 里去掉。"),
            (false, 0) => "It has no sessions in Kettu. ".to_owned(),
            (false, 1) => "Its session leaves Kettu. ".to_owned(),
            (false, n) => format!("Its {n} sessions leave Kettu. "),
        };
        if review.running > 0 {
            detail.push_str(&match (t.zh, review.running) {
                (true, n) => format!("正在运行的 {n} 个会先停下。"),
                (false, 1) => "The one running now stops. ".to_owned(),
                (false, n) => format!("The {n} running now stop. "),
            });
        }
        detail.push_str(t.tr(
            "The folder and its files stay on this computer.",
            "文件夹和里面的文件会留在这台电脑上。",
        ));
        return banner(
            t,
            true,
            true,
            &title,
            Some(&detail),
            row()
                .gap(px(6.))
                .child(ghost_btn(
                    t,
                    "archive-project-cancel",
                    t.tr("Cancel", "取消"),
                    cx,
                    |this, _, cx| this.cancel_archive_delete(cx),
                ))
                .child(danger_btn(
                    t,
                    "archive-project-remove-confirm",
                    t.tr("Remove", "移除"),
                    true,
                    false,
                    cx,
                    |this, _, cx| this.remove_archive_project(cx),
                )),
        );
    }
    let Some(items) = lib.projects.get(handle) else {
        return div();
    };
    let disabled = this.archive_project_busy();
    let now = OffsetDateTime::now_local()
        .unwrap_or_else(|_| OffsetDateTime::now_utc())
        .date();
    let mut body = col()
        .pl(px(46.))
        .pr(px(14.))
        .pb(px(8.))
        .text_size(px(t.ui - 1.))
        .text_color(t.c("shell-muted"));
    if items.is_empty() {
        return body.child(t.setting("archived.projectNoSessions"));
    }
    for item in items {
        let key = item.key;
        let label = title(t, item);
        body = body.child(
            row()
                .id(("archive-project-open", key))
                .role(Role::Button)
                .aria_label(SharedString::from(
                    t.setting("archived.openRow").replace("{{title}}", &label),
                ))
                .gap(px(8.))
                .min_h(px(34.))
                .px(px(8.))
                .rounded(px(6.))
                .when(!disabled, |el| {
                    el.focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.archive_transcript(key, false, cx)
                        }))
                })
                .child(icon("Archive01Icon", 14., t.c("shell-muted")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(t.c("shell-ink"))
                        .child(label),
                )
                .child(t.setting("archived.projectSessionArchived"))
                .child(when(t, item.archived_at, now, Group::Project)),
        );
    }
    body
}

fn transcript_view(
    this: &Workbench,
    item: &Item,
    transcript: &super::Transcript,
    busy: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let key = item.key;
    let mut page = col()
        .gap(px(14.))
        .child(crate::settings::controls::subpage_header(
            t,
            "archive-back-to-list",
            if this.live_admin.library.content.is_some() {
                t.setting("archived.searchConversations")
            } else {
                t.setting("sections.archived")
            },
            &title(t, item),
            project_name(t, &item.project_name),
            cx,
            |this, window, cx| this.leave_archive_transcript(window, cx),
        ));
    if this.live_admin.library.failed {
        page = page.child(
            div()
                .text_color(t.c("danger"))
                .child(t.tr("Could not load this conversation.", "未能载入对话。")),
        );
    }
    if transcript.more {
        page = page.child(row().justify_center().child(secondary_btn(
            t,
            "archive-older",
            t.tr("Show earlier messages", "显示更早的消息"),
            None,
            busy,
            cx,
            move |this, _, cx| this.archive_transcript(key, true, cx),
        )));
    }
    if transcript.entries.is_empty() && !transcript.more && !this.live_admin.library.failed {
        page = page.child(div().text_color(t.c("shell-muted")).child(if busy {
            t.tr("Loading conversation…", "正在载入对话…")
        } else {
            t.tr("No messages here yet.", "还没有消息。")
        }));
    }
    for entry in &transcript.entries {
        let user = entry.kind == "user";
        let secondary = entry.kind != "agent" && !user;
        let text = div()
            .min_w_0()
            .max_w_full()
            .text_size(px(if secondary { t.ui - 1. } else { t.ui }))
            .line_height(px(20.))
            .text_color(if secondary {
                t.c("shell-muted")
            } else {
                t.c("shell-ink")
            })
            .when(user, |el| {
                el.rounded(px(12.))
                    .px(px(14.))
                    .py(px(10.))
                    .bg(t.c("shell-hover"))
            })
            .child(entry.text.clone());
        page = page.child(
            row()
                .gap(px(6.))
                .min_w_0()
                .items_start()
                .when(user, |el| el.justify_end())
                .when(secondary, |el| {
                    el.child(icon("InformationCircleIcon", 14., t.c("shell-muted")))
                })
                .child(text),
        );
    }
    page
}

pub(in crate::admin_live) fn project_actions(
    this: &Workbench,
    index: usize,
    handle: &str,
    cx: &mut Context<Workbench>,
) -> Div {
    if this.is_remote_workspace() {
        return div();
    }
    let t = this.theme;
    let busy = this.archive_project_busy()
        || this.live_admin.library.catalog.revision == 0
        || this.sidebar.projects.meta.has_pending_write();
    let handle = handle.to_owned();
    div().child(danger_btn(
        t,
        ("archive-project-remove", index),
        t.setting("archived.removeProject"),
        false,
        busy,
        cx,
        move |this, _, cx| {
            this.review_archive_project(&handle, cx);
        },
    ))
}
