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
use gpui::{Context, Div, FocusHandle, FontWeight, Stateful, Window, div, img, prelude::*, px};
use serde::Deserialize;
use serde_json::{Value, json};

const VERSION: &str = env!("KETTU_APP_VERSION");
const REPO: &str = "https://github.com/Ariember/Kettu";

#[derive(Clone, Deserialize)]
struct Highlight {
    title: Option<String>,
    line: Option<String>,
}
#[derive(Clone, Deserialize)]
struct Change {
    category: String,
    area: Option<String>,
    lead: Option<String>,
    body: String,
    prs: Vec<u32>,
}
#[derive(Clone, Deserialize)]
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RangePayload {
    version: String,
    #[serde(default)]
    from_version: Option<String>,
    #[serde(default)]
    to_version: Option<String>,
    #[serde(default)]
    development: bool,
    #[serde(default)]
    partial: bool,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    stale: bool,
    releases: Vec<Notes>,
}

struct LoadedNotes {
    from_version: Option<String>,
    to_version: String,
    development: bool,
    partial: bool,
    truncated: bool,
    stale: bool,
    releases: Vec<Notes>,
}

fn valid_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && !value.contains("..")
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'+'))
}

fn valid_notes_entry(notes: &Notes) -> bool {
    valid_version(&notes.version)
        && notes.items.len() <= 4096
        && notes.lines.len() <= 8192
        && notes.items.iter().all(|item| {
            matches!(item.category.as_str(), "added" | "improved" | "fixed")
                && !item.prs.contains(&0)
        })
}

fn parse(result: &Result<Value, String>, expected_to: &str) -> Option<LoadedNotes> {
    let raw = result.as_ref().ok()?;
    let expected = expected_to.trim_start_matches(['v', 'V']);
    if !valid_version(expected) {
        return None;
    }
    if raw.get("releases").is_some() {
        let range: RangePayload = serde_json::from_value(raw.clone()).ok()?;
        let to_version = range.to_version.unwrap_or_else(|| range.version.clone());
        let valid_from = range.from_version.as_deref().is_none_or(valid_version);
        if to_version != expected
            || !valid_from
            || range.development != (expected == "0.0.0")
            || range.releases.len() > 50
            || !range.releases.iter().all(valid_notes_entry)
        {
            return None;
        }
        return Some(LoadedNotes {
            from_version: range.from_version,
            to_version,
            development: range.development,
            partial: range.partial,
            truncated: range.truncated,
            stale: range.stale || range.releases.iter().any(|r| r.stale),
            releases: range.releases,
        });
    }
    let notes: Notes = serde_json::from_value(raw.clone()).ok()?;
    (notes.version == expected
        && notes.development == (expected == "0.0.0")
        && valid_notes_entry(&notes))
    .then(|| LoadedNotes {
        from_version: None,
        to_version: notes.version.clone(),
        development: notes.development,
        partial: false,
        truncated: false,
        stale: notes.stale,
        releases: vec![notes],
    })
}

pub(super) struct Dialog {
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    epoch: usize,
    token: Option<u32>,
    from_version: Option<String>,
    to_version: String,
    /// `None` renders all releases continuously; `Some(i)` selects `releases[i]`.
    selected: Option<usize>,
    loaded: Option<LoadedNotes>,
}

fn release_link(version: &str) -> String {
    let version = version.trim_start_matches(['v', 'V']);
    if version == "0.0.0" || !valid_version(version) {
        return format!("{REPO}/releases");
    }
    format!("{REPO}/releases/tag/v{version}")
}

fn compare_link(from_version: &str, to_version: &str) -> String {
    let from = from_version.trim_start_matches(['v', 'V']);
    let to = to_version.trim_start_matches(['v', 'V']);
    if from == "0.0.0" || to == "0.0.0" || !valid_version(from) || !valid_version(to) {
        return format!("{REPO}/releases");
    }
    format!("{REPO}/compare/v{from}...v{to}")
}

