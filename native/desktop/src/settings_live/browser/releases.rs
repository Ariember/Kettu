//! Offline extension updates are independent of desktop application updates.
//! A confirmation stays attached to the version the user opened.
use super::{Action, Snapshot};
use crate::{
    Workbench,
    actions::Overlay,
    settings::{
        SectionId,
        controls::{
            card, ghost_btn, group_head, primary_btn, secondary_btn, secondary_btn_small,
            segmented_small, setting_row,
        },
    },
    ui::{Theme, col, icon, row, test_target},
};
use gpui::{Context, Div, FocusHandle, FontWeight, Window, div, prelude::*, px};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Copy, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Target {
    Chrome,
    Edge,
}
impl Target {
    fn url(self) -> &'static str {
        match self {
            Self::Edge => "edge://extensions",
            Self::Chrome => "chrome://extensions",
        }
    }
}
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub(crate) enum Command {
    Check,
    Download(Target),
    Reveal,
    Dismiss,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Download {
    Idle,
    Downloading,
    Downloaded,
    Error,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Outdated {
    index: usize,
    target: Target,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Updates {
    version: Option<String>,
    published: Option<i64>,
    checking: bool,
    failed: bool,
    #[serde(default, rename = "preferencesError")]
    preferences_error: bool,
    offline: bool,
    dismissed: bool,
    notes: Vec<String>,
    outdated: Vec<Outdated>,
    download: Download,
    target: Option<Target>,
    verified: bool,
    source: Option<String>,
    hashed: Vec<Target>,
}

impl Updates {
    pub(super) fn valid(&self, count: usize) -> bool {
        let valid_version = self.version.as_ref().is_some_and(|v| {
            v.len() < 48
                && v.split('.').count() == 3
                && v.split('.')
                    .all(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
        });
        (self.version.is_none() || valid_version)
            && (self.outdated.is_empty() || self.offline && valid_version)
            && self.outdated.iter().all(|p| p.index < count)
            && self.notes.len() <= 8
            && self
                .notes
                .iter()
                .all(|n| n.chars().count() <= 500 && !n.contains('\0'))
            && (self.download == Download::Idle || self.target.is_some() && valid_version)
            && self
                .source
                .as_deref()
                .is_none_or(|s| matches!(s, "mirror" | "github"))
            && (!self.verified || self.download == Download::Downloaded)
    }
    pub(crate) fn current(&self) -> Option<&str> {
        (self.offline && self.outdated.is_empty() && !self.failed)
            .then_some(self.version.as_deref())?
    }
    pub(crate) fn offer(&self) -> Option<&str> {
        self.outdated.first()?;
        self.version.as_deref()
    }

    pub(crate) fn target_for(&self, index: usize) -> Option<Target> {
        self.outdated
            .iter()
            .find(|p| p.index == index)
            .map(|p| p.target)
    }
    fn has(&self, target: Target) -> bool {
        self.outdated.iter().any(|i| i.target == target)
    }

    pub(super) fn request(&self, command: Command, revision: u64) -> Option<Value> {
        let name = match command {
            Command::Check if self.offline && !self.checking => "check",
            Command::Reveal if self.download == Download::Downloaded => "reveal",
            Command::Download(target)
                if self.has(target) && !self.checking && self.download != Download::Downloading =>
            {
                return Some(
                    json!({"action":"browserConnection","command":"download","revision":revision,"target":target}),
                );
            }
            Command::Dismiss if self.offer().is_some() && !self.dismissed => "dismiss",
            _ => return None,
        };
        Some(json!({"action":"browserConnection","command":name,"revision":revision}))
    }
}

pub(super) struct Dialog {
    epoch: usize,
    target: Target,
    version: String,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
}

impl Workbench {
    #[cfg(feature = "visual-tests")]
    pub(crate) fn browser_download_received(&self) -> bool {
        self.live_settings
            .browser_connection
            .snapshot
            .updates
            .as_ref()
            .is_some_and(|u| u.verified && u.download == Download::Downloaded)
    }
    pub(crate) fn check_browser_update(&mut self, cx: &mut Context<Self>) {
        self.request_browser_connection(Action::Update(Command::Check), cx);
    }
    pub(crate) fn open_browser_update(
        &mut self,
        target: Option<Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace()
            || self.overlay != Some(Overlay::Settings)
            || !matches!(
                self.settings.section,
                SectionId::Browser | SectionId::Updates
            )
        {
            return;
        }
        let state = &mut self.live_settings.browser_connection;
        let Some(updates) = state.snapshot.updates.as_ref() else {
            return;
        };
        let Some(version) = updates.offer() else {
            return;
        };
        let Some(target) = target
            .filter(|&t| updates.has(t))
            .or_else(|| updates.outdated.first().map(|i| i.target))
        else {
            return;
        };
        let previous = window.focused(cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        state.dialog = Some(Dialog {
            epoch: self.settings.scroll_epoch,
            target,
            version: version.to_owned(),
            previous,
            focus,
        });
        cx.notify()
    }
    pub(crate) fn close_browser_update(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = self.live_settings.browser_connection.dialog.take() else {
            return false;
        };
        if let Some(focus) = dialog.previous {
            focus.focus(window, cx)
        }
        cx.notify();
        true
    }
    pub(crate) fn browser_update_focus(&self) -> Option<&FocusHandle> {
        self.live_settings
            .browser_connection
            .dialog
            .as_ref()
            .filter(|_| self.overlay == Some(Overlay::Settings))
            .map(|dialog| &dialog.focus)
    }
    pub(crate) fn discard_stale_browser_update(&mut self) {
        let state = &mut self.live_settings.browser_connection;
        if state.dialog.as_ref().is_some_and(|d| {
            d.epoch != self.settings.scroll_epoch
                || self.settings.host_scope.is_some()
                || !self.settings.search_query().is_empty()
                || state
                    .snapshot
                    .updates
                    .as_ref()
                    .and_then(|u| u.version.as_deref())
                    != Some(&d.version)
        }) {
            state.dialog = None;
        }
    }
    pub(crate) fn browser_update_group(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let state = &self.live_settings.browser_connection;
        let data = &state.snapshot;
        let updates = data.updates.as_ref().filter(|u| u.offline)?;
        let title = if updates.outdated.is_empty() && updates.current().is_some() {
            t.setting("updates:browserExtension.upToDate")
        } else if updates.offer().is_some() {
            t.setting("updates:browserExtension.newVersionAvailable")
        } else {
            t.setting("updates:browserExtension.fullName")
        };
        let desc = group_description(t, data, updates);
        let mut actions = row().flex_wrap().gap(px(6.));
        if let Some(version) = updates.offer() {
            if !updates.dismissed {
                actions = actions.child(ghost_btn(
                    t,
                    "skip-browser-version",
                    t.setting("updates:browserExtension.skipVersion"),
                    cx,
                    |this, _, cx| {
                        this.request_browser_connection(Action::Update(Command::Dismiss), cx)
                    },
                ));
            }
            let label = t
                .setting("updates:browserExtension.updateToVersion")
                .replace("{{version}}", version);
            actions = actions.child(secondary_btn(
                t,
                "update-browser-extension",
                &label,
                None,
                cx,
                |this, window, cx| this.open_browser_update(None, window, cx),
            ));
        } else {
            actions = actions.child(secondary_btn(
                t,
                "open-browser-section",
                t.setting("updates:browserExtension.browserSettings"),
                None,
                cx,
                |this, _, cx| {
                    this.settings.open_section(SectionId::Browser);
                    this.flash_setting("external-connection", cx)
                },
            ));
        }
        Some(
            col()
                .child(group_head(
                    t,
                    t.setting("updates:browserExtension.groupTitle"),
                    None,
                    None,
                    None,
                ))
                .child(card(t, false).child(setting_row(
                    t,
                    "browser-extension-update",
                    self.settings.row_state(),
                    true,
                    title,
                    Some(&desc),
                    actions,
                ))),
        )
    }
}

fn group_description(t: Theme, data: &Snapshot, updates: &Updates) -> String {
    if updates.preferences_error {
        return t.tr(
            "Could not read or save extension update preferences. Check this profile and try again.",
            "无法读取或保存扩展更新偏好设置。请检查当前配置目录后重试。",
        ).to_owned();
    }
    if updates.checking {
        return t.setting("about.updates.checking").into();
    }
    if updates.failed {
        return t
            .tr(
                "Could not check for extension updates.",
                "检查扩展更新失败。",
            )
            .to_owned();
    }
    let browsers = updates
        .outdated
        .iter()
        .filter_map(|p| data.profiles.get(p.index).map(|p| p.browser.as_str()))
        .collect::<Vec<_>>();
    let template = match browsers.len() {
        0 if updates.current().is_some() => {
            return t.setting("updates:browserExtension.upToDateSub").into();
        }
        0 => {
            return t
                .setting("updates:browserExtension.upToDateUncheckedSub")
                .into();
        }
        1 => t.setting("updates:browserExtension.newVersionSub"),
        _ => t.setting("updates:browserExtension.newVersionSubMany"),
    };
    template
        .replace("{{browser}}", browsers[0])
        .replace("{{browsers}}", &browsers.join(", "))
        .replace("{{count}}", &browsers.len().to_string())
}

fn revision_summary(t: Theme, data: &Snapshot, updates: &Updates) -> Div {
    let mut list = col()
        .gap(px(8.))
        .rounded(px(10.))
        .p(px(14.))
        .bg(t.c("bg-sidebar"));
    for row in &updates.outdated {
        let profile = &data.profiles[row.index];
        list = list.child(
            crate::ui::row()
                .gap(px(8.))
                .child(icon("BrowserIcon", 18., t.c("shell-muted")))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .child(format!("{} · {}", profile.browser, profile.name)),
                )
                .child(div().text_color(t.c("shell-muted")).child(format!(
                    "v{} → v{}",
                    profile.extension,
                    updates.version.as_deref().unwrap_or_default()
                ))),
        )
    }
    list
}

fn downloaded(
    app: &Workbench,
    dialog: &Dialog,
    updates: &Updates,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = app.theme;
    let headline = if updates.verified {
        t.setting("updates:browserExtension.dialog.verifiedTitle")
    } else {
        t.setting("updates:browserExtension.dialog.downloadedTitle")
    };
    let reveal = t.setting(if cfg!(target_os = "macos") {
        "updates:browserExtension.dialog.revealMac"
    } else if cfg!(windows) {
        "updates:browserExtension.dialog.revealWin"
    } else {
        "updates:browserExtension.dialog.revealLinux"
    });
    let target = dialog.target;
    let copied = app.live_settings.browser_connection.copied;
    col()
        .gap(px(14.))
        .child(
            row()
                .flex_wrap()
                .gap(px(8.))
                .rounded(px(10.))
                .bg(t.c("success-tint"))
                .p(px(12.))
                .child(icon("CheckmarkCircle02Icon", 18., t.c("success")))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_color(t.c("success"))
                        .child(headline),
                )
                .child(secondary_btn(
                    t,
                    "browser-reveal",
                    reveal,
                    None,
                    cx,
                    |this, _, cx| {
                        this.request_browser_connection(Action::Update(Command::Reveal), cx)
                    },
                )),
        )
        .children(
            [
                (
                    "updates:browserExtension.dialog.step1Title",
                    "updates:browserExtension.dialog.step1Body",
                ),
                (
                    "updates:browserExtension.dialog.step2Title",
                    "updates:browserExtension.dialog.step2Body",
                ),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (head, desc))| {
                col()
                    .gap(px(3.))
                    .child(div().font_weight(FontWeight::MEDIUM).child(format!(
                        "{}. {}",
                        i + 1,
                        t.setting(head)
                    )))
                    .child(div().text_color(t.c("shell-muted")).child(t.setting(desc)))
            }),
        )
        .child(
            row()
                .gap(px(8.))
                .rounded(px(8.))
                .px(px(10.))
                .py(px(6.))
                .bg(t.c("bg-sidebar"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family("JetBrains Mono")
                        .truncate()
                        .child(target.url()),
                )
                .child(secondary_btn_small(
                    t,
                    "copy-manage-url",
                    if copied {
                        t.setting("updates:browserExtension.dialog.copied")
                    } else {
                        t.setting("updates:browserExtension.dialog.copyUrl")
                    },
                    Some(if copied { "Tick02Icon" } else { "Copy01Icon" }),
                    cx,
                    move |this, _, cx| this.copy_browser_url(target.url(), cx),
                )),
        )
}

fn review(app: &Workbench, dialog: &Dialog, updates: &Updates, cx: &mut Context<Workbench>) -> Div {
    let t = app.theme;
    let mut body = col().gap(px(10.)).child(
        div()
            .font_weight(FontWeight::SEMIBOLD)
            .child(t.setting("updates:browserExtension.dialog.notesHeading")),
    );
    if let Some(date) = updates
        .published
        .and_then(|ms| time::OffsetDateTime::from_unix_timestamp(ms / 1000).ok())
    {
        body = body.child(
            div().text_color(t.c("shell-muted")).child(
                t.setting("updates:browserExtension.dialog.publishedOn")
                    .replace("{{date}}", &date.date().to_string()),
            ),
        );
    }
    if updates.notes.is_empty() {
        body = body.child(
            div()
                .text_color(t.c("shell-muted"))
                .child(t.setting("updates:browserExtension.dialog.emptyNotes")),
        )
    }
    body = body.children(updates.notes.iter().map(|note| {
        row()
            .items_start()
            .gap(px(8.))
            .child("•")
            .child(div().min_w_0().flex_1().child(note.clone()))
    }));
    if updates.has(Target::Chrome) && updates.has(Target::Edge) {
        body = body.child(
            row()
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .child(t.setting("updates:browserExtension.dialog.targetLabel"))
                .child(segmented_small(
                    t,
                    "browser-update-target",
                    dialog.target,
                    &[
                        (
                            Target::Chrome,
                            t.setting("updates:browserExtension.dialog.targetChrome"),
                        ),
                        (
                            Target::Edge,
                            t.setting("updates:browserExtension.dialog.targetEdge"),
                        ),
                    ],
                    cx,
                    |this, target, _, cx| {
                        let state = &mut this.live_settings.browser_connection;
                        if state.pending().is_none()
                            && let Some(d) = state.dialog.as_mut()
                        {
                            d.target = target;
                            cx.notify()
                        }
                    },
                )),
        );
    }
    if updates.download == Download::Error && updates.target == Some(dialog.target) {
        body = body.child(
            div()
                .rounded(px(9.))
                .p(px(12.))
                .text_color(t.c("settings-warn-ink"))
                .bg(t.c("settings-warn-bg"))
                .child(t.setting("updates:browserExtension.dialog.downloadFailedTitle")),
        );
    }
    let source = if !updates.hashed.contains(&dialog.target) {
        "updates:browserExtension.dialog.sourceMetaNoHash"
    } else if app.settings.use_kettu_cloud
        && app.settings.release.source == crate::settings::update_preferences::Source::Auto
    {
        "updates:browserExtension.dialog.sourceMetaMirror"
    } else {
        "updates:browserExtension.dialog.sourceMetaGithub"
    };
    body.child(
        div()
            .text_size(px(t.ui - 1.))
            .text_color(t.c("shell-muted"))
            .child(t.setting(source)),
    )
}

impl Workbench {
    pub(crate) fn browser_update_dialog(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let state = &self.live_settings.browser_connection;
        let dialog = state.dialog.as_ref()?;
        let data = &state.snapshot;
        let updates = data.updates.as_ref()?;
        let target = dialog.target;
        let completed = updates.current().is_some();
        let saved = updates.download == Download::Downloaded && updates.target == Some(target);
        let busy = state.pending().is_some()
            || updates.checking
            || updates.download == Download::Downloading;
        let title = if completed {
            t.setting("updates:browserExtension.dialog.completedTitle")
        } else {
            t.setting("updates:browserExtension.dialog.title")
        };
        let close = t.setting("updates:close");
        let head = row()
            .gap(px(10.))
            .px(px(24.))
            .pt(px(22.))
            .pb(px(10.))
            .child(icon("PuzzleIcon", 24., t.c("control-on")))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_size(px(19.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                ghost_btn(t, "browser-update-close", "", cx, |this, window, cx| {
                    this.close_browser_update(window, cx);
                })
                .aria_label(close)
                .size(px(28.))
                .px_0()
                .justify_center()
                .child(icon("Cancel01Icon", 16., t.c("shell-muted"))),
            );
        let mut main = col()
            .id("browser-update-body")
            .min_h_0()
            .overflow_y_scroll()
            .gap(px(14.))
            .px(px(24.))
            .py(px(12.))
            .text_size(px(t.ui))
            .line_height(px(20.));
        if completed {
            main = main
                .child(
                    div()
                        .text_color(t.c("success"))
                        .font_weight(FontWeight::MEDIUM)
                        .child(
                            t.setting("updates:browserExtension.dialog.completedHeadline")
                                .replace("{{version}}", &dialog.version),
                        ),
                )
                .child(div().child(t.setting("updates:browserExtension.dialog.completedBody")));
        } else {
            if !updates.outdated.is_empty() {
                main = main.child(revision_summary(t, data, updates))
            }
            main = if saved {
                main.child(downloaded(self, dialog, updates, cx))
            } else {
                main.child(review(self, dialog, updates, cx))
            };
        }
        if state.failed {
            main = main.child(
                row()
                    .gap(px(8.))
                    .justify_between()
                    .child(t.tr("Could not complete this action.", "操作未完成。"))
                    .child(secondary_btn(
                        t,
                        "browser-release-retry",
                        t.setting("browser.engine.recheck"),
                        None,
                        cx,
                        |this, _, cx| this.request_browser_connection(Action::Status, cx),
                    )),
            );
        }
        let mut actions = row()
            .gap(px(8.))
            .flex_wrap()
            .justify_end()
            .child(secondary_btn(
                t,
                "browser-update-later",
                if completed {
                    t.setting("updates:browserExtension.dialog.done")
                } else {
                    t.setting("updates:browserExtension.dialog.later")
                },
                None,
                cx,
                |this, window, cx| {
                    this.close_browser_update(window, cx);
                },
            ));
        if !completed && !saved && updates.has(target) {
            let label = if busy {
                t.setting("updates:browserExtension.dialog.downloading")
            } else if updates.download == Download::Error {
                t.setting("updates:browserExtension.dialog.retry")
            } else {
                t.setting("updates:browserExtension.dialog.downloadPackage")
            };
            let disabled = busy || state.failed;
            actions = actions.child(
                test_target(div(), "browser-download-release").child(
                    primary_btn(
                        t,
                        "browser-update-download",
                        label,
                        None,
                        cx,
                        move |this, window, cx| {
                            if !disabled {
                                // The download button is removed when the receipt arrives.
                                // Keep the keyboard on the dialog across that transition.
                                if let Some(scope) = this.browser_update_focus() {
                                    scope.focus(window, cx);
                                }
                                this.request_browser_connection(
                                    Action::Update(Command::Download(target)),
                                    cx,
                                )
                            }
                        },
                    )
                    .when(disabled, |el| el.opacity(0.55).cursor_default()),
                ),
            )
        }
        let mut footer = row()
            .flex_wrap()
            .gap(px(8.))
            .justify_between()
            .px(px(18.))
            .py(px(16.));
        if completed {
            footer = footer.justify_end()
        } else if saved {
            footer = footer.child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(
                        t.setting("updates:browserExtension.dialog.waitingReconnect")
                            .replace("{{version}}", &dialog.version),
                    ),
            )
        } else {
            footer = footer.child(ghost_btn(
                t,
                "browser-release-link",
                t.setting("updates:browserExtension.dialog.githubRelease"),
                cx,
                |this, _, cx| {
                    if let Some(d) = &this.live_settings.browser_connection.dialog {
                        let url = format!(
                            "https://github.com/KettuAI/browser-extension/releases/tag/v{}",
                            d.version
                        );
                        #[cfg(feature = "visual-tests")]
                        if let Some(urls) = &mut this.links.intercepted {
                            urls.push(url);
                            return;
                        }
                        cx.open_url(&url)
                    }
                },
            ));
        }
        let panel = col()
            .id("browser-extension-dialog")
            .track_focus(&dialog.focus)
            .role(gpui::Role::Dialog)
            .aria_label(title)
            .w(px((width - 32.).clamp(0., 560.)))
            .max_h(px((height - 32.).clamp(0., 690.)))
            .rounded(px(16.))
            .overflow_hidden()
            .bg(t.c("popover"))
            .text_color(t.c("shell-ink"))
            .shadow(crate::ui::dialog_shadow(t))
            .child(head)
            .child(main)
            .child(footer.child(actions));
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
                        .id("browser-update-scrim")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_any_mouse_down(|_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation()
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_browser_update(window, cx);
                            cx.stop_propagation()
                        })),
                )
                .child(panel.occlude()),
        )
    }
}
