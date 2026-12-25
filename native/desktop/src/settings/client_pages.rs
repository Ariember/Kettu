use gpui::{
    AnyElement, Context, Div, Entity, KeyDownEvent, Role, Stateful, Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputState};

use crate::{
    Workbench,
    session_controls::IDLE_ARCHIVE_DAYS,
    settings_live::{LightAgentModels, LightModelChoice, LiveSettingsChoice},
    ui::{Theme, col, icon, row},
};

use super::{
    CloseBehavior, LanguagePref, ThinkingModelPref,
    agents_page::{agent_mark, preview_models_for},
    controls::{
        card, cn_flag, first_group_head, group_head, inline_select_menu,
        inline_select_menu_enabled, inline_select_menu_lead, page_header, secondary_btn_small,
        segmented, select_trigger, select_trigger_lead, setting_block_row, setting_row, switch_btn,
        us_flag,
    },
    select,
};

fn language_lead_mark(t: Theme, pref: LanguagePref) -> AnyElement {
    match pref {
        LanguagePref::System => icon("Globe02Icon", 14., t.c("shell-muted")).into_any_element(),
        LanguagePref::English => us_flag(t).into_any_element(),
        LanguagePref::Chinese => cn_flag(t).into_any_element(),
    }
}

pub(crate) fn render_general_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();
    let open_menu = this.settings.open_menu;
    let lang = this.settings.language;

    let sys_is_zh = LanguagePref::system_is_zh();
    let sys_name = if sys_is_zh { "简体中文" } else { "English" };
    let sys_label = t
        .setting("general.language.systemNamed")
        .replace("{{name}}", sys_name);

    let current_lang_label = lang.label(&sys_label);
    let lang_opts = [
        LanguagePref::System,
        LanguagePref::English,
        LanguagePref::Chinese,
    ]
    .map(|pref| (pref, pref.label(&sys_label), None));

    let login_available = this.login_item_available();
    let remote_locks_tray = this.background_required();
    let tray_available =
        this.settings.tray_icon_visible && (this.live.is_none() || this.tray_supported());
    let close_choice = CloseBehavior::effective(
        this.settings.keep_in_tray,
        this.settings.minimize_on_close,
        tray_available,
        remote_locks_tray,
    );
    let tray_note = if cfg!(target_os = "windows") {
        t.setting("general.closeWindow.trayNote")
    } else {
        t.setting("general.closeWindow.trayNoteLinux")
    };
    let close_opts = [
        (
            CloseBehavior::Quit,
            CloseBehavior::Quit.label(t),
            remote_locks_tray.then(|| t.setting("general.closeWindow.remoteNote")),
        ),
        (
            CloseBehavior::Hide,
            CloseBehavior::Hide.label(t),
            (!tray_available).then_some(tray_note),
        ),
        (
            CloseBehavior::Minimize,
            CloseBehavior::Minimize.label(t),
            None,
        ),
    ];

    let pinned = this.sidebar.window_pinned;
    let pin_description = t.setting("appearance.alwaysOnTop.description").replace(
        "{{shortcut}}",
        &this.settings.shortcuts.label("toggleAlwaysOnTop"),
    );

    let startup_card = card(t, false)
        .child(setting_row(
            t,
            "general-launch-login",
            flashed,
            true,
            t.setting("general.openAtLogin.name"),
            // The preview has no login-item API. Electron shows the regular
            // explanation while that status is unknown.
            Some(if !login_available && this.live.is_some() {
                t.setting("general.openAtLogin.unavailable")
            } else if this.login_item_read_failed() {
                t.tr(
                    "Unable to read the system login item. Reopen General to retry.",
                    "无法读取系统登录项，请重新打开「通用」重试。",
                )
            } else {
                t.setting("general.openAtLogin.description")
            }),
            switch_btn(
                t,
                "sw-launch-login",
                this.login_item_checked(),
                !login_available || this.login_item_busy(),
                cx,
                |this, _, cx| this.toggle_login_item(cx),
            )
            .when(!login_available, |switch| {
                let hint = t.setting("general.openAtLogin.unavailable");
                switch.tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(hint).build(window, cx)
                })
            }),
        ))
        .child(setting_row(
            t,
            "general-restore-session",
            flashed,
            false,
            t.setting("general.restore.name"),
            Some(t.setting("general.restore.description")),
            switch_btn(
                t,
                "sw-restore-session",
                this.settings.restore_last_session,
                false,
                cx,
                |this, _, cx| {
                    this.settings.restore_last_session = !this.settings.restore_last_session;
                    cx.notify();
                },
            ),
        ))
        .child(setting_row(
            t,
            "general-auto-resume",
            flashed,
            false,
            t.setting("general.autoResumeAfterUpdate.name"),
            Some(t.setting("general.autoResumeAfterUpdate.description")),
            switch_btn(
                t,
                "sw-auto-resume",
                this.settings.auto_resume_after_update,
                false,
                cx,
                |this, _, cx| {
                    this.settings.auto_resume_after_update =
                        !this.settings.auto_resume_after_update;
                    cx.notify();
                },
            ),
        ));

    let window_card = card(t, false).child(setting_row(
        t,
        "appearance-always-on-top",
        flashed,
        true,
        t.setting("appearance.alwaysOnTop.name"),
        Some(&pin_description),
        switch_btn(t, "sw-always-top", pinned, false, cx, |this, window, cx| {
            this.toggle_pin(window, cx)
        }),
    ));
    let window_card = if cfg!(target_os = "macos") {
        window_card.child(setting_row(
            t,
            "general-keep-tray",
            flashed,
            false,
            t.setting("general.background.name"),
            Some(t.setting("general.background.descriptionMac")),
            switch_btn(
                t,
                "sw-keep-tray",
                this.settings.keep_in_tray || remote_locks_tray,
                remote_locks_tray || (this.live.is_some() && !this.tray_supported()),
                cx,
                |this, _, cx| {
                    this.settings.keep_in_tray = !this.settings.keep_in_tray;
                    cx.notify();
                },
            ),
        ))
    } else {
        window_card
            .child(setting_row(
                t,
                "general-close-window",
                flashed,
                false,
                t.setting("general.closeWindow.name"),
                Some(t.setting("general.closeWindow.description")),
                select_trigger(
                    t,
                    "menu-general-close-window",
                    open_menu,
                    None,
                    close_choice.label(t),
                    cx,
                ),
            ))
            .when(open_menu == Some("menu-general-close-window"), |el| {
                el.child(inline_select_menu_enabled(
                    t,
                    "menu-general-close-window-opt",
                    close_choice,
                    &close_opts,
                    move |opt| match opt {
                        CloseBehavior::Quit => !remote_locks_tray,
                        CloseBehavior::Hide => tray_available,
                        CloseBehavior::Minimize => true,
                    },
                    cx,
                    move |this, choice, _, cx| {
                        this.settings.keep_in_tray = choice != CloseBehavior::Quit;
                        this.settings.minimize_on_close = choice == CloseBehavior::Minimize;
                        this.sync_live_settings(cx);
                        cx.notify();
                    },
                ))
            })
    };
    let window_card = window_card.child(setting_row(
        t,
        "general-confirm-quit",
        flashed,
        false,
        t.setting("general.confirmQuit.name"),
        Some(t.setting("general.confirmQuit.description")),
        switch_btn(
            t,
            "sw-confirm-quit",
            this.settings.confirm_quit,
            false,
            cx,
            |this, _, cx| {
                this.settings.confirm_quit = !this.settings.confirm_quit;
                cx.notify();
            },
        ),
    ));

    col()
        .child(page_header(
            t,
            t.setting("sections.general"),
            t.setting("pages.general"),
        ))
        .child(first_group_head(
            t,
            t.setting("general.groups.language"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "general-language",
                    flashed,
                    true,
                    t.setting("general.language.name"),
                    Some(t.setting("general.language.description")),
                    select_trigger_lead(
                        t,
                        "menu-general-lang",
                        open_menu,
                        Some(language_lead_mark(t, lang)),
                        current_lang_label,
                        cx,
                    ),
                ))
                .when(open_menu == Some("menu-general-lang"), |el| {
                    el.child(inline_select_menu_lead(
                        t,
                        "menu-general-lang-opt",
                        lang,
                        &lang_opts,
                        Some(language_lead_mark),
                        cx,
                        move |this, choice, window, cx| {
                            this.live_settings.select_language(choice);
                            this.settings.language = choice;
                            let zh = choice.is_zh(LanguagePref::system_is_zh());
                            this.theme.zh = zh;
                            this.settings.last_theme_zh = Some(zh);
                            this.apply_theme(window, cx);
                            this.sync_live_settings(cx);
                        },
                    ))
                }),
        )
        .child(group_head(
            t,
            t.setting("general.groups.startup"),
            None,
            None,
            None,
        ))
        .child(startup_card)
        .child(group_head(
            t,
            t.setting("general.groups.window"),
            None,
            None,
            None,
        ))
        .child(window_card)
        .when(remote_locks_tray, |page| {
            page.child(
                div()
                    .mt(px(8.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(if cfg!(target_os = "macos") {
                        t.setting("general.background.lockedByRemote")
                    } else {
                        t.setting("general.closeWindow.remoteNote")
                    }),
            )
        })
        .when(!cfg!(target_os = "macos") && !tray_available, |page| {
            page.child(
                div()
                    .mt(px(8.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(tray_note),
            )
        })
}

pub(crate) use super::appearance::render_appearance_page;
#[allow(unused_imports)]
pub(crate) use super::appearance::render_layout_page;

pub(super) fn sidebar_page_pill_visible(idx: usize, live: bool) -> bool {
    let page = crate::sidebar::SIDEBAR_PAGES[idx];
    // Both modes keep the Bots group separate from the six reorderable shortcuts.
    page != crate::Page::Bots && (!live || page.available_in_live())
}

fn normalize_thinking_mode(mode: usize) -> usize {
    if mode == 1 { 1 } else { 2 }
}

fn thinking_mode_options(t: Theme) -> [(usize, &'static str); 2] {
    [
        (2, t.setting("general.thoughtExpand.collapsed")),
        (1, t.setting("general.thoughtExpand.expanded")),
    ]
}

struct ThinkingAgent {
    id: String,
    name: String,
    disabled: bool,
    can_be_light_task: bool,
    models: Vec<LiveSettingsChoice>,
}

fn thinking_agents(this: &Workbench) -> Vec<ThinkingAgent> {
    if this.live.is_some() {
        this.live_settings
            .agents_overview
            .as_ref()
            .map(|overview| {
                overview
                    .agents
                    .iter()
                    .map(|a| ThinkingAgent {
                        id: a.id.clone(),
                        name: a.name.clone(),
                        disabled: a.disabled,
                        can_be_light_task: a.can_be_light_task,
                        models: a.models.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        this.settings
            .preview_agents
            .iter()
            .map(|p| ThinkingAgent {
                id: p.id.clone(),
                name: p.name.clone(),
                disabled: p.disabled,
                can_be_light_task: !p.disabled,
                models: preview_models_for(p.harness_id),
            })
            .collect()
    }
}

fn prepare_thinking_models(this: &mut Workbench, live: bool, cx: &mut Context<Workbench>) {
    if live
        && this.live_settings.agents_overview.is_none()
        && this.live_settings.agents_overview_token.is_none()
        && !this.live_settings.agents_overview_failed
    {
        this.refresh_live_agents_overview(cx);
    }
    let open = this
        .settings
        .open_menu
        .filter(|id| *id == "menu-thinking-model");
    let pinned = matches!(
        this.settings.thinking_translation_model,
        ThinkingModelPref::Pinned { .. }
    );
    let state = &mut this.live_settings.agents_extra.light;
    let changed = state.menu != open;
    if changed {
        state.menu = open;
        state.agent = None;
        state.items.clear();
        state.owner = None;
    }
    let read = changed && open.is_some();
    let initial =
        pinned && state.sources.is_none() && state.pending.is_none() && state.error.is_none();
    if live && (read || initial) {
        this.read_light_models(read, cx);
    }
}

fn thinking_pinned(this: &Workbench) -> Option<(&str, &str)> {
    match &this.settings.thinking_translation_model {
        ThinkingModelPref::Pinned { agent_id, model } => Some((agent_id, model)),
        ThinkingModelPref::Follow => None,
    }
}

fn choose_thinking_model(
    this: &mut Workbench,
    pinned: Option<(String, String)>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    this.settings.thinking_translation_model = match pinned {
        Some((agent_id, model)) => ThinkingModelPref::Pinned { agent_id, model },
        None => ThinkingModelPref::Follow,
    };
    this.settings.open_menu = None;
    this.settings.select_anchor.restore_focus(window, cx);
    this.sync_live_settings(cx);
    cx.notify();
}

fn show_thinking_agent(
    this: &mut Workbench,
    id: &str,
    count: usize,
    focus: Option<usize>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let state = &mut this.live_settings.agents_extra.light;
    if state.agent.as_deref() != Some(id) || state.items.len() != count {
        state.owner = window.focused(cx);
        state.agent = Some(id.to_owned());
        state.items = (0..count).map(|_| cx.focus_handle()).collect();
        state.scroll = gpui::ScrollHandle::new();
        cx.notify();
    }
    if let Some(item) = focus
        && let Some(handle) = state.items.get(item)
    {
        handle.focus(window, cx);
        let scroll = state.scroll.clone();
        window.on_next_frame(move |window, _| {
            scroll.scroll_to_item(item);
            window.refresh();
        });
    }
}

fn thinking_model_option(
    t: Theme,
    id: (&'static str, usize),
    label: &str,
    active: bool,
) -> Stateful<Div> {
    let base = row();
    #[cfg(feature = "visual-tests")]
    let base = crate::ui::test_target(base, &format!("{}-{}", id.0, id.1));
    base.id(id)
        .role(Role::MenuItem)
        .aria_label(label.to_owned())
        .aria_selected(active)
        .flex_shrink_0()
        .min_h(px(30.))
        .px(px(8.))
        .py(px(5.))
        .gap(px(8.))
        .rounded(px(6.))
        .text_size(px(t.ui))
        .text_color(t.c("shell-ink"))
}

fn thinking_tick(t: Theme, active: bool) -> Div {
    div().w(px(14.)).flex_shrink_0().when(active, |el| {
        el.child(icon("Tick02Icon", 14., t.c("control-on")))
    })
}

fn thinking_label(value: &str) -> Div {
    div().flex_1().min_w_0().truncate().child(value.to_owned())
}

fn thinking_hint(t: Theme, value: &str) -> Div {
    div()
        .text_size(px(t.ui - 1.5))
        .line_height(px((t.ui - 1.5) * 1.4))
        .text_color(t.c("shell-faint"))
        .child(value.to_owned())
}

fn thinking_section(t: Theme, name: &str) -> Div {
    thinking_hint(t, name)
        .flex_shrink_0()
        .px(px(8.))
        .py(px(4.))
        .truncate()
}

fn thinking_model_title(model: &LightModelChoice) -> String {
    if model.provider
        && let Some(group) = &model.group
    {
        return format!("{group} · {}", model.name);
    }
    model.name.clone()
}

fn thinking_menu_title(model: &LightModelChoice, show_group: bool) -> String {
    if show_group
        && let Some(group) = &model.group
        && let Some(short) = model.name.strip_prefix(&format!("{group}/"))
        && !short.is_empty()
    {
        return short.to_owned();
    }
    model.name.clone()
}

fn thinking_model_trigger(
    this: &Workbench,
    agents: &[ThinkingAgent],
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let mut warning = None;
    let (lead, text) = if let Some((agent_id, model)) = thinking_pinned(this) {
        let info = agents.iter().find(|a| a.id == agent_id);
        let name = info.map_or(agent_id, |a| &a.name);
        let state = &this.live_settings.agents_extra.light;
        let source = state
            .sources
            .as_ref()
            .and_then(|list| list.iter().find(|a| a.id == agent_id));
        let found = source.and_then(|a| a.models.iter().find(|m| m.id == model));
        let title = found
            .map(thinking_model_title)
            .or_else(|| {
                info?
                    .models
                    .iter()
                    .find(|m| m.id == model)
                    .map(|m| m.name.clone())
            })
            .unwrap_or_else(|| model.to_owned());
        let listed = if state.sources.is_some() {
            source.is_some()
        } else {
            info.is_some_and(|a| a.can_be_light_task)
        };
        if !listed && (this.live.is_none() || this.live_settings.agents_overview.is_some()) {
            warning = Some(
                t.setting("general.thinkingTranslationModel.unavailableAgent")
                    .replace("{{agent}}", name),
            );
        } else if found.is_none() && source.is_some_and(|a| !a.models.is_empty()) {
            warning = Some(
                t.setting("general.thinkingTranslationModel.unavailableModel")
                    .replace("{{agent}}", name)
                    .replace("{{model}}", &title),
            );
        }
        (
            Some(agent_mark(agent_id, 15., t)),
            format!("{name} · {title}"),
        )
    } else {
        (
            None,
            t.setting("general.thinkingTranslationModel.follow")
                .to_owned(),
        )
    };
    col()
        .items_end()
        .gap(px(4.))
        .max_w_full()
        .when_some(warning, |el, msg| {
            el.child(
                thinking_hint(t, &msg)
                    .max_w(px(210.))
                    .text_color(t.c("danger")),
            )
        })
        .child(select_trigger_lead(
            t,
            "menu-thinking-model",
            this.settings.open_menu,
            lead,
            &text,
            cx,
        ))
}

fn thinking_model_sources(this: &Workbench, agents: &[ThinkingAgent]) -> Vec<LightAgentModels> {
    if this.live.is_some() {
        return this
            .live_settings
            .agents_extra
            .light
            .sources
            .clone()
            .unwrap_or_default();
    }
    agents
        .iter()
        .filter(|a| a.can_be_light_task && !a.disabled)
        .map(|a| LightAgentModels {
            id: a.id.clone(),
            failed: false,
            models: a
                .models
                .iter()
                .map(|model| LightModelChoice {
                    id: model.id.clone(),
                    name: model.name.clone(),
                    group: None,
                    provider: false,
                })
                .collect(),
        })
        .collect()
}

fn thinking_model_panel(
    this: &Workbench,
    source: &LightAgentModels,
    name: &str,
    narrow: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let current = thinking_pinned(this);
    let state = &this.live_settings.agents_extra.light;
    let multiple = source
        .models
        .windows(2)
        .any(|pair| pair[0].group != pair[1].group || pair[0].provider != pair[1].provider);
    let mut previous = None;
    let mut offset = usize::from(narrow);
    let positions = source
        .models
        .iter()
        .enumerate()
        .map(|(i, model)| {
            let group = model
                .group
                .as_deref()
                .filter(|_| multiple || model.provider)
                .map(|g| (g, model.provider));
            if group.is_some() && group != previous {
                offset += 1;
            }
            previous = group;
            i + offset
        })
        .collect::<Vec<_>>();
    let mut body = col()
        .id("agent-model-panel")
        .role(Role::Menu)
        .occlude()
        .overflow_y_scroll()
        .track_scroll(&state.scroll)
        .max_h(px(340.))
        .p(px(4.))
        .gap(px(2.))
        .rounded(px(10.))
        .bg(t.c("popover"))
        .shadow(crate::ui::elevated_card_shadow(t, t.c("shell-line-strong")))
        .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
            if matches!(e.keystroke.key.as_str(), "left" | "escape") {
                this.dismiss_model_panel(window, cx);
            } else {
                let state = &this.live_settings.agents_extra.light;
                let count = state.items.len();
                if count == 0 {
                    return;
                }
                let current = state
                    .items
                    .iter()
                    .position(|h| h.is_focused(window))
                    .unwrap_or_default();
                let next = match e.keystroke.key.as_str() {
                    "down" => (current + 1) % count,
                    "up" => (current + count - 1) % count,
                    "home" => 0,
                    "end" => count - 1,
                    _ => return,
                };
                if let Some(pos) = positions.get(next) {
                    state.scroll.scroll_to_item(*pos);
                }
                state.items[next].focus(window, cx);
                window.refresh();
            }
            window.prevent_default();
            cx.stop_propagation();
        }));
    if narrow {
        body = body.child(
            thinking_model_option(t, ("agent-model-back", 0), name, false)
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .hover(|s| s.bg(t.c("shell-hover")))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.dismiss_model_panel(window, cx);
                }))
                .child(icon("ArrowLeft01Icon", 14., t.c("shell-muted")))
                .child(thinking_label(name)),
        );
    }
    let mut previous = None;
    for (i, model) in source.models.iter().enumerate() {
        let group = model
            .group
            .as_deref()
            .filter(|_| multiple || model.provider);
        let key = group.map(|g| (g, model.provider));
        if key != previous
            && let Some(group) = group
        {
            body = body.child(thinking_section(t, group));
        }
        previous = key;
        let active = current == Some((&source.id, &model.id));
        let pick = (source.id.clone(), model.id.clone());
        let title = thinking_menu_title(model, group.is_some());
        body = body.child(
            thinking_model_option(t, ("agent-model-choice", i), &title, active)
                .when_some(state.items.get(i), |el, handle| el.track_focus(handle))
                .tab_stop(true)
                .cursor_pointer()
                .hover(|s| s.bg(t.c("shell-hover")))
                .focus_visible(|s| s.bg(t.c("shell-hover")))
                .child(thinking_tick(t, active))
                .child(thinking_label(&title))
                .on_click(cx.listener(move |this, _, window, cx| {
                    choose_thinking_model(this, Some(pick.clone()), window, cx)
                })),
        );
    }
    div().child(body)
}

fn thinking_model_menu(
    this: &Workbench,
    agents: &[ThinkingAgent],
    window: &Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let state = &this.live_settings.agents_extra.light;
    let narrow = window.viewport_size().width < px(256. + 308. + 16.);
    let current = thinking_pinned(this);
    let mut selected = 0usize;
    let follow_name = t.setting("general.thinkingTranslationModel.follow");
    let follow_hint = t.setting("general.thinkingTranslationModel.followHint");
    let follow_active = current.is_none();
    let mut items = vec![
        thinking_model_option(t, ("agent-model-mode", 0), follow_name, follow_active)
            .cursor_pointer()
            .hover(|s| s.bg(t.c("shell-hover")))
            .on_hover(cx.listener(|this, over, window, cx| {
                if *over {
                    this.dismiss_model_panel(window, cx);
                }
            }))
            .on_click(
                cx.listener(|this, _, window, cx| choose_thinking_model(this, None, window, cx)),
            )
            .child(thinking_tick(t, follow_active))
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .child(follow_name)
                    .child(thinking_hint(t, follow_hint)),
            ),
    ];
    let list = thinking_model_sources(this, agents);
    let waiting = state.pending.is_some();
    let hidden = if this.live.is_some() && state.sources.is_none() {
        Vec::new()
    } else {
        agents
            .iter()
            .filter(|a| !a.disabled && !list.iter().any(|s| s.id == a.id))
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
    };
    let mut panel = None;
    if !list.is_empty() || !hidden.is_empty() || waiting || state.error.is_some() {
        let title = t.setting("general.lightModel.pinned");
        items.push(
            col()
                .id("agent-model-pinned")
                .border_t(px(1.))
                .border_color(t.c("border-subtle"))
                .mt(px(4.))
                .pt(px(4.))
                .child(thinking_section(t, title)),
        );
        if waiting || state.error.is_some() {
            let text = state
                .error
                .as_deref()
                .unwrap_or(t.setting("general.lightModel.reading"));
            items.push(
                div().id("agent-model-wait").px(px(8.)).py(px(4.)).child(
                    thinking_hint(t, text)
                        .when(state.error.is_some(), |el| el.text_color(t.c("danger"))),
                ),
            );
        } else {
            for (i, source) in list.iter().enumerate() {
                let Some(agent) = agents.iter().find(|a| a.id == source.id && !a.disabled) else {
                    continue;
                };
                let active = current.is_some_and(|(id, _)| id == agent.id);
                let open = state.agent.as_ref() == Some(&agent.id) && !source.models.is_empty();
                if open {
                    panel = Some(thinking_model_panel(this, source, &agent.name, narrow, cx));
                }
                if active {
                    selected = items.len();
                }
                let entry =
                    thinking_model_option(t, ("agent-model-source", i), &agent.name, active)
                        .child(agent_mark(&agent.id, 15., t))
                        .child(thinking_label(&agent.name));
                if source.models.is_empty() {
                    let text = if source.failed {
                        t.tr("Read failed", "读取失败")
                    } else {
                        t.setting("general.lightModel.noModels")
                    };
                    items.push(entry.opacity(0.6).child(thinking_hint(t, text)).on_hover(
                        cx.listener(|this, over, window, cx| {
                            if *over {
                                this.dismiss_model_panel(window, cx);
                            }
                        }),
                    ));
                    continue;
                }
                let id = agent.id.clone();
                let hover = id.clone();
                let key = id.clone();
                let count = source.models.len();
                let initial = source
                    .models
                    .iter()
                    .position(|m| current == Some((&id, &m.id)))
                    .unwrap_or(0);
                items.push(
                    entry
                        .aria_expanded(open)
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .when(open, |s| s.bg(t.c("shell-hover")))
                        .on_hover(cx.listener(move |this, over, window, cx| {
                            if *over && !narrow {
                                show_thinking_agent(this, &hover, count, None, window, cx);
                            }
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            show_thinking_agent(this, &id, count, Some(initial), window, cx)
                        }))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "right" {
                                show_thinking_agent(this, &key, count, Some(initial), window, cx);
                                window.prevent_default();
                                cx.stop_propagation();
                            }
                        }))
                        .child(icon("ArrowRight01Icon", 14., t.c("shell-faint"))),
                );
            }
            if !hidden.is_empty() {
                let note = t.setting("general.lightModel.hiddenAgentsNote");
                let names = hidden.join(if t.zh { "、" } else { ", " });
                let summary = t
                    .setting("general.lightModel.hiddenAgentsList")
                    .replace("{{agents}}", &names);
                items.push(
                    col()
                        .id("agent-model-hidden")
                        .p(px(8.))
                        .gap(px(2.))
                        .child(thinking_hint(t, note))
                        .child(thinking_hint(t, &summary).truncate()),
                );
            }
        }
    }
    select::menu_with_panel(t, "agent-thinking-model-opt", items, selected, panel, cx)
}

