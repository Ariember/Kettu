//! External Bot account connection flow ("Connect external account" tab in New Bot):
//! provider picker (Muse, cue, dots), per-provider setup (Manus API key, mused status,
//! Codex login reuse, multi-account name + color swatches), risk notices, and live sign-in card.

use gpui::{Div, FontWeight, SharedString, div, prelude::*, px};
use gpui_component::input::Input;

use crate::{
    Workbench,
    bots_live::{
        LiveBotMode,
        external::{
            CUE_KEY_PAGE, ExternalColor, ExternalConnectPhase, ExternalProvider, NewBotConnectStep,
            external_bot_name, external_connect_failure_label, render_external_face,
        },
    },
    pages::kit::{mix, pill_badge, status_dot},
    settings::controls::{primary_btn, secondary_btn, segments},
    ui::{Theme, col, icon, row},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NewBotKind {
    BuiltIn,
    External,
}

/// Shared top header for both "Build in Kettu" and "Connect external account" tabs,
/// matching upstream `NewBotPage` eyebrow + sliding tray `SegmentedControl`.
pub(super) fn render_new_bot_header(
    active: NewBotKind,
    show_tabs: bool,
    title: &str,
    t: Theme,
    cx: &mut gpui::Context<Workbench>,
) -> Div {
    let mut header = col().gap(px(14.0)).child(
        div()
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("text-tertiary"))
            .child(SharedString::from(title.to_owned())),
    );
    if show_tabs {
        let tabs = segments::with_suffixes::<false, NewBotKind>(
            t,
            "live-new-bot-kind",
            active,
            vec![
                (
                    NewBotKind::BuiltIn,
                    t.tr("Build in Kettu", "在 Kettu 里建"),
                    None,
                ),
                (
                    NewBotKind::External,
                    t.tr("Connect external account", "连接外部账号"),
                    None,
                ),
            ],
            |_| true,
            cx,
            |this, kind, window, cx| match kind {
                NewBotKind::BuiltIn => {
                    if this.live_bots.external_connect.is_under_way() {
                        this.cancel_live_external_connect(cx);
                    }
                    if this.live_bots.mode != LiveBotMode::Create {
                        this.open_live_bot_create(window, cx);
                    }
                }
                NewBotKind::External => {
                    if !matches!(this.live_bots.mode, LiveBotMode::ConnectExternal(_)) {
                        this.open_live_bot_connect_external(NewBotConnectStep::Choose, window, cx);
                    }
                }
            },
        );
        header = header.child(row().child(tabs));
    }
    header
}

pub(super) fn local_platform_mark(platform: Option<&str>) -> &'static str {
    match platform {
        Some("darwin") => "AppleMark",
        Some("win32") => "WindowsMark",
        Some("linux") => "LinuxMark",
        _ if cfg!(target_os = "windows") => "WindowsMark",
        _ if cfg!(target_os = "macos") => "AppleMark",
        _ if cfg!(target_os = "linux") => "LinuxMark",
        _ => "ComputerIcon",
    }
}

