//! In-app notes for the installed desktop. Delegates all fetching and parsing
//! to the local settings service. Only repository links can be activated here.
use crate::{
    Workbench,
    actions::Overlay,
    settings::{
        SectionId,
        controls::{ghost_btn, secondary_btn},
    },
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, FocusHandle, FontWeight, Window, div, img, prelude::*, px};
use serde::Deserialize;
use serde_json::{Value, json};

const VERSION: &str = env!("KETTU_APP_VERSION");
const REPO: &str = "https://github.com/Ariember/Kettu";

#[derive(Deserialize)]
struct Highlight {
    title: Option<String>,
    line: Option<String>,
}
#[derive(Deserialize)]
struct Change {
    category: String,
    area: Option<String>,
    lead: Option<String>,
    body: String,
    prs: Vec<u32>,
}
#[derive(Deserialize)]
struct Notes {
    version: String,
    date: Option<String>,
    highlight: Option<Highlight>,
    #[serde(default)]
    development: bool,
    #[serde(default)]
    stale: bool,
    intro: Option<String>,
    #[serde(default)]
    items: Vec<Change>,
    #[serde(default)]
    lines: Vec<String>,
}

fn parse(result: &Result<Value, String>) -> Option<Notes> {
    let notes: Notes = serde_json::from_value(result.as_ref().ok()?.clone()).ok()?;
    let version = VERSION.trim_start_matches(['v', 'V']);
    (notes.version == version
        && notes.development == (version == "0.0.0")
        && notes.items.len() <= 4096
        && notes.lines.len() <= 8192
        && notes.items.iter().all(|item| {
            matches!(item.category.as_str(), "added" | "improved" | "fixed")
                && !item.prs.contains(&0)
        }))
    .then_some(notes)
}

pub(super) struct Dialog {
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    epoch: usize,
    token: Option<u32>,
    notes: Option<Notes>,
}

fn release_link(version: &str) -> String {
    let version = version.trim_start_matches(['v', 'V']);
    if version == "0.0.0"
        || version.is_empty()
        || version.contains("..")
        || !version
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'+'))
    {
        return format!("{REPO}/releases");
    }
    format!("{REPO}/releases/tag/v{version}")
}

impl Workbench {
    fn open_release_link(&mut self, pr: Option<u32>, cx: &mut Context<Self>) {
        if !self.installed_notes_open() {
            return;
        }
        let target = match pr {
            Some(id) if id > 0 => format!("{REPO}/issues/{id}"),
            Some(_) => return,
            None => release_link(VERSION),
        };
        #[cfg(feature = "visual-tests")]
        if let Some(intercepted) = &mut self.links.intercepted {
            intercepted.push(target);
            return;
        }
        cx.open_url(&target);
    }

    fn can_show_notes(&self) -> bool {
        self.overlay == Some(Overlay::Settings)
            && self.live.is_some()
            && self.settings.host_scope.is_none()
            && !self.is_remote_workspace()
            && matches!(self.settings.section, SectionId::Updates | SectionId::About)
            && self.settings.search_query().is_empty()
    }

    pub(crate) fn open_installed_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_show_notes() || self.live_settings.system.notes.is_some() {
            return;
        }
        let previous = window.focused(cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.live_settings.system.notes = Some(Dialog {
            focus,
            previous,
            epoch: self.settings.scroll_epoch,
            token: None,
            notes: None,
        });
        self.get_notes(false, cx);
    }

    fn get_notes(&mut self, refresh: bool, cx: &mut Context<Self>) {
        if !self.can_show_notes()
            || self
                .live_settings
                .system
                .notes
                .as_ref()
                .is_none_or(|d| d.token.is_some())
        {
            return;
        }
        let token = self.send_service(
            "settings",
            self.active,
            json!({"action":"releaseNotes","refresh":refresh}),
            cx,
        );
        if let Some(dialog) = &mut self.live_settings.system.notes {
            dialog.token = token;
            dialog.notes = None;
        }
        cx.notify()
    }

    pub(super) fn receive_release_notes(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = self
            .live_settings
            .system
            .notes
            .as_mut()
            .filter(|d| d.token == Some(token))
        else {
            return false;
        };
        dialog.token = None;
        dialog.notes = parse(result);
        cx.notify();
        true
    }

