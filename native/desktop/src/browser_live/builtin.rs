//! The page is bound to the host row, never to the currently selected chat.
mod webview;

use crate::{
    Page, Pane, Workbench,
    inline_surface::Surface,
    ui::{col, icon, row},
};
use gpui::{AnyElement, Context, Entity, Subscription, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputEvent, InputState};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Browser {
    worker: Option<webview::Worker>,
    pages: HashMap<usize, PageView>,
    pending: HashSet<u32>,
}

#[derive(Default)]
struct PageView {
    address: Option<(Entity<InputState>, Subscription)>,
    surface: Option<Surface>,
    generation: u64,
    url: String,
    control: String,
    reason: String,
    loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
    error: bool,
}

impl Browser {
    pub(super) fn drop_row(&mut self, id: usize) {
        if let Some(page) = self.pages.remove(&id)
            && let Some(worker) = &self.worker
        {
            worker.close(id, page.generation);
        }
    }
}

impl Workbench {
    fn builtin_action(&mut self, id: usize, op: &'static str, cx: &mut Context<Self>) {
        if self.active != id || !self.local_external_browser_available() {
            return;
        }
        let mut data = json!({"action":"sessionBrowser","command":"builtin","op":op});
        if op == "navigate" {
            let Some((input, _)) = self
                .session_browser
                .builtin
                .pages
                .get(&id)
                .and_then(|p| p.address.as_ref())
            else {
                return;
            };
            data["url"] = json!(input.read(cx).value().trim());
        }
        if let Some(token) = self.send_service("settings", id, data, cx) {
            self.session_browser.builtin.pending.insert(token);
        }
    }