impl Workbench {
    fn open_release_link(&mut self, pr: Option<u32>, cx: &mut Context<Self>) {
        if !self.installed_notes_open() {
            return;
        }
        let target = match pr {
            Some(id) if id > 0 => format!("{REPO}/issues/{id}"),
            Some(_) => return,
            None => {
                let active_version = self
                    .live_settings
                    .system
                    .notes
                    .as_ref()
                    .map(|dialog| {
                        dialog
                            .loaded
                            .as_ref()
                            .and_then(|loaded| {
                                dialog
                                    .selected
                                    .and_then(|idx| loaded.releases.get(idx))
                                    .or_else(|| loaded.releases.first())
                            })
                            .map_or(dialog.to_version.as_str(), |n| n.version.as_str())
                    })
                    .unwrap_or(VERSION);
                release_link(active_version)
            }
        };
        #[cfg(feature = "visual-tests")]
        if let Some(intercepted) = &mut self.links.intercepted {
            intercepted.push(target);
            return;
        }
        cx.open_url(&target);
    }

    fn open_release_compare_link(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.live_settings.system.notes.as_ref() else {
            return;
        };
        let from = dialog
            .loaded
            .as_ref()
            .and_then(|l| l.from_version.as_deref())
            .or(dialog.from_version.as_deref());
        let to = dialog
            .loaded
            .as_ref()
            .map_or(dialog.to_version.as_str(), |l| l.to_version.as_str());
        let Some(from) = from else {
            return;
        };
        let target = compare_link(from, to);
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
        let installed = VERSION.trim_start_matches(['v', 'V']).to_owned();
        let updated_from = if installed != "0.0.0" {
            self.live_settings
                .system
                .desktop_update
                .snapshot
                .as_ref()
                .and_then(|s| s.updated_from.clone())
        } else {
            None
        };
        self.open_release_notes_range(updated_from, installed, window, cx);
    }

