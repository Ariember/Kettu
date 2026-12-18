use gpui::{
    AnyElement, Context, Div, FontWeight, SharedString, WindowAppearance, div, prelude::*, px,
};

use crate::{
    Page, Workbench,
    ui::{Theme, col, icon, row},
};

use super::{
    ColorMode, EffortLevel, EffortStyle, FontScale, LanguagePref, SubPage,
    controls::{
        PillTone, card, cn_flag, danger_btn, first_group_head, ghost_btn, group_head,
        inline_select_menu, inline_select_menu_lead, nav_row, page_header, primary_btn,
        secondary_btn, segmented, select_trigger, select_trigger_lead, setting_block_row,
        setting_row, status_pill, subpage_header, switch_btn, us_flag,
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
    let sys_label = if t.zh {
        format!("跟随系统（{sys_name}）")
    } else {
        format!("System ({sys_name})")
    };

    let current_lang_label = lang.label(&sys_label);
    let lang_opts = [
        LanguagePref::System,
        LanguagePref::English,
        LanguagePref::Chinese,
    ]
    .map(|pref| (pref, pref.label(&sys_label), None));

    let launch = this.settings.launch_at_login;
    let restore = this.settings.restore_last_session;
    let auto_resume = this.settings.auto_resume_after_update;
    let keep_tray = this.settings.keep_in_tray || this.settings.remote_access;
    let remote_locks_tray = this.settings.remote_access;
    let confirm_quit = this.settings.confirm_quit;

    let tray_desc = if remote_locks_tray {
        t.tr("On while remote access is on.", "远程访问开启时保持开启。")
    } else if cfg!(target_os = "macos") {
        t.tr(
            "Keeps sessions and routines running in the menu bar after you close the window.",
            "关闭窗口后，会话和定时任务在菜单栏中继续运行。",
        )
    } else if cfg!(target_os = "windows") {
        t.tr(
            "Keeps sessions and routines running in the notification area after you close the window.",
            "关闭窗口后，会话和定时任务在通知区域中继续运行。",
        )
    } else {
        t.tr(
            "Keeps sessions and routines running in the system tray after you close the window.",
            "关闭窗口后，会话和定时任务在系统托盘中继续运行。",
        )
    };

    col()
        .child(page_header(
            t,
            t.tr("General", "通用"),
            t.tr(
                "The interface language, and how Kettu starts and quits.",
                "界面语言，以及 Kettu 怎么启动和退出。",
            ),
        ))
        .child(first_group_head(t, t.tr("Language", "语言"), None, None, None))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "general-language",
                    flashed,
                    true,
                    t.tr("Language", "语言"),
                    Some(t.tr(
                        "Menus, settings and Kettu’s own messages. Agents keep replying in the language you write to them.",
                        "菜单、设置和 Kettu 自身的提示。智能体仍用你写给它的语言回复。",
                    )),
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
                            this.settings.language = choice;
                            let zh = choice.is_zh(LanguagePref::system_is_zh());
                            this.theme.zh = zh;
                            this.settings.last_theme_zh = Some(zh);
                            this.apply_theme(window, cx);
                        },
                    ))
                }),
        )
        .child(group_head(
            t,
            t.tr("Startup and quit", "启动和退出"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "general-launch-login",
                    flashed,
                    true,
                    t.tr("Open at login", "开机自启动"),
                    Some(t.tr("Available in the installed app.", "仅在已安装的应用中可用。")),
                    switch_btn(t, "sw-launch-login", launch, true, cx, |_, _, _| {}),
                ))
                .child(setting_row(
                    t,
                    "general-restore-session",
                    flashed,
                    false,
                    t.tr("Restore the last session on launch", "启动时恢复上次的会话"),
                    Some(if this.live.is_some() { t.tr(
                        "Reopen the last active local session without sending a message.",
                        "重新打开上次使用的本机会话，不会自动发送消息。",
                    ) } else { t.tr(
                        "A split view comes back with its panes.",
                        "分屏会连同其中的窗格一起恢复。",
                    ) }),
                    switch_btn(t, "sw-restore-session", restore, false, cx, |this, _, cx| {
                        this.settings.restore_last_session = !this.settings.restore_last_session;
                        cx.notify();
                    }),
                ))
                .child(setting_row(
                    t,
                    "general-auto-resume",
                    flashed,
                    false,
                    t.tr(
                        "Auto-resume sessions after update restart",
                        "应用更新重启后自动继续会话",
                    ),
                    Some(t.tr(
                        "On by default. Automatically resumes running sessions interrupted by an update restart, skipping sessions waiting for your approval or input. Turn off to flag them for manual continuation instead.",
                        "默认开启。更新重启后自动续跑被打断的运行中会话，跳过重启前等待你确认或输入的会话；关闭后改为仅标记中断，由你手动点击继续。",
                    )),
                    switch_btn(t, "sw-auto-resume", auto_resume, this.live.is_some(), cx, |this, _, cx| {
                        this.settings.auto_resume_after_update =
                            !this.settings.auto_resume_after_update;
                        cx.notify();
                    }),
                ))
                .child(setting_row(
                    t,
                    "general-keep-tray",
                    flashed,
                    false,
                    t.tr("Run in the background", "在后台运行"),
                    Some(tray_desc),
                    switch_btn(
                        t,
                        "sw-keep-tray",
                        keep_tray,
                        remote_locks_tray || this.live.is_some(),
                        cx,
                        |this, _, cx| {
                            this.settings.keep_in_tray = !this.settings.keep_in_tray;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "general-confirm-quit",
                    flashed,
                    false,
                    t.tr("Ask before quitting", "退出前先询问"),
                    Some(t.tr(
                        "Only while an agent or a terminal command is still running.",
                        "仅在智能体或终端命令仍在运行时。",
                    )),
                    switch_btn(t, "sw-confirm-quit", confirm_quit, false, cx, |this, _, cx| {
                        this.settings.confirm_quit = !this.settings.confirm_quit;
                        cx.notify();
                    }),
                )),
        )
}

pub(crate) fn render_appearance_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let live = this.live.is_some();
    let flashed = this.settings.row_state();
    let open_menu = this.settings.open_menu;

    let color_seg = segmented(
        t,
        "seg-color-mode",
        this.settings.color_mode,
        &[
            (ColorMode::System, t.tr("System", "跟随系统")),
            (ColorMode::Light, t.tr("Light", "浅色")),
            (ColorMode::Dark, t.tr("Dark", "深色")),
        ],
        cx,
        |this, mode, window, cx| {
            this.settings.color_mode = mode;
            let dark = match mode {
                ColorMode::System => matches!(
                    window.appearance(),
                    WindowAppearance::Dark | WindowAppearance::VibrantDark
                ),
                ColorMode::Light => false,
                ColorMode::Dark => true,
            };
            this.theme.dark = dark;
            this.settings.last_theme_dark = Some(dark);
            this.apply_theme(window, cx);
        },
    );

    let effort_seg = segmented(
        t,
        "seg-effort-style",
        this.settings.effort_style,
        &[
            (EffortStyle::Dial, t.tr("Morph", "悬停胶囊")),
            (EffortStyle::Vernier, t.tr("Vernier", "游标推子")),
            (EffortStyle::Spectrum, t.tr("Spectrum", "光谱轨道")),
            (EffortStyle::Wave, t.tr("Harmonic", "谐波脉冲")),
            (EffortStyle::Classic, t.tr("Classic", "经典分段")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.effort_style = val;
            cx.notify();
        },
    );

    let effort_preview = render_effort_preview(this, cx);
    let icon_preview = render_icon_pickers(this, cx);
    let zoom_controls = render_zoom_control(this, cx);

    let text_scale_seg = segmented(
        t,
        "seg-text-scale",
        this.settings.text_scale,
        &[
            (FontScale::Small, t.tr("Small", "小")),
            (FontScale::Default, t.tr("Default", "标准")),
            (FontScale::Large, t.tr("Large", "大")),
        ],
        cx,
        |this, scale, window, cx| {
            this.settings.text_scale = scale;
            this.settings.sync_typography_to_theme(&mut this.theme);
            this.apply_theme(window, cx);
        },
    );

    let code_scale_seg = segmented(
        t,
        "seg-code-scale",
        this.settings.code_scale,
        &[
            (FontScale::Small, t.tr("Small", "小")),
            (FontScale::Default, t.tr("Default", "标准")),
            (FontScale::Large, t.tr("Large", "大")),
        ],
        cx,
        |this, scale, window, cx| {
            this.settings.code_scale = scale;
            this.apply_theme(window, cx);
        },
    );

    let ui_fonts: &[(usize, &str, Option<&str>)] = &[
        (
            0,
            "Inter",
            Some(t.tr("Default interface sans-serif", "默认界面无衬线字体")),
        ),
        (
            1,
            "Manrope",
            Some(t.tr("Geometric display grotesque", "几何感现代无衬线字体")),
        ),
    ];
    let prose_fonts: &[(usize, &str, Option<&str>)] = &[
        (
            0,
            "Inter",
            Some(t.tr("Clean screen sans-serif", "清晰屏幕阅读无衬线")),
        ),
        (
            1,
            "Source Serif 4",
            Some(t.tr(
                "Editorial book serif for long replies",
                "适合长文阅读的书籍衬线字体",
            )),
        ),
        (
            2,
            "Manrope",
            Some(t.tr("Crisp geometric sans-serif", "利落几何无衬线字体")),
        ),
    ];
    let code_fonts: &[(usize, &str, Option<&str>)] = &[
        (
            0,
            "JetBrains Mono",
            Some(t.tr("Built-in coding monospace", "内置编程等宽字体")),
        ),
        (
            1,
            "Consolas",
            Some(t.tr("System monospace fallback", "系统等宽回退字体")),
        ),
    ];

    let ui_font_name = ui_fonts[this.settings.ui_font_idx].1;
    let prose_font_name = prose_fonts[this.settings.prose_font_idx].1;
    let code_font_name = code_fonts[this.settings.code_font_idx].1;
    let code_px = this.settings.code_px();
    let fonts_customized = this.settings.ui_font_idx != 0
        || this.settings.prose_font_idx != 0
        || this.settings.code_font_idx != 0;

    let prose_preview = col()
        .p(px(12.))
        .gap(px(6.))
        .rounded(px(9.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .flex_wrap()
                .gap(px(5.))
                .font_family(prose_font_name)
                .text_size(px(t.prose))
                .line_height(px(t.prose + 7.))
                .text_color(t.c("shell-ink"))
                .child(t.tr(
                    "Streaming updates render incrementally through",
                    "流式回复与界面组件统一通过",
                ))
                .child(
                    div()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(t.c("bg-code-inline"))
                        .font_family(code_font_name)
                        .text_size(px(code_px))
                        .text_color(t.c("code-inline"))
                        .child("Theme::install"),
                )
                .child(t.tr(
                    "at 60–120 Hz without layout thrashing.",
                    "实时驱动全局排版与主题状态。",
                )),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.5))
                .text_color(t.c("shell-faint"))
                .child(format!(
                    "UI {:.1}px · Prose {:.1}px · Zoom {}%",
                    t.ui, t.prose, this.settings.zoom_pct
                )),
        );

    let code_preview = col()
        .p(px(12.))
        .gap(px(2.))
        .rounded(px(9.))
        .bg(t.c("bg-code-block"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .font_family(code_font_name)
        .text_size(px(code_px))
        .line_height(px(code_px + 6.))
        .child(
            row()
                .gap(px(6.))
                .child(div().text_color(t.c("control-on")).child("pub(crate) fn"))
                .child(div().text_color(t.c("shell-strong")).child("apply_theme"))
                .child(
                    div()
                        .text_color(t.c("shell-muted"))
                        .child("(&mut self, window: &mut Window, cx: &mut Context<Self>)"),
                ),
        )
        .child(
            div()
                .text_color(t.c("shell-faint"))
                .child(format!("// {code_font_name} · {code_px:.1}px")),
        );

    let mut fonts_card = card(t, false)
        .child(setting_row(
            t,
            "appearance-fonts",
            flashed,
            true,
            t.tr("Interface font", "界面字体"),
            Some(t.tr(
                "Menus, navigation rows, badges, and buttons.",
                "侧边栏、菜单、徽标与按钮控件所使用的字体。",
            )),
            select_trigger(t, "menu-ui-font", open_menu, None, ui_font_name, cx),
        ))
        .when(open_menu == Some("menu-ui-font"), |el| {
            el.child(inline_select_menu(
                t,
                "menu-ui-font-opt",
                this.settings.ui_font_idx,
                ui_fonts,
                cx,
                |this, val, window, cx| {
                    this.settings.ui_font_idx = val;
                    this.apply_theme(window, cx);
                },
            ))
        })
        .child(setting_row(
            t,
            "appearance-prose-font",
            flashed,
            false,
            t.tr("Reply prose font", "回复正文字体"),
            Some(t.tr(
                "Markdown paragraphs, lists, and artifact documents.",
                "智能体 Markdown 回复正文与长文阅读字体。",
            )),
            select_trigger(t, "menu-prose-font", open_menu, None, prose_font_name, cx),
        ))
        .when(open_menu == Some("menu-prose-font"), |el| {
            el.child(inline_select_menu(
                t,
                "menu-prose-font-opt",
                this.settings.prose_font_idx,
                prose_fonts,
                cx,
                |this, val, window, cx| {
                    this.settings.prose_font_idx = val;
                    this.apply_theme(window, cx);
                },
            ))
        })
        .child(setting_row(
            t,
            "appearance-code-font",
            flashed,
            false,
            t.tr("Code & diff font", "代码与差异字体"),
            Some(t.tr(
                "Code blocks, inline tokens, and file diffs.",
                "代码块、行内代码与 Git 差异视图的等宽字体。",
            )),
            select_trigger(t, "menu-code-font", open_menu, None, code_font_name, cx),
        ))
        .when(open_menu == Some("menu-code-font"), |el| {
            el.child(inline_select_menu(
                t,
                "menu-code-font-opt",
                this.settings.code_font_idx,
                code_fonts,
                cx,
                |this, val, window, cx| {
                    this.settings.code_font_idx = val;
                    this.apply_theme(window, cx);
                },
            ))
        });

    fonts_card = fonts_card.child(
        col()
            .px(px(16.))
            .py(px(12.))
            .gap(px(6.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-subtle"))
            .child(
                row()
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(58.))
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-faint"))
                            .child(t.tr("UI", "界面")),
                    )
                    .child(
                        div()
                            .font_family(ui_font_name)
                            .text_size(px(t.ui))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-ink"))
                            .child(t.tr(
                                "Overview · Sessions · Artifacts · Settings",
                                "总览 · 会话 · 产物 · 设置",
                            )),
                    ),
            )
            .child(
                row()
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(58.))
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-faint"))
                            .child(t.tr("Reply", "回复")),
                    )
                    .child(
                        div()
                            .font_family(prose_font_name)
                            .text_size(px(t.prose))
                            .text_color(t.c("shell-ink"))
                            .child(t.tr(
                                "Clear typography keeps long coding sessions effortless.",
                                "清晰克制的排版让长时间阅读代码与分析更轻松。",
                            )),
                    ),
            )
            .child(
                row()
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(58.))
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-faint"))
                            .child(t.tr("Code", "代码")),
                    )
                    .child(
                        div()
                            .font_family(code_font_name)
                            .text_size(px(code_px))
                            .text_color(t.c("code-inline"))
                            .child("let theme = Theme::system(cx); // 0123456789 != =>"),
                    ),
            ),
    );

    let reset_fonts_btn = fonts_customized.then(|| {
        ghost_btn(
            t,
            "btn-reset-fonts",
            t.tr("Reset fonts", "重置字体"),
            cx,
            |this, window, cx| {
                this.settings.ui_font_idx = 0;
                this.settings.prose_font_idx = 0;
                this.settings.code_font_idx = 0;
                this.apply_theme(window, cx);
            },
        )
        .into_any_element()
    });

    let toolbar_pills = render_toolbar_pills(this, cx);
    let toolbar_customized = this.settings.toolbar_items != [true; 8];
    let reset_toolbar_btn = toolbar_customized.then(|| {
        ghost_btn(
            t,
            "btn-reset-toolbar",
            t.tr("Restore defaults", "恢复默认"),
            cx,
            |this, _, cx| {
                this.settings.toolbar_items = [true; 8];
                cx.notify();
            },
        )
        .into_any_element()
    });

    let sidebar_pills = render_sidebar_page_pills(this, cx);
    let sidebar_pages_customized = (0..this.settings.sidebar_pages.len())
        .filter(|&idx| sidebar_page_pill_visible(idx, live))
        .any(|idx| !this.settings.sidebar_pages[idx]);
    let sidebar_customized = sidebar_pages_customized
        || this.settings.collapse_empty_panel
        || (!live && this.settings.sidebar_pins_global);
    let reset_sidebar_btn = sidebar_customized.then(|| {
        ghost_btn(
            t,
            "btn-reset-sidebar-pages",
            t.tr("Restore defaults", "恢复默认"),
            cx,
            move |this, _, cx| {
                for idx in 0..this.settings.sidebar_pages.len() {
                    if sidebar_page_pill_visible(idx, live) {
                        this.settings.sidebar_pages[idx] = true;
                    }
                }
                this.settings.collapse_empty_panel = false;
                if !live {
                    this.settings.sidebar_pins_global = false;
                }
                cx.notify();
            },
        )
        .into_any_element()
    });

    let pins_seg = segmented(
        t,
        "seg-sidebar-pins",
        this.settings.sidebar_pins_global,
        &[
            (false, t.tr("By computer", "按电脑")),
            (true, t.tr("Global top", "全局顶部")),
        ],
        cx,
        |this, global, _, cx| {
            this.settings.sidebar_pins_global = global;
            cx.notify();
        },
    );

    let reduce_motion_seg = segmented(
        t,
        "seg-reduce-motion",
        this.settings.always_reduce_motion,
        &[
            (false, t.tr("System", "跟随系统")),
            (true, t.tr("Always", "始终")),
        ],
        cx,
        |this, always, window, cx| {
            this.settings.always_reduce_motion = always;
            this.theme.reduce_motion = always || cx.reduce_motion();
            this.apply_theme(window, cx);
        },
    );

    let always_on_top = this.sidebar.window_pinned;
    let hover_sidebar = this.settings.hover_open_sidebar;
    let auto_follow = this.settings.auto_follow_turns;
    let reduce_transparency = this.theme.reduce_transparency;
    let tray_group_label = if cfg!(target_os = "macos") {
        t.tr("Menu bar icon", "菜单栏图标")
    } else if cfg!(target_os = "windows") {
        t.tr("Notification area icon", "通知区域图标")
    } else {
        t.tr("System tray icon", "系统托盘图标")
    };
    let tray_show_label = if cfg!(target_os = "macos") {
        t.tr("Show menu bar icon", "显示菜单栏图标")
    } else if cfg!(target_os = "windows") {
        t.tr("Show notification area icon", "显示通知区域图标")
    } else {
        t.tr("Show system tray icon", "显示系统托盘图标")
    };

    col()
        .child(page_header(
            t,
            t.tr("Appearance", "外观"),
            t.tr(
                "Themes, color mode, scale, and text size. Changes take effect immediately.",
                "主题、颜色模式、缩放和文字大小。改动立即生效。",
            ),
        ))
        .child(first_group_head(t, t.tr("Theme", "主题"), None, None, None))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "appearance-theme",
                    flashed,
                    true,
                    t.tr("Theme", "主题"),
                    Some(t.tr(
                        "Kettu Default (built-in paper & ink tokens).",
                        "Kettu 默认内置纸墨配色。",
                    )),
                    row()
                        .gap(px(8.))
                        .child(status_pill(
                            t,
                            PillTone::Accent,
                            t.tr("Kettu Default", "Kettu 默认"),
                        ))
                        .child(secondary_btn(
                            t,
                            "btn-browse-themes",
                            t.tr("Marketplace", "市场"),
                            Some("ArrowUpRight01Icon"),
                            cx,
                            |this, window, cx| {
                                this.close_settings(window, cx);
                                this.navigate(Page::Marketplace, window, cx);
                            },
                        )),
                ))
                .child(setting_row(
                    t,
                    "appearance-color-mode",
                    flashed,
                    false,
                    t.tr("Color mode", "颜色模式"),
                    Some(t.tr(
                        "Follow OS dark/light appearance or lock a mode.",
                        "跟随操作系统亮暗色或固定浅色、深色。",
                    )),
                    color_seg,
                )),
        )
        .child(group_head(
            t,
            t.tr("Model picker", "模型选择器"),
            None,
            None,
            Some(t.tr(
                "Choose the visual style and feel of thinking effort controls in model menus.",
                "选择模型选择器内思考强度档位的视觉样式与交互手感。",
            )),
        ))
        .child(card(t, false).child(setting_block_row(
            t,
            ("appearance-effort-style", flashed, true),
            (t.tr("Thinking effort style", "思考强度样式"), None),
            Some(effort_seg.into_any_element()),
            effort_preview,
        )))
        .when(!live, |el| {
            el.child(group_head(
                t,
                t.tr("App icon", "应用图标"),
                None,
                None,
                None,
            ))
            .child(card(t, false).child(setting_block_row(
                t,
                ("appearance-app-icon", flashed, true),
                (
                    t.tr("App icon", "应用图标"),
                    Some(t.tr(
                        "Shown in the taskbar, window, and inside Kettu.",
                        "显示在任务栏、窗口和 Kettu 应用内。",
                    )),
                ),
                None,
                icon_preview.0,
            )))
            .child(group_head(t, tray_group_label, None, None, None))
            .child(
                card(t, false)
                    .child(setting_row(
                        t,
                        "appearance-tray-visible",
                        flashed,
                        true,
                        tray_show_label,
                        Some(t.tr(
                            "Show the Kettu icon in the system notification area or menu bar.",
                            "在系统通知区域或菜单栏中显示 Kettu 图标。",
                        )),
                        switch_btn(
                            t,
                            "sw-tray-visible",
                            this.settings.tray_icon_visible,
                            false,
                            cx,
                            |this, _, cx| {
                                this.settings.tray_icon_visible = !this.settings.tray_icon_visible;
                                cx.notify();
                            },
                        ),
                    ))
                    .when(this.settings.tray_icon_visible, |el| {
                        el.child(setting_block_row(
                            t,
                            ("appearance-tray-style", flashed, false),
                            (tray_group_label, None),
                            None,
                            icon_preview.1,
                        ))
                    }),
            )
        })
        .child(group_head(
            t,
            t.tr("Scale & text", "缩放与文字"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "appearance-zoom",
                    flashed,
                    true,
                    t.tr("Interface zoom", "界面缩放"),
                    Some(t.tr(
                        "Scales UI chrome and conversation text proportionally.",
                        "按比例整体缩放工作台控件与会话阅读字号。",
                    )),
                    zoom_controls,
                ))
                .child(setting_block_row(
                    t,
                    ("appearance-text-size", flashed, false),
                    (
                        t.tr("Text size", "文字大小"),
                        Some(t.tr(
                            "Size of conversation prose and composer text.",
                            "对话正文和输入框的文字大小。",
                        )),
                    ),
                    Some(text_scale_seg.into_any_element()),
                    prose_preview,
                ))
                .child(setting_block_row(
                    t,
                    ("appearance-code-size", flashed, false),
                    (
                        t.tr("Code font size", "代码字号"),
                        Some(t.tr(
                            "Size for code blocks, inline code, editor, and diffs.",
                            "代码块、行内代码、编辑器和差异对比的字号。",
                        )),
                    ),
                    Some(code_scale_seg.into_any_element()),
                    code_preview,
                )),
        )
        .child(group_head(
            t,
            t.tr("Fonts", "字体"),
            None,
            reset_fonts_btn,
            None,
        ))
        .child(fonts_card)
        .child(group_head(t, t.tr("Window", "窗口"), None, None, None))
        .child(card(t, false).child(setting_row(
            t,
            "appearance-window-sidebar",
            flashed,
            true,
            t.tr("Keep window on top", "窗口置顶"),
            Some(if live {
                t.tr(
                    "Float Kettu above other windows for this session.",
                    "让当前窗口置顶悬浮在其他应用之上（仅本次会话有效）。",
                )
            } else {
                t.tr(
                    "Float Kettu above other applications while collaborating.",
                    "让 Kettu 主窗口始终悬浮在其他应用之上。",
                )
            }),
            switch_btn(
                t,
                "sw-always-top",
                always_on_top,
                false,
                cx,
                |this, window, cx| {
                    this.toggle_pin(window, cx);
                },
            ),
        )))
        .when(!live, |el| {
            el.child(group_head(
                t,
                t.tr("Toolbar", "工具栏"),
                None,
                reset_toolbar_btn,
                Some(t.tr(
                    "Choose which buttons appear in the top window bar.",
                    "选择窗口顶部这一排工具栏显示哪些按钮。",
                )),
            ))
            .child(card(t, false).child(setting_block_row(
                t,
                ("appearance-toolbar", flashed, true),
                (
                    t.tr("Toolbar buttons", "工具栏按钮"),
                    Some(t.tr(
                        "Sidebar and Back/Forward are always shown.",
                        "「侧边栏」与「后退与前进」始终显示，其余按钮可按需开关。",
                    )),
                ),
                None,
                toolbar_pills,
            )))
        })
        .child(group_head(
            t,
            t.tr("Sidebar", "侧边栏"),
            None,
            reset_sidebar_btn,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "appearance-hover-sidebar",
                    flashed,
                    true,
                    t.tr("Show collapsed sidebar on hover", "悬停显示侧边栏"),
                    Some(t.tr(
                        "Point to the sidebar button to show the session list over the page.",
                        "收起侧边栏后，鼠标移到它的按钮上，侧边栏会浮在页面上方显示。",
                    )),
                    switch_btn(
                        t,
                        "sw-hover-sidebar",
                        hover_sidebar,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.hover_open_sidebar = !this.settings.hover_open_sidebar;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "appearance-auto-follow",
                    flashed,
                    false,
                    t.tr("Auto-follow active session", "自动跟随当前会话"),
                    Some(t.tr(
                        "Automatically reveal and scroll to the active session in the sidebar.",
                        "通过搜索、前进/后退或关联入口切换会话时，自动在侧边栏展开并滚动到对应项。",
                    )),
                    switch_btn(
                        t,
                        "sw-auto-follow",
                        auto_follow,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.auto_follow_turns = !this.settings.auto_follow_turns;
                            for session in &this.sessions {
                                session.list.set_follow_mode(this.settings.follow_mode());
                            }
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "appearance-close-last-tab",
                    flashed,
                    false,
                    t.tr(
                        "Close the side panel with its last tab",
                        "关闭最后一个标签页时收起侧边栏",
                    ),
                    Some(t.tr(
                        "Close the side panel when you close its last tab.",
                        "关掉侧边栏最后一个标签页时直接收起侧边栏，不再停留在面板列表。",
                    )),
                    switch_btn(
                        t,
                        "sw-close-last-tab",
                        this.settings.collapse_empty_panel,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.collapse_empty_panel =
                                !this.settings.collapse_empty_panel;
                            cx.notify();
                        },
                    ),
                ))
                .when(!live, |el| {
                    el.child(setting_row(
                        t,
                        "appearance-sidebar-pins",
                        flashed,
                        false,
                        t.tr("Multi-computer pinned position", "多电脑置顶位置"),
                        Some(t.tr(
                            "Group pinned projects and sessions under each computer or at the top.",
                            "显示全部电脑时，置顶的项目和会话归在各自电脑下，或汇总到侧边栏顶部。",
                        )),
                        pins_seg,
                    ))
                })
                .child(setting_block_row(
                    t,
                    ("appearance-sidebar-pages", flashed, false),
                    (
                        t.tr("Pages shown in the sidebar", "侧边栏显示的导航页"),
                        Some(t.tr(
                            "Hidden pages can still be opened from search.",
                            "在侧边栏列出。隐藏后仍能从搜索打开。",
                        )),
                    ),
                    None,
                    sidebar_pills,
                )),
        )
        .child(group_head(t, t.tr("Motion", "动态效果"), None, None, None))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "appearance-reduce-motion",
                    flashed,
                    true,
                    t.tr("Reduce motion", "减弱动态效果"),
                    Some(t.tr(
                        "“System” follows OS settings; “Always” removes all motion.",
                        "“跟随系统”遵循操作系统的设置；“始终”会去掉所有动态效果。",
                    )),
                    reduce_motion_seg,
                ))
                .child(setting_row(
                    t,
                    "appearance-reduce-transparency",
                    flashed,
                    false,
                    t.tr("Reduce transparency", "降低透明度"),
                    Some(if live {
                        t.tr(
                            "Use solid opaque fills for sidebars, cards, and popovers for this session.",
                            "将侧边栏、卡片与浮层渲染为纯色不透明背景（仅本次会话有效）。",
                        )
                    } else {
                        t.tr(
                            "Render cards, sidebars, and popovers with solid opaque fills.",
                            "将侧边栏、设置卡片与浮层渲染为纯色不透明背景。",
                        )
                    }),
                    switch_btn(
                        t,
                        "sw-reduce-trans",
                        reduce_transparency,
                        false,
                        cx,
                        |this, window, cx| {
                            this.theme.reduce_transparency = !this.theme.reduce_transparency;
                            this.apply_theme(window, cx);
                        },
                    ),
                )),
        )
}