fn usage_indicators(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let mut options = row().flex_wrap().gap(px(6.));
    // Preserve the old reset preference on disk. The tray now decides when
    // to display the reset time from the plan's exhausted state.
    for (i, label) in [
        t.setting("usage:settings.indicators.context"),
        t.setting("usage:settings.indicators.quota"),
    ]
    .into_iter()
    .enumerate()
    {
        let on = this.settings.usage_composer_pills[i];
        options = options.child(
            row()
                .id(("usage-indicator", i))
                .role(Role::Button)
                .aria_label(label)
                .aria_toggled(on.into())
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                .cursor_pointer()
                .rounded_full()
                .px(px(10.))
                .h(px(28.))
                .gap(px(5.))
                .text_size(px(t.ui - 1.))
                .border(px(0.5))
                .border_color(t.c(if on { "control-on" } else { "border-default" }))
                .bg(t.c(if on { "control-on-tint" } else { "shell-card" }))
                .text_color(t.c(if on { "control-on" } else { "shell-ink" }))
                .hover(|s| s.border_color(t.c("control-on")))
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.settings.usage_composer_pills[i] = !on;
                    app.sync_live_settings(cx);
                    cx.notify();
                }))
                .when(on, |s| s.child(icon("Tick02Icon", 13., t.c("control-on"))))
                .child(label),
        );
    }
    options
}

