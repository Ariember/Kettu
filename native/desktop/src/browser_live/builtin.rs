//! The page is bound to the host row, never to the currently selected chat.
mod webview;

use crate::{
    Page, Pane, Workbench,
    inline_surface::Surface,
    ui::{col, icon, row},
};
use gpui::{AnyElement, Context, Entity, ScrollHandle, Subscription, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputEvent, InputState};
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Browser {
    worker: Option<webview::Worker>,
    rows: HashMap<usize, Tabs>,
    // A link opens a new tab and has no existing page to receive an error.
    pending: HashMap<u32, (usize, Option<u64>)>,
}

#[derive(Default)]
struct Tabs {
    pages: Vec<PageView>,
    selected: usize,
    scroll: ScrollHandle,
    blank: PageView,
}

impl Tabs {
    fn select(&mut self, index: usize) {
        self.selected = index;
        self.scroll.scroll_to_item(index);
    }

    fn current(&mut self) -> &mut PageView {
        self.pages.get_mut(self.selected).unwrap_or(&mut self.blank)
    }

    fn remove(&mut self, index: usize, failed: bool) {
        self.pages.remove(index);
        if self.pages.is_empty() {
            self.blank = PageView {
                error: failed,
                ..Default::default()
            };
            self.selected = 0;
        } else {
            self.select(if self.selected > index {
                self.selected - 1
            } else {
                self.selected.min(self.pages.len() - 1)
            });
        }
    }
}

#[derive(Default)]
struct PageView {
    address: Option<(Entity<InputState>, Subscription)>,
    surface: Option<Surface>,
    generation: u64,
    url: String,
    title: String,
    control: String,
    reason: String,
    loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
    error: bool,
}

impl Browser {
    fn release_if_idle(&mut self) {
        if self.worker.is_some()
            && !self
                .rows
                .values()
                .any(|tabs| tabs.pages.iter().any(|page| page.surface.is_some()))
        {
            // Disconnect the STA and its reply thread. Neither is joined on the UI thread.
            self.worker = None;
        }
    }

    pub(super) fn drop_row(&mut self, id: usize) {
        self.pending.retain(|_, (row, _)| *row != id);
        if let Some(tabs) = self.rows.remove(&id)
            && let Some(worker) = &self.worker
        {
            for page in tabs.pages {
                if page.surface.is_some() {
                    worker.close(id, page.generation);
                }
            }
        }
        self.release_if_idle();
    }
}

impl Workbench {
    #[cfg(feature = "visual-tests")]
    pub(crate) fn has_builtin_webview_worker(&self) -> bool {
        self.session_browser.builtin.worker.is_some()
    }

    pub(crate) fn builtin_browser_available(&self, id: usize) -> bool {
        self.local_external_browser_available()
            && self
                .sessions
                .get(id)
                .is_some_and(|s| !s.archived && s.live.source.origin.as_deref() != Some("bot_work"))
    }

    pub(crate) fn open_builtin_page(&mut self, cx: &mut Context<Self>) {
        let id = self.active;
        // The empty browser already has a private address field. A second
        // selection from the picker should never replace the current page.
        if let Some(tabs) = self.session_browser.builtin.rows.get_mut(&id)
            && !tabs.pages.is_empty()
        {
            let generation = tabs.current().generation;
            self.builtin_action(id, generation, "new", cx);
        }
    }

    pub(crate) fn open_builtin_link(&mut self, url: &str, cx: &mut Context<Self>) -> bool {
        let id = self.active;
        // Generation zero reserves a private page, even if the current tab is shared.
        let data = json!({
            "action":"sessionBrowser", "command":"builtin", "op":"navigate",
            "generation":0, "newTab":true, "url":url
        });
        if self.builtin_browser_available(id) && self.send_builtin_action(id, None, data, cx) {
            self.show_pane(Some(Pane::Browser), cx);
            true
        } else {
            self.builtin_link_failed(cx);
            false
        }
    }

