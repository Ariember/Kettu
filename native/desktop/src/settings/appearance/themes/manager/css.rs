//! A plain text editor for the local theme's personal stylesheet. CSS is
//! validated and saved in ThemeStore. Only typed, supported slot values can be
//! applied by the desktop. Editor text must never become a style or asset URL.
use super::*;
use gpui::{Entity, Subscription};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use std::time::Duration;

const CSS_LIMIT: usize = 512 * 1024;

#[derive(Deserialize)]
struct Source {
    id: String,
    revision: String,
    text: String,
}

pub(super) struct Draft {
    id: String,
    revision: String,
    saved: String,
    input: Entity<TextareaState>,
    _watch: Subscription,
    waiting: Option<Arc<()>>,
    sent: Option<(String, bool)>,
    error: Option<String>,
    expanded: bool,
}

fn reason(t: Theme, issue: &Value) -> String {
    let line = issue["line"].as_u64().unwrap_or(1);
    let text = match issue["code"].as_str() {
        Some("css-content") => t.setting("appearance.theme.errors.css-content"),
        Some("css-import") => t.setting("appearance.theme.errors.css-import"),
        Some("css-url") => t.setting("appearance.theme.errors.css-url"),
        Some("css-syntax") => t.setting("appearance.theme.errors.css-syntax"),
        Some("css-at-rule") => t.tr("Unsupported CSS at-rule", "不支持的 CSS @ 规则"),
        Some("invalid-font") => t.tr("Invalid font reference", "字体引用无效"),
        Some("missing-asset") => t.tr(
            "The referenced theme asset is missing.",
            "找不到引用的主题资源。",
        ),
        Some("file-too-large") => t.setting("appearance.theme.errors.file-too-large"),
        Some("too-large") => t.setting("appearance.theme.errors.too-large"),
        _ => t.tr("Could not save the stylesheet.", "无法保存样式表。"),
    };
    if t.zh {
        format!("第 {line} 行 · {text}")
    } else {
        format!("Line {line} · {text}")
    }
}

impl Draft {
    fn new(t: Theme, source: Source, window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .default_value(source.text.clone())
                .placeholder(t.setting("marketplace:themes.tweaks.css.placeholder"))
        });
        let watch = cx.subscribe(&input, |this, entity, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) || entity.read(cx).is_composing() {
                return;
            }
            let Some(draft) = this.settings.appearance.themes.manager.css.as_mut() else {
                return;
            };
            if draft.input != entity {
                return;
            }
            draft.error = None;
            draft.waiting = None;
            if entity.read(cx).value().len() > CSS_LIMIT {
                draft.error = Some(
                    this.theme
                        .setting("appearance.theme.errors.file-too-large")
                        .to_owned(),
                );
                cx.notify();
                return;
            }
            let key = Arc::new(());
            draft.waiting = Some(key.clone());
            cx.notify();
            cx.spawn(async move |view, cx| {
                // Match Theme Home's 350 ms save queue. A later keystroke
                // invalidates the old timer and in-flight results are matched
                // against the exact revision read from the local profile.
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                let _ = view.update(cx, |this, cx| {
                    let Some(draft) = this.settings.appearance.themes.manager.css.as_mut() else {
                        return;
                    };
                    if !draft
                        .waiting
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &key))
                    {
                        return;
                    }
                    draft.waiting = None;
                    this.commit_theme_css(false, cx);
                });
            })
            .detach();
        });
        Draft {
            id: source.id,
            revision: source.revision,
            saved: source.text,
            input,
            _watch: watch,
            waiting: None,
            sent: None,
            error: None,
            expanded: true,
        }
    }

    pub(super) fn changed(&self, cx: &gpui::App) -> bool {
        self.input.read(cx).value().as_ref() != self.saved.as_str()
    }
}

