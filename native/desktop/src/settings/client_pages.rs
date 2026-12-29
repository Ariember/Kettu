use gpui::{AnyElement, Context, Div, Entity, Focusable, Role, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputState};

use crate::{
    Workbench,
    session_controls::IDLE_ARCHIVE_DAYS,
    ui::{Theme, col, icon, row},
};

use super::{
    CloseBehavior, LanguagePref, ModelLinePart, ModelLineSource, Settings,
    agents_page::models,
    controls::{
        card, cn_flag, first_group_head, group_head, inline_select_menu,
        inline_select_menu_enabled, inline_select_menu_lead, page_header, secondary_btn_small,
        segmented, select_trigger, select_trigger_lead, setting_block_row, setting_row, switch_btn,
        us_flag,
    },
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

fn normalize_reply_cards_mode(mode: &str) -> &'static str {
    match mode {
        "ask" => "ask",
        "off" => "off",
        _ => "auto",
    }
}

fn reply_cards_options(t: Theme) -> [(&'static str, &'static str); 3] {
    [
        ("auto", t.setting("general.replyCards.auto")),
        ("ask", t.setting("general.replyCards.ask")),
        ("off", t.setting("general.replyCards.off")),
    ]
}

impl Settings {
    pub(super) fn client_edit_composing(&self, window: &Window, cx: &gpui::App) -> bool {
        [self.tray_hex_input(), self.shortcuts.filter_input()]
            .into_iter()
            .flatten()
            .any(|input| {
                let field = input.read(cx);
                field.focus_handle(cx).is_focused(window) && field.is_composing()
            })
    }

    pub(super) fn cancel_client_edit(&mut self, window: &mut Window, cx: &mut gpui::App) -> bool {
        if self.recording_shortcut() || self.open_menu.is_some() || self.host_picker_open {
            return false;
        }
        match self.section {
            super::SectionId::Appearance => self.cancel_tray_edit(window, cx),
            super::SectionId::Shortcuts => {
                let Some(input) = self.shortcuts.filter_input() else {
                    return false;
                };
                let field = input.read(cx);
                if !field.focus_handle(cx).is_focused(window) || field.value().is_empty() {
                    return false;
                }
                input.update(cx, |state, cx| state.clean(window, cx));
                true
            }
            _ => false,
        }
    }

