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
        inline_select_menu, inline_select_menu_lead, isolation_banner, nav_row, page_header,
        primary_btn, secondary_btn, segmented, select_trigger, select_trigger_lead,
        setting_block_row, setting_row, status_pill, subpage_header, switch_btn, us_flag,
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
            (EffortStyle::Dial, t.tr("Dial", "表盘")),
            (EffortStyle::Spectrum, t.tr("Spectrum", "光谱")),
            (EffortStyle::Wave, t.tr("Wave", "谐波")),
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

    let sidebar_pills = render_sidebar_page_pills(this, cx);
    let sidebar_customized =
        this.settings.sidebar_pages != [true; 7] || this.settings.collapse_empty_panel;
    let reset_sidebar_btn = sidebar_customized.then(|| {
        ghost_btn(
            t,
            "btn-reset-sidebar-pages",
            t.tr("Restore defaults", "恢复默认"),
            cx,
            |this, _, cx| {
                this.settings.sidebar_pages = [true; 7];
                this.settings.collapse_empty_panel = false;
                cx.notify();
            },
        )
        .into_any_element()
    });

    let always_on_top = this.sidebar.window_pinned;
    let hover_sidebar = this.settings.hover_open_sidebar;
    let auto_follow = this.settings.auto_follow_turns;
    let reduce_motion = this.theme.reduce_motion;
    let reduce_transparency = this.theme.reduce_transparency;

    col()
        .child(page_header(
            t,
            t.tr("Appearance", "外观"),
            t.tr(
                "Themes, color mode, typography, zoom, sidebar pages, and motion preferences.",
                "主题、亮暗外观、字体字号、界面缩放、侧栏入口与动态效果。",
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
                    t.tr("Color theme", "配色主题"),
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
                    t.tr("Color mode", "外观模式"),
                    Some(t.tr(
                        "Follow OS dark/light appearance or lock a mode.",
                        "跟随操作系统亮暗色或固定浅色、深色。",
                    )),
                    color_seg,
                ))
                .child(setting_block_row(
                    t,
                    ("appearance-effort-style", flashed, false),
                    (
                        t.tr("Thinking effort control style", "思考强度控件样式"),
                        Some(t.tr(
                            "Visual dial, spectrum bar, or harmonic wave inside model menus.",
                            "模型选择器内思考强度的视觉形态与氛围光晕。",
                        )),
                    ),
                    Some(effort_seg.into_any_element()),
                    effort_preview,
                )),
        )
        .child(group_head(t, t.tr("Icons", "图标"), None, None, None))
        .child(card(t, false).child(setting_block_row(
            t,
            ("appearance-app-icon", flashed, true),
            (
                t.tr("App & system bar icon", "应用图标与托盘图标"),
                Some(t.tr(
                    "Choose desktop tile finish and menu bar / system tray glyph style.",
                    "选择桌面图标风格以及系统状态栏或托盘图标样式。",
                )),
            ),
            None,
            icon_preview,
        )))
        .child(group_head(
            t,
            t.tr("Typography & scale", "排版与缩放"),
            None,
            reset_fonts_btn,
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
                        t.tr("Text size", "正文字号"),
                        Some(t.tr(
                            "Controls interface labels and reply prose readability.",
                            "同时调整界面标签字号与智能体回复正文大小。",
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
                            "Used across code fences, inline spans, and diff hunks.",
                            "应用于代码块、行内代码标签与差异对比视图。",
                        )),
                    ),
                    Some(code_scale_seg.into_any_element()),
                    code_preview,
                )),
        )
        .child(fonts_card)
        .child(group_head(
            t,
            t.tr("Window & sidebar", "窗口与侧栏"),
            None,
            reset_sidebar_btn,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "appearance-window-sidebar",
                    flashed,
                    true,
                    t.tr("Keep window on top", "窗口置顶"),
                    Some(t.tr(
                        "Float Kettu above editors and browsers while collaborating.",
                        "与其他编辑器或浏览器并排协作时保持主窗口置顶。",
                    )),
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
                ))
                .child(setting_row(
                    t,
                    "appearance-hover-sidebar",
                    flashed,
                    false,
                    t.tr(
                        "Show collapsed sidebar on hover",
                        "悬停时显示已收起的侧边栏",
                    ),
                    Some(t.tr(
                        "Point to the sidebar button to show the session list over the page.",
                        "将鼠标移至侧边栏按钮即可临时显示会话列表。",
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
                .child(setting_row(
                    t,
                    "appearance-auto-follow",
                    flashed,
                    false,
                    t.tr("Follow active streaming turns", "自动跟随流式输出滚动"),
                    Some(t.tr(
                        "Keep the thread pinned to the bottom until you scroll up.",
                        "生成回复期间自动贴底滚动，向上翻阅时立即暂停。",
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
                .child(setting_block_row(
                    t,
                    ("appearance-sidebar-pages", flashed, false),
                    (
                        t.tr("Pages shown in the sidebar", "侧边栏显示的导航页"),
                        Some(t.tr(
                            "Toggle top-level destinations visible above your project list.",
                            "开关项目列表上方显示的顶级功能入口。",
                        )),
                    ),
                    None,
                    sidebar_pills,
                )),
        )
        .child(group_head(
            t,
            t.tr("Motion & accessibility", "无障碍与动效"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "appearance-reduce-motion",
                    flashed,
                    true,
                    t.tr("Reduce motion", "减少动态效果"),
                    Some(t.tr(
                        "Disable spring physics and streaming shimmer animations.",
                        "停用弹簧过渡动画与思考流光效果，改为即时切换。",
                    )),
                    switch_btn(
                        t,
                        "sw-reduce-motion",
                        reduce_motion,
                        false,
                        cx,
                        |this, window, cx| {
                            this.settings.always_reduce_motion = !this.theme.reduce_motion;
                            this.theme.reduce_motion =
                                this.settings.always_reduce_motion || cx.reduce_motion();
                            this.apply_theme(window, cx);
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "appearance-reduce-transparency",
                    flashed,
                    false,
                    t.tr("Reduce transparency", "降低透明度"),
                    Some(t.tr(
                        "Render cards, sidebars, and popovers with solid opaque fills.",
                        "将侧边栏、设置卡片与浮层渲染为纯色不透明背景。",
                    )),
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
        EffortStyle::Dial => {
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
        EffortStyle::Spectrum => {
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

fn render_icon_pickers(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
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

    col()
        .gap(px(10.))
        .child(tile_row)
        .child(
            row()
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("System tray glyph", "托盘图标样式")),
                )
                .child(tray_seg),
        )
        .child(tray_bar)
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
        if this.live.is_some() && !crate::sidebar::SIDEBAR_PAGES[idx].available_in_live() {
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

pub(crate) fn render_conversation_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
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

    let thinking_seg = segmented(
        t,
        "seg-thinking-mode",
        this.settings.thinking_mode,
        &[
            (0usize, t.tr("Streaming", "生成时展开")),
            (1, t.tr("Expanded", "始终展开")),
            (2, t.tr("Collapsed", "默认折叠")),
        ],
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
        &[(1usize, t.tr("Default", "标准")), (2, t.tr("Wide", "宽屏"))],
        cx,
        |this, val, _, cx| {
            this.settings.conversation_width = val;
            this.layout.thread_width = None;
            cx.notify();
        },
    );

    col()
        .child(page_header(
            t,
            t.tr("Conversation", "对话"),
            t.tr(
                "Composer behavior, thinking blocks, tool call disclosure, and code block layout.",
                "输入框发送逻辑、思考过程展开策略、工具调用层级与代码块排版。",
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
                    t.tr("Restore the last prompt after stopping a turn", "打断输出后回填上一条提示词到输入框"),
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
                        t.tr("Restore attached images and files with the interrupted prompt.", "打断回填时一并恢复刚刚发出的图片和文件附件。")
                    }else{
                        t.tr("Enable prompt restoration above to use this option.", "仅在上方开启打断后回填提示词时生效。")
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
                    "conv-guided-questions",
                    flashed,
                    false,
                    t.tr("Interactive guided question cards", "交互式多选提问卡片"),
                    Some(t.tr(
                        "Render structured agent clarifications as clickable option tiles.",
                        "将智能体发起的澄清问题渲染为可点击的选项卡片。",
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
                )),
        )
        .child(group_head(
            t,
            t.tr("Thread & tool steps", "对话流与步骤"),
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
                    t.tr("Thinking blocks", "思考过程展示"),
                    Some(t.tr(
                        "How reasoning blocks behave during and after a response.",
                        "推理思考区块在流式输出期间与完成后的默认展开状态。",
                    )),
                    thinking_seg,
                ))
                .child(setting_row(
                    t,
                    "conv-tool-expand",
                    flashed,
                    false,
                    t.tr("Auto-expand active tool calls", "自动展开运行中的工具调用"),
                    Some(t.tr(
                        "Show live diffs and shell output while a step is executing.",
                        "工具执行期间实时展开文件差异与命令输出。",
                    )),
                    switch_btn(
                        t,
                        "sw-auto-expand-tools",
                        this.settings.auto_expand_tools,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.auto_expand_tools = !this.settings.auto_expand_tools;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "conv-collapse-finished",
                    flashed,
                    false,
                    t.tr("Compact steps after turn completes", "回合完成后自动收起步骤组"),
                    Some(t.tr(
                        "Fold intermediate reads and searches into a single summary bar.",
                        "回答生成完毕后将中间检索与读取步骤折叠为摘要条。",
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
                    "conv-cache-notice",
                    flashed,
                    false,
                    t.tr("Prompt cache expiry notices", "提示词缓存过期提醒"),
                    Some(t.tr(
                        "Show subtle timestamp markers when idle beyond provider cache TTL.",
                        "会话静置超过模型缓存有效期时在输入框旁显示温和提示。",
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
        .child(group_head(
            t,
            t.tr("Layout & code", "版式与代码"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "conv-code-layout",
                    flashed,
                    true,
                    t.tr("Conversation reading width", "对话阅读列宽"),
                    Some(t.tr(
                        "Maximum measure of messages inside wide workbench windows.",
                        "大尺寸窗口下消息正文与代码块的阅读宽度。",
                    )),
                    width_seg,
                ))
                .child(setting_row(
                    t,
                    "conv-wrap-code",
                    flashed,
                    false,
                    t.tr("Soft-wrap long lines in code blocks", "代码块长行自动折行"),
                    Some(t.tr(
                        "Wrap lines instead of scrolling horizontally inside replies.",
                        "在回复代码块内自动软折行，减少横向滚动。",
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
                )),
        )
}

pub(crate) fn render_notifications_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();
    let open_menu = this.settings.open_menu;
    let sound_presets: &[(usize, &str, Option<&str>)] = &[
        (0, t.tr("Glass", "清脆琉璃"), None),
        (1, t.tr("Breeze", "微风和弦"), None),
        (2, t.tr("Pop", "轻巧气泡"), None),
        (3, t.tr("Subtle", "低频木琴"), None),
    ];
    let preset_name = sound_presets[this.settings.notify_sound_preset].1;

    let mock_banner = row()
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
                                    "Turn finished in background",
                                    "后台智能体会话已完成本轮回复",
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
            |this, _, cx| {
                this.settings.test_notifications_sent += 1;
                let count = this.settings.test_notifications_sent;
                let msg = if this.theme.zh {
                    format!("测试通知 #{count}：后台智能体已完成本轮回复。")
                } else {
                    format!("Test notification #{count}: Background turn finished.")
                };
                this.notice(msg, cx);
                cx.notify();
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
                Some(t.tr(
                    "Send a live test notice inside the workbench.",
                    "在当前工作台立即触发一条真实通知反馈。",
                )),
            ),
            None,
            mock_banner,
        )))
        .child(group_head(
            t,
            t.tr("When to notify", "触发条件"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "notify-events",
                    flashed,
                    true,
                    t.tr("Turn finished in background", "后台回合执行完成"),
                    Some(t.tr(
                        "Alert when a long-running turn finishes while viewing another session or app.",
                        "浏览其他会话或切换到外部应用期间，回合完成时发出提醒。",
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
                    "notify-waiting",
                    flashed,
                    false,
                    t.tr("Agent waiting for approval or answer", "智能体等待审批或回答"),
                    Some(t.tr(
                        "Notify immediately when a tool permission prompt or question blocks progress.",
                        "工具请求权限审批或发起多选追问时立即通知。",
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
                    "notify-failures",
                    flashed,
                    false,
                    t.tr("Turn or routine failed", "回合或定时任务异常中止"),
                    Some(t.tr(
                        "Alert on unexpected harness exits, quota exhaustion, or network drops.",
                        "当驱动异常退出、额度耗尽或连接中断时发出告警。",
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
                )),
        )
        .child(group_head(
            t,
            t.tr("Sound & badge", "音效与角标"),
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
                    t.tr("Play notification sound", "播放提示音效"),
                    Some(t.tr(
                        "Short acoustic cue accompanying desktop alerts.",
                        "触发通知提醒时播放简短柔和提示音。",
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
                        "notify-sound-preset",
                        flashed,
                        false,
                        t.tr("Alert tone", "提示音色"),
                        None,
                        row()
                            .gap(px(6.))
                            .child(ghost_btn(
                                t,
                                "btn-preview-tone",
                                t.tr("Preview", "试听"),
                                cx,
                                move |this, _, cx| {
                                    let note = if this.theme.zh {
                                        format!("试听音色：{preset_name}（本地隔离无音频输出）")
                                    } else {
                                        format!(
                                            "Previewing \"{preset_name}\" (audio muted in isolated UI mode)"
                                        )
                                    };
                                    this.notice(note, cx);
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
                .child(setting_row(
                    t,
                    "notify-dock-badge",
                    flashed,
                    false,
                    t.tr("Unread badge on taskbar / Dock", "任务栏 / 程序坞未读圆点"),
                    Some(t.tr(
                        "Mark the application icon whenever a session finishes unread or awaits input.",
                        "有未读回复或待审批步骤时在系统图标上显示提示角标。",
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
                )),
        )
}

pub(crate) fn render_account_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();

    if this.settings.subpage == Some(SubPage::CloudSync) {
        return col()
            .child(subpage_header(
                t,
                "back-from-cloud-sync",
                t.tr("Account", "账号"),
                t.tr("Cloud sync", "云同步"),
                t.tr(
                    "End-to-end encrypted items synced across your signed-in Kettu devices.",
                    "登录 Kettu 云账号后在多设备间端到端加密同步的数据项。",
                ),
                cx,
                |this, _, cx| {
                    this.settings.subpage = None;
                    this.settings.scroll_epoch += 1;
                    cx.notify();
                },
            ))
            .child(isolation_banner(
                t,
                t.tr("Not signed in — local preferences only", "当前未登录 — 仅保存本地偏好"),
                t.tr(
                    "Toggles below update your in-memory sync policy. No network calls or account tokens are used in isolated mode.",
                    "以下开关会保存在当前内存会话中；本地隔离阶段不会发起云端请求或读取账号令牌。",
                ),
            ))
            .child(
                card(t, true)
                    .child(setting_row(
                        t,
                        "sync-settings",
                        flashed,
                        true,
                        t.tr("Settings & keyboard shortcuts", "设置与键盘快捷键"),
                        Some(t.tr(
                            "Theme, typography, conversation rules, and custom bindings.",
                            "主题、排版字号、对话偏好与自定义快捷键绑定。",
                        )),
                        switch_btn(
                            t,
                            "sw-sync-0",
                            this.settings.cloud_sync_items[0],
                            false,
                            cx,
                            |this, _, cx| {
                                this.settings.cloud_sync_items[0] =
                                    !this.settings.cloud_sync_items[0];
                                cx.notify();
                            },
                        ),
                    ))
                    .child(setting_row(
                        t,
                        "sync-roles",
                        flashed,
                        false,
                        t.tr("Custom agent roles", "自定义智能体角色"),
                        Some(t.tr(
                            "Reusable Markdown role prompts from Settings › Roles.",
                            "在「角色」页面创建的复用角色提示词。",
                        )),
                        switch_btn(
                            t,
                            "sw-sync-1",
                            this.settings.cloud_sync_items[1],
                            false,
                            cx,
                            |this, _, cx| {
                                this.settings.cloud_sync_items[1] =
                                    !this.settings.cloud_sync_items[1];
                                cx.notify();
                            },
                        ),
                    ))
                    .child(setting_row(
                        t,
                        "sync-routines",
                        flashed,
                        false,
                        t.tr("Routine definitions", "定时任务定义"),
                        Some(t.tr(
                            "Prompt templates and schedules (execution stays on each host).",
                            "任务提示词与计划配置（实际执行仍留在各自电脑）。",
                        )),
                        switch_btn(
                            t,
                            "sw-sync-2",
                            this.settings.cloud_sync_items[2],
                            false,
                            cx,
                            |this, _, cx| {
                                this.settings.cloud_sync_items[2] =
                                    !this.settings.cloud_sync_items[2];
                                cx.notify();
                            },
                        ),
                    )),
            );
    }

    let cloud_on = this.settings.use_kettu_cloud;
    let enabled_sync_count = this
        .settings
        .cloud_sync_items
        .iter()
        .filter(|&&v| v)
        .count();
    let sync_meta = if !cloud_on {
        t.tr("Off", "已关闭").to_owned()
    } else if t.zh {
        format!("已选 {enabled_sync_count}/3 项")
    } else {
        format!("{enabled_sync_count}/3 enabled")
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
        this.settings.browser_builtin,
        &[
            (true, t.tr("Built-in pane", "内置预览")),
            (false, t.tr("Desktop bridge", "外部浏览器")),
        ],
        cx,
        |this, builtin, _, cx| {
            this.settings.browser_builtin = builtin;
            cx.notify();
        },
    );

    let idle_opts: &[(usize, &str, Option<&str>)] = &[
        (0, t.tr("5 minutes", "5 分钟"), None),
        (1, t.tr("15 minutes", "15 分钟"), None),
        (2, t.tr("30 minutes", "30 分钟"), None),
        (3, t.tr("Never", "从不释放"), None),
    ];
    let idle_label = idle_opts[this.settings.browser_idle_idx].1;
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
                t.tr("Confirm clear", "确认清理"),
                true,
                cx,
                |this, _, cx| {
                    this.settings.confirm_clear_browser = false;
                    let msg = this.theme.tr(
                        "Cleared in-memory session browser storage.",
                        "已清空内存中的会话浏览器缓存状态。",
                    );
                    this.notice(msg, cx);
                    cx.notify();
                },
            ))
            .into_any_element()
    } else {
        secondary_btn(
            t,
            "btn-clear-browser",
            t.tr("Clear data…", "清理数据…"),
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
                "Session browser engine, cookie isolation, idle tab lifecycle, and link safety.",
                "会话内嵌浏览器引擎、项目级会话隔离、闲置标签回收与外链安全确认。",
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
                    t.tr("Default session browser", "默认会话浏览器"),
                    Some(t.tr(
                        "Where localhost previews and web checks open when agents inspect pages.",
                        "智能体检查本地开发服务器与网页时默认使用的浏览器环境。",
                    )),
                    engine_seg,
                ))
                .child(setting_row(
                    t,
                    "browser-ext-status",
                    flashed,
                    false,
                    t.tr("Desktop browser extension", "桌面浏览器桥接扩展"),
                    Some(t.tr(
                        "Connect Chrome or Edge to reuse authenticated developer tabs.",
                        "连接 Chrome 或 Edge 扩展以复用开发者标签页。",
                    )),
                    status_pill(t, PillTone::Neutral, t.tr("Not connected", "未连接")),
                )),
        )
        .child(group_head(
            t,
            t.tr("Privacy & external links", "隐私与外部链接"),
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
                        "Isolate storage per project",
                        "按项目隔离 Cookie 与本地存储",
                    ),
                    Some(t.tr(
                        "Give each workspace its own cookie jar and IndexedDB partition.",
                        "为不同代码仓库分配独立的 Cookie 与存储分区。",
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
                    t.tr("Suspend idle preview tabs after", "闲置预览标签页休眠时间"),
                    Some(t.tr(
                        "Reclaim renderer memory while background tabs are hidden.",
                        "标签页转入后台超过指定时长后自动释放内存。",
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
                })
                .child(setting_row(
                    t,
                    "browser-confirm-links",
                    flashed,
                    false,
                    t.tr(
                        "Confirm before opening untrusted domains",
                        "打开陌生外部域名时确认",
                    ),
                    Some(t.tr(
                        "Highlight the registrable domain before launching external http(s) links.",
                        "点击未信任的外部链接前显示顶级注册域名确认提示。",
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
                ))
                .child(setting_row(
                    t,
                    "browser-clear-data",
                    flashed,
                    false,
                    t.tr("Browsing cache & cookies", "会话浏览器缓存与 Cookie"),
                    Some(t.tr(
                        "Side browser pane stays untouched in this isolated native stage.",
                        "本阶段独立原生 UI 不会修改或清空原有侧栏浏览器数据。",
                    )),
                    clear_ctl,
                )),
        )
}