    pub(crate) fn close_installed_notes(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = self.live_settings.system.notes.take() else {
            return false;
        };
        if let Some(previous) = dialog.previous {
            previous.focus(window, cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn discard_stale_notes(&mut self) {
        if self
            .live_settings
            .system
            .notes
            .as_ref()
            .is_some_and(|d| d.epoch != self.settings.scroll_epoch || !self.can_show_notes())
        {
            self.live_settings.system.notes = None;
        }
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn installed_notes_loaded(&self) -> bool {
        self.live_settings
            .system
            .notes
            .as_ref()
            .and_then(|dialog| dialog.notes.as_ref())
            .is_some_and(|notes| !notes.items.is_empty())
    }

    pub(crate) fn installed_notes_open(&self) -> bool {
        self.live_settings.system.notes.is_some() && self.overlay == Some(Overlay::Settings)
    }

    pub(crate) fn cycle_installed_notes(
        &self,
        backward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = &self.live_settings.system.notes else {
            return false;
        };
        if backward {
            window.focus_prev(cx)
        } else {
            window.focus_next(cx)
        }
        if !dialog.focus.contains_focused(window, cx) {
            dialog.focus.focus(window, cx);
            window.focus_next(cx);
        }
        true
    }

    pub(crate) fn installed_notes_dialog(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let dialog = self.live_settings.system.notes.as_ref()?;
        let t = self.theme;
        let version = VERSION.trim_start_matches(['v', 'V']);
        let title = t
            .setting("updates:releaseNotes.title")
            .replace("{{version}}", version);
        let eyebrow = dialog
            .notes
            .as_ref()
            .and_then(|n| n.date.as_deref())
            .map_or_else(
                || t.setting("updates:releaseNotes.eyebrow.about").to_owned(),
                |date| {
                    t.setting("updates:releaseNotes.eyebrow.aboutDated")
                        .replace("{{date}}", date)
                },
            );
        let close = t.setting("updates:close");
        let header = row()
            .flex_none()
            .gap(px(14.))
            .pt(px(24.))
            .pr(px(20.))
            .pb(px(12.))
            .pl(px(28.))
            .child(
                img(self.settings.app_icon_style.image())
                    .size(px(40.))
                    .flex_none(),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(t.c("shell-muted"))
                            .child(eyebrow),
                    )
                    .child(
                        div()
                            .text_size(px(20.))
                            .line_height(px(26.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title.clone()),
                    ),
            )
            .child(
                ghost_btn(t, "release-notes-close", "", cx, |this, window, cx| {
                    this.close_installed_notes(window, cx);
                })
                .aria_label(close)
                .size(px(28.))
                .px_0()
                .justify_center()
                .child(icon("Cancel01Icon", 16., t.c("shell-muted"))),
            );
        let mut main = col()
            .id("release-notes-scroll")
            .min_h_0()
            .overflow_y_scroll()
            .text_size(px(t.ui))
            .line_height(px(20.))
            .px(px(28.))
            .py(px(12.))
            .gap(px(14.));
        if dialog.token.is_some() {
            main = main.child(
                div().min_h(px(138.)).text_color(t.c("shell-muted")).child(
                    t.setting("updates:releaseNotes.loadingMeta")
                        .replace("{{version}}", version),
                ),
            );
        } else if let Some(notes) = &dialog.notes {
            if notes.stale {
                main = main.child(
                    row()
                        .gap(px(8.))
                        .flex_wrap()
                        .justify_between()
                        .text_color(t.c("settings-warn-ink"))
                        .child(t.tr(
                            "Showing saved notes. The latest check failed.",
                            "检查失败，当前显示缓存的说明。",
                        ))
                        .child(retry(t, cx)),
                );
            }
            main = main.child(content(t, notes, cx));
        } else {
            main = main.child(
                col()
                    .gap(px(8.))
                    .p(px(14.))
                    .rounded(px(10.))
                    .bg(t.c("settings-warn-bg"))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("danger"))
                            .child(
                                t.setting("updates:releaseNotes.errorLoadTitle")
                                    .replace("{{version}}", version),
                            ),
                    )
                    .child(t.tr(
                        "GitHub couldn’t be reached. This does not affect the installed version.",
                        "暂时无法从 GitHub 获取更新说明，不影响已安装版本的使用。",
                    ))
                    .child(row().child(retry(t, cx))),
            );
        }
        let footer = row()
            .flex_none()
            .flex_wrap()
            .justify_between()
            .gap(px(8.))
            .px(px(20.))
            .py(px(16.))
            .child(
                ghost_btn(
                    t,
                    "release-notes-github",
                    t.setting("updates:releaseNotes.fullNotesOnGitHub"),
                    cx,
                    |this, _, cx| this.open_release_link(None, cx),
                )
                .child(icon("ArrowUpRight01Icon", 13., t.c("shell-muted"))),
            )
            .child(secondary_btn(
                t,
                "release-notes-done",
                close,
                None,
                cx,
                |this, window, cx| {
                    this.close_installed_notes(window, cx);
                },
            ));
        let panel = col()
            .id("release-notes-dialog")
            .role(gpui::Role::Dialog)
            .aria_label(title)
            .track_focus(&dialog.focus)
            .w(px((width - 32.).clamp(0., 620.)))
            .max_h(px((height - 24.).clamp(0., 680.)))
            .overflow_hidden()
            .rounded(px(16.))
            .bg(t.c("popover"))
            .text_color(t.c("shell-ink"))
            .shadow(crate::ui::dialog_shadow(t))
            .child(header)
            .child(main)
            .child(footer);
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::black().opacity(if t.dark { 0.44 } else { 0.22 }))
                .child(
                    div()
                        .id("release-notes-scrim")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_any_mouse_down(|_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_installed_notes(window, cx);
                            cx.stop_propagation();
                        })),
                )
                .child(panel.occlude()),
        )
    }
}