    fn builtin_link_failed(&mut self, cx: &mut Context<Self>) {
        self.notice(
            self.theme.tr(
                "Could not open this link in the session browser.",
                "无法在会话浏览器中打开此链接。",
            ),
            cx,
        );
    }

    fn select_builtin_tab(&mut self, id: usize, generation: u64, cx: &mut Context<Self>) {
        if let Some(tabs) = self.session_browser.builtin.rows.get_mut(&id)
            && let Some(index) = tabs.pages.iter().position(|p| p.generation == generation)
        {
            tabs.select(index);
            cx.notify();
        }
    }

    fn builtin_action(
        &mut self,
        id: usize,
        generation: u64,
        op: &'static str,
        cx: &mut Context<Self>,
    ) {
        if self.active != id || !self.builtin_browser_available(id) {
            return;
        }
        let Some(tabs) = self.session_browser.builtin.rows.get_mut(&id) else {
            return;
        };
        let page = tabs.current();
        if generation != page.generation {
            return;
        }
        let mut data =
            json!({"action":"sessionBrowser","command":"builtin","op":op,"generation":generation});
        if self.sessions[id].is_draft() && op == "share" {
            return;
        }
        if op == "navigate" {
            let Some((input, _)) = &page.address else {
                return;
            };
            if page.control == "agent" || page.loading {
                return;
            }
            data["url"] = json!(input.read(cx).value().trim());
        }
        self.send_builtin_action(id, Some(generation), data, cx);
    }