    pub(crate) fn running_send(&self) -> &'static str {
        if self.quick_reply_while_running {
            "quickReply"
        } else if self.queue_while_running {
            "queue"
        } else {
            "steer"
        }
    }

    pub(crate) fn set_running_send(&mut self, value: &str) {
        self.quick_reply_while_running = value == "quickReply";
        self.queue_while_running = !matches!(value, "steer" | "quickReply");
    }

    fn conversation_row_visible(&self, row: &str) -> bool {
        match row {
            "conv-restore-attachments" => self.restore_cancelled_prompt,
            "conv-tool-depth" => self.auto_expand_tools_mode != 0,
            "conv-board-autohide" => self.board_placement_floating,
            "conv-model-line-source" => self.model_line.visible(ModelLinePart::Source),
            _ => true,
        }
    }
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
    if this.live.is_some()
        && this.live_settings.agents_overview.is_none()
        && this.live_settings.agents_overview_token.is_none()
        && !this.live_settings.agents_overview_failed
    {
        this.refresh_live_agents_overview(cx);
    }
    models::prepare(this, models::Target::Thinking, cx);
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

    let running_send = this.settings.running_send();
    let running_desc = match running_send {
        "quickReply" => t.setting("general.runningSend.descriptionQuickReply"),
        "steer" => t.setting("general.runningSend.descriptionSteer"),
        _ => t.setting("general.runningSend.descriptionQueue"),
    };
    let running_seg = segmented(
        t,
        "seg-while-running",
        running_send,
        &[
            ("queue", t.setting("general.runningSend.queue")),
            ("steer", t.setting("general.runningSend.steer")),
            ("quickReply", t.setting("general.runningSend.quickReply")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.set_running_send(val);
            this.sync_live_settings(cx);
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

    let reply_cards_opts = reply_cards_options(t);
    let reply_cards_seg = segmented(
        t,
        "seg-reply-cards",
        normalize_reply_cards_mode(&this.settings.reply_cards),
        &reply_cards_opts,
        cx,
        |this, val, _, cx| {
            this.settings.reply_cards = val.to_owned();
            this.sync_live_settings(cx);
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

    let expand_depth_seg = segmented(
        t,
        "seg-auto-expand-depth",
        this.settings.auto_expand_depth,
        &[
            (0usize, t.setting("general.autoExpandDepth.groups")),
            (1, t.setting("general.autoExpandDepth.details")),
            (2, t.setting("general.autoExpandDepth.full")),
        ],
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
                    Some(running_desc),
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
                .when(
                    this.settings
                        .conversation_row_visible("conv-restore-attachments"),
                    |card| {
                        card.child(setting_row(
                            t,
                            "conv-restore-attachments",
                            flashed,
                            false,
                            t.setting("conversation.restoreAttachmentsOnCancel.name"),
                            Some(t.setting("conversation.restoreAttachmentsOnCancel.description")),
                            switch_btn(
                                t,
                                "sw-restore-attachments",
                                this.settings.restore_cancelled_attachments,
                                false,
                                cx,
                                |this, _, cx| {
                                    this.settings.restore_cancelled_attachments =
                                        !this.settings.restore_cancelled_attachments;
                                    cx.notify();
                                },
                            ),
                        ))
                    },
                )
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
                .child(model_line::row_control(this, window, cx))
                .when(
                    this.settings
                        .conversation_row_visible("conv-model-line-source"),
                    |card| {
                        card.child(setting_row(
                            t,
                            "conv-model-line-source",
                            flashed,
                            false,
                            t.setting("conversation.modelLineSource.name"),
                            Some(t.setting("conversation.modelLineSource.description")),
                            segmented(
                                t,
                                "seg-model-line-source",
                                this.settings.model_line.source,
                                &[
                                    (
                                        ModelLineSource::Nearest,
                                        t.setting("conversation.modelLineSource.nearest"),
                                    ),
                                    (
                                        ModelLineSource::Full,
                                        t.setting("conversation.modelLineSource.full"),
                                    ),
                                ],
                                cx,
                                |this, source, _, cx| {
                                    this.settings.model_line.source = source;
                                    this.sync_live_settings(cx);
                                    cx.notify();
                                },
                            ),
                        ))
                    },
                )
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
                    models::trigger(this, models::Target::Thinking, cx),
                ))
                .when(open_menu == Some("menu-thinking-model"), |el| {
                    el.child(models::menu(this, models::Target::Thinking, window, cx))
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
                .when(
                    this.settings.conversation_row_visible("conv-tool-depth"),
                    |card| {
                        card.child(setting_row(
                            t,
                            "conv-tool-depth",
                            flashed,
                            false,
                            t.setting("general.autoExpandDepth.name"),
                            Some(t.setting("general.autoExpandDepth.description")),
                            expand_depth_seg,
                        ))
                    },
                )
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
                    "conv-reply-cards",
                    flashed,
                    false,
                    t.setting("general.replyCards.name"),
                    Some(t.setting("general.replyCards.description")),
                    reply_cards_seg,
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
                .when(
                    this.settings
                        .conversation_row_visible("conv-board-autohide"),
                    |card| {
                        card.child(setting_row(
                            t,
                            "conv-board-autohide",
                            flashed,
                            false,
                            t.setting("conversation.autoHideFloatingBoard.name"),
                            Some(t.setting("conversation.autoHideFloatingBoard.description")),
                            switch_btn(
                                t,
                                "sw-board-autohide",
                                this.settings.auto_hide_floating_board,
                                false,
                                cx,
                                |this, _, cx| {
                                    this.set_auto_hide_floating_board(
                                        !this.settings.auto_hide_floating_board,
                                        cx,
                                    );
                                },
                            ),
                        ))
                    },
                )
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

pub(crate) mod model_line;
mod notifications;
mod visibility;

pub(crate) use notifications::render_notifications_page;

#[cfg(test)]
mod tests {
    use super::{
        CloseBehavior, normalize_reply_cards_mode, normalize_thinking_mode, reply_cards_options,
        sidebar_page_pill_visible, thinking_mode_options,
    };
    use crate::{Page, sidebar::SIDEBAR_PAGES, ui::Theme};

    #[test]
    fn running_send_preserves_three_distinct_modes_when_switching() {
        let mut settings = super::Settings::default();
        assert_eq!(settings.running_send(), "queue");
        for (mode, queue, quick) in [
            ("quickReply", false, true),
            ("steer", false, false),
            ("quickReply", false, true),
            ("queue", true, false),
        ] {
            settings.set_running_send(mode);
            assert_eq!(settings.running_send(), mode);
            assert_eq!(settings.queue_while_running, queue);
            assert_eq!(settings.quick_reply_while_running, quick);
        }
    }

    #[test]
    fn conversation_search_and_page_share_conditional_rows() {
        let mut settings = super::Settings::default();
        assert!(!settings.conversation_row_visible("conv-restore-attachments"));
        assert!(!settings.conversation_row_visible("conv-tool-depth"));
        assert!(settings.conversation_row_visible("conv-board-autohide"));
        assert!(settings.conversation_row_visible("conv-model-line-source"));
        settings.restore_cancelled_prompt = true;
        settings.auto_expand_tools_mode = 1;
        settings.board_placement_floating = false;
        settings
            .model_line
            .hidden
            .push(super::ModelLinePart::Source);
        assert!(settings.conversation_row_visible("conv-restore-attachments"));
        assert!(settings.conversation_row_visible("conv-tool-depth"));
        assert!(!settings.conversation_row_visible("conv-board-autohide"));
        assert!(!settings.conversation_row_visible("conv-model-line-source"));
    }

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

    #[test]
    fn reply_cards_modes_match_the_three_shared_states_in_both_languages() {
        let t = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        assert_eq!(
            reply_cards_options(t),
            [("auto", "Auto"), ("ask", "When asked"), ("off", "Off")]
        );
        assert_eq!(
            reply_cards_options(Theme { zh: true, ..t }),
            [("auto", "自动"), ("ask", "按需"), ("off", "关闭")]
        );
        assert_eq!(normalize_reply_cards_mode("auto"), "auto");
        assert_eq!(normalize_reply_cards_mode("ask"), "ask");
        assert_eq!(normalize_reply_cards_mode("off"), "off");
        assert_eq!(normalize_reply_cards_mode(""), "auto");
        assert_eq!(normalize_reply_cards_mode("unknown"), "auto");
    }
}