    pub(crate) fn open_release_notes_range(
        &mut self,
        from_version: Option<String>,
        to_version: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_show_notes() || self.live_settings.system.notes.is_some() {
            return;
        }
        let clean_to = to_version.trim_start_matches(['v', 'V']).to_owned();
        if !valid_version(&clean_to) {
            return;
        }
        let clean_from = from_version
            .map(|v| v.trim_start_matches(['v', 'V']).to_owned())
            .filter(|v| valid_version(v) && v != &clean_to);
        let previous = window.focused(cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.live_settings.system.notes = Some(Dialog {
            focus,
            previous,
            epoch: self.settings.scroll_epoch,
            token: None,
            from_version: clean_from,
            to_version: clean_to,
            selected: Some(0),
            loaded: None,
        });
        self.get_notes(false, cx);
    }

    fn get_notes(&mut self, refresh: bool, cx: &mut Context<Self>) {
        if !self.can_show_notes() {
            return;
        }
        let Some((from_version, to_version)) = self
            .live_settings
            .system
            .notes
            .as_ref()
            .filter(|d| d.token.is_none())
            .map(|d| (d.from_version.clone(), d.to_version.clone()))
        else {
            return;
        };
        let installed = VERSION.trim_start_matches(['v', 'V']);
        let payload = if from_version.is_none() && to_version == installed {
            json!({"action":"releaseNotes","refresh":refresh})
        } else {
            let mut obj = json!({
                "action": "releaseNotes",
                "refresh": refresh,
                "range": true,
                "toVersion": to_version,
            });
            if let Some(from) = from_version {
                obj["fromVersion"] = json!(from);
            }
            obj
        };
        let token = self.send_service("settings", self.active, payload, cx);
        if let Some(dialog) = &mut self.live_settings.system.notes {
            dialog.token = token;
            dialog.loaded = None;
            dialog.selected = Some(0);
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
        dialog.loaded = parse(result, &dialog.to_version);
        dialog.selected = Some(0);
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
            .and_then(|dialog| dialog.loaded.as_ref())
            .is_some_and(|loaded| loaded.releases.iter().any(|notes| !notes.items.is_empty()))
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
        let active_release = dialog.loaded.as_ref().and_then(|loaded| {
            dialog
                .selected
                .and_then(|idx| loaded.releases.get(idx))
                .or_else(|| loaded.releases.first())
        });
        let display_version = active_release
            .map(|r| r.version.as_str())
            .unwrap_or(dialog.to_version.as_str());
        let from_version = dialog
            .loaded
            .as_ref()
            .and_then(|l| l.from_version.as_deref())
            .or(dialog.from_version.as_deref());
        let release_count = dialog.loaded.as_ref().map_or(0, |l| l.releases.len());
        let title = if dialog.selected.is_none() && release_count > 1 {
            if t.zh {
                format!("跨版本更新说明 · 共 {release_count} 个版本")
            } else {
                format!("Release notes · {release_count} releases")
            }
        } else {
            t.setting("updates:releaseNotes.title")
                .replace("{{version}}", display_version)
        };
        let eyebrow = if let Some(from) = from_version
            && release_count > 1
        {
            let base = if t.zh {
                format!(
                    "v{from} → v{} · 共 {release_count} 个版本",
                    dialog.to_version
                )
            } else {
                format!(
                    "v{from} → v{} · {release_count} releases",
                    dialog.to_version
                )
            };
            match active_release.and_then(|n| n.date.as_deref()) {
                Some(date) if dialog.selected.is_some() => format!("{base} · {date}"),
                _ => base,
            }
        } else {
            active_release.and_then(|n| n.date.as_deref()).map_or_else(
                || t.setting("updates:releaseNotes.eyebrow.about").to_owned(),
                |date| {
                    t.setting("updates:releaseNotes.eyebrow.aboutDated")
                        .replace("{{date}}", date)
                },
            )
        };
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

        let version_tabs = dialog
            .loaded
            .as_ref()
            .filter(|loaded| loaded.releases.len() > 1)
            .map(|loaded| {
                let mut tabs = row()
                    .flex_none()
                    .flex_wrap()
                    .gap(px(6.))
                    .px(px(28.))
                    .pb(px(8.))
                    .border_b(px(0.5))
                    .border_color(t.c("border-subtle"));
                let all_active = dialog.selected.is_none();
                let all_label = if t.zh {
                    format!("全部 ({})", loaded.releases.len())
                } else {
                    format!("All ({})", loaded.releases.len())
                };
                tabs = tabs.child(version_tab_btn(
                    t,
                    "release-notes-tab-all",
                    &all_label,
                    all_active,
                    cx,
                    |this, _, cx| {
                        if let Some(d) = &mut this.live_settings.system.notes {
                            d.selected = None;
                            cx.notify();
                        }
                    },
                ));
                for (index, release) in loaded.releases.iter().enumerate() {
                    let selected = dialog.selected == Some(index);
                    let label = format!("v{}", release.version);
                    tabs = tabs.child(version_tab_btn(
                        t,
                        gpui::SharedString::from(format!("release-notes-tab-{index}")),
                        &label,
                        selected,
                        cx,
                        move |this, _, cx| {
                            if let Some(d) = &mut this.live_settings.system.notes {
                                d.selected = Some(index);
                                cx.notify();
                            }
                        },
                    ));
                }
                tabs
            });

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
                        .replace("{{version}}", &dialog.to_version),
                ),
            );
        } else if let Some(loaded) = &dialog.loaded {
            if loaded.stale || loaded.partial || loaded.truncated {
                let warn_msg = if loaded.partial {
                    t.tr(
                        "Some intermediate releases could not be fetched; showing available cached notes.",
                        "部分中间版本的更新说明暂未拉取成功，当前显示已获取与缓存的说明。",
                    )
                } else if loaded.truncated {
                    t.tr(
                        "Showing the most recent releases in this range. Open GitHub for the full comparison.",
                        "当前展示该区间内最新的部分版本，完整变更请前往 GitHub 查看。",
                    )
                } else {
                    t.tr(
                        "Showing saved notes. The latest check failed.",
                        "检查失败，当前显示缓存的说明。",
                    )
                };
                main = main.child(
                    row()
                        .gap(px(8.))
                        .flex_wrap()
                        .justify_between()
                        .text_color(t.c("settings-warn-ink"))
                        .child(warn_msg)
                        .child(retry(t, cx)),
                );
            }
            if loaded.development || loaded.releases.is_empty() {
                main = main.child(
                    div().text_color(t.c("shell-muted")).child(
                        t.setting("updates:releaseNotes.empty")
                            .replace("{{version}}", &loaded.to_version),
                    ),
                );
            } else if let Some(index) = dialog.selected {
                if let Some(notes) = loaded.releases.get(index) {
                    main = main.child(content(t, notes, index, cx));
                }
            } else {
                for (index, notes) in loaded.releases.iter().enumerate() {
                    let heading = match notes.date.as_deref() {
                        Some(date) => format!("v{} · {date}", notes.version),
                        None => format!("v{}", notes.version),
                    };
                    let mut block = col().gap(px(10.)).flex_none();
                    if index > 0 {
                        block = block
                            .pt(px(14.))
                            .border_t(px(0.5))
                            .border_color(t.c("border-subtle"));
                    }
                    block = block
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-ink"))
                                .child(heading),
                        )
                        .child(content(t, notes, index, cx));
                    main = main.child(block);
                }
            }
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
                                    .replace("{{version}}", &dialog.to_version),
                            ),
                    )
                    .child(t.tr(
                        "GitHub couldn’t be reached. This does not affect the installed version.",
                        "暂时无法从 GitHub 获取更新说明，不影响已安装版本的使用。",
                    ))
                    .child(row().child(retry(t, cx))),
            );
        }
        let mut left_links = row().gap(px(8.)).flex_wrap().child(
            ghost_btn(
                t,
                "release-notes-github",
                t.setting("updates:releaseNotes.fullNotesOnGitHub"),
                cx,
                |this, _, cx| this.open_release_link(None, cx),
            )
            .child(icon("ArrowUpRight01Icon", 13., t.c("shell-muted"))),
        );
        if from_version.is_some() {
            left_links = left_links.child(
                ghost_btn(
                    t,
                    "release-notes-compare",
                    t.tr("Compare on GitHub", "在 GitHub 对比变更"),
                    cx,
                    |this, _, cx| this.open_release_compare_link(cx),
                )
                .child(icon("ArrowUpRight01Icon", 13., t.c("shell-muted"))),
            );
        }
        let footer = row()
            .flex_none()
            .flex_wrap()
            .justify_between()
            .gap(px(8.))
            .px(px(20.))
            .py(px(16.))
            .child(left_links)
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
            .children(version_tabs)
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