fn render_effort_preview(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let current = this.settings.effort_preview;
    let style = this.settings.effort_style;
    let glow = this.settings.effort_ambient_glow;

    let levels = [
        (EffortLevel::Low, t.tr("Low", "低"), 1usize),
        (EffortLevel::Medium, t.tr("Medium", "中"), 2),
        (EffortLevel::High, t.tr("High", "高"), 3),
        (EffortLevel::Max, t.tr("Max", "极高"), 4),
    ];

    let active_rank = match current {
        EffortLevel::Low => 1,
        EffortLevel::Medium => 2,
        EffortLevel::High => 3,
        EffortLevel::Max => 4,
    };

    let accent = if current == EffortLevel::Max {
        t.c("effort-wave-violet")
    } else {
        t.c("effort-wave-blue")
    };

    let visual = match style {
        EffortStyle::Dial | EffortStyle::Vernier => {
            let mut ticks = row().gap(px(5.)).items_end().h(px(24.));
            for i in 1..=12usize {
                let lit = i <= active_rank * 3;
                let major = i % 3 == 0;
                ticks = ticks.child(
                    div()
                        .w(px(if major { 3. } else { 2. }))
                        .h(px(if major { 18. } else { 11. }))
                        .rounded(px(2.))
                        .bg(if lit { accent } else { t.c("border-default") }),
                );
            }
            ticks
        }
        EffortStyle::Spectrum | EffortStyle::Classic => {
            let mut bars = row().flex_1().gap(px(4.));
            for i in 1..=4usize {
                let lit = i <= active_rank;
                bars = bars.child(div().flex_1().h(px(8.)).rounded(px(4.)).bg(if lit {
                    accent
                } else {
                    t.c("border-subtle")
                }));
            }
            bars
        }
        EffortStyle::Wave => {
            let heights = [8.0f32, 14., 20., 14., 10., 18., 22., 13., 9., 16.];
            let mut nodes = row().gap(px(4.)).items_center().h(px(24.));
            for (idx, h) in heights.into_iter().enumerate() {
                let lit = idx < active_rank * 2 + 2;
                let scaled = if lit { h } else { 6. };
                nodes = nodes.child(div().w(px(3.)).h(px(scaled)).rounded(px(99.)).bg(if lit {
                    accent
                } else {
                    t.c("border-default")
                }));
            }
            nodes
        }
    };

    let mut level_btns = row().gap(px(4.));
    for (idx, (lvl, label, _)) in levels.into_iter().enumerate() {
        let on = lvl == current;
        level_btns = level_btns.child(
            row()
                .id(("effort-lvl", idx))
                .cursor_pointer()
                .h(px(24.))
                .px(px(9.))
                .rounded(px(6.))
                .bg(if on {
                    t.c("control-on-tint")
                } else {
                    t.c("bg-surface")
                })
                .border_1()
                .border_color(if on { accent } else { t.c("border-subtle") })
                .text_size(px(t.ui - 1.5))
                .font_weight(if on {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if on { accent } else { t.c("shell-muted") })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.effort_preview = lvl;
                    cx.notify();
                }))
                .child(label),
        );
    }

    col()
        .p(px(12.))
        .gap(px(10.))
        .rounded(px(10.))
        .bg(if glow {
            t.c("control-on-tint")
        } else {
            t.c("bg-app")
        })
        .border_1()
        .border_color(if glow {
            t.c("border-default")
        } else {
            t.c("border-subtle")
        })
        .child(
            row()
                .justify_between()
                .gap(px(12.))
                .child(visual)
                .child(level_btns),
        )
        .child(
            row()
                .justify_between()
                .pt(px(6.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("Ambient effort glow", "底部推理氛围柔光")),
                )
                .child(switch_btn(
                    t,
                    "sw-effort-glow",
                    glow,
                    false,
                    cx,
                    |this, _, cx| {
                        this.settings.effort_ambient_glow = !this.settings.effort_ambient_glow;
                        cx.notify();
                    },
                )),
        )
}