fn retry(t: Theme, cx: &mut Context<Workbench>) -> gpui::Stateful<Div> {
    secondary_btn(
        t,
        "release-notes-retry",
        t.setting("updates:releaseNotes.retry"),
        None,
        cx,
        |this, window, cx| {
            if let Some(dialog) = &this.live_settings.system.notes {
                dialog.focus.focus(window, cx);
            }
            this.get_notes(true, cx);
        },
    )
}

fn content(t: Theme, notes: &Notes, cx: &mut Context<Workbench>) -> Div {
    let mut body = col().gap(px(14.)).flex_none();
    if notes.items.is_empty() && notes.lines.is_empty() && notes.highlight.is_none() {
        return body.child(
            div().text_color(t.c("shell-muted")).child(
                t.setting("updates:releaseNotes.empty")
                    .replace("{{version}}", &notes.version),
            ),
        );
    }
    if let Some(highlight) = &notes.highlight {
        body = body.child(
            col()
                .gap(px(6.))
                .p(px(16.))
                .rounded(px(12.))
                .bg(t.c("bg-hover"))
                .child(
                    div()
                        .text_color(t.c("shell-muted"))
                        .text_size(px(12.))
                        .child(t.setting("updates:releaseNotes.highlightKicker")),
                )
                .when_some(highlight.title.clone(), |el, title| {
                    el.child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.))
                            .child(title),
                    )
                })
                .children(highlight.line.clone()),
        );
    }
    body = body.children(notes.intro.clone());
    for line in &notes.lines {
        body = body.child(div().child(line.clone()));
    }
    for (category, section, color) in [
        ("added", "updates:releaseNotes.sections.added", "success"),
        ("improved", "updates:releaseNotes.sections.improved", "info"),
        (
            "fixed",
            "updates:releaseNotes.sections.fixed",
            "shell-muted",
        ),
    ] {
        let mut list = col().gap(px(8.));
        let mut any = false;
        let mut area: Option<&str> = None;
        for (index, change) in notes
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.category == category)
        {
            if !any {
                list = list.child(
                    row()
                        .gap(px(8.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(15.))
                        .child(div().size(px(7.)).rounded_full().bg(t.c(color)))
                        .child(t.setting(section)),
                );
                any = true;
            }
            if area != change.area.as_deref() {
                area = change.area.as_deref();
                if let Some(name) = area {
                    list = list.child(
                        div()
                            .mt(px(4.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(name.to_owned()),
                    );
                }
            }
            let mut line = col().flex_1().min_w_0();
            if let Some(lead) = &change.lead {
                line = line.child(div().font_weight(FontWeight::MEDIUM).child(lead.clone()));
            }
            line = line.child(
                div()
                    .text_color(t.c("shell-text"))
                    .child(change.body.clone()),
            );
            let mut links = row().gap(px(4.)).flex_wrap();
            for (order, pr) in change.prs.iter().copied().enumerate() {
                let hint = t
                    .setting("updates:releaseNotes.openPrHint")
                    .replace("{{number}}", &pr.to_string());
                links = links.child(
                    ghost_btn(
                        t,
                        gpui::SharedString::from(format!("release-pr-{index}-{order}")),
                        &format!("#{pr}"),
                        cx,
                        move |this, _, cx| this.open_release_link(Some(pr), cx),
                    )
                    .aria_label(hint),
                );
            }
            list = list.child(
                row()
                    .gap(px(8.))
                    .items_start()
                    .child(div().text_color(t.c("shell-faint")).child("•"))
                    .child(line)
                    .when(!change.prs.is_empty(), |el| el.child(links)),
            );
        }
        if any {
            body = body.child(list);
        }
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_repository_and_development_link() {
        for invalid in [
            "0.0.0",
            "../../other",
            "1.1.0?a=b",
            "http://invalid.example",
        ] {
            assert_eq!(
                release_link(invalid),
                "https://github.com/Ariember/Kettu/releases"
            );
        }
        assert_eq!(
            release_link("v1.2.0-beta.1"),
            "https://github.com/Ariember/Kettu/releases/tag/v1.2.0-beta.1"
        );
    }

    #[test]
    fn release_body_must_match_installed_version() {
        let version = VERSION.trim_start_matches(['v', 'V']);
        let mut data = json!({"version":version,"development":version=="0.0.0"});
        assert!(parse(&Ok(data.clone())).is_some());
        data["version"] = json!("different");
        assert!(parse(&Ok(data)).is_none());
    }
}