impl Workbench {
    /// Do not hand package export a stale stylesheet during the debounce
    /// window. Closing the editor may discard a rejected draft to allow
    /// recovery from a conflicting change on another device.
    pub(in crate::settings::appearance::themes) fn pending_theme_css(
        &mut self,
        leaving: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(draft) = self.settings.appearance.themes.manager.css.as_mut() else {
            return false;
        };
        if draft.sent.is_some() {
            return true;
        }
        if !draft.changed(cx) {
            return false;
        }
        if let Some(error) = draft.error.clone() {
            if leaving {
                return false;
            }
            draft.expanded = true;
            self.notice(error, cx);
            return true;
        }
        self.commit_theme_css(true, cx);
        self.notice(self.theme.setting("marketplace:themes.tweaks.saving"), cx);
        true
    }

    fn toggle_theme_css(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.theme_library_open() || self.live.is_none() || self.is_remote_workspace() {
            return;
        }
        let state = &mut self.settings.appearance.themes;
        if state.locked() || state.manager.configure.as_deref() != Some(id) {
            return;
        }
        if let Some(draft) = &mut state.manager.css {
            draft.expanded = !draft.expanded;
            cx.notify();
        } else {
            self.send_theme_action(json!({"action":"themeCssOpen","id":id}), cx)
        }
    }