    pub(super) fn receive_builtin_browser(
        &mut self,
        id: usize,
        token: u32,
        data: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if token != 0 {
            if !self.session_browser.builtin.pending.remove(&token) {
                return false;
            }
            if data.is_err() {
                if let Some(page) = self.session_browser.builtin.pages.get_mut(&id) {
                    page.error = true;
                    page.loading = false;
                }
                cx.notify();
            }
            return true;
        }
        let Ok(msg) = data else { return false };
        if msg["event"] != "builtinBrowser" {
            return false;
        }
        if !self.local_external_browser_available()
            || self
                .sessions
                .get(id)
                .is_none_or(|s| s.is_draft() || s.live.source.origin.as_deref() == Some("bot_work"))
        {
            return true;
        }
        let Some(generation) = msg["generation"].as_u64().filter(|n| *n > 0) else {
            return true;
        };
        let browser = &mut self.session_browser.builtin;
        let op = msg["op"].as_str().unwrap_or("");
        let page = browser.pages.entry(id).or_default();
        if op == "create" && generation > page.generation {
            page.generation = generation;
            page.control = if msg["private"] == true {
                "private"
            } else {
                "agent"
            }
            .to_owned();
            page.surface = Some(Surface::default());
            page.loading = true;
            page.error = false;
        } else if page.generation != generation {
            return true;
        }
        if op == "state" {
            page.can_go_back = msg["canGoBack"] == true;
            page.can_go_forward = msg["canGoForward"] == true;
            page.loading = msg["loading"].as_bool().unwrap_or(false);
            page.error = msg["error"].as_bool().unwrap_or(false);
            page.control = msg["control"].as_str().unwrap_or_default().to_owned();
            page.reason = msg["reason"].as_str().unwrap_or_default().to_owned();
            if let Some(url) = msg["url"].as_str()
                && url != page.url
            {
                page.url = url.to_owned();
                if let Some((input, _)) = &page.address {
                    input.update(cx, |field, cx| field.set_value(url.to_owned(), window, cx));
                }
            }
        } else {
            let Some(host) = &self.host else { return true };
            let worker = browser
                .worker
                .get_or_insert_with(|| webview::Worker::start(host.browser_replies()));
            if !worker.send(id, generation, page.surface.clone(), msg.clone()) {
                page.error = true;
                page.loading = false;
                browser.worker = None;
            }
            if op == "close" {
                page.surface = None;
                page.control.clear();
                page.reason.clear();
                page.loading = false;
                page.error = msg["error"] == true;
            }
            if op == "cdp" && browser.worker.is_some() {
                return true;
            }
        }
        if msg["reveal"] == true
            && id == self.active
            && self.page == Page::Chat
            && self.pane != Some(Pane::Browser)
        {
            self.show_pane(Some(Pane::Browser), cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn render_builtin_browser(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let id = self.active;
        let pane = col()
            .w(px(width))
            .h(px(height))
            .overflow_hidden()
            .bg(t.c("bg-surface"))
            .text_size(px(t.ui))
            .text_color(t.c("text-secondary"));
        if !self.local_external_browser_available()
            || self.sessions[id].is_draft()
            || self.sessions[id].live.source.origin.as_deref() == Some("bot_work")
        {
            return pane
                .p(px(16.))
                .child(t.tr(
                    "Start a local chat to use the browser.",
                    "请先启动本机会话以使用浏览器。",
                ))
                .into_any_element();
        }
        let page = self.session_browser.builtin.pages.entry(id).or_default();
        let (input, _) = page.address.get_or_insert_with(|| {
            let field = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("http://localhost:5173")
                    .default_value(page.url.clone())
            });
            let sub = cx.subscribe_in(
                &field,
                window,
                move |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::PressEnter { .. })
                        && !input.read(cx).is_composing()
                    {
                        this.builtin_action(id, "navigate", cx);
                    }
                },
            );
            (field, sub)
        });
        let agent = page.control == "agent";
        let enabled = !agent && !page.loading && page.surface.is_some();
        let button = |action: &'static str,
                      label: &'static str,
                      glyph: Option<&'static str>,
                      enabled: bool,
                      cx: &mut Context<Self>| {
            crate::ui::test_target(row(), &format!("builtin-{action}"))
                .id(action)
                .role(gpui::Role::Button)
                .aria_label(label)
                .h(px(28.))
                .px(px(6.))
                .flex_none()
                .justify_center()
                .rounded(px(6.))
                .text_color(if enabled {
                    t.c("text-primary")
                } else {
                    t.c("text-disabled")
                })
                .when(enabled, |s| {
                    s.cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.border_1().border_color(t.c("focus")))
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.builtin_action(id, action, cx)),
                        )
                        .on_key_down(cx.listener(move |this, e: &gpui::KeyDownEvent, _, cx| {
                            if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                this.builtin_action(id, action, cx)
                            }
                        }))
                })
                .child(match glyph {
                    Some(name) => icon(
                        name,
                        15.,
                        if enabled {
                            t.c("shell-muted")
                        } else {
                            t.c("text-disabled")
                        },
                    )
                    .into_any_element(),
                    None => div().child(label).into_any_element(),
                })
        };
        let toolbar = row()
            .p(px(5.))
            .gap(px(2.))
            .flex_none()
            .child(button(
                "back",
                t.tr("Back", "后退"),
                Some("ArrowLeft01Icon"),
                enabled && page.can_go_back,
                cx,
            ))
            .child(button(
                "forward",
                t.tr("Forward", "前进"),
                Some("ArrowRight01Icon"),
                enabled && page.can_go_forward,
                cx,
            ))
            .child(button(
                "reload",
                t.tr("Reload", "刷新"),
                Some("RefreshIcon"),
                enabled,
                cx,
            ))
            .child(
                crate::ui::test_target(div().flex_1().min_w_0(), "builtin-address")
                    .child(Input::new(input)),
            )
            .child(button(
                "navigate",
                t.tr("Go", "打开"),
                None,
                !agent && !page.loading,
                cx,
            ));
        let (label, action, button_label) = match page.control.as_str() {
            "agent" => (
                t.tr("Agent in control", "智能体操作中"),
                "takeOver",
                t.tr("Take over", "接管"),
            ),
            "asks" => (
                t.tr("Your help is needed", "需要你操作"),
                "done",
                t.tr("Done", "完成"),
            ),
            "you" => (
                t.tr("You have control", "你已接管"),
                "handBack",
                t.tr("Hand back", "交还"),
            ),
            "private" => (
                t.tr("Private page", "仅自己可见"),
                "share",
                t.tr("Share with agent", "共享给智能体"),
            ),
            _ => (
                t.tr("Shared with agent", "已共享给智能体"),
                "private",
                t.tr("Stop sharing", "停止共享"),
            ),
        };
        let body = div().flex_1().min_h_0().w_full().overflow_hidden();
        let status = if page.loading {
            t.tr("Loading…", "加载中…")
        } else {
            label
        };
        let error = t.tr(
            "Browser action failed or was blocked. Check the address and access, then retry.",
            "浏览器操作失败或被阻止，请检查网址和权限后重试。",
        );
        let empty = t.tr(
            "Enter a web address. Your page stays private until shared.",
            "输入网址。主动共享后，智能体才能操作你打开的网页。",
        );
        pane.child(toolbar)
            .when(page.surface.is_some(), |p| {
                p.child(
                    row()
                        .px(px(8.))
                        .flex_none()
                        .gap(px(4.))
                        .child(div().flex_1().min_w_0().truncate().child(status))
                        .child(button(
                            action,
                            button_label,
                            None,
                            !page.loading || agent,
                            cx,
                        ))
                        .child(button(
                            "close",
                            t.tr("Close page", "关闭网页"),
                            Some("Cancel01Icon"),
                            true,
                            cx,
                        )),
                )
            })
            .when(!page.reason.is_empty(), |p| {
                p.child(div().px(px(8.)).child(page.reason.clone()))
            })
            .when(page.error, |p| {
                p.child(div().p(px(8.)).text_color(t.c("text-primary")).child(error))
            })
            .child(if let Some(surface) = page.surface.clone() {
                body.child(surface.element(t))
            } else {
                body.flex()
                    .items_center()
                    .justify_center()
                    .p(px(16.))
                    .text_center()
                    .child(empty)
            })
            .into_any_element()
    }
}