    fn send_builtin_action(
        &mut self,
        id: usize,
        generation: Option<u64>,
        mut data: Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.sessions[id].is_draft() {
            data["draft"] = json!(true);
        }
        let Some(token) = self.send_service("settings", id, data, cx) else {
            return false;
        };
        self.session_browser
            .builtin
            .pending
            .insert(token, (id, generation));
        true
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
            let browser = &mut self.session_browser.builtin;
            let Some((row, generation)) = browser.pending.remove(&token) else {
                return false;
            };
            if data.is_ok() || row != id {
                return true;
            }
            let Some(generation) = generation else {
                if self.active == id {
                    self.builtin_link_failed(cx);
                }
                return true;
            };
            if let Some(tabs) = browser.rows.get_mut(&id) {
                if let Some(page) = tabs.pages.iter_mut().find(|p| p.generation == generation) {
                    page.error = true;
                } else if tabs.pages.is_empty() {
                    tabs.blank.error = true;
                }
                cx.notify();
            }
            return true;
        }
        let Ok(msg) = data else { return false };
        if msg["event"] != "builtinBrowser" {
            return false;
        }
        // Archive or detach can make the row unavailable before the host's
        // final close arrives. Only existing generations may be retired.
        if !self.builtin_browser_available(id) && msg["op"] != "close" {
            return true;
        }
        let Some(generation) = msg["generation"].as_u64().filter(|n| *n > 0) else {
            return true;
        };
        let browser = &mut self.session_browser.builtin;
        let op = msg["op"].as_str().unwrap_or("");
        if op == "close" && !browser.rows.contains_key(&id) {
            return true;
        }
        let tabs = browser.rows.entry(id).or_default();
        let existing = tabs.pages.iter().position(|p| p.generation == generation);
        let index = if let Some(index) = existing {
            if op == "blank" || (op == "create" && tabs.pages[index].surface.is_some()) {
                return true;
            }
            index
        } else if matches!(op, "blank" | "create") {
            tabs.blank = PageView::default();
            tabs.pages.push(PageView {
                generation,
                control: if op == "blank" || msg["private"] == true {
                    "private"
                } else {
                    "agent"
                }
                .to_owned(),
                ..Default::default()
            });
            tabs.pages.len() - 1
        } else {
            return true;
        };
        if existing.is_none() || op == "select" || msg["reveal"] == true {
            tabs.select(index);
        }
        let page = &mut tabs.pages[index];
        if op == "close" {
            if page.surface.is_some()
                && let Some(worker) = &browser.worker
            {
                worker.close(id, generation);
            }
            tabs.remove(index, msg["error"] == true);
            browser.release_if_idle();
        } else if op == "state" {
            page.title = msg["title"].as_str().unwrap_or_default().to_owned();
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
        } else if !matches!(op, "blank" | "select") {
            let Some(host) = &self.host else { return true };
            if op == "create" {
                page.surface = Some(Surface::default());
                page.loading = true;
                browser
                    .worker
                    .get_or_insert_with(|| webview::Worker::start(host.browser_replies()));
            }
            if page.surface.is_none() {
                return true;
            }
            if !browser.worker.as_ref().is_some_and(|worker| {
                worker.send(id, generation, page.surface.clone(), msg.clone())
            }) {
                page.error = true;
                page.loading = false;
                browser.worker = None;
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
        if !self.builtin_browser_available(id) {
            return pane
                .p(px(16.))
                .child(t.tr(
                    "Start a local chat to use the browser.",
                    "请先启动本机会话以使用浏览器。",
                ))
                .into_any_element();
        }
        let draft = self.sessions[id].is_draft();
        let tabs = self.session_browser.builtin.rows.entry(id).or_default();
        let mut strip = row()
            .id("builtin-browser-tabs")
            .track_scroll(&tabs.scroll)
            .overflow_x_scroll()
            .flex_1()
            .min_w_0()
            .gap(px(3.));
        let count = tabs.pages.len();
        let tab_width = ((width - 48.) / count.max(1) as f32).clamp(92., 176.);
        for (index, tab) in tabs.pages.iter().enumerate() {
            let selected = tabs.selected == index;
            let generation = tab.generation;
            let label = if !tab.title.is_empty() {
                tab.title.clone()
            } else if !tab.url.is_empty() {
                tab.url.clone()
            } else {
                t.tr("New tab", "新标签页").to_owned()
            };
            let name = format!("{}  {}", index + 1, label);
            strip = strip.child(
                crate::ui::test_target(row(), &format!("builtin-tab-{index}"))
                    .id(("builtin-tab", generation))
                    .role(gpui::Role::Tab)
                    .aria_selected(selected)
                    .aria_label(name.clone())
                    .w(px(tab_width))
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .flex_none()
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .text_color(t.c(if selected {
                        "text-primary"
                    } else {
                        "text-secondary"
                    }))
                    .when(selected, |s| s.bg(t.c("shell-hover")))
                    .when(!selected, |s| s.hover(|s| s.bg(t.c("shell-hover"))))
                    .focus_visible(|s| s.border_1().border_color(t.c("focus")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_builtin_tab(id, generation, cx)
                    }))
                    .on_key_down(cx.listener(move |this, e: &gpui::KeyDownEvent, _, cx| {
                        if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            this.select_builtin_tab(id, generation, cx)
                        }
                    }))
                    .child(div().flex_1().min_w_0().truncate().child(name)),
            );
        }
        let page = tabs.current();
        let generation = page.generation;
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
                        this.builtin_action(id, generation, "navigate", cx);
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
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.builtin_action(id, generation, action, cx)
                        }))
                        .on_key_down(cx.listener(move |this, e: &gpui::KeyDownEvent, _, cx| {
                            if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                this.builtin_action(id, generation, action, cx)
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
        pane.when(count > 0, |pane| {
            pane.child(
                row()
                    .flex_none()
                    .px(px(5.))
                    .pt(px(5.))
                    .gap(px(3.))
                    .child(strip)
                    .child(button(
                        "new",
                        t.tr("New tab", "新建标签页"),
                        Some("Add01Icon"),
                        count < 50,
                        cx,
                    )),
            )
        })
        .child(toolbar)
        .when(generation != 0, |p| {
            p.child(
                row()
                    .px(px(8.))
                    .flex_none()
                    .gap(px(4.))
                    .child(div().flex_1().min_w_0().truncate().child(status))
                    .when(!draft, |r| {
                        r.child(button(
                            action,
                            button_label,
                            None,
                            !page.loading || agent,
                            cx,
                        ))
                    })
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