pub(super) fn render_disabled_primary_btn(
    id: impl Into<gpui::ElementId>,
    label: &str,
    t: Theme,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .h(px(28.0 * t.ui_scale()))
        .px(px(12.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .bg(t.c("primary-from").opacity(0.32))
        .text_size(px(13.0 * t.ui_scale()))
        .line_height(px(20.0 * t.ui_scale()))
        .font_weight(crate::ui::text_medium(label))
        .text_color(t.c("primary-foreground").opacity(0.85))
        .child(SharedString::from(label.to_owned()))
}

impl Workbench {
    pub(super) fn render_live_bot_external_connect(
        &self,
        step: NewBotConnectStep,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        match step {
            NewBotConnectStep::Choose => self.render_external_choose(t, cx),
            NewBotConnectStep::Provider(provider) => self.render_external_provider(provider, t, cx),
        }
    }

    fn render_external_choose(&self, t: Theme, cx: &mut gpui::Context<Self>) -> Div {
        let mut rows_card = col()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .overflow_hidden();

        for (idx, provider) in ExternalProvider::ALL.into_iter().enumerate() {
            let connected_count = self
                .live_bots
                .bots
                .iter()
                .filter(|b| b.external_provider() == Some(provider))
                .count();
            let sub_text: SharedString = if connected_count > 0 {
                if t.zh {
                    format!("已经连了 {connected_count} 个").into()
                } else if connected_count == 1 {
                    "1 already connected".into()
                } else {
                    format!("{connected_count} already connected").into()
                }
            } else {
                provider.what_label(t).into()
            };
            let btn_label = if connected_count > 0 {
                t.tr("Connect another", "再连一个")
            } else {
                t.tr("Connect", "连接")
            };

            let badge = if provider == ExternalProvider::Cue {
                row()
                    .gap(px(5.0))
                    .items_center()
                    .child(status_dot(t.c("success"), 6.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(provider.kind_label(t)),
                    )
                    .into_any_element()
            } else {
                div()
                    .px(px(7.0))
                    .py(px(1.5))
                    .rounded_full()
                    .bg(t.c("bg-subtle"))
                    .text_size(px(11.0))
                    .line_height(px(15.0))
                    .text_color(t.c("text-secondary"))
                    .child(provider.kind_label(t))
                    .into_any_element()
            };

            let row_el = row()
                .id(("live-ext-provider-row", idx))
                .w_full()
                .px(px(16.0))
                .py(px(14.0))
                .gap(px(12.0))
                .items_center()
                .justify_between()
                .when(idx > 0, |el| {
                    el.border_t_1().border_color(t.c("border-subtle"))
                })
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(12.0))
                        .items_center()
                        .child(render_external_face(provider, None, false, 34.0, t))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(3.0))
                                .child(
                                    row()
                                        .gap(px(7.0))
                                        .items_center()
                                        .child(
                                            div()
                                                .text_size(px(13.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(t.c("text-primary"))
                                                .child(provider.display_name()),
                                        )
                                        .child(badge),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(sub_text),
                                ),
                        ),
                )
                .child(secondary_btn(
                    t,
                    ("live-ext-connect-btn", idx),
                    btn_label,
                    None,
                    cx,
                    move |this, window, cx| {
                        this.open_live_bot_connect_external(
                            NewBotConnectStep::Provider(provider),
                            window,
                            cx,
                        );
                    },
                ));

            rows_card = rows_card.child(row_el);
        }

        col()
            .w_full()
            .gap(px(22.0))
            .child(render_new_bot_header(
                NewBotKind::External,
                true,
                t.tr("New Bot", "新建 Bot"),
                t,
                cx,
            ))
            .child(
                col()
                    .w_full()
                    .gap(px(12.0))
                    .child(
                        col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(16.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Choose an account", "选一个账号")),
                            )
                            .child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr(
                                        "Opens straight into its main chat. Talking to it is talking to your account there.",
                                        "连上就直接进它的主对话。跟它说话，就是跟你在那边的账号说话。",
                                    )),
                            ),
                    )
                    .child(rows_card)
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Sign-in details stay on this computer and never go through Kettu's servers.",
                                "登录信息只存在这台电脑上，不经过 Kettu 的服务器。",
                            )),
                    ),
            )
    }

    fn render_external_provider(
        &self,
        provider: ExternalProvider,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let rt = &self.live_bots.external_connect;
        let connected_count = self
            .live_bots
            .bots
            .iter()
            .filter(|b| b.external_provider() == Some(provider))
            .count();
        let another = connected_count > 0;
        let color = if another { rt.color } else { None };
        let taken: Vec<&str> = self
            .live_bots
            .bots
            .iter()
            .map(|b| b.name.as_str())
            .collect();
        let entered_name = rt
            .name_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let display_name = if another && !entered_name.is_empty() {
            entered_name
        } else {
            external_bot_name(provider, &taken)
        };
        let phase = rt.phase.as_ref();
        let in_progress_card = phase.is_some_and(|p| {
            matches!(
                p,
                ExternalConnectPhase::Preparing { .. }
                    | ExternalConnectPhase::Waiting { .. }
                    | ExternalConnectPhase::Checking
                    | ExternalConnectPhase::Duplicate { .. }
            )
        });
        let title: SharedString = if another && !in_progress_card {
            if t.zh {
                format!("再连一个 {}", provider.display_name()).into()
            } else {
                format!("Another {}", provider.display_name()).into()
            }
        } else {
            display_name.into()
        };

        let self_platform = self
            .live_bots
            .resources_targets
            .iter()
            .find(|tgt| tgt.self_host || tgt.host_id.is_none())
            .map(|tgt| tgt.platform.as_str());
        let host_label = self
            .live_bots
            .resources_targets
            .iter()
            .find(|tgt| tgt.self_host || tgt.host_id.is_none())
            .map(|tgt| tgt.name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| t.tr("This computer", "本机"));

        let back_btn = row()
            .id("live-ext-back")
            .gap(px(5.0))
            .items_center()
            .cursor_pointer()
            .text_size(px(12.5))
            .text_color(t.c("text-tertiary"))
            .hover(|s| s.text_color(t.c("text-primary")))
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_live_bot_connect_external(NewBotConnectStep::Choose, window, cx);
            }))
            .child(icon("ArrowLeft01Icon", 13.5, t.c("text-tertiary")))
            .child(t.tr("Connect external account", "连接外部账号"));

        let ident = row()
            .gap(px(16.0))
            .items_center()
            .child(render_external_face(provider, color, false, 56.0, t))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(21.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(px(26.0))
                            .text_color(t.c("text-primary"))
                            .child(title),
                    )
                    .child(
                        row()
                            .gap(px(6.0))
                            .items_center()
                            .text_size(px(12.5))
                            .text_color(t.c("text-tertiary"))
                            .when(!another, |el| {
                                el.child(provider.account_label(t)).child("·")
                            })
                            .child(icon(
                                local_platform_mark(self_platform),
                                12.5,
                                t.c("text-tertiary"),
                            ))
                            .child(if t.zh {
                                format!("住在 {host_label}")
                            } else {
                                format!("On {host_label}")
                            }),
                    ),
            );

        let body = if let Some(active_phase) = phase.filter(|_| in_progress_card) {
            self.render_external_sign_in_card(provider, active_phase, t, cx)
        } else {
            self.render_external_setup_body(provider, another, color, t, cx)
        };

        col()
            .w_full()
            .gap(px(20.0))
            .child(row().child(back_btn))
            .child(ident)
            .child(body)
    }

    fn render_external_setup_body(
        &self,
        provider: ExternalProvider,
        another: bool,
        selected_color: Option<ExternalColor>,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let rt = &self.live_bots.external_connect;
        let opts = rt.options.as_ref();
        let busy = rt.is_under_way();

        let mut facts_card = col()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .overflow_hidden();

        let mut row_count = 0usize;

        if another {
            let mut controls = row().gap(px(10.0)).items_center();
            if let Some(name_ent) = &rt.name_input {
                controls = controls.child(
                    row()
                        .w(px(164.0))
                        .h(px(30.0))
                        .px(px(9.0))
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-app"))
                        .child(
                            Input::new(name_ent)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .w_full()
                                .text_size(px(12.5))
                                .text_color(t.c("text-primary"))
                                .px_0()
                                .py_0(),
                        ),
                );
            }
            let mut swatches = row().gap(px(6.0)).items_center();
            for (ci, c) in ExternalColor::ALL.into_iter().enumerate() {
                let is_sel = selected_color == Some(c);
                swatches = swatches.child(
                    div()
                        .id(("live-ext-color", ci))
                        .aria_label(c.label(t))
                        .size(px(20.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .border_2()
                        .border_color(if is_sel {
                            t.c("control-on")
                        } else {
                            gpui::transparent_black()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_bots.external_connect.color = Some(c);
                            cx.notify();
                        }))
                        .child(div().size(px(13.0)).rounded_full().bg(c.swatch_color(t))),
                );
            }
            controls = controls.child(swatches);
            facts_card = facts_card.child(info_row(
                None,
                t.tr("Name & color", "名称与颜色"),
                t.tr(
                    "Helps tell your connected accounts apart in the sidebar.",
                    "方便在侧边栏里区分同服务的多个账号。",
                ),
                Some(controls.into_any_element()),
                row_count > 0,
                t,
            ));
            row_count += 1;
        }

        match provider {
            ExternalProvider::Cue => {
                let key_control = rt.api_key_input.as_ref().map(|key_ent| {
                    row()
                        .w(px(240.0))
                        .h(px(30.0))
                        .px(px(9.0))
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-app"))
                        .child(
                            Input::new(key_ent)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .w_full()
                                .text_size(px(12.5))
                                .text_color(t.c("text-primary"))
                                .px_0()
                                .py_0(),
                        )
                        .into_any_element()
                });
                let key_row = row()
                    .w_full()
                    .px(px(16.0))
                    .py(px(13.0))
                    .gap(px(12.0))
                    .items_center()
                    .justify_between()
                    .when(row_count > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(12.0))
                            .items_center()
                            .when(!another, |el| {
                                el.child(icon("Key01Icon", 16.0, t.c("text-secondary")))
                            })
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .child("Manus API key"),
                                    )
                                    .child(
                                        row()
                                            .flex_wrap()
                                            .gap(px(4.0))
                                            .text_size(px(12.0))
                                            .text_color(t.c("text-tertiary"))
                                            .child(t.tr("Create one in", "在"))
                                            .child(
                                                div()
                                                    .id("live-ext-cue-key-link")
                                                    .cursor_pointer()
                                                    .text_color(t.c("control-on"))
                                                    .hover(|s| s.underline())
                                                    .on_click(cx.listener(|_, _, _, cx| {
                                                        cx.open_url(CUE_KEY_PAGE);
                                                    }))
                                                    .child(t.tr(
                                                        "Manus developer settings",
                                                        "Manus 开发者设置",
                                                    )),
                                            )
                                            .child(
                                                t.tr("and paste it here.", "中生成后粘贴到这里。"),
                                            ),
                                    ),
                            ),
                    )
                    .when_some(key_control, |el, ctrl| el.child(ctrl));
                facts_card = facts_card.child(key_row);
            }
            ExternalProvider::Muse => {
                let muse = opts.and_then(|o| o.muse.as_ref());
                let program_fact = muse.map(|m| {
                    if !m.available {
                        t.tr("Unavailable on this platform", "当前平台不可用")
                    } else if m.installed {
                        t.tr("Installed", "已安装")
                    } else {
                        t.tr("Downloads on connect", "连接时自动下载")
                    }
                });
                let ver_note: SharedString = match muse.map(|m| m.version.as_str()) {
                    Some(v) if !v.is_empty() => {
                        if t.zh {
                            format!("使用本机 mused ({v}) 维持登录与同步。").into()
                        } else {
                            format!("Uses local mused ({v}) to keep sign-in and sync alive.").into()
                        }
                    }
                    _ => t
                        .tr(
                            "Uses local mused to keep sign-in and sync alive.",
                            "使用本机 mused 维持登录与同步。",
                        )
                        .into(),
                };
                facts_card = facts_card.child(info_row(
                    (!another).then_some("PlugSocketIcon"),
                    t.tr("Connector", "连接程序"),
                    ver_note.as_ref(),
                    program_fact.map(|lbl| {
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-tertiary"))
                            .child(lbl)
                            .into_any_element()
                    }),
                    row_count > 0,
                    t,
                ));
                row_count += 1;
                facts_card = facts_card.child(info_row(
                    (!another).then_some("Key01Icon"),
                    t.tr("Sign-in", "登录凭据"),
                    if another {
                        t.tr(
                            "Uses a separate profile on this computer so accounts do not mix.",
                            "在本机使用独立配置目录，不会与已有账号互相覆盖。",
                        )
                    } else {
                        t.tr(
                            "Stored only on this computer; Kettu never sends it to a server.",
                            "仅保存在这台电脑上，不经过 Kettu 服务器。",
                        )
                    },
                    None,
                    row_count > 0,
                    t,
                ));
                if !another {
                    row_count += 1;
                    facts_card = facts_card.child(info_row(
                        Some("BubbleChatIcon"),
                        t.tr("What it can do", "能力范围"),
                        t.tr(
                            "Continue existing Muse chats, start new ones, and send attachments.",
                            "可继续你 Muse 里的已有对话，也能开新对话。",
                        ),
                        None,
                        row_count > 0,
                        t,
                    ));
                }
            }
            ExternalProvider::Dots => {
                let dots = opts.and_then(|o| o.dots.as_ref());
                let sign_in_note = match dots.map(|d| d.codex.as_str()) {
                    Some("missing") => t.tr(
                        "Install Codex CLI first to connect your ChatGPT account.",
                        "请先安装 Codex CLI 再连接 ChatGPT 账号。",
                    ),
                    _ if another => t.tr(
                        "Opens a fresh browser sign-in so this account stays separate.",
                        "会打开新的浏览器登录页，使多个账号互不干扰。",
                    ),
                    Some("signed_out") => t.tr(
                        "Codex is installed but not signed in yet; connecting opens a browser sign-in.",
                        "已检测到 Codex 但尚未登录，连接时会打开浏览器登录。",
                    ),
                    _ => t.tr(
                        "Reuses your existing Codex sign-in on this computer when available.",
                        "优先复用这台电脑上已登录的 Codex 账号。",
                    ),
                };
                let pill_ctrl = if another && dots.is_some_and(|d| d.codex != "missing") {
                    None
                } else {
                    dots.map(|d| match d.codex.as_str() {
                        "signed_in" => pill_badge(
                            t.tr("Signed in", "已登录"),
                            mix(t.c("bg-surface"), t.c("success"), 0.14),
                            t.c("success"),
                        )
                        .into_any_element(),
                        "signed_out" => pill_badge(
                            t.tr("Not signed in", "未登录"),
                            t.c("bg-subtle"),
                            t.c("text-secondary"),
                        )
                        .into_any_element(),
                        _ => pill_badge(
                            t.tr("Codex not found", "未安装 Codex"),
                            t.c("bg-subtle"),
                            t.c("text-secondary"),
                        )
                        .into_any_element(),
                    })
                };
                facts_card = facts_card.child(info_row(
                    (!another).then_some("LoginSquare01Icon"),
                    t.tr("Codex sign-in", "Codex 登录"),
                    sign_in_note,
                    pill_ctrl,
                    row_count > 0,
                    t,
                ));
                row_count += 1;
                facts_card = facts_card.child(info_row(
                    (!another).then_some("BubbleChatIcon"),
                    t.tr("Single conversation", "单一对话"),
                    t.tr(
                        "Maps to one continuous thread; starting extra threads is not supported.",
                        "只对应一段连续对话，不支持新建多段并行会话。",
                    ),
                    None,
                    row_count > 0,
                    t,
                ));
                row_count += 1;
                facts_card = facts_card.child(info_row(
                    (!another).then_some("InformationCircleIcon"),
                    t.tr("Text only", "仅支持文字"),
                    t.tr(
                        "Images and file attachments are not sent through this experimental connector.",
                        "这个实验性连接目前只发送纯文字消息，不支持附件。",
                    ),
                    None,
                    row_count > 0,
                    t,
                ));
            }
        }

        let risk_banner = (provider != ExternalProvider::Cue).then(|| {
            let text = if provider == ExternalProvider::Muse {
                t.tr(
                    "Unofficial connection: relies on a local third-party bridge and may break if Muse changes.",
                    "非官方连接：依赖本机桥接程序，Muse 改动后可能失效，请留意账号使用条款。",
                )
            } else {
                t.tr(
                    "Experimental connection: behavior and message limits may change without notice.",
                    "实验性连接：行为与额度策略可能随时变化，目前仅适合轻量文字对话。",
                )
            };
            row()
                .w_full()
                .px(px(14.0))
                .py(px(10.0))
                .gap(px(10.0))
                .items_start()
                .rounded(px(10.0))
                .border_1()
                .border_color(t.c("warning").opacity(0.35))
                .bg(mix(t.c("bg-surface"), t.c("warning"), 0.08))
                .child(icon("AlertCircleIcon", 15.0, t.c("warning")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(12.0))
                        .line_height(px(17.0))
                        .text_color(t.c("text-secondary"))
                        .child(text),
                )
        });

        let failure_msg: Option<String> = match rt.phase.as_ref() {
            Some(ExternalConnectPhase::Failed { reason, message }) => {
                Some(external_connect_failure_label(provider, reason, message, t))
            }
            _ => rt
                .error
                .as_deref()
                .or(rt.options_error.as_deref())
                .map(|code| crate::bots_live::bots_error_label(code, t).to_owned()),
        };

        let error_banner = failure_msg.map(|msg| {
            row()
                .w_full()
                .px(px(14.0))
                .py(px(10.0))
                .gap(px(10.0))
                .items_start()
                .rounded(px(10.0))
                .border_1()
                .border_color(t.c("danger").opacity(0.35))
                .bg(mix(t.c("bg-surface"), t.c("danger"), 0.08))
                .child(icon("AlertCircleIcon", 15.0, t.c("danger")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(12.0))
                        .line_height(px(17.0))
                        .text_color(t.c("danger"))
                        .child(msg),
                )
        });

        let cue_has_key = rt
            .api_key_input
            .as_ref()
            .is_some_and(|e| !e.read(cx).value().trim().is_empty());
        let ready = self.services_ready()
            && !busy
            && match provider {
                ExternalProvider::Cue => cue_has_key,
                ExternalProvider::Muse => opts
                    .and_then(|o| o.muse.as_ref())
                    .is_some_and(|m| m.available),
                ExternalProvider::Dots => opts
                    .and_then(|o| o.dots.as_ref())
                    .is_some_and(|d| d.codex != "missing"),
            };
        let uses_browser = provider == ExternalProvider::Muse
            || (provider == ExternalProvider::Dots
                && (another
                    || opts
                        .and_then(|o| o.dots.as_ref())
                        .is_some_and(|d| d.codex == "signed_out")));
        let submit_label = if uses_browser {
            t.tr("Sign in with browser", "用浏览器登录")
        } else {
            t.tr("Connect", "连接")
        };

        let submit_btn = if ready {
            primary_btn(
                t,
                "live-ext-start-connect",
                submit_label,
                uses_browser.then_some("ArrowUpRight01Icon"),
                cx,
                move |this, _, cx| {
                    this.start_live_external_connect(provider, false, cx);
                },
            )
            .into_any_element()
        } else {
            render_disabled_primary_btn("live-ext-start-connect-disabled", submit_label, t)
                .into_any_element()
        };

        col()
            .w_full()
            .gap(px(14.0))
            .child(facts_card)
            .when_some(risk_banner, |el, b| el.child(b))
            .when_some(error_banner, |el, b| el.child(b))
            .child(
                row()
                    .w_full()
                    .pt(px(6.0))
                    .justify_end()
                    .gap(px(8.0))
                    .child(secondary_btn(
                        t,
                        "live-ext-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        cx,
                        |this, window, cx| {
                            this.open_live_bot_connect_external(
                                NewBotConnectStep::Choose,
                                window,
                                cx,
                            );
                        },
                    ))
                    .child(submit_btn),
            )
    }

    fn render_external_sign_in_card(
        &self,
        provider: ExternalProvider,
        phase: &ExternalConnectPhase,
        t: Theme,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let service = provider.display_name();
        if let ExternalConnectPhase::Duplicate { bot_id } = phase {
            let known = self
                .live_bots
                .bots
                .iter()
                .find(|b| &b.id == bot_id)
                .map_or(service, |b| b.name.as_str())
                .to_owned();
            let open_id = bot_id.clone();
            let open_lbl: SharedString = if t.zh {
                format!("打开 {known}").into()
            } else {
                format!("Open {known}").into()
            };
            let dup_note: SharedString = if t.zh {
                format!("这个账号已经连成了「{known}」。").into()
            } else {
                format!("This account is already connected as “{known}”.").into()
            };
            return col()
                .w_full()
                .px(px(24.0))
                .py(px(32.0))
                .gap(px(10.0))
                .items_center()
                .rounded(px(12.0))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-surface"))
                .child(icon("AlertCircleIcon", 26.0, t.c("warning")))
                .child(
                    div()
                        .text_size(px(14.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Already connected", "这个账号已经连过了")),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("text-tertiary"))
                        .child(dup_note),
                )
                .child(
                    row()
                        .pt(px(8.0))
                        .gap(px(8.0))
                        .child(secondary_btn(
                            t,
                            "live-ext-dup-open",
                            open_lbl.as_ref(),
                            None,
                            cx,
                            move |this, window, cx| {
                                this.cancel_live_external_connect(cx);
                                this.select_live_bot(open_id.clone(), window, cx);
                            },
                        ))
                        .child(primary_btn(
                            t,
                            "live-ext-dup-other",
                            t.tr("Use another account", "换个账号"),
                            (provider != ExternalProvider::Cue).then_some("ArrowUpRight01Icon"),
                            cx,
                            move |this, window, cx| {
                                if provider == ExternalProvider::Cue {
                                    if let Some(inp) =
                                        this.live_bots.external_connect.api_key_input.clone()
                                    {
                                        inp.update(cx, |st, cx| {
                                            st.set_value(String::new(), window, cx)
                                        });
                                    }
                                    this.cancel_live_external_connect(cx);
                                } else {
                                    this.cancel_live_external_connect(cx);
                                    this.start_live_external_connect(provider, true, cx);
                                }
                            },
                        )),
                );
        }

        let (heading, note, reopen_url): (SharedString, SharedString, Option<String>) = match phase
        {
            ExternalConnectPhase::Waiting { url } => {
                let target = if provider == ExternalProvider::Dots {
                    "ChatGPT"
                } else {
                    service
                };
                let h = if t.zh {
                    format!("请在浏览器里登录 {target}").into()
                } else {
                    format!("Sign in to {target} in your browser").into()
                };
                (
                    h,
                    t.tr(
                        "Come back here once you're signed in.",
                        "登录完成后回到这里，会自动连上。",
                    )
                    .into(),
                    url.clone(),
                )
            }
            ExternalConnectPhase::Checking => (
                t.tr("Checking your account…", "正在确认账号…").into(),
                t.tr("Just a moment.", "稍等片刻。").into(),
                None,
            ),
            ExternalConnectPhase::Preparing { percent } => {
                let p_note = match percent {
                    Some(pct) => {
                        if t.zh {
                            format!("正在准备连接组件（{pct}%）…").into()
                        } else {
                            format!("Preparing connector ({pct}%)…").into()
                        }
                    }
                    None => t.tr("Just a moment.", "稍等片刻。").into(),
                };
                (t.tr("Preparing…", "正在准备…").into(), p_note, None)
            }
            _ => (
                t.tr("Connecting…", "正在连接…").into(),
                t.tr("Just a moment.", "稍等片刻。").into(),
                None,
            ),
        };

        let waiting = matches!(phase, ExternalConnectPhase::Waiting { .. });
        let mut actions = row().pt(px(8.0)).gap(px(8.0)).child(secondary_btn(
            t,
            "live-ext-wait-cancel",
            t.tr("Cancel", "取消"),
            None,
            cx,
            |this, _, cx| {
                this.cancel_live_external_connect(cx);
            },
        ));
        if waiting {
            actions = actions.child(secondary_btn(
                t,
                "live-ext-wait-reopen",
                t.tr("Open sign-in page again", "重新打开登录页"),
                Some("ArrowUpRight01Icon"),
                cx,
                move |this, _, cx| {
                    if let Some(url) = reopen_url.as_deref().filter(|u| !u.is_empty()) {
                        cx.open_url(url);
                    } else {
                        this.cancel_live_external_connect(cx);
                        this.start_live_external_connect(
                            provider,
                            provider == ExternalProvider::Dots,
                            cx,
                        );
                    }
                },
            ));
        }

        col()
            .w_full()
            .px(px(24.0))
            .py(px(34.0))
            .gap(px(10.0))
            .items_center()
            .rounded(px(12.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .child(icon("Loading03Icon", 22.0, t.c("control-on")))
            .child(
                div()
                    .text_size(px(14.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(heading),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("text-tertiary"))
                    .child(note),
            )
            .child(actions)
    }
}

fn info_row(
    lead_icon: Option<&'static str>,
    title: &str,
    text: &str,
    control: Option<gpui::AnyElement>,
    border_top: bool,
    t: Theme,
) -> Div {
    row()
        .w_full()
        .px(px(16.0))
        .py(px(13.0))
        .gap(px(12.0))
        .items_center()
        .justify_between()
        .when(border_top, |el| {
            el.border_t_1().border_color(t.c("border-subtle"))
        })
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(12.0))
                .items_center()
                .when_some(lead_icon, |el, ic| {
                    el.child(icon(ic, 16.0, t.c("text-secondary")))
                })
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(SharedString::from(title.to_owned())),
                        )
                        .child(
                            div()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .line_height(px(16.5))
                                .text_color(t.c("text-tertiary"))
                                .child(SharedString::from(text.to_owned())),
                        ),
                ),
        )
        .when_some(control, |el, ctrl| el.child(ctrl))
}
