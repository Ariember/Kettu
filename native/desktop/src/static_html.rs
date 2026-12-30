//! Only the current snapshot can receive a one-shot grant from native UI.
mod scripts;

use std::sync::Arc;

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, Entity, EntityId, IntoElement,
    RenderOnce, Role, SharedString, Task, Window, div, prelude::*, px,
};
use gpui_html::{
    HtmlConfig, HtmlError, HtmlServices, HtmlSession, HtmlSource, HtmlView, MAX_HTML, OpenOptions,
    POLICY_DENY, ResourceResolver, TabState,
};

use crate::{
    pages::kit::action_btn,
    ui::{Theme, col, row, test_target},
};
use scripts::Scripts;

const TAB: u64 = 1;

struct InlineOnly;

impl ResourceResolver for InlineOnly {
    fn read(&self, _: &str, _: usize) -> Result<Vec<u8>, HtmlError> {
        Err(HtmlError::ResourceDenied)
    }
}

type OpenBrowser = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(IntoElement)]
struct Preview {
    id: ElementId,
    source: SharedString,
    scripts: Option<Scripts>,
    browser: Option<OpenBrowser>,
    zoom: u16,
    theme: Theme,
}

pub(crate) fn file(editor: EntityId, source: SharedString, theme: Theme) -> AnyElement {
    Preview {
        id: ("live-html", editor).into(),
        source,
        scripts: None,
        browser: None,
        zoom: 100,
        theme,
    }
    .into_any_element()
}

#[cfg(windows)]
pub(crate) fn artifact(
    generation: u64,
    source: SharedString,
    has_script: bool,
    zoom: u16,
    theme: Theme,
    browser: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    Preview {
        id: ("artifact-html", generation).into(),
        source,
        scripts: Some(if has_script {
            Scripts::Inline
        } else {
            Scripts::Off
        }),
        browser: Some(Box::new(browser)),
        zoom,
        theme,
    }
    .into_any_element()
}

struct Mounted {
    source: SharedString,
    session: Result<Entity<HtmlSession>, HtmlError>,
    scripts: Scripts,
    _inspection: Option<Task<()>>,
    action_error: Option<HtmlError>,
    zoom: u16,
}

impl Mounted {
    fn new(preview: &Preview, cx: &mut Context<Self>) -> Self {
        let session = cx.new(|cx| {
            let mut config = HtmlConfig::default();
            config.resources.project_files = POLICY_DENY.into();
            HtmlSession::new(config, HtmlServices::new(Arc::new(InlineOnly)), cx)
                .with_author_defaults(true)
        });
        let source = preview.source.clone();
        let zoom = preview.zoom;
        let opened = session.update(cx, |s, cx| {
            s.open(
                TAB,
                HtmlSource::Inline(source.clone().into()),
                OpenOptions::default(),
                cx,
            )?;
            s.set_zoom(TAB, f32::from(zoom) / 100., cx)?;
            s.activate(TAB, cx)
        });
        let inspection = if preview.scripts.is_none() && opened.is_ok() {
            let text = source.clone();
            let scan = cx.background_spawn(async move { scripts::inspect(&text) });
            let id = session.entity_id();
            Some(cx.spawn(async move |this, cx| {
                let mode = scan.await;
                let _ = this.update(cx, |this, cx| {
                    if this.session.as_ref().is_ok_and(|s| s.entity_id() == id) {
                        this.scripts = mode;
                        cx.notify();
                    }
                });
            }))
        } else {
            None
        };
        Self {
            source,
            session: opened.map(|()| session),
            scripts: preview.scripts.unwrap_or_default(),
            _inspection: inspection,
            action_error: None,
            zoom,
        }
    }

    fn sync(
        &mut self,
        preview: &Preview,
        cx: &mut Context<Self>,
    ) -> Result<Entity<HtmlSession>, HtmlError> {
        if self.source != preview.source {
            *self = Self::new(preview, cx);
        }
        let session = self.session.clone()?;
        if self.zoom != preview.zoom {
            session.update(cx, |s, cx| {
                s.set_zoom(TAB, f32::from(preview.zoom) / 100., cx)
            })?;
            self.zoom = preview.zoom;
        }
        Ok(session)
    }

    fn set_interactive(&mut self, id: EntityId, run: bool, cx: &mut Context<Self>) {
        let Ok(session) = &self.session else { return };
        // A click dispatched for an older editor snapshot cannot approve its replacement.
        if self.scripts != Scripts::Inline || session.entity_id() != id {
            return;
        }
        self.action_error = session
            .update(cx, |s, cx| {
                if run {
                    let grant = s.grant(TAB)?;
                    s.request_interactive(TAB, grant, cx)
                } else {
                    s.return_to_static(TAB, cx)
                }
            })
            .err();
        cx.notify();
    }
}

fn button(id: &'static str, label: &'static str, t: Theme) -> gpui::Stateful<Div> {
    action_btn(id, None, label, false, t)
        .role(Role::Button)
        .aria_label(label)
        .tab_stop(true)
        .focusable()
        .flex_none()
        .whitespace_nowrap()
        .active(|s| s.bg(t.c("bg-selected")))
        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
}