fn version_tab_btn(
    t: Theme,
    id: impl Into<gpui::ElementId>,
    label: &str,
    active: bool,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .cursor_pointer()
        .px(px(10.))
        .py(px(4.))
        .rounded(px(999.))
        .text_size(px(t.ui - 1.5))
        .font_weight(if active {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .bg(if active {
            t.c("shell-accent-soft")
        } else {
            t.c("bg-subtle")
        })
        .text_color(if active {
            t.c("control-on")
        } else {
            t.c("shell-muted")
        })
        .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("shell-ink")))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(gpui::SharedString::from(label.to_owned()))
}

fn content(t: Theme, notes: &Notes, release_idx: usize, cx: &mut Context<Workbench>) -> Div {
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
                        gpui::SharedString::from(format!(
                            "release-pr-{release_idx}-{index}-{order}"
                        )),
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
        assert!(parse(&Ok(data.clone()), version).is_some());
        data["version"] = json!("different");
        assert!(parse(&Ok(data), version).is_none());
    }

    #[test]
    fn parses_cross_version_release_range_and_sanitizes_compare_links() {
        let range = json!({
            "action": "releaseNotes",
            "version": "0.1.3",
            "fromVersion": "0.1.0",
            "toVersion": "0.1.3",
            "partial": false,
            "truncated": false,
            "stale": false,
            "releases": [
                {
                    "version": "0.1.3",
                    "date": "2026-04-03",
                    "stale": false,
                    "items": [{"category": "added", "area": "Updates", "lead": "Skip", "body": "Skip support", "prs": [103]}],
                    "lines": []
                },
                {
                    "version": "0.1.2",
                    "date": "2026-04-02",
                    "stale": false,
                    "items": [{"category": "fixed", "area": "Updates", "lead": null, "body": "Idle restart", "prs": [102]}],
                    "lines": []
                }
            ]
        });
        let loaded = parse(&Ok(range.clone()), "0.1.3").expect("valid range");
        assert_eq!(loaded.from_version.as_deref(), Some("0.1.0"));
        assert_eq!(loaded.to_version, "0.1.3");
        assert_eq!(loaded.releases.len(), 2);
        assert_eq!(loaded.releases[0].version, "0.1.3");
        assert_eq!(loaded.releases[1].version, "0.1.2");

        // Mismatched target version or invalid fromVersion must be rejected.
        assert!(parse(&Ok(range.clone()), "0.1.4").is_none());
        let mut bad_from = range;
        bad_from["fromVersion"] = json!("../0.1.0");
        assert!(parse(&Ok(bad_from), "0.1.3").is_none());

        assert_eq!(
            compare_link("0.1.0", "0.1.3"),
            "https://github.com/Ariember/Kettu/compare/v0.1.0...v0.1.3"
        );
        assert_eq!(
            compare_link("../bad", "0.1.3"),
            "https://github.com/Ariember/Kettu/releases"
        );
    }
}