fn render_icon_pickers(this: &Workbench, cx: &mut Context<Workbench>) -> (Div, Div) {
    let t = this.theme;
    let app_choice = this.settings.app_icon_style;
    let tray_choice = this.settings.tray_icon_style;

    let tiles: &[(&str, &str, &str)] = &[
        (t.tr("Ink", "墨黑"), "app-mark-tile", "app-mark"),
        (t.tr("Paper", "雪纸"), "bg-surface", "send"),
        (t.tr("Fox", "狐橙"), "send", "on-fill"),
        (t.tr("Slate", "岩灰"), "bg-subtle", "shell-strong"),
    ];

    let mut tile_row = row().flex_wrap().gap(px(8.));
    for (idx, (label, bg_tok, fg_tok)) in tiles.iter().copied().enumerate() {
        let active = app_choice == idx;
        tile_row = tile_row.child(
            col()
                .id(("app-tile-style", idx))
                .cursor_pointer()
                .w(px(76.))
                .py(px(8.))
                .items_center()
                .gap(px(6.))
                .rounded(px(10.))
                .bg(if active {
                    t.c("control-on-tint")
                } else {
                    t.c("bg-app")
                })
                .border_1()
                .border_color(if active {
                    t.c("control-on")
                } else {
                    t.c("border-subtle")
                })
                .hover(|s| s.border_color(t.c("border-strong")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.app_icon_style = idx;
                    cx.notify();
                }))
                .child(
                    row()
                        .w(px(36.))
                        .h(px(36.))
                        .justify_center()
                        .rounded(px(9.))
                        .bg(t.c(bg_tok))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .child(
                            div()
                                .font_family("Manrope")
                                .text_size(px(16.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(t.c(fg_tok))
                                .child("K"),
                        ),
                )
                .child(
                    row()
                        .gap(px(3.))
                        .child(
                            div()
                                .text_size(px(t.ui - 1.5))
                                .font_weight(if active {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(t.c("shell-ink"))
                                .child(label),
                        )
                        .when(active, |el| {
                            el.child(icon("Tick02Icon", 12., t.c("control-on")))
                        }),
                ),
        );
    }

    let tray_seg = segmented(
        t,
        "seg-tray-style",
        tray_choice,
        &[
            (0usize, t.tr("Monochrome", "单色模板")),
            (1, t.tr("Fox accent", "狐狸橙")),
            (2, t.tr("Status dot", "含状态点")),
        ],
        cx,
        |this, idx, _, cx| {
            this.settings.tray_icon_style = idx;
            cx.notify();
        },
    );

    let tray_glyph_color = if tray_choice == 1 {
        t.c("app-mark")
    } else {
        t.c("settings-term-ink")
    };

    let tray_bar = row()
        .justify_between()
        .px(px(12.))
        .h(px(32.))
        .rounded(px(8.))
        .bg(t.c("settings-term-bg"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .text_size(px(t.ui - 1.5))
                .text_color(t.c("settings-term-faint"))
                .child(t.tr("System bar preview", "系统托盘栏预览")),
        )
        .child(
            row()
                .gap(px(10.))
                .child(
                    row()
                        .px(px(6.))
                        .h(px(20.))
                        .gap(px(4.))
                        .rounded(px(4.))
                        .bg(t.c("shell-line-strong"))
                        .child(
                            div()
                                .font_family("Manrope")
                                .text_size(px(11.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(tray_glyph_color)
                                .child("K"),
                        )
                        .when(tray_choice == 2, |el| {
                            el.child(
                                div()
                                    .w(px(5.))
                                    .h(px(5.))
                                    .rounded(px(99.))
                                    .bg(t.c("settings-term-ok")),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(t.c("settings-term-ink"))
                        .child("14:32"),
                ),
        );

    (
        tile_row,
        col()
            .gap(px(10.))
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr("Icon style", "图标样式")),
                    )
                    .child(tray_seg),
            )
            .child(tray_bar),
    )
}

fn render_toolbar_pills(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let labels = [
        t.tr("Window pin", "窗口置顶"),
        t.tr("Search", "搜索"),
        t.tr("Activity", "活动"),
        t.tr("New session", "新建会话"),
        t.tr("Overview", "总览"),
        t.tr("All history", "历史记录"),
        t.tr("Terminal", "终端"),
        t.tr("Settings", "设置"),
    ];
    let mut wrap = row().flex_wrap().gap(px(6.));
    for (idx, label) in labels.into_iter().enumerate() {
        let on = this.settings.toolbar_items[idx];
        wrap = wrap.child(
            row()
                .id(("tb-item-pill", idx))
                .cursor_pointer()
                .h(px(28.))
                .px(px(10.))
                .gap(px(6.))
                .rounded(px(7.))
                .bg(if on {
                    t.c("control-on-tint")
                } else {
                    t.c("bg-app")
                })
                .border_1()
                .border_color(if on {
                    t.c("control-on")
                } else {
                    t.c("border-default")
                })
                .text_size(px(t.ui - 1.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if on {
                    t.c("control-on")
                } else {
                    t.c("shell-muted")
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.toolbar_items[idx] = !this.settings.toolbar_items[idx];
                    cx.notify();
                }))
                .when(on, |el| {
                    el.child(icon("Tick02Icon", 12., t.c("control-on")))
                })
                .child(label),
        );
    }
    wrap
}

fn render_zoom_control(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let pct = this.settings.zoom_pct;
    row()
        .gap(px(6.))
        .when(pct != 100, |el| {
            el.child(ghost_btn(
                t,
                "btn-zoom-reset",
                t.tr("Reset", "重置"),
                cx,
                |this, window, cx| {
                    this.settings.zoom_pct = 100;
                    this.settings.sync_typography_to_theme(&mut this.theme);
                    this.apply_theme(window, cx);
                },
            ))
        })
        .child(
            row()
                .h(px(30.))
                .rounded(px(7.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .overflow_hidden()
                .child(
                    row()
                        .id("btn-zoom-dec")
                        .cursor_pointer()
                        .w(px(28.))
                        .h_full()
                        .justify_center()
                        .text_size(px(t.ui + 1.))
                        .text_color(if pct <= 80 {
                            t.c("text-disabled")
                        } else {
                            t.c("shell-ink")
                        })
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.settings.zoom_pct > 80 {
                                this.settings.zoom_pct =
                                    crate::settings_live::step_zoom(this.settings.zoom_pct, false);
                                this.settings.sync_typography_to_theme(&mut this.theme);
                                this.apply_theme(window, cx);
                            }
                        }))
                        .child("−"),
                )
                .child(
                    row()
                        .min_w(px(52.))
                        .h_full()
                        .px(px(6.))
                        .justify_center()
                        .border_l_1()
                        .border_r_1()
                        .border_color(t.c("border-subtle"))
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-ink"))
                        .child(format!("{pct}%")),
                )
                .child(
                    row()
                        .id("btn-zoom-inc")
                        .cursor_pointer()
                        .w(px(28.))
                        .h_full()
                        .justify_center()
                        .text_size(px(t.ui + 1.))
                        .text_color(if pct >= 150 {
                            t.c("text-disabled")
                        } else {
                            t.c("shell-ink")
                        })
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.settings.zoom_pct < 150 {
                                this.settings.zoom_pct =
                                    crate::settings_live::step_zoom(this.settings.zoom_pct, true);
                                this.settings.sync_typography_to_theme(&mut this.theme);
                                this.apply_theme(window, cx);
                            }
                        }))
                        .child("+"),
                ),
        )
}

fn sidebar_page_pill_visible(idx: usize, live: bool) -> bool {
    let page = crate::sidebar::SIDEBAR_PAGES[idx];
    // Only the 6 pages in shared `SIDEBAR_PAGES` persist via `appearance.sidebarHidden`.
    // Bots is not part of that schema, so hide its toggle in live mode instead of
    // showing an unpersisted switch.
    !live || (page.available_in_live() && page != crate::Page::Bots)
}

fn render_sidebar_page_pills(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let labels = [
        t.tr("Overview", "总览"),
        t.tr("Artifacts", "产物"),
        t.tr("Routines", "定时任务"),
        t.tr("Marketplace", "市场"),
        t.tr("Usage", "用量"),
        t.tr("Remote desktop", "远程桌面"),
        t.tr("Bots", "Bots"),
    ];

    let mut wrap = row().flex_wrap().gap(px(6.));
    for (idx, label) in labels.into_iter().enumerate() {
        if !sidebar_page_pill_visible(idx, this.live.is_some()) {
            continue;
        }
        let on = this.settings.sidebar_pages[idx];
        wrap = wrap.child(
            row()
                .id(("sb-page-pill", idx))
                .cursor_pointer()
                .h(px(28.))
                .px(px(10.))
                .gap(px(6.))
                .rounded(px(7.))
                .bg(if on {
                    t.c("control-on-tint")
                } else {
                    t.c("bg-app")
                })
                .border_1()
                .border_color(if on {
                    t.c("control-on")
                } else {
                    t.c("border-default")
                })
                .text_size(px(t.ui - 1.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if on {
                    t.c("control-on")
                } else {
                    t.c("shell-muted")
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.sidebar_pages[idx] = !this.settings.sidebar_pages[idx];
                    cx.notify();
                }))
                .when(on, |el| {
                    el.child(icon("Tick02Icon", 12., t.c("control-on")))
                })
                .child(label),
        );
    }
    wrap
}

fn normalize_thinking_mode(mode: usize, live: bool) -> usize {
    if live && mode == 0 { 2 } else { mode }
}

fn thinking_mode_options(t: Theme, live: bool) -> Vec<(usize, &'static str)> {
    if live {
        vec![
            (1usize, t.tr("Expanded", "始终展开")),
            (2, t.tr("Collapsed", "默认折叠")),
        ]
    } else {
        vec![
            (0usize, t.tr("Streaming", "生成时展开")),
            (1, t.tr("Expanded", "始终展开")),
            (2, t.tr("Collapsed", "默认折叠")),
        ]
    }
}

pub(crate) fn render_conversation_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let live = this.live.is_some();
    let flashed = this.settings.row_state();

    let mod_enter = if cfg!(target_os = "macos") {
        "⌘+Enter"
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
            (true, t.tr("Queue", "加入队列")),
            (false, t.tr("Send now", "立即发送")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.queue_while_running = val;
            cx.notify();
        },
    );

    let thinking_opts = thinking_mode_options(t, live);
    let thinking_seg = segmented(
        t,
        "seg-thinking-mode",
        normalize_thinking_mode(this.settings.thinking_mode, live),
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
            (1usize, t.tr("Standard", "标准")),
            (2, t.tr("Wide", "宽版")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.conversation_width = val;
            this.layout.thread_width = None;
            cx.notify();
        },
    );

    let new_list_seg = segmented(
        t,
        "seg-new-session-list",
        this.settings.new_session_list,
        &[
            (0usize, t.tr("Pick up", "接着上次继续")),
            (1, t.tr("Artifacts", "最近的产物")),
            (2, t.tr("Off", "不显示")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.new_session_list = val;
            cx.notify();
        },
    );

    let expand_tools_seg = segmented(
        t,
        "seg-auto-expand-tools",
        this.settings.auto_expand_tools_mode,
        &[
            (0usize, t.tr("None", "无")),
            (1, t.tr("Failed", "失败项")),
            (2, t.tr("All", "全部")),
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
            (0usize, t.tr("Groups", "仅分组")),
            (1, t.tr("Details", "步骤详情")),
            (2, t.tr("Full", "完整内容")),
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
            (true, t.tr("Floating", "右侧多卡悬浮")),
            (false, t.tr("Side panel", "合并到右侧 Side")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.board_placement_floating = val;
            cx.notify();
        },
    );

    let new_board_seg = segmented(
        t,
        "seg-new-board",
        this.settings.new_session_board,
        &[
            (0usize, t.tr("Off", "关闭")),
            (1, t.tr("Wide", "宽屏默认打开")),
            (2, t.tr("Remember", "记忆上次状态")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.new_session_board = val;
            cx.notify();
        },
    );

    col()
        .child(page_header(
            t,
            t.tr("Conversation", "对话"),
            t.tr(
                "Composer, message display, board, and questions.",
                "输入框、消息怎么显示、看板和问答。",
            ),
        ))
        .child(first_group_head(t, t.tr("Composer", "输入框"), None, None, None))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "conv-send-key",
                    flashed,
                    true,
                    t.tr("Send with", "发送快捷键"),
                    Some(t.tr(
                        "Press Shift+Enter for a new line when sending with Enter, or Enter otherwise.",
                        "选 Enter 发送时按 Shift+Enter 换行，否则按 Enter 换行。",
                    )),
                    send_seg,
                ))
                .child(setting_row(
                    t,
                    "conv-running-behavior",
                    flashed,
                    false,
                    t.tr("While a turn is running", "运行中发送消息"),
                    Some(t.tr(
                        "What sending does mid-turn. Agents that cannot steer still queue.",
                        "一轮进行中发送时的默认行为；不支持插入的智能体仍会加入队列。",
                    )),
                    running_seg,
                ))
                .child(setting_row(
                    t,
                    "conv-restore-cancelled",
                    flashed,
                    false,
                    t.tr(
                        "Restore the last prompt after stopping a turn",
                        "打断输出后回填上一条提示词到输入框",
                    ),
                    Some(t.tr(
                        "Put the interrupted prompt back in the composer. If there is an unsent draft, stash the interrupted prompt.",
                        "主动停止输出后，将刚刚发出的提示词放回输入框。若输入框已有未发送草稿，会保留当前草稿并将被打断的提示词收入暂存草稿箱。",
                    )),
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
                    t.tr("Also restore attachments", "同时回填附件"),
                    Some(if this.settings.restore_cancelled_prompt {
                        t.tr(
                            "Restore attached images and files with the interrupted prompt.",
                            "打断回填时一并恢复刚刚发出的图片和文件附件。",
                        )
                    } else {
                        t.tr(
                            "Enable prompt restoration above to use this option.",
                            "仅在上方开启打断后回填提示词时生效。",
                        )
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
                    t.tr("Below composer on new session page", "新会话页输入框下面"),
                    Some(t.tr(
                        "What appears under the composer on the New session page.",
                        "新建会话页在输入框下面列出什么。",
                    )),
                    new_list_seg,
                )),
        )
        .child(group_head(
            t,
            t.tr("Message display", "消息显示"),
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
                    t.tr("Thinking blocks default state", "思考过程默认状态"),
                    Some(t.tr(
                        "Whether reasoning and thinking blocks start collapsed or expanded.",
                        "推理与思考块在对话中默认折叠还是展开。",
                    )),
                    thinking_seg,
                ))
                .child(setting_row(
                    t,
                    "conv-tool-expand",
                    flashed,
                    false,
                    t.tr("Auto-expand tool calls", "工具调用默认展开"),
                    Some(t.tr(
                        "Which tool calls expand automatically in conversations.",
                        "对话中哪些工具调用默认展开。",
                    )),
                    expand_tools_seg,
                ))
                .child(setting_row(
                    t,
                    "conv-tool-depth",
                    flashed,
                    false,
                    t.tr("Auto-expand depth", "自动展开程度"),
                    Some(if this.settings.auto_expand_tools_mode == 0 {
                        t.tr(
                            "Choose an auto-expand option above to pick the depth.",
                            "开启上方的默认展开后，可选择展开程度。",
                        )
                    } else {
                        t.tr(
                            "How deep auto-expansion opens: groups, step details, or full output.",
                            "自动展开时打开到哪一层：仅展开分组列表、展开步骤详情，或连同长输出与 diff 完整展开。",
                        )
                    }),
                    expand_depth_seg,
                ))
                .child(setting_row(
                    t,
                    "conv-collapse-finished",
                    flashed,
                    false,
                    t.tr(
                        "Auto-collapse intermediate steps after turn",
                        "回合完成后自动折叠中间步骤",
                    ),
                    Some(t.tr(
                        "Collapse intermediate thinking, narration, and tool groups into a summary when a turn finishes.",
                        "本轮结束后自动将中间思考、过程说明、工具调用与分组收起为一条摘要，仅保留最终回复。",
                    )),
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
                    t.tr("Summarize messages in outline", "在大纲中总结消息"),
                    Some(t.tr(
                        "Use a small model to write summaries when opening the outline.",
                        "打开大纲时，由小模型撰写大纲。",
                    )),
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
                    t.tr("Automatic web link previews", "自动网页链接预览"),
                    Some(t.tr(
                        "Fetch title, summary, and cover image for public web links scrolled into view.",
                        "当回复中的公开网页链接滚动到视野内时，自动获取页面标题、摘要和封面图。",
                    )),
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
                    t.tr("Conversation width", "会话宽度"),
                    Some(t.tr(
                        "Default reading width of messages and composer.",
                        "对话正文和输入框的默认宽度。",
                    )),
                    width_seg,
                ))
                .child(setting_row(
                    t,
                    "conv-wrap-code",
                    flashed,
                    false,
                    t.tr("Wrap long lines in code blocks", "代码块默认自动换行"),
                    Some(t.tr(
                        "Soft-wrap code blocks by default instead of scrolling horizontally.",
                        "对话中的代码块默认自动换行，单个代码块仍可手动切换。",
                    )),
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
                    t.tr("Expand long code blocks by default", "长代码块默认展开"),
                    Some(t.tr(
                        "Keep code blocks longer than 20 lines fully expanded by default.",
                        "超过 20 行的代码块默认完整展开，不再自动折叠。",
                    )),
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
        .child(group_head(t, t.tr("Board", "看板"), None, None, None))
        .child(
            card(t, false)
                .when(!live, |el| {
                    el.child(setting_row(
                        t,
                        "conv-board-placement",
                        flashed,
                        true,
                        t.tr("Board placement", "看板显示位置"),
                        Some(t.tr(
                            "Float independent cards on the right or merge into the right Side panel.",
                            "默认在对话右侧空白区以多张独立卡片悬浮，也可以合并至右侧 Side 标签栏。",
                        )),
                        board_place_seg,
                    ))
                })
                .child(setting_row(
                    t,
                    "conv-board-autohide",
                    flashed,
                    live,
                    t.tr(
                        "Auto-hide floating board when opening side panel",
                        "展开右侧边面板时自动隐藏悬浮看板",
                    ),
                    Some(if live || this.settings.board_placement_floating {
                        t.tr(
                            "Temporarily hide floating cards when Files, Git, or Terminal opens.",
                            "展开文件、Git、终端等右侧边面板时自动临时收起悬浮看板。",
                        )
                    } else {
                        t.tr(
                            "Only applies when Floating board placement is selected above.",
                            "仅在上方选择「右侧多卡悬浮」时生效。",
                        )
                    }),
                    switch_btn(
                        t,
                        "sw-board-autohide",
                        this.settings.auto_hide_floating_board,
                        !live && !this.settings.board_placement_floating,
                        cx,
                        |this, _, cx| {
                            this.settings.auto_hide_floating_board =
                                !this.settings.auto_hide_floating_board;
                            cx.notify();
                        },
                    ),
                ))
                .when(!live, |el| {
                    el.child(setting_row(
                        t,
                        "conv-board-new-session",
                        flashed,
                        false,
                        t.tr("Open board on new session", "新会话默认打开看板"),
                        Some(t.tr(
                            "Whether new sessions open the board automatically.",
                            "控制新建会话时是否自动展开右侧看板。",
                        )),
                        new_board_seg,
                    ))
                }),
        )
        .child(group_head(t, t.tr("Questions", "问答"), None, None, None))
        .child(card(t, false).child(setting_row(
            t,
            "conv-guided-questions",
            flashed,
            true,
            t.tr(
                "Auto-advance single-choice questions and review",
                "单选自动推进并汇总确认",
            ),
            Some(t.tr(
                "Advance automatically after picking a preset option and review before submitting.",
                "多题问答中选择预设单选项后自动跳到下一题，并在最后一题后先进入汇总确认页再提交。",
            )),
            switch_btn(
                t,
                "sw-guided-q",
                this.settings.guided_questions,
                false,
                cx,
                |this, _, cx| {
                    this.settings.guided_questions = !this.settings.guided_questions;
                    cx.notify();
                },
            ),
        )))
        .child(group_head(
            t,
            t.tr("Prompt cache notices", "Prompt cache 提醒"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "conv-cache-drop",
                    flashed,
                    true,
                    t.tr("Prompt cache drop notice", "Prompt Cache 命中下降提醒"),
                    Some(t.tr(
                        "Show a notice when measured prompt cache hit rate drops significantly.",
                        "回合结束后，若实测提示词缓存命中率明显下降，则显示提醒。",
                    )),
                    switch_btn(
                        t,
                        "sw-cache-drop",
                        this.settings.prompt_cache_drop_notice,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.prompt_cache_drop_notice =
                                !this.settings.prompt_cache_drop_notice;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "conv-cache-notice",
                    flashed,
                    false,
                    t.tr("Prompt cache expiry banner", "提示词缓存过期提醒横幅"),
                    Some(t.tr(
                        "Show a banner above the composer when you start typing after cache expires.",
                        "提示词缓存过期后开始输入时，在输入框上方弹出提醒横幅。",
                    )),
                    switch_btn(
                        t,
                        "sw-cache-notice",
                        this.settings.prompt_cache_notices,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.prompt_cache_notices =
                                !this.settings.prompt_cache_notices;
                            cx.notify();
                        },
                    ),
                )),
        )
}

pub(crate) fn render_notifications_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();
    let open_menu = this.settings.open_menu;
    let sound_presets: &[(usize, &str, Option<&str>)] = &[
        (0, t.tr("Glass", "玻璃清音（Glass）"), None),
        (1, t.tr("Pop", "轻柔水滴（Pop）"), None),
        (2, t.tr("Tink", "短促双音（Tink）"), None),
        (3, t.tr("Chime", "柔和风铃（Chime）"), None),
        (4, t.tr("Basso", "低沉提示（Basso）"), None),
        (5, t.tr("None (Muted)", "静音（None）"), None),
    ];
    let preset_name = sound_presets[this
        .settings
        .notify_sound_preset
        .min(sound_presets.len() - 1)]
    .1;
    let sound_timing_seg = segmented(
        t,
        "seg-sound-timing",
        this.settings.notify_sound_always,
        &[
            (false, t.tr("Background only", "仅后台时触发")),
            (true, t.tr("Always", "始终播放")),
        ],
        cx,
        |this, always, _, cx| {
            this.settings.notify_sound_always = always;
            cx.notify();
        },
    );

    let live_notify = this.system_notifications_available();
    let mock_banner = row()
        .flex_wrap()
        .p(px(12.))
        .gap(px(12.))
        .justify_between()
        .rounded(px(11.))
        .bg(t.c("bg-tray"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(10.))
                .child(
                    row()
                        .w(px(34.))
                        .h(px(34.))
                        .justify_center()
                        .rounded(px(8.))
                        .bg(t.c("app-mark-tile"))
                        .child(
                            div()
                                .font_family("Manrope")
                                .text_size(px(15.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(t.c("app-mark"))
                                .child("K"),
                        ),
                )
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            row()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(t.ui - 0.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("shell-strong"))
                                        .child("Kettu"),
                                )
                                .child(
                                    div()
                                        .text_size(px(t.ui - 1.5))
                                        .text_color(t.c("shell-faint"))
                                        .child(t.tr("now", "刚刚")),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(
                                    "A background session finished its turn.",
                                    "后台会话已完成本轮回复。",
                                )),
                        ),
                ),
        )
        .child(secondary_btn(
            t,
            "btn-send-test-notify",
            t.tr("Send test", "发送测试"),
            Some("Notification01Icon"),
            cx,
            |this, window, cx| {
                this.send_test_notification(window, cx);
            },
        ));

    col()
        .child(page_header(
            t,
            t.tr("Notifications", "通知"),
            t.tr(
                "Desktop alerts, notification sounds, focus behavior, and unread badges.",
                "桌面通知提醒、提示音效、前台抑制与任务栏未读角标。",
            ),
        ))
        .child(card(t, true).child(setting_block_row(
            t,
            ("notify-preview", flashed, true),
            (
                t.tr("Notification preview", "系统通知预览"),
                Some(if live_notify {
                    if cfg!(target_os = "macos") {
                        t.tr(
                            "Send a test system notification (requires the installed app and notification permission on macOS).",
                            "发送一条系统测试通知（macOS 需已安装应用并开启通知权限）。",
                        )
                    } else {
                        t.tr(
                            "Send a test system notification via your system notification center.",
                            "通过系统通知中心发送一条测试通知。",
                        )
                    }
                } else {
                    t.tr(
                        "System notifications are disabled in preview; connect to the local service to test.",
                        "预览状态下不发送系统通知，连接本机服务后可测试。",
                    )
                }),
            ),
            Some(
                status_pill(
                    t,
                    if live_notify {
                        PillTone::Success
                    } else {
                        PillTone::Neutral
                    },
                    if live_notify {
                        t.tr("Ready", "可用")
                    } else {
                        t.tr("Preview", "仅预览")
                    },
                )
                .into_any_element(),
            ),
            mock_banner,
        )))
        .child(group_head(
            t,
            t.tr("Notify me", "提醒我"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "notify-waiting",
                    flashed,
                    true,
                    t.tr("Approval needed", "需要授权"),
                    Some(t.tr(
                        "An agent is waiting for you to allow an action.",
                        "智能体正在等你允许某项操作。",
                    )),
                    switch_btn(
                        t,
                        "sw-notify-wait",
                        this.settings.notify_permission,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_permission = !this.settings.notify_permission;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "notify-events",
                    flashed,
                    false,
                    t.tr("Turn finished", "本轮对话已完成"),
                    Some(t.tr(
                        "The agent finished and is waiting for your next message.",
                        "智能体已完成，正在等你的下一条消息。",
                    )),
                    switch_btn(
                        t,
                        "sw-notify-finish",
                        this.settings.notify_turn_done,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_turn_done = !this.settings.notify_turn_done;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "notify-routines",
                    flashed,
                    false,
                    t.tr("Routine runs", "定时任务运行"),
                    Some(t.tr(
                        "A run finishes or pauses near a plan limit.",
                        "一次运行结束，或因接近套餐限制而暂停。",
                    )),
                    switch_btn(
                        t,
                        "sw-notify-routines",
                        this.settings.notify_routines,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_routines = !this.settings.notify_routines;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "notify-failures",
                    flashed,
                    false,
                    t.tr("Errors", "错误"),
                    Some(t.tr(
                        "A session errored or the agent stopped.",
                        "会话出错或智能体停止。",
                    )),
                    switch_btn(
                        t,
                        "sw-notify-fail",
                        this.settings.notify_failure,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_failure = !this.settings.notify_failure;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "notify-bot-work",
                    flashed,
                    false,
                    t.tr("Bot work sessions", "Bot 工作会话"),
                    Some(t.tr(
                        "Notify when a background Bot work session finishes or errors. Off by default.",
                        "Bot 后台工作会话结束一轮或出错时提醒。默认关闭，不影响 Bot 主对话通知。",
                    )),
                    switch_btn(
                        t,
                        "sw-notify-bot-work",
                        this.settings.notify_bot_work,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_bot_work = !this.settings.notify_bot_work;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "notify-updates",
                    flashed,
                    false,
                    t.tr("Kettu updates", "Kettu 更新"),
                    Some(t.tr(
                        "A new version is ready or needs your action. Notifies once per release.",
                        "新版本下载好了，或者要你动手更新。每个版本只提醒一次。",
                    )),
                    switch_btn(
                        t,
                        "sw-notify-updates",
                        this.settings.notify_updates,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_updates = !this.settings.notify_updates;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "notify-plan-limits",
                    flashed,
                    false,
                    t.tr("Plan limits", "套餐额度"),
                    Some(t.tr(
                        "When a quota hits 90%, runs out, or resets.",
                        "某个额度用到 90%、用完，或者用完后重置了。",
                    )),
                    switch_btn(
                        t,
                        "sw-notify-plan-limits",
                        this.settings.notify_plan_limits,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_plan_limits = !this.settings.notify_plan_limits;
                            cx.notify();
                        },
                    ),
                )),
        )
        .child(group_head(
            t,
            t.tr("How to notify", "提醒方式"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "notify-sound",
                    flashed,
                    true,
                    t.tr("Play notification sound", "播放提示音"),
                    Some(t.tr(
                        "Plays your system default alert sound. Custom tones are not supported yet.",
                        "播放系统默认提示音，暂不支持自定义音色。",
                    )),
                    switch_btn(
                        t,
                        "sw-notify-sound",
                        this.settings.notify_sound,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.notify_sound = !this.settings.notify_sound;
                            cx.notify();
                        },
                    ),
                ))
                .when(this.settings.notify_sound, |el| {
                    el.child(setting_row(
                        t,
                        "notify-sound-timing",
                        flashed,
                        false,
                        t.tr("When to play sound", "提示音触发时机"),
                        Some(t.tr(
                            "Play only while Kettu is in the background, or always.",
                            "默认仅在后台时播放，也可设为始终播放。",
                        )),
                        sound_timing_seg,
                    ))
                    .child(setting_row(
                        t,
                        "notify-sound-preset",
                        flashed,
                        false,
                        t.tr("Alert tone", "提示音色"),
                        Some(if this.live.is_some() {
                            t.tr(
                                "Saved for approval alerts without changing other scenarios; non-muted choices play your system default alert sound.",
                                "保存为授权提醒音色（不影响其他场景）；除静音外均播放系统默认提示音。",
                            )
                        } else {
                            t.tr(
                                "Choice is kept; non-muted options play your system default alert sound.",
                                "会保留你的选择；除静音外均播放系统默认提示音。",
                            )
                        }),
                        row()
                            .gap(px(6.))
                            .child(ghost_btn(
                                t,
                                "btn-preview-tone",
                                t.tr("Preview", "试听"),
                                cx,
                                |this, window, cx| {
                                    this.preview_notification_sound(window, cx);
                                },
                            ))
                            .child(select_trigger(
                                t,
                                "menu-sound-preset",
                                open_menu,
                                None,
                                preset_name,
                                cx,
                            )),
                    ))
                    .when(open_menu == Some("menu-sound-preset"), |menu_el| {
                        menu_el.child(inline_select_menu(
                            t,
                            "menu-sound-preset-opt",
                            this.settings.notify_sound_preset,
                            sound_presets,
                            cx,
                            |this, idx, _, _| {
                                this.settings.notify_sound_preset = idx;
                            },
                        ))
                    })
                })
                .when(cfg!(target_os = "macos"), |el| {
                    el.child(setting_row(
                        t,
                        "notify-island",
                        flashed,
                        false,
                        t.tr("Dynamic Island", "灵动岛"),
                        Some(t.tr(
                            "Not installed · Install on demand from Marketplace › Discover › Plugins",
                            "未安装 · 可前往 Marketplace › 发现 › 插件 按需安装",
                        )),
                        secondary_btn(
                            t,
                            "btn-island-market",
                            t.tr("Install in Marketplace", "前往市场安装"),
                            Some("ArrowUpRight01Icon"),
                            cx,
                            |this, window, cx| {
                                this.close_settings(window, cx);
                                this.navigate(Page::Marketplace, window, cx);
                            },
                        ),
                    ))
                })
                .when(!cfg!(target_os = "linux"), |el| {
                    el.child(setting_row(
                        t,
                        "notify-dock-badge",
                        flashed,
                        false,
                        if cfg!(target_os = "macos") {
                            t.tr("Show badge on Dock icon", "在程序坞图标上显示数字角标")
                        } else {
                            t.tr("Show badge on taskbar button", "在任务栏按钮上显示数字角标")
                        },
                        Some(t.tr(
                            "Sessions waiting for your approval. Numeric badges are not supported yet; background alerts flash the window instead.",
                            "等待你授权的会话。暂不支持数字角标，后台提醒会改为闪烁窗口图标。",
                        )),
                        switch_btn(
                            t,
                            "sw-dock-badge",
                            this.settings.dock_badge,
                            false,
                            cx,
                            |this, _, cx| {
                                this.settings.dock_badge = !this.settings.dock_badge;
                                cx.notify();
                            },
                        ),
                    ))
                }),
        )
}

pub(crate) fn render_account_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();

    if this.settings.subpage == Some(SubPage::CloudSync) {
        let core_domains: [(&str, &str, &str, &str); 12] = [
            (
                "Interface & preferences",
                "界面与交互偏好",
                "Language, color mode, fonts, width, sidebar, notifications, and composer preferences.",
                "语言、外观模式、字体字号、对话宽度、侧边栏布局、通知与发送偏好。",
            ),
            (
                "Themes",
                "主题",
                "Installed catalog themes and custom theme JSON files.",
                "主题库已装主题与自定义主题 JSON。",
            ),
            (
                "Skills",
                "Skills",
                "Marketplace skills, built-in skill toggles, and user plain-text skills.",
                "市场 Skill 清单与版本、内置 Skill 开关、自建纯文本 Skill 目录。",
            ),
            (
                "MCP server definitions",
                "MCP 服务器结构",
                "Names, URLs, commands, and tool filters; secrets sync separately in the E2EE vault.",
                "名称、URL、命令参数与工具过滤；密钥由 E2EE 凭据库单独加密同步。",
            ),
            (
                "Workflows",
                "Workflows",
                "Custom workflow definitions and default step policies.",
                "自建 Workflow 定义与默认步骤策略。",
            ),
            (
                "Slash commands & roles",
                "斜杠命令与智能体角色",
                "Custom slash command and role Markdown files.",
                "自建斜杠命令 Markdown 与角色 Markdown，并发修改保留双副本。",
            ),
            (
                "Installed plugins",
                "已安装插件清单",
                "Marketplace and GitHub plugin manifests and non-secret settings.",
                "Marketplace / GitHub 插件清单与非密钥设置。",
            ),
            (
                "Global, project & Bot memory",
                "全局、项目与 Bot 记忆",
                "End-to-end encrypted global, project, and Bot memory entries.",
                "端到端加密同步全局记忆、项目记忆与 Bot 记忆。",
            ),
            (
                "E2EE secret vault",
                "E2EE 凭据库",
                "API keys, MCP tokens, plugin secrets, SSH credentials, and own-relay keys.",
                "加密同步模型 API Key、MCP 密钥、插件密钥、SSH 凭据与自建中继密钥。",
            ),
            (
                "Hosts, SSH & relay preferences",
                "主机、SSH 与中继偏好",
                "SSH bookmarks, relay region preferences, own relays, and tunnel/inbox rules.",
                "同步 SSH 书签、中继区域偏好、自建中继地址及端口转发/文件收件箱策略。",
            ),
            (
                "Projects & board order",
                "项目元数据与看板顺序",
                "Project names, icons, scripts, and pinned order matched by repo name.",
                "按同名仓库或目录跨机同步项目名称、图标、脚本与置顶顺序。",
            ),
            (
                "Cross-client preferences",
                "跨端客户端偏好",
                "Lightweight theme, font, and language prefs for Web, iOS, and Android.",
                "轻量主题、字体、语言与交互偏好，供 Web、iOS、Android 客户端快速对齐。",
            ),
        ];
        let optional_domains: [(&str, &str, &str, &str); 4] = [
            (
                "Bot personas & backups",
                "Bot 人设备份与模板",
                "Encrypted backups of single-instance Bots and multi-host Bot templates.",
                "单实例 Bot 仅做加密备份；设为「多机独立副本」的 Bot 会在各设备实例化。",
            ),
            (
                "Routine templates",
                "Routines 定时任务模板",
                "Synced as paused on other computers to avoid duplicate triggers.",
                "同步到其他电脑时默认置为「暂停」，防止同一条定时任务重复触发。",
            ),
            (
                "SSH host bookmarks",
                "SSH 主机书签元数据",
                "Aliases, addresses, ports, and fingerprints; keys stay in the E2EE vault.",
                "同步别名、地址、端口与主机指纹；密钥仅经 E2EE 凭据库同步。",
            ),
            (
                "Model provider definitions",
                "模型 API 定义",
                "API endpoints, custom model lists, and pricing paired with vaulted keys.",
                "同步 API 地址、自定义模型清单与价格，与 E2EE 凭据库中的 API Key 自动配对。",
            ),
        ];

        let mut core_card = card(t, false);
        for (idx, (en_n, zh_n, en_d, zh_d)) in core_domains.into_iter().enumerate() {
            core_card = core_card.child(setting_row(
                t,
                match idx {
                    0 => "sync-domain-0",
                    1 => "sync-domain-1",
                    2 => "sync-domain-2",
                    3 => "sync-domain-3",
                    4 => "sync-domain-4",
                    5 => "sync-domain-5",
                    6 => "sync-domain-6",
                    7 => "sync-domain-7",
                    8 => "sync-domain-8",
                    9 => "sync-domain-9",
                    10 => "sync-domain-10",
                    _ => "sync-domain-11",
                },
                flashed,
                idx == 0,
                t.tr(en_n, zh_n),
                Some(t.tr(en_d, zh_d)),
                switch_btn(
                    t,
                    ("sw-sync-core", idx),
                    this.settings.sync_core_domains[idx],
                    false,
                    cx,
                    move |this, _, cx| {
                        this.settings.sync_core_domains[idx] =
                            !this.settings.sync_core_domains[idx];
                        cx.notify();
                    },
                ),
            ));
        }

        let mut opt_card = card(t, false);
        for (idx, (en_n, zh_n, en_d, zh_d)) in optional_domains.into_iter().enumerate() {
            opt_card = opt_card.child(setting_row(
                t,
                match idx {
                    0 => "sync-opt-0",
                    1 => "sync-opt-1",
                    2 => "sync-opt-2",
                    _ => "sync-opt-3",
                },
                flashed,
                idx == 0,
                t.tr(en_n, zh_n),
                Some(t.tr(en_d, zh_d)),
                switch_btn(
                    t,
                    ("sw-sync-opt", idx),
                    this.settings.sync_optional_domains[idx],
                    false,
                    cx,
                    move |this, _, cx| {
                        this.settings.sync_optional_domains[idx] =
                            !this.settings.sync_optional_domains[idx];
                        cx.notify();
                    },
                ),
            ));
        }

        return col()
            .child(subpage_header(
                t,
                "back-from-cloud-sync",
                t.tr("Account", "账号"),
                t.tr("Cloud sync", "云同步"),
                t.tr(
                    "Sync your full workspace end-to-end encrypted via Kettu Cloud, your own relay, or a storage plugin.",
                    "经官方 Kettu 云、自建中继或存储插件，以端到端加密方式同步全量工作环境；主密钥仅保存在你自己的设备上。",
                ),
                cx,
                |this, _, cx| {
                    this.settings.subpage = None;
                    this.settings.scroll_epoch += 1;
                    cx.notify();
                },
            ))
            .child(
                card(t, true)
                    .child(setting_row(
                        t,
                        "sync-master",
                        flashed,
                        true,
                        t.tr("End-to-end encrypted cloud sync", "端到端加密云同步"),
                        Some(t.tr("Never synced", "尚未同步")),
                        secondary_btn(
                            t,
                            "btn-sync-now",
                            t.tr("Sync now", "立即同步"),
                            Some("RefreshIcon"),
                            cx,
                            |this, _, cx| {
                                let msg = this.theme.tr(
                                    "Cloud sync UI placeholder — sync daemon is not yet wired.",
                                    "云同步 UI 占位：原生同步服务尚未接入。",
                                );
                                this.notice(msg, cx);
                            },
                        ),
                    ))
                    .child(setting_row(
                        t,
                        "sync-quota",
                        flashed,
                        false,
                        t.tr("Encrypted cloud vault usage", "云端密文库用量"),
                        Some(t.tr(
                            "Zero-knowledge server storage; only AES-256-GCM ciphertext is stored.",
                            "服务端零知识，仅保存 AES-256-GCM 密文。",
                        )),
                        status_pill(t, PillTone::Neutral, "0 B / 1 GB"),
                    )),
            )
            .child(group_head(
                t,
                t.tr("Synced content", "同步内容"),
                Some(12),
                None,
                Some(t.tr(
                    "Each domain uses a subkey derived via HKDF from your 256-bit master key.",
                    "每个同步域均由 256-bit 同步主密钥经 HKDF 派生独立子密钥端到端加密。",
                )),
            ))
            .child(core_card)
            .child(group_head(
                t,
                t.tr("Optional items", "可选扩展项"),
                Some(4),
                None,
                None,
            ))
            .child(opt_card)
            .child(group_head(
                t,
                t.tr("Encryption & trust", "端到端加密与信任策略"),
                None,
                None,
                None,
            ))
            .child(
                card(t, false)
                    .child(setting_row(
                        t,
                        "sync-master-key",
                        flashed,
                        true,
                        t.tr("Sync master key", "同步主密钥"),
                        Some(t.tr(
                            "Kept in this computer's keychain; never leaves your devices.",
                            "256-bit 独立同步主密钥保存在本机系统钥匙串，服务端无法解密或找回。",
                        )),
                        status_pill(t, PillTone::Neutral, t.tr("Not initialized", "未初始化")),
                    ))
                    .child(setting_row(
                        t,
                        "sync-auto-handoff",
                        flashed,
                        false,
                        t.tr(
                            "Auto-trust paired devices for key handoff",
                            "已配对设备自动信任并接收主密钥",
                        ),
                        Some(t.tr(
                            "Automatically approve master key transfer to your paired devices.",
                            "默认开启。已通过授权配对的自有设备请求同步主密钥时自动放行。",
                        )),
                        switch_btn(
                            t,
                            "sw-sync-handoff",
                            this.settings.sync_auto_trust_handoff,
                            false,
                            cx,
                            |this, _, cx| {
                                this.settings.sync_auto_trust_handoff =
                                    !this.settings.sync_auto_trust_handoff;
                                cx.notify();
                            },
                        ),
                    ))
                    .child(setting_row(
                        t,
                        "sync-exec-gate",
                        flashed,
                        false,
                        t.tr(
                            "Require approval for synced executables",
                            "新机可执行配置启用人工审批门禁",
                        ),
                        Some(t.tr(
                            "Confirm synced local stdio MCP commands, plugin scripts, and workflows before activation.",
                            "开启后，来自其他设备的本地 stdio MCP、插件脚本与 Workflow 需逐项确认后激活。",
                        )),
                        switch_btn(
                            t,
                            "sw-sync-gate",
                            this.settings.sync_executable_gate,
                            false,
                            cx,
                            |this, _, cx| {
                                this.settings.sync_executable_gate =
                                    !this.settings.sync_executable_gate;
                                cx.notify();
                            },
                        ),
                    )),
            )
            .child(group_head(
                t,
                t.tr("Storage backend", "存储后端与在线热推"),
                None,
                None,
                None,
            ))
            .child(card(t, false).child(setting_row(
                t,
                "sync-backend",
                flashed,
                true,
                t.tr("Offline encrypted storage backend", "离线密文存储后端"),
                Some(t.tr(
                    "Official zero-knowledge Kettu Cloud (1 GB Free / 20 GB Pro), own relay, or plugin.",
                    "默认内置官方零知识加密云库，也可切换至自建 Relay 或第三方存储插件。",
                )),
                status_pill(t, PillTone::Accent, t.tr("Kettu Cloud", "Kettu Cloud（官方）")),
            )));
    }

    let cloud_on = this.settings.use_kettu_cloud;
    let enabled_sync_count = this
        .settings
        .sync_core_domains
        .iter()
        .filter(|&&v| v)
        .count();
    let sync_meta = if !cloud_on {
        t.tr("Off", "已关闭").to_owned()
    } else if t.zh {
        format!("已选 {enabled_sync_count}/12 项")
    } else {
        format!("{enabled_sync_count}/12 enabled")
    };

    col()
        .child(page_header(
            t,
            t.tr("Account", "账号"),
            t.tr(
                "Kettu cloud account, encrypted sync preferences, and local harness credentials.",
                "Kettu 云账号、端到端加密同步偏好与本地编码工具凭据。",
            ),
        ))
        .child(
            card(t, true)
                .child(
                    row()
                        .p(px(16.))
                        .gap(px(14.))
                        .justify_between()
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(12.))
                                .child(
                                    row()
                                        .w(px(40.))
                                        .h(px(40.))
                                        .justify_center()
                                        .rounded(px(999.))
                                        .bg(t.c("bg-subtle"))
                                        .border_1()
                                        .border_color(t.c("border-default"))
                                        .child(icon("UserIcon", 18., t.c("shell-muted"))),
                                )
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(
                                            row()
                                                .gap(px(8.))
                                                .child(
                                                    div()
                                                        .text_size(px(t.ui + 0.5))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(t.c("shell-strong"))
                                                        .child(t.tr("Not signed in", "未登录")),
                                                )
                                                .child(status_pill(
                                                    t,
                                                    PillTone::Neutral,
                                                    t.tr("Local isolated", "本地隔离"),
                                                )),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(t.ui - 1.))
                                                .line_height(px(17.))
                                                .text_color(t.c("shell-muted"))
                                                .child(t.tr(
                                                    "Kettu works without an account. Sign-in is only needed for cloud relay and cross-device sync.",
                                                    "Kettu 无需登录即可完整使用本地功能；仅云端中继与跨设备同步需要账号。",
                                                )),
                                        ),
                                ),
                        )
                        .child(primary_btn(
                            t,
                            "btn-account-signin",
                            t.tr("Sign in", "浏览器登录"),
                            Some("ArrowUpRight01Icon"),
                            cx,
                            |this, _, cx| {
                                let msg = this.theme.tr(
                                    "Isolated UI mode: OAuth browser sign-in is disabled so user credentials stay untouched.",
                                    "本地隔离模式：已禁用浏览器 OAuth 登录，不会触碰任何真实账号凭据。",
                                );
                                this.notice(msg, cx);
                            },
                        )),
                )
                .child(setting_row(
                    t,
                    "account-cloud",
                    flashed,
                    false,
                    t.tr("Use Kettu cloud services", "启用 Kettu 云服务"),
                    Some(t.tr(
                        "Turn off for strict self-hosted operation (disables relay & public artifact links).",
                        "关闭后进入纯本地自托管模式（停用云端中继配对与公开产物分享）。",
                    )),
                    switch_btn(t, "sw-use-cloud", cloud_on, false, cx, |this, _, cx| {
                        this.settings.use_kettu_cloud = !this.settings.use_kettu_cloud;
                        cx.notify();
                    }),
                ))
                .child(nav_row(
                    t,
                    ("nav-cloud-sync", false),
                    None,
                    (
                        t.tr("Cloud sync", "云同步"),
                        Some(t.tr(
                            "Choose which local preferences encrypt and sync once signed in.",
                            "配置登录后允许端到端加密同步的数据类别。",
                        )),
                    ),
                    Some(&sync_meta),
                    cx,
                    |this, _, cx| {
                        this.settings.subpage = Some(SubPage::CloudSync);
                        this.settings.scroll_epoch += 1;
                        cx.notify();
                    },
                )),
        )
        .child(group_head(
            t,
            t.tr("Agent & tool credentials", "编码工具本地凭据"),
            None,
            None,
            Some(t.tr(
                "Coding agents authenticate straight with their own vendors on this machine.",
                "各编码智能体直接在本机与对应模型服务商认证，不经过 Kettu 云端。",
            )),
        ))
        .child(
            card(t, false)
                .child(credential_owner_row(
                    t,
                    true,
                    "ClaudeMark",
                    "Claude Code",
                    t.tr(
                        "Managed by `claude login` on this computer",
                        "由本机 `claude login` 独立管理",
                    ),
                ))
                .child(credential_owner_row(
                    t,
                    false,
                    "CodexMark",
                    "Codex CLI",
                    t.tr(
                        "Managed by `codex login` on this computer",
                        "由本机 `codex login` 独立管理",
                    ),
                ))
                .child(credential_owner_row(
                    t,
                    false,
                    "OpenCodeMark",
                    "OpenCode",
                    t.tr(
                        "Managed by `opencode auth` on this computer",
                        "由本机 `opencode auth` 独立管理",
                    ),
                )),
        )
}

fn credential_owner_row(
    t: Theme,
    first: bool,
    mark: &'static str,
    name: &str,
    detail: &str,
) -> Div {
    row()
        .min_h(px(54.))
        .py(px(10.))
        .px(px(16.))
        .gap(px(12.))
        .justify_between()
        .when(!first, |el| {
            el.border_t_1().border_color(t.c("border-subtle"))
        })
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(10.))
                .child(icon(mark, 18., t.c("shell-ink")))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-ink"))
                                .child(SharedString::from(name.to_owned())),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(detail.to_owned())),
                        ),
                ),
        )
        .child(status_pill(
            t,
            PillTone::Neutral,
            t.tr("Host local", "主机本地"),
        ))
}