    pub(in crate::settings::appearance::themes) fn commit_theme_css(
        &mut self,
        immediate: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || self.is_remote_workspace() {
            return;
        }
        let state = &mut self.settings.appearance.themes;
        if state.locked() {
            return;
        }
        let Some(draft) = state.manager.css.as_mut() else {
            return;
        };
        if state.manager.configure.as_ref() != Some(&draft.id)
            || draft.sent.is_some()
            || draft.input.read(cx).is_composing()
            || (!immediate
                && (draft.waiting.is_some() || draft.error.is_some() || !draft.changed(cx)))
        {
            return;
        }
        draft.waiting = None;
        let text = draft.input.read(cx).value().to_string();
        if text.len() > CSS_LIMIT {
            draft.error = Some(
                self.theme
                    .setting("appearance.theme.errors.file-too-large")
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        let command =
            json!({"action":"themeCssSave","id":draft.id,"revision":draft.revision,"cssText":text});
        draft.sent = Some((text, immediate));
        draft.error = None;
        self.send_theme_action(command, cx);
    }

    pub(in crate::settings::appearance::themes) fn css_error(
        &mut self,
        code: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(draft) = self.settings.appearance.themes.manager.css.as_mut() {
            draft.sent = None;
            draft.error=Some(if code=="conflict" {
                self.theme.tr("This stylesheet changed elsewhere. Reopen the theme to load the latest version.", "样式表已在其他位置更改，请重新打开主题以载入最新版本。")
            }else{
                self.theme.tr("Could not save the stylesheet.", "无法保存样式表。")
            }.to_owned());
        }
        cx.notify();
    }

    pub(in crate::settings::appearance::themes) fn receive_theme_css(
        &mut self,
        data: &mut Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let library_open = self.theme_library_open();
        let state = &mut self.settings.appearance.themes;
        let request = state.request;
        state.request = RequestKind::default();
        if request == RequestKind::CssOpen {
            state.pending = None;
            if std::mem::take(&mut state.reload) {
                self.refresh_native_themes(cx);
                return true;
            }
            if !library_open || state.recovery.reason.is_some() {
                return true;
            }
            let source = serde_json::from_value::<Source>(data["cssDraft"].take())
                .ok()
                .filter(|draft| {
                    Some(&draft.id) == state.manager.configure.as_ref()
                        && draft.text.len() <= CSS_LIMIT
                        && !draft.revision.is_empty()
                });
            if let Some(source) = source {
                state.manager.css = Some(Draft::new(self.theme, source, window, cx));
            } else {
                self.theme_error("request_failed", cx);
            }
            cx.notify();
            return true;
        }
        let Some(draft) = state.manager.css.as_mut() else {
            self.theme_error("conflict", cx);
            return true;
        };
        let Some((sent, instant)) = draft.sent.take() else {
            self.theme_error("request_failed", cx);
            return true;
        };
        if let Some(issue) = data.get("cssIssue") {
            state.pending = None;
            if draft.input.read(cx).value().as_ref() == sent.as_str() {
                draft.error = Some(reason(self.theme, issue));
            }
            if std::mem::take(&mut state.reload) {
                self.refresh_native_themes(cx);
            } else {
                self.commit_theme_css(false, cx);
            }
            cx.notify();
            return true;
        }
        let saved = &data["savedCss"];
        let revision = saved["revision"].as_str();
        if saved["id"] != draft.id
            || revision.is_none_or(str::is_empty)
            || !data["manifest"].is_object()
        {
            self.css_error("request_failed", cx);
            self.theme_error("request_failed", cx);
            return true;
        }
        draft.revision = revision.unwrap().to_owned();
        draft.saved = sent;
        draft.error = None;
        if instant && !draft.saved.trim().is_empty() {
            let applied = data["manifest"]["chosen"] == draft.id
                && !data["manifest"]["unsupported"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().any(|part| part.as_str() == Some("css")));
            let message = if applied {
                self.theme
                    .setting("marketplace:themes.home.css.appliedToast")
            } else {
                self.theme.tr(
                    "Stylesheet validated and saved.",
                    "样式表已通过校验并保存。",
                )
            };
            self.notice(message, cx);
        }
        // The normal response handler atomically installs the new manifest
        // after all resources and fonts have been validated.
        false
    }
}

pub(super) fn render(
    t: Theme,
    settings: &Settings,
    entry: &Entry,
    cx: &mut Context<Workbench>,
) -> Div {
    let state = &settings.appearance.themes;
    let draft = state
        .manager
        .css
        .as_ref()
        .filter(|editor| editor.id == entry.id);
    let expanded = draft.is_some_and(|d| d.expanded);
    let title = t.setting("marketplace:themes.home.css.title");
    let badge = t.setting(if entry.has_css {
        "marketplace:themes.home.css.filled"
    } else {
        "marketplace:themes.home.css.optional"
    });
    let id = entry.id.clone();
    let trigger = crate::ui::test_target(options::line(t, true), "theme-css-toggle")
        .id("theme-css-toggle")
        .role(Role::Button)
        .aria_label(title)
        .aria_expanded(expanded)
        .focusable()
        .tab_stop(true)
        .focus_visible(|style| style.bg(t.c("control-on-tint")))
        .hover(|style| style.bg(t.c("shell-hover")))
        .cursor_pointer()
        .on_click(cx.listener(move |this, _, _, cx| this.toggle_theme_css(&id, cx)))
        .child(options::description(
            t,
            &format!("{title}   {badge}"),
            t.setting("marketplace:themes.home.css.desc"),
        ))
        .child(crate::ui::chevron_down_up(
            "theme-css-toggle-chev",
            expanded,
            15.,
            t.c("shell-muted"),
            t,
        ));
    let body = col().child(trigger);
    let details = draft.filter(|d| d.expanded).map(|draft| {
        let dirty = draft.changed(cx);
        let locked = state.locked() || draft.input.read(cx).is_composing() || draft.error.is_some();
        let status = if let Some(error) = draft.error.as_ref() {
            note(t, error.clone()).text_color(t.c("danger"))
        } else if dirty || draft.sent.is_some() {
            note(t, t.setting("marketplace:themes.tweaks.saving"))
        } else if !draft.saved.trim().is_empty() {
            note(t, t.setting("marketplace:themes.tweaks.css.valid")).text_color(t.c("success"))
        } else {
            note(t, t.setting("marketplace:themes.home.css.hint"))
        };
        col()
            .w_full()
            .min_w_0()
            .px(px(14.))
            .pb(px(14.))
            .gap(px(8.))
            .child(
                div()
                    .w_full()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if draft.error.is_some() {
                        t.c("danger")
                    } else {
                        t.c("border-default")
                    })
                    .bg(t.c("bg-code-block"))
                    .p(px(10.))
                    .font(settings.code_font())
                    .line_height(px((settings.code_px() * 1.5).max(16.)))
                    .child(
                        Textarea::new(&draft.input)
                            .appearance(false)
                            .bordered(false)
                            .h(px(144.))
                            .text_size(px(settings.code_px()))
                            .text_color(t.c("shell-ink")),
                    ),
            )
            .child(note(
                t,
                t.tr(
                    "Kettu applies supported theme colors, font sizes and corner radii here. Other valid CSS rules are saved for export.",
                    "本机可应用支持的主题颜色、字号和圆角。其他通过校验的 CSS 规则会保留在导出的主题包中。",
                ),
            ))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(status)
                    .child(secondary(
                        t,
                        action(
                            t,
                            "theme-css-apply",
                            t.setting("marketplace:themes.tweaks.css.apply"),
                            locked,
                            cx,
                            |this, cx| this.commit_theme_css(true, cx),
                        ),
                    )),
            )
            .into_any_element()
    });
    body.child(crate::ui::disclosure_enter(
        "theme-css-body",
        expanded,
        t,
        details,
    ))
}

