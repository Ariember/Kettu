//! GPUI views for artifact runtime permission prompts (`artifacts.consentAsked` / `artifacts.consent`),
//! granted capability permissions list (`artifacts.consents` / `artifacts.revokeConsent`),
//! and live presence/writing indicators (`artifacts.activity` / `artifacts.writing`).
use gpui::{Div, FontWeight, div, prelude::*, px};

use crate::{
    Workbench,
    artifacts_live::artifact_error_label,
    pages::kit::{action_btn, pill_badge, surface_card},
    ui::{col, icon, row},
};

use super::notice_banner;

impl Workbench {
    /// Upstream `ArtifactConsentDialog`: always shown outside the page when a page asks for
    /// `files` or `sample` capability; answered with `artifacts.consent`.
    pub(super) fn render_live_consent_banner(&self, cx: &mut gpui::Context<Self>) -> Option<Div> {
        let ask = self.live_artifacts.consent_asks.first()?.clone();
        let t = self.theme;
        let busy = self.live_artifacts.is_action_busy();
        let project = if ask.project_name.is_empty() {
            ask.project.clone()
        } else {
            ask.project_name.clone()
        };
        let agent = ask
            .agent
            .clone()
            .unwrap_or_else(|| t.tr("your agent", "你的智能体").to_owned());

        let (title, body, sub) = if ask.capability == "files" {
            let title = if t.zh {
                format!("允许「{}」读取「{}」里的文件？", ask.title, project)
            } else {
                format!("Allow “{}” to read files in “{}”?", ask.title, project)
            };
            let body = t.tr(
                "The page can read any file in the project, but cannot edit files or send them elsewhere.",
                "页面能读取项目里的任何文件，不能修改，也不能发到别处。",
            );
            let sub = t.tr(
                "You can revoke this anytime under Permissions.",
                "随时可以在页面权限里收回。",
            );
            (title, body.to_owned(), sub.to_owned())
        } else {
            let title = if t.zh {
                format!("允许「{}」向 {} 提问？", ask.title, agent)
            } else {
                format!("Allow “{}” to ask {}?", ask.title, agent)
            };
            let body = t.tr(
                "Each question runs in a hidden session with no tools — it cannot read/write files or run commands.",
                "每个问题都在一个没有任何工具的隐藏会话里回答，不能读写文件，也不能运行命令。",
            );
            let sub = if t.zh {
                format!("用的是你自己的 {agent} 额度，同时最多两个问题。")
            } else {
                format!("Uses your own {agent} quota, at most two questions at once.")
            };
            (title, body.to_owned(), sub)
        };

        let deny_id = ask.request_id.clone();
        let allow_id = ask.request_id;
        Some(
            surface_card(t)
                .w_full()
                .min_w_0()
                .p(px(14.0))
                .gap(px(8.0))
                .border_color(t.c("settings-warn-ink").opacity(0.32))
                .bg(t.c("settings-warn-bg"))
                .child(
                    row()
                        .w_full()
                        .min_w_0()
                        .gap(px(8.0))
                        .child(icon("Shield01Icon", 16.0, t.c("settings-warn-ink")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(title),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .whitespace_normal()
                        .text_size(px(12.0))
                        .line_height(px(17.5))
                        .text_color(t.c("text-secondary"))
                        .child(body),
                )
                .child(
                    div()
                        .w_full()
                        .whitespace_normal()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(sub),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(
                            action_btn(
                                "live-art-consent-deny",
                                Some("Cancel01Icon"),
                                t.tr("Deny", "不允许"),
                                false,
                                t,
                            )
                            .when(busy, |el| el.opacity(0.55))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.answer_live_artifact_consent(deny_id.clone(), false, cx);
                                },
                            )),
                        )
                        .child(
                            action_btn(
                                "live-art-consent-allow",
                                Some("Tick02Icon"),
                                t.tr("Allow", "允许"),
                                true,
                                t,
                            )
                            .when(busy, |el| el.opacity(0.55))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.answer_live_artifact_consent(allow_id.clone(), true, cx);
                                },
                            )),
                        ),
                ),
        )
    }

    /// Upstream `Settings › Artifacts` consents table embedded in the Artifacts page so users can
    /// inspect and revoke `files` / `sample` permissions at any time.
    pub(super) fn render_live_consents_panel(&self, cx: &mut gpui::Context<Self>) -> Option<Div> {
        if !self.live_artifacts.consents_open {
            return None;
        }
        let t = self.theme;
        let loading = self.live_artifacts.consents_in_flight.is_some();
        let busy = self.live_artifacts.is_action_busy();
        let mut card = surface_card(t)
            .w_full()
            .min_w_0()
            .p(px(14.0))
            .gap(px(10.0))
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(icon("Shield01Icon", 15.0, t.c("text-secondary")))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Artifact page permissions", "产物页面权限")),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(
                                action_btn(
                                    "live-art-consents-refresh",
                                    Some("RefreshIcon"),
                                    if loading {
                                        t.tr("Loading…", "加载中…")
                                    } else {
                                        t.tr("Refresh", "刷新")
                                    },
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.request_live_artifact_consents(cx);
                                    },
                                )),
                            )
                            .child(
                                action_btn(
                                    "live-art-consents-close",
                                    Some("Cancel01Icon"),
                                    t.tr("Close", "关闭"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_artifacts.consents_open = false;
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            );

        if let Some(code) = self.live_artifacts.consents_error.as_deref() {
            card = card.child(notice_banner(
                "Alert02Icon",
                t.tr("Could not load permissions", "无法读取权限列表"),
                artifact_error_label(code, t),
                true,
                t,
                None,
            ));
        } else if loading && !self.live_artifacts.consents_loaded {
            card = card.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Loading granted permissions…", "正在读取已授权记录…")),
            );
        } else if self.live_artifacts.consents.is_empty() {
            card = card.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                    "No artifacts have been granted project file or agent sampling permissions.",
                    "目前没有任何产物被授予项目文件读取或智能体提问权限。",
                )),
            );
        } else {
            for (i, row_item) in self.live_artifacts.consents.iter().enumerate() {
                let revoke_id = row_item.artifact_id.clone();
                let where_label = row_item
                    .project_name
                    .clone()
                    .or_else(|| row_item.project.clone())
                    .unwrap_or_else(|| t.tr("No project", "无项目").to_owned());
                let mut pills = row().flex_wrap().gap(px(4.0));
                for cap in &row_item.capabilities {
                    let cap_label = if cap == "files" {
                        t.tr("Project files", "项目文件").to_owned()
                    } else {
                        let ag = row_item
                            .agent
                            .as_deref()
                            .unwrap_or_else(|| t.tr("agent", "智能体"));
                        if t.zh {
                            format!("向 {ag} 提问")
                        } else {
                            format!("Ask {ag}")
                        }
                    };
                    pills = pills.child(pill_badge(
                        cap_label,
                        t.c("bg-subtle"),
                        t.c("text-secondary"),
                    ));
                }
                card = card.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.0))
                        .p(px(10.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("bg-app"))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(row_item.title.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(where_label),
                                ),
                        )
                        .child(
                            row().flex_wrap().gap(px(6.0)).child(pills).child(
                                action_btn(
                                    ("live-art-consent-revoke", i),
                                    Some("Cancel01Icon"),
                                    t.tr("Revoke", "收回"),
                                    false,
                                    t,
                                )
                                .when(busy, |el| el.opacity(0.55))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.revoke_live_artifact_consent(revoke_id.clone(), cx);
                                    },
                                )),
                            ),
                        ),
                );
            }
        }
        Some(card)
    }

    /// Shows live agent writing status and active viewers/devices for the open artifact.
    pub(super) fn render_live_presence_strip(&self, artifact_id: &str) -> Option<Div> {
        let writing = self.live_artifacts.writing_by_id.get(artifact_id);
        let activity = self.live_artifacts.activity_by_id.get(artifact_id);
        if writing.is_none()
            && activity
                .is_none_or(|a| a.viewers <= 1 && a.sessions.is_empty() && a.clients.is_empty())
        {
            return None;
        }
        let t = self.theme;
        let mut strip = row()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .gap(px(6.0))
            .px(px(12.0))
            .py(px(8.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"));

        if let Some(w) = writing {
            let label = match &w.name {
                Some(name) if !name.is_empty() => {
                    if t.zh {
                        format!("智能体正在写「{name}」…")
                    } else {
                        format!("Agent is writing “{name}”…")
                    }
                }
                _ if !w.place_kind.is_empty() => {
                    if t.zh {
                        format!("智能体正在写入（{}）…", w.place_kind)
                    } else {
                        format!("Agent is writing ({})…", w.place_kind)
                    }
                }
                _ => t.tr("Agent is writing…", "智能体正在写入…").to_owned(),
            };
            strip = strip.child(pill_badge(label, t.c("success-tint"), t.c("success")));
        }

        if let Some(act) = activity {
            if act.viewers > 1 {
                let label = if t.zh {
                    format!("{} 个打开窗口", act.viewers)
                } else {
                    format!("{} viewers", act.viewers)
                };
                strip = strip.child(pill_badge(label, t.c("bg-subtle"), t.c("text-secondary")));
            }
            for sess in act.sessions.iter().take(3) {
                let doing =
                    sess.doing
                        .as_deref()
                        .unwrap_or(if sess.editing { "write" } else { "read" });
                let who = sess.agent_id.as_deref().unwrap_or("Agent");
                let mut text = if t.zh {
                    if doing == "read" {
                        format!("{who} 正在查看")
                    } else {
                        format!("{who} 正在修改")
                    }
                } else if doing == "read" {
                    format!("{who} reading")
                } else {
                    format!("{who} editing")
                };
                if let Some(page) = sess.page.as_deref().filter(|p| !p.is_empty()) {
                    text.push_str(&format!(" · {page}"));
                }
                strip = strip.child(pill_badge(
                    text,
                    t.c("kind-canvas-tint"),
                    t.c("kind-canvas"),
                ));
            }
            for client in act.clients.iter().take(3) {
                let text = match &client.page {
                    Some(p) => format!("{} · {p}", client.label),
                    None => client.label.clone(),
                };
                strip = strip.child(pill_badge(text, t.c("bg-subtle"), t.c("text-tertiary")));
            }
        }
        Some(strip)
    }
}