pub(crate) fn render_conversation_page(
    this: &mut Workbench,
    title_input: &Entity<InputState>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    prepare_thinking_models(this, this.live.is_some(), cx);
    let thinking_agents = thinking_agents(this);
    let t = this.theme;
    let flashed = this.settings.row_state();
    let open_menu = this.settings.open_menu;

    let title_input_box = row()
        .h(px(34.))
        .px(px(10.))
        .rounded(px(8.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(
            Input::new(title_input)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .px_0()
                .py_0()
                .w_full()
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink")),
        );

    let mod_enter = if cfg!(target_os = "macos") {
        "⌘ Enter"
    } else {
        "Ctrl+Enter"
    };

    let send_seg = segmented(
        t,
        "seg-send-key",
        this.settings.send_with_enter,
        &[(true, "Enter"), (false, mod_enter)],
        cx,
        |this, val, _, cx| {
            this.settings.send_with_enter = val;
            this.composer.set_submit_on_enter(val, cx);
            cx.notify();
        },
    );

    let running_seg = segmented(
        t,
        "seg-while-running",
        this.settings.queue_while_running,
        &[
            (true, t.setting("general.runningSend.queue")),
            (false, t.setting("general.runningSend.steer")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.queue_while_running = val;
            cx.notify();
        },
    );

    let thinking_opts = thinking_mode_options(t);
    let thinking_seg = segmented(
        t,
        "seg-thinking-mode",
        normalize_thinking_mode(this.settings.thinking_mode),
        &thinking_opts,
        cx,
        |this, val, _, cx| {
            this.settings.thinking_mode = val;
            cx.notify();
        },
    );

    let width_seg = segmented(
        t,
        "seg-conv-width",
        this.settings.conversation_width,
        &[
            (1usize, t.setting("appearance.conversationWidth.standard")),
            (2, t.setting("appearance.conversationWidth.wide")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.conversation_width = val;
            this.layout.thread_width = None;
            cx.notify();
        },
    );

    let list_options = [
        (0usize, t.setting("general.newSessionList.sessions"), None),
        (1, t.setting("general.newSessionList.artifacts"), None),
        (2, t.setting("general.newSessionList.off"), None),
    ];
    let list = this.settings.new_session_list;
    let new_list = select_trigger(
        t,
        "menu-new-session-list",
        this.settings.open_menu,
        None,
        list_options[list].1,
        cx,
    );

    let expand_tools_seg = segmented(
        t,
        "seg-auto-expand-tools",
        this.settings.auto_expand_tools_mode,
        &[
            (0usize, t.setting("general.autoExpandTools.none")),
            (1, t.setting("general.autoExpandTools.failed")),
            (2, t.setting("general.autoExpandTools.all")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.auto_expand_tools_mode = val;
            this.settings.auto_expand_tools = val == 2;
            cx.notify();
        },
    );

    let expand_depth_seg = super::controls::segmented_enabled(
        t,
        "seg-auto-expand-depth",
        this.settings.auto_expand_depth,
        &[
            (0usize, t.setting("general.autoExpandDepth.groups")),
            (1, t.setting("general.autoExpandDepth.details")),
            (2, t.setting("general.autoExpandDepth.full")),
        ],
        this.settings.auto_expand_tools_mode != 0,
        cx,
        |this, val, _, cx| {
            this.settings.auto_expand_depth = val;
            cx.notify();
        },
    );

    let board_place_seg = segmented(
        t,
        "seg-board-place",
        this.settings.board_placement_floating,
        &[
            (true, t.setting("conversation.boardPlacement.floating")),
            (false, t.setting("conversation.boardPlacement.side")),
        ],
        cx,
        |this, val, _, cx| {
            this.set_board_placement(val, cx);
        },
    );

    let new_board_seg = segmented(
        t,
        "seg-new-board",
        this.settings.new_session_board,
        &[
            (0usize, t.setting("conversation.newSessionBoard.off")),
            (1, t.setting("conversation.newSessionBoard.wide")),
            (2, t.setting("conversation.newSessionBoard.last")),
        ],
        cx,
        |this, val, _, cx| {
            this.set_new_session_board(val, cx);
        },
    );

    let no_translate_agent = this
        .live_settings
        .agents_overview
        .as_ref()
        .is_some_and(|ov| {
            !ov.agents
                .iter()
                .any(|a| a.can_be_light_task && !a.disabled && a.state == "available")
        });
    let auto_translate_desc = if no_translate_agent {
        format!(
            "{} ({})",
            t.setting("conversation.autoTranslateThoughts.description"),
            t.setting("conversation.autoTranslateThoughts.noAgent")
        )
    } else {
        t.setting("conversation.autoTranslateThoughts.description")
            .to_owned()
    };

    let idle_archive = this.session_controls.idle_archive.clone();
    let idle_waiting = idle_archive.waiting();
    let idle_counting = idle_archive.counting_days.is_some();
    let idle_off_label = t.setting("conversation.archiveInactive.off").to_owned();
    let idle_day_labels: Vec<(Option<u16>, String)> = std::iter::once((None, idle_off_label))
        .chain(IDLE_ARCHIVE_DAYS.into_iter().map(|d| {
            (
                Some(d),
                t.setting("conversation.archiveInactive.days")
                    .replace("{{days}}", &d.to_string()),
            )
        }))
        .collect();
    let idle_current_label = idle_day_labels
        .iter()
        .find(|(v, _)| *v == idle_archive.days)
        .map_or_else(
            || t.setting("conversation.archiveInactive.off").to_owned(),
            |(_, label)| label.clone(),
        );
    let idle_menu_opts: Vec<(Option<u16>, &str, Option<&str>)> = idle_day_labels
        .iter()
        .map(|(v, label)| (*v, label.as_str(), None))
        .collect();
    let idle_desc = if let Some(err) = idle_archive.error.clone() {
        err
    } else if idle_waiting && let Some(days) = idle_archive.days {
        t.setting("conversation.archiveInactive.waiting")
            .replace("{{days}}", &days.to_string())
    } else {
        t.setting("conversation.archiveInactive.description")
            .to_owned()
    };
    let idle_trigger = select_trigger(
        t,
        "menu-conv-archive-inactive",
        this.settings.open_menu,
        None,
        &idle_current_label,
        cx,
    );
    let idle_controls = row()
        .gap(px(8.))
        .when(idle_waiting && !idle_counting, |r| {
            let pending_days = idle_archive.days;
            r.child(secondary_btn_small(
                t,
                "btn-conv-archive-inactive-review",
                t.setting("conversation.archiveInactive.review"),
                None,
                cx,
                move |this, _, cx| {
                    if pending_days.is_some() {
                        this.choose_idle_archive_days(pending_days, cx);
                    }
                },
            ))
        })
        .child(idle_trigger);

    col()
        .child(page_header(
            t,
            t.setting("sections.conversation"),
            t.setting("pages.conversation"),
        ))
        .child(first_group_head(
            t,
            t.setting("conversation.groups.composer"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "conv-send-key",
                    flashed,
                    true,
                    t.setting("general.sendKey.name"),
                    Some(if this.settings.send_with_enter {
                        t.setting("general.sendKey.descriptionEnter")
                    } else {
                        t.setting("general.sendKey.descriptionModEnter")
                    }),
                    send_seg,
                ))
                .child(setting_row(
                    t,
                    "conv-running-behavior",
                    flashed,
                    false,
                    t.setting("general.runningSend.name"),
                    Some(t.setting("general.runningSend.description")),
                    running_seg,
                ))
                .child(setting_row(
                    t,
                    "conv-restore-cancelled",
                    flashed,
                    false,
                    t.setting("conversation.restorePromptOnCancel.name"),
                    Some(t.setting("conversation.restorePromptOnCancel.description")),
                    switch_btn(
                        t,
                        "sw-restore-cancel",
                        this.settings.restore_cancelled_prompt,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.restore_cancelled_prompt =
                                !this.settings.restore_cancelled_prompt;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "conv-restore-attachments",
                    flashed,
                    false,
                    t.setting("conversation.restoreAttachmentsOnCancel.name"),
                    Some(if this.settings.restore_cancelled_prompt {
                        t.setting("conversation.restoreAttachmentsOnCancel.description")
                    } else {
                        t.setting("conversation.restoreAttachmentsOnCancel.descriptionDisabled")
                    }),
                    switch_btn(
                        t,
                        "sw-restore-attachments",
                        this.settings.restore_cancelled_attachments,
                        !this.settings.restore_cancelled_prompt,
                        cx,
                        |this, _, cx| {
                            this.settings.restore_cancelled_attachments =
                                !this.settings.restore_cancelled_attachments;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "conv-new-session-list",
                    flashed,
                    false,
                    t.setting("general.newSessionList.name"),
                    Some(t.setting("general.newSessionList.description")),
                    new_list,
                ))
                .when(
                    this.settings.open_menu == Some("menu-new-session-list"),
                    |card| {
                        card.child(inline_select_menu(
                            t,
                            "menu-new-session-list-opt",
                            list,
                            &list_options,
                            cx,
                            |this, choice, _, cx| {
                                this.settings.new_session_list = choice;
                                cx.notify();
                            },
                        ))
                    },
                )
                .child(setting_row(
                    t,
                    "usage-indicators",
                    flashed,
                    false,
                    t.setting("usage:settings.indicators.name"),
                    Some(t.setting("usage:settings.indicators.description")),
                    usage_indicators(this, cx),
                ))
                .child(setting_row(
                    t,
                    "agents-prompt-suggestions",
                    flashed,
                    false,
                    t.setting("general.promptSuggestions.name"),
                    Some(t.setting("general.promptSuggestions.description")),
                    switch_btn(
                        t,
                        "sw-prompt-suggest",
                        this.settings.prompt_suggestions,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.prompt_suggestions = !this.settings.prompt_suggestions;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                )),
        )
        .child(group_head(
            t,
            t.setting("conversation.groups.display"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "conv-thinking-blocks",
                    flashed,
                    true,
                    t.setting("general.thoughtExpand.name"),
                    Some(t.setting("general.thoughtExpand.description")),
                    thinking_seg,
                ))
                .child(setting_row(
                    t,
                    "agents-thinking-model",
                    flashed,
                    false,
                    t.setting("general.thinkingTranslationModel.name"),
                    Some(t.setting("general.thinkingTranslationModel.description")),
                    thinking_model_trigger(this, &thinking_agents, cx),
                ))
                .when(open_menu == Some("menu-thinking-model"), |el| {
                    el.child(thinking_model_menu(this, &thinking_agents, window, cx))
                })
                .child(setting_row(
                    t,
                    "conv-auto-translate-thoughts",
                    flashed,
                    false,
                    t.setting("conversation.autoTranslateThoughts.name"),
                    Some(auto_translate_desc.as_str()),
                    switch_btn(
                        t,
                        "sw-auto-translate-thoughts",
                        this.settings.auto_translate_thoughts,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.auto_translate_thoughts =
                                !this.settings.auto_translate_thoughts;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "conv-tool-expand",
                    flashed,
                    false,
                    t.setting("general.autoExpandTools.name"),
                    Some(t.setting("general.autoExpandTools.description")),
                    expand_tools_seg,
                ))
                .child(setting_row(
                    t,
                    "conv-tool-depth",
                    flashed,
                    false,
                    t.setting("general.autoExpandDepth.name"),
                    Some(if this.settings.auto_expand_tools_mode != 0 {
                        t.setting("general.autoExpandDepth.description")
                    } else {
                        t.setting("general.autoExpandDepth.descriptionDisabled")
                    }),
                    expand_depth_seg,
                ))
                .child(setting_row(
                    t,
                    "conv-collapse-finished",
                    flashed,
                    false,
                    t.setting("general.autoCollapseAfterTurn.name"),
                    Some(t.setting("general.autoCollapseAfterTurn.description")),
                    switch_btn(
                        t,
                        "sw-collapse-done",
                        this.settings.collapse_after_turn,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.collapse_after_turn = !this.settings.collapse_after_turn;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "conv-outline-summaries",
                    flashed,
                    false,
                    t.setting("general.outlineSummaries.name"),
                    Some(t.setting("general.outlineSummaries.description")),
                    switch_btn(
                        t,
                        "sw-outline-summaries",
                        this.settings.outline_summaries,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.outline_summaries = !this.settings.outline_summaries;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "conv-web-previews",
                    flashed,
                    false,
                    t.setting("general.webLinkPreviews.name"),
                    Some(t.setting("general.webLinkPreviews.description")),
                    switch_btn(
                        t,
                        "sw-web-previews",
                        this.settings.web_link_previews,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.web_link_previews = !this.settings.web_link_previews;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "conv-code-layout",
                    flashed,
                    false,
                    t.setting("appearance.conversationWidth.name"),
                    Some(t.setting("appearance.conversationWidth.description")),
                    width_seg,
                ))
                .child(setting_row(
                    t,
                    "conv-wrap-code",
                    flashed,
                    false,
                    t.setting("appearance.codeBlockWrap.name"),
                    Some(t.setting("appearance.codeBlockWrap.description")),
                    switch_btn(
                        t,
                        "sw-wrap-code",
                        this.settings.wrap_code_blocks,
                        false,
                        cx,
                        |this, window, cx| {
                            this.settings.wrap_code_blocks = !this.settings.wrap_code_blocks;
                            this.thread.code_wrap.clear();
                            this.apply_theme(window, cx);
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "conv-expand-code",
                    flashed,
                    false,
                    t.setting("appearance.codeBlockExpand.name"),
                    Some(t.setting("appearance.codeBlockExpand.description")),
                    switch_btn(
                        t,
                        "sw-expand-code",
                        this.settings.expand_long_code_blocks,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.expand_long_code_blocks =
                                !this.settings.expand_long_code_blocks;
                            cx.notify();
                        },
                    ),
                )),
        )
        .child(group_head(
            t,
            t.setting("conversation.groups.sessionTitles"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "agents-auto-title",
                    flashed,
                    true,
                    t.setting("general.sessionTitles.name"),
                    Some(t.setting("general.sessionTitles.description")),
                    switch_btn(
                        t,
                        "sw-auto-titles",
                        this.settings.auto_session_titles,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.auto_session_titles = !this.settings.auto_session_titles;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_block_row(
                    t,
                    ("agents-title-rules", flashed, false),
                    (
                        t.setting("general.sessionTitleConstraints.name"),
                        Some(t.setting("general.sessionTitleConstraints.description")),
                    ),
                    None,
                    title_input_box,
                ))
                .child(setting_row(
                    t,
                    "agents-localize-titles",
                    flashed,
                    false,
                    t.setting("general.localizeUpstreamTitles.name"),
                    Some(if this.settings.auto_session_titles {
                        t.setting("general.localizeUpstreamTitles.description")
                    } else {
                        t.setting("general.localizeUpstreamTitles.descriptionDisabled")
                    }),
                    switch_btn(
                        t,
                        "sw-localize-titles",
                        this.settings.localize_upstream_titles,
                        !this.settings.auto_session_titles,
                        cx,
                        |this, _, cx| {
                            this.settings.localize_upstream_titles =
                                !this.settings.localize_upstream_titles;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                )),
        )
        .child(group_head(
            t,
            t.setting("conversation.groups.board"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "conv-board-placement",
                    flashed,
                    true,
                    t.setting("conversation.boardPlacement.name"),
                    Some(t.setting("conversation.boardPlacement.description")),
                    board_place_seg,
                ))
                .child(setting_row(
                    t,
                    "conv-board-autohide",
                    flashed,
                    false,
                    t.setting("conversation.autoHideFloatingBoard.name"),
                    Some(if this.settings.board_placement_floating {
                        t.setting("conversation.autoHideFloatingBoard.description")
                    } else {
                        t.setting("conversation.autoHideFloatingBoard.descriptionDisabled")
                    }),
                    switch_btn(
                        t,
                        "sw-board-autohide",
                        this.settings.auto_hide_floating_board,
                        !this.settings.board_placement_floating,
                        cx,
                        |this, _, cx| {
                            this.set_auto_hide_floating_board(
                                !this.settings.auto_hide_floating_board,
                                cx,
                            );
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "conv-board-new-session",
                    flashed,
                    false,
                    t.setting("conversation.newSessionBoard.name"),
                    Some(t.setting("conversation.newSessionBoard.description")),
                    new_board_seg,
                )),
        )
        .child(group_head(
            t,
            t.setting("conversation.groups.question"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "conv-guided-questions",
            flashed,
            true,
            t.setting("conversation.guidedQuestions.name"),
            Some(t.setting("conversation.guidedQuestions.description")),
            switch_btn(
                t,
                "sw-guided-q",
                this.settings.guided_questions,
                false,
                cx,
                |this, _, cx| {
                    this.settings.guided_questions = !this.settings.guided_questions;
                    this.refresh_question_steps();
                    cx.notify();
                },
            ),
        )))
        .child(group_head(
            t,
            t.setting("conversation.groups.archive"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "conv-archive-inactive",
                    flashed,
                    true,
                    t.setting("conversation.archiveInactive.name"),
                    Some(idle_desc.as_str()),
                    idle_controls,
                ))
                .when(
                    this.settings.open_menu == Some("menu-conv-archive-inactive") && !idle_counting,
                    |c| {
                        c.child(inline_select_menu(
                            t,
                            "menu-conv-archive-inactive-opt",
                            idle_archive.days,
                            &idle_menu_opts,
                            cx,
                            |this, choice, _, cx| {
                                this.choose_idle_archive_days(choice, cx);
                            },
                        ))
                    },
                ),
        )
}

mod notifications;
mod visibility;

pub(crate) use notifications::render_notifications_page;

#[cfg(test)]
mod tests {
    use super::{
        CloseBehavior, normalize_thinking_mode, sidebar_page_pill_visible, thinking_mode_options,
    };
    use crate::{Page, sidebar::SIDEBAR_PAGES, ui::Theme};

    #[test]
    fn close_behavior_matches_shared_three_way_semantics() {
        // Default (background=false, remote=false) quits even when minimizeOnClose is set.
        assert_eq!(
            CloseBehavior::effective(false, false, true, false),
            CloseBehavior::Quit
        );
        assert_eq!(
            CloseBehavior::effective(false, true, true, false),
            CloseBehavior::Quit
        );
        // Background + tray hides; background + minimizeOnClose minimizes.
        assert_eq!(
            CloseBehavior::effective(true, false, true, false),
            CloseBehavior::Hide
        );
        assert_eq!(
            CloseBehavior::effective(true, true, true, false),
            CloseBehavior::Minimize
        );
        // Missing tray icon falls back to minimize so the user is never stranded.
        assert_eq!(
            CloseBehavior::effective(true, false, false, false),
            CloseBehavior::Minimize
        );
        // Remote access prevents quitting and falls back to hide or minimize.
        assert_eq!(
            CloseBehavior::effective(false, false, true, true),
            CloseBehavior::Hide
        );
        assert_eq!(
            CloseBehavior::effective(false, true, true, true),
            CloseBehavior::Minimize
        );
        assert_eq!(
            CloseBehavior::effective(false, false, false, true),
            CloseBehavior::Minimize
        );
    }

    #[test]
    fn live_sidebar_pills_show_only_persisted_live_pages() {
        let live_pages: Vec<Page> = SIDEBAR_PAGES
            .into_iter()
            .enumerate()
            .filter_map(|(idx, page)| sidebar_page_pill_visible(idx, true).then_some(page))
            .collect();
        assert_eq!(
            live_pages,
            vec![
                Page::Overview,
                Page::Artifacts,
                Page::Routines,
                Page::Marketplace,
                Page::Usage,
                Page::RemoteDesktop,
            ]
        );
        let preview_pages: Vec<Page> = SIDEBAR_PAGES
            .into_iter()
            .enumerate()
            .filter_map(|(idx, page)| sidebar_page_pill_visible(idx, false).then_some(page))
            .collect();
        assert_eq!(preview_pages, live_pages);
    }

    #[test]
    fn thinking_modes_match_the_two_shared_states_in_both_languages() {
        let t = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        assert_eq!(
            thinking_mode_options(t),
            [(2, "Collapsed"), (1, "Expanded")]
        );
        assert_eq!(
            thinking_mode_options(Theme { zh: true, ..t }),
            [(2, "折叠"), (1, "展开")]
        );
        assert_eq!(normalize_thinking_mode(0), 2);
        assert_eq!(normalize_thinking_mode(1), 1);
        assert_eq!(normalize_thinking_mode(2), 2);
        assert_eq!(normalize_thinking_mode(usize::MAX), 2);
    }
}