pub(crate) fn render_browser_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();
    let open_menu = this.settings.open_menu;

    let engine_seg = segmented(
        t,
        "seg-browser-engine",
        this.settings.browser_engine_mode,
        &[
            (0usize, t.tr("Kettu Built-in", "Kettu 内置")),
            (1, t.tr("Desktop Extension", "桌面扩展")),
            (2, t.tr("Chrome Direct", "Chrome 直连")),
        ],
        cx,
        |this, mode, _, cx| {
            this.settings.browser_engine_mode = mode;
            this.settings.browser_builtin = mode == 0;
            cx.notify();
        },
    );

    let idle_opts: &[(usize, &str, Option<&str>)] = &[
        (0, t.tr("Immediate after turn", "回合结束立即断开"), None),
        (1, t.tr("After 60s", "60 秒后"), None),
        (2, t.tr("After 5m", "5 分钟后"), None),
        (3, t.tr("Manual", "手动断开"), None),
    ];
    let idle_label = idle_opts[this.settings.browser_idle_idx.min(idle_opts.len() - 1)].1;

    let open_links_seg = segmented(
        t,
        "seg-open-links-in",
        this.settings.browser_open_links_in,
        &[
            (0usize, t.tr("Default browser", "默认浏览器")),
            (1, t.tr("Session browser", "会话浏览器")),
            (2, t.tr("Ask", "每次询问")),
        ],
        cx,
        |this, mode, _, cx| {
            this.settings.browser_open_links_in = mode;
            cx.notify();
        },
    );

    let confirming_clear = this.settings.confirm_clear_browser;
    let clear_ctl = if confirming_clear {
        row()
            .gap(px(6.))
            .child(ghost_btn(
                t,
                "btn-cancel-clear-browser",
                t.tr("Cancel", "取消"),
                cx,
                |this, _, cx| {
                    this.settings.confirm_clear_browser = false;
                    cx.notify();
                },
            ))
            .child(danger_btn(
                t,
                "btn-confirm-clear-browser",
                t.tr("Clear", "清除"),
                true,
                cx,
                |this, _, cx| {
                    this.settings.confirm_clear_browser = false;
                    let msg = this.theme.tr("Browsing data cleared.", "浏览数据已清除。");
                    this.notice(msg, cx);
                    cx.notify();
                },
            ))
            .into_any_element()
    } else {
        secondary_btn(
            t,
            "btn-clear-browser",
            t.tr("Clear…", "清除…"),
            Some("Delete02Icon"),
            cx,
            |this, _, cx| {
                this.settings.confirm_clear_browser = true;
                cx.notify();
            },
        )
        .into_any_element()
    };

    col()
        .child(page_header(
            t,
            t.tr("Browser", "浏览器"),
            t.tr(
                "Built-in browser, desktop browser connection, sign-ins, how links open, and site data.",
                "内置浏览器、桌面浏览器连接、登录状态、链接怎么打开和网站数据。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("Browser engine", "浏览器引擎"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "browser-engine",
                    flashed,
                    true,
                    t.tr("Default browser", "默认浏览器"),
                    Some(t.tr(
                        "New sessions use the built-in browser by default and can switch to a desktop browser anytime.",
                        "新建会话默认内置浏览器，会话内可随时切至桌面浏览器。",
                    )),
                    engine_seg,
                ))
                .child(setting_row(
                    t,
                    "browser-ext-status",
                    flashed,
                    false,
                    t.tr("Desktop browser connection", "桌面浏览器连接"),
                    Some(t.tr(
                        "Connect via the official Kettu desktop browser extension or Chrome 144+ remote debugging.",
                        "通过官方 Kettu 桌面浏览器扩展（Native Messaging）或 Chrome 144+ 免插件远程调试直连。",
                    )),
                    row()
                        .gap(px(8.))
                        .child(status_pill(t, PillTone::Neutral, t.tr("Not connected", "未连接")))
                        .child(secondary_btn(
                            t,
                            "btn-browser-test",
                            t.tr("Test connection", "测试连接"),
                            None,
                            cx,
                            |this, _, cx| {
                                let msg = this.theme.tr(
                                    "Desktop browser bridge UI placeholder.",
                                    "桌面浏览器连接 UI 占位：尚未接入扩展宿主桥接。",
                                );
                                this.notice(msg, cx);
                            },
                        )),
                )),
        )
        .child(group_head(
            t,
            t.tr("External browser safety & control", "外部浏览器安全与控制"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "browser-privacy",
                    flashed,
                    true,
                    t.tr(
                        "Access only Kettu tab group & shared tabs",
                        "仅访问 Kettu 标签组与我共享的标签",
                    ),
                    Some(t.tr(
                        "Do not list or read other private tabs in your desktop browser by default.",
                        "默认不向智能体列出或读取你桌面浏览器中的其他私人标签与网址。",
                    )),
                    switch_btn(
                        t,
                        "sw-browser-isolate",
                        this.settings.browser_isolate_projects,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.browser_isolate_projects =
                                !this.settings.browser_isolate_projects;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "browser-idle-unload",
                    flashed,
                    false,
                    t.tr("Auto-detach debugging when idle", "空闲后自动断开调试"),
                    Some(t.tr(
                        "Release the debugging connection after a turn ends to clear the browser banner.",
                        "回合结束后自动释放调试连接，消除浏览器顶部调试提示条。",
                    )),
                    select_trigger(t, "menu-browser-idle", open_menu, None, idle_label, cx),
                ))
                .when(open_menu == Some("menu-browser-idle"), |el| {
                    el.child(inline_select_menu(
                        t,
                        "menu-browser-idle-opt",
                        this.settings.browser_idle_idx,
                        idle_opts,
                        cx,
                        |this, idx, _, _| {
                            this.settings.browser_idle_idx = idx;
                        },
                    ))
                }),
        )
        .child(group_head(t, t.tr("Sign-ins", "登录状态"), None, None, None))
        .child(card(t, false).child(setting_row(
            t,
            "browser-sign-ins",
            flashed,
            true,
            t.tr("Bring sign-ins from other browsers", "从其他浏览器带来登录"),
            Some(t.tr(
                "Copy sign-ins for sites you pick. Passwords and passkeys stay where they are.",
                "复制你选的网站的登录。密码和 passkey 留在原处。",
            )),
            secondary_btn(
                t,
                "btn-bring-signins",
                t.tr("Bring sign-ins…", "带来登录…"),
                None,
                cx,
                |this, _, cx| {
                    let msg = this.theme.tr(
                        "Bring sign-ins UI placeholder.",
                        "带来登录 UI 占位：尚未接入浏览器 Cookie 导入服务。",
                    );
                    this.notice(msg, cx);
                },
            ),
        )))
        .child(group_head(
            t,
            t.tr("Links from agents", "智能体给出的链接"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "browser-open-links",
                    flashed,
                    true,
                    t.tr("Open links in", "链接打开方式"),
                    Some(t.tr(
                        "Where links in agent replies open. Local addresses always open in the session browser.",
                        "智能体回复中的链接在哪里打开。本地地址始终在会话浏览器中打开。",
                    )),
                    open_links_seg,
                ))
                .child(setting_row(
                    t,
                    "browser-confirm-links",
                    flashed,
                    false,
                    t.tr(
                        "Ask before opening a site for the first time",
                        "首次打开站点前先询问",
                    ),
                    Some(t.tr(
                        "Show the full address and let you choose where to open it.",
                        "显示完整地址，并让你选择在哪里打开。",
                    )),
                    switch_btn(
                        t,
                        "sw-confirm-links",
                        this.settings.browser_confirm_links,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.browser_confirm_links =
                                !this.settings.browser_confirm_links;
                            cx.notify();
                        },
                    ),
                )),
        )
        .child(group_head(
            t,
            t.tr("Site data", "站点数据"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "browser-clear-data",
            flashed,
            true,
            t.tr("Clear browsing data", "清除浏览数据"),
            Some(t.tr(
                "Sign-ins, cookies, storage, and cache in Kettu's browser, including brought sign-ins.",
                "Kettu 浏览器的登录、cookie、存储和缓存，包括从其他浏览器带来的。",
            )),
            clear_ctl,
        )))
}

#[cfg(test)]
mod tests {
    use super::{normalize_thinking_mode, sidebar_page_pill_visible, thinking_mode_options};
    use crate::{Page, sidebar::SIDEBAR_PAGES, ui::Theme};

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
            ]
        );
        for idx in 0..SIDEBAR_PAGES.len() {
            assert!(sidebar_page_pill_visible(idx, false));
        }
    }

    #[test]
    fn live_thinking_mode_uses_two_host_supported_states_while_preview_keeps_three() {
        let t = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let live_vals: Vec<usize> = thinking_mode_options(t, true)
            .into_iter()
            .map(|(v, _)| v)
            .collect();
        let preview_vals: Vec<usize> = thinking_mode_options(t, false)
            .into_iter()
            .map(|(v, _)| v)
            .collect();
        assert_eq!(live_vals, vec![1, 2]);
        assert_eq!(preview_vals, vec![0, 1, 2]);
        assert_eq!(normalize_thinking_mode(0, true), 2);
        assert_eq!(normalize_thinking_mode(1, true), 1);
        assert_eq!(normalize_thinking_mode(2, true), 2);
        assert_eq!(normalize_thinking_mode(0, false), 0);
    }
}