fn failure(error: &HtmlError, t: Theme) -> &'static str {
    match error {
        HtmlError::ScriptUnavailable | HtmlError::ProtocolMismatch => t.tr(
            "The JavaScript helper is unavailable or incompatible.",
            "JavaScript 辅助程序不可用或版本不匹配。",
        ),
        HtmlError::ScriptTimeout | HtmlError::ScriptOom => t.tr(
            "JavaScript stopped after exceeding a time or memory limit.",
            "JavaScript 超出时间或内存限制，已停止。",
        ),
        HtmlError::ScriptDenied => t.tr("JavaScript was not authorized.", "JavaScript 未获授权。"),
        HtmlError::Busy => t.tr(
            "Stop JavaScript in the other preview first.",
            "请先停止另一个预览中的 JavaScript。",
        ),
        HtmlError::ScriptError(_) => t.tr(
            "JavaScript failed. This page may need a browser.",
            "JavaScript 运行失败，此页面可能需要浏览器。",
        ),
        _ => t.tr(
            "Could not render this HTML preview.",
            "无法渲染此 HTML 预览。",
        ),
    }
}

impl RenderOnce for Preview {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = self.theme;
        let mut pane = test_target(
            col()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden(),
            "static-html-preview",
        );
        let message = |text: &'static str| {
            div()
                .w_full()
                .p(px(12.))
                .text_size(px(t.ui))
                .text_color(t.c("shell-muted"))
                .child(text)
        };
        if self.source.len() > MAX_HTML {
            return pane.child(message(t.tr(
                "HTML preview is limited to 2 MiB.",
                "HTML 预览仅支持 2 MiB 以内的文件。",
            )));
        }
        let mounted = window.use_keyed_state(self.id.clone(), cx, |_, cx| Mounted::new(&self, cx));
        let session = mounted.update(cx, |m, cx| m.sync(&self, cx));
        let state = mounted.read(cx);
        let scripts = state.scripts;
        let html = session.as_ref().ok().map(|s| s.read(cx));
        let scene = html.and_then(|s| s.scene(TAB));
        let running = html.is_some_and(|s| s.is_interactive(TAB));
        let error = session
            .as_ref()
            .err()
            .cloned()
            .or_else(|| state.action_error.clone())
            .or_else(|| html.and_then(|s| s.error(TAB)));
        let unsupported = scripts == Scripts::Browser
            || scene.as_ref().is_some_and(|s| !s.diagnostics.is_empty());
        let ready = html.is_some_and(|s| s.state(TAB) == Some(TabState::Active));
        let controls = scripts == Scripts::Inline && (running || ready);
        if controls || unsupported || error.is_some() {
            let text = if let Some(e) = &error {
                failure(e, t)
            } else if running && !ready {
                t.tr("Starting JavaScript…", "正在启动 JavaScript…")
            } else if unsupported {
                t.tr(
                    "Some content requires a browser.",
                    "部分内容需要浏览器才能显示。",
                )
            } else if running {
                t.tr("JavaScript enabled", "JavaScript 已启用")
            } else {
                t.tr(
                    "Run JavaScript only if you trust this version.",
                    "仅在信任当前版本时运行 JavaScript。",
                )
            };
            let mut bar = row()
                .flex_none()
                .flex_wrap()
                .gap(px(6.))
                .p(px(8.))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(t.ui))
                .text_color(t.c("text-secondary"))
                .child(
                    test_target(
                        div().flex_1().min_w(px(100.)),
                        if error.is_some() {
                            "html-preview-error"
                        } else {
                            "html-preview-status"
                        },
                    )
                    .child(text),
                );
            if controls && let Ok(session) = &session {
                let session_id = session.entity_id();
                let (id, label) = if running {
                    ("html-stop", t.tr("Stop JavaScript", "停止脚本"))
                } else {
                    ("html-trust-run", t.tr("Trust & run", "信任并运行"))
                };
                bar = bar.child(
                    test_target(div().flex_none(), id)
                        .id(("script", session_id))
                        .child(button(id, label, t).on_click(move |_, _, cx| {
                            mounted.update(cx, |m, cx| m.set_interactive(session_id, !running, cx));
                        })),
                );
            }
            if let Some(open) = self.browser {
                let id = "html-use-browser";
                bar = bar
                    .child(test_target(div().flex_none(), id).child(
                        button(id, t.tr("Use WebView2", "使用 WebView2"), t).on_click(open),
                    ));
            }
            pane = pane.child(bar);
        }
        // A failed script returns to static mode asynchronously. Keep the recovered
        // scene visible alongside its diagnostic until a new explicit grant.
        if let Ok(session) = session {
            let mut body = div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden();
            if scene.is_some() {
                body = test_target(body, "static-html-content");
            } else if session.read(cx).state(TAB) == Some(TabState::Cold) {
                return pane;
            }
            pane = pane.child(body.child(HtmlView::new(TAB, session).size_full()).when(
                scene.is_none(),
                |body| {
                    body.child(
                        message(t.tr("Loading preview…", "正在加载预览…"))
                            .absolute()
                            .inset_0()
                            .h_full()
                            .bg(t.c("bg-surface")),
                    )
                },
            ));
        }
        pane
    }
}