impl Settings {
    pub(in crate::settings) fn theme_text_sizes(
        &self,
        dark: bool,
        base_ui: f32,
        base_prose: f32,
    ) -> (f32, f32) {
        let values = &self.appearance.themes.active.variant(dark).values;
        let get = |key: &str| {
            values
                .get(key)
                .copied()
                .filter(|px| (10.0..=20.0).contains(px))
        };
        let default_ui = f32::from(crate::settings::DEFAULT_UI_SIZE);
        let ui = get("ui-size")
            .map(|v| (v + base_ui - default_ui).clamp(10.0, 20.0))
            .unwrap_or(base_ui);
        // The renderer's thread-prose-size defaults to prose-size minus one.
        let default_prose = f32::from(crate::settings::DEFAULT_TEXT_SIZE - 1);
        let prose = get("thread-prose-size")
            .or_else(|| get("prose-size").map(|v| v - 1.))
            .map(|v| (v + base_prose - default_prose).clamp(10.0, 24.0))
            .unwrap_or(base_prose);
        (ui, prose)
    }

    pub(in crate::settings) fn theme_code_size(&self, base: f32) -> f32 {
        let dark = self.last_theme_dark.unwrap_or(false);
        let values = &self.appearance.themes.active.variant(dark).values;
        let get = |key: &str| {
            values
                .get(key)
                .copied()
                .filter(|px| (10.0..=20.0).contains(px))
        };
        get("code-size")
            .or_else(|| get("text-code").map(|v| v + base - 12.))
            .unwrap_or(base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sizes_are_scoped_to_the_selected_variant_and_clear_with_the_package() {
        let mut settings = Settings::default();
        let light = &mut settings.appearance.themes.active.manifest.light;
        light.values.insert("ui-size".into(), 15.);
        light.values.insert("prose-size".into(), 18.);
        light.values.insert("text-code".into(), 15.);
        assert_eq!(settings.theme_text_sizes(false, 13., 14.), (15., 17.));
        assert_eq!(settings.theme_text_sizes(false, 15., 16.), (17., 19.));
        assert_eq!(settings.theme_text_sizes(true, 13., 13.), (13., 13.));
        assert_eq!(settings.theme_text_sizes(true, 15., 13.), (15., 13.));
        assert_eq!(settings.theme_code_size(11.), 14.);
        settings
            .appearance
            .themes
            .active
            .manifest
            .light
            .values
            .insert("code-size".into(), 16.);
        assert_eq!(settings.theme_code_size(11.), 16.);
        settings.appearance.themes.active = Package::default();
        assert_eq!(settings.theme_text_sizes(false, 13., 13.), (13., 13.));
        assert_eq!(settings.theme_text_sizes(false, 15., 16.), (15., 16.));
        assert_eq!(settings.theme_code_size(11.), 11.);
    }
}
