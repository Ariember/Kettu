//! Save-as and explicit Marketplace publishing. The server builds a package
//! snapshot, the desktop writes it to a native picker destination, and a
//! separate review is mandatory before the host is asked to publish.
mod form;
mod save;
mod view;
use super::*;
use form::{Editor, Review};
use gpui::{FocusHandle, KeyDownEvent, PathPromptOptions, ScrollHandle};
use save::{Bundle, Format, Transfer};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Op {
    Prepare,
    Page,
    Review,
    Publish,
    Release,
}

pub(super) struct Dialog {
    key: Arc<()>,
    id: String,
    name: String,
    previous: Option<FocusHandle>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    editor: Option<Editor>,
    ticket: Option<String>,
    local_busy: bool,
    transfer: Option<Transfer>,
    saved: Option<Saved>,
    review: Option<Review>,
    published: Option<Published>,
    error: Option<String>,
}

struct Saved {
    info: Bundle,
    path: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Published {
    id: String,
    name: String,
    version: String,
    held: bool,
}

impl Dialog {
    #[cfg(feature = "visual-tests")]
    pub(super) fn selected_zip(&self) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|editor| editor.format == Format::Zip)
    }

    #[cfg(feature = "visual-tests")]
    pub(super) fn contains_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    fn composing(&self, cx: &gpui::App) -> bool {
        self.review.as_ref().is_some_and(|r| r.editing(cx))
            || self.editor.as_ref().is_some_and(|e| e.editing(cx))
    }

    fn focus(&self, window: &mut Window, cx: &mut Context<Workbench>) {
        if let Some(field) = self
            .review
            .as_ref()
            .and_then(|review| review.handle.as_ref().or(review.notes.as_ref()))
        {
            field.focus(window, cx)
        } else if self.review.is_none()
            && self.saved.is_none()
            && let Some(editor) = &self.editor
        {
            editor.name.focus(window, cx)
        } else {
            self.focus.focus(window, cx)
        }
    }
}

impl Workbench {
    pub(super) fn open_theme_package(
        &mut self,
        id: &str,
        publish: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(feature = "visual-tests")]
        let preview = !publish && self.show_fixture_themes();
        #[cfg(not(feature = "visual-tests"))]
        let preview = false;
        if (self.live.is_none() && !preview)
            || self.is_remote_workspace()
            || self.page != Page::Marketplace
            || self.pending_theme_css(false, cx)
        {
            return;
        }
        let state = &mut self.settings.appearance.themes;
        if state.locked() {
            return;
        }
        let Some(entry) = state
            .active
            .manifest
            .installed
            .iter()
            .find(|entry| entry.id == id)
        else {
            return;
        };
        let direct =
            publish && entry.source != "builtin" && entry.source != "plugin" && !entry.tweaked;
        let previous = window.focused(cx);
        let focus = cx.focus_handle();
        let editor = (!direct).then(|| Editor::new(self.theme, entry, window, cx));
        let dialog = Dialog {
            id: id.to_owned(),
            name: entry.name.clone(),
            key: Arc::new(()),
            previous,
            focus,
            scroll: ScrollHandle::new(),
            editor,
            ticket: None,
            local_busy: false,
            transfer: None,
            saved: None,
            review: None,
            published: None,
            error: None,
        };
        state.manager.clear_menu();
        dialog.focus(window, cx);
        state.dialog = Some(dialog);
        if direct {
            self.send_theme_action(
                json!({"action":"themePackageReview","id":id,"confirmed":true}),
                cx,
            )
        }
        cx.notify();
    }

    fn close_theme_package(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.settings.appearance.themes;
        if state.pending.is_some() || state.dialog.as_ref().is_none_or(|d| d.local_busy) {
            return;
        }
        let Some(dialog) = state.dialog.take() else {
            return;
        };
        if let Some(previous) = dialog.previous {
            previous.focus(window, cx)
        }
        if let Some(ticket) = dialog
            .ticket
            .or_else(|| dialog.review.map(|review| review.proposal.token))
        {
            self.send_theme_action(
                json!({"action":"themePackageRelease","id":dialog.id,"ticket":ticket}),
                cx,
            )
        }
        cx.notify();
    }

    /// Prevent application-level shortcuts from editing the workspace while
    /// the dialog owns focus. GPUI still handles text editing and IME input.
    pub(crate) fn theme_package_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.overlay.is_some() || self.page != Page::Marketplace {
            return false;
        }
        let state = &mut self.settings.appearance.themes;
        let Some(dialog) = state.dialog.as_ref() else {
            if event.keystroke.key == "escape" && state.manager.dismiss_menu() {
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
                return true;
            }
            return false;
        };
        if dialog.composing(cx) {
            return true;
        }
        let key = &event.keystroke;
        match key.key.as_str() {
            "escape" => self.close_theme_package(window, cx),
            "tab" => {
                if key.modifiers.shift {
                    window.focus_prev(cx)
                } else {
                    window.focus_next(cx)
                }
                if !dialog.focus.contains_focused(window, cx) {
                    dialog.focus(window, cx);
                }
            }
            _ => return true,
        }
        window.prevent_default();
        cx.stop_propagation();
        true
    }

    fn submit_theme_package(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || self.is_remote_workspace() {
            return;
        }
        let state = &mut self.settings.appearance.themes;
        if state.pending.is_some() {
            return;
        }
        let Some(dialog) = state.dialog.as_mut() else {
            return;
        };
        if dialog.local_busy || dialog.published.is_some() {
            return;
        }
        let request = if let Some(review) = &dialog.review {
            review.publish(&dialog.id, cx)
        } else if dialog.saved.is_some() {
            Some(
                json!({"action":"themePackageReview","id":dialog.id,"ticket":dialog.ticket,"confirmed":true}),
            )
        } else if let Some(editor) = &dialog.editor {
            editor.prepare(&dialog.id, cx)
        } else {
            Some(json!({"action":"themePackageReview","id":dialog.id,"confirmed":true}))
        };
        if let Some(data) = request {
            if data["action"] == "themePackagePrepare" {
                // The host discards a previous transfer before a fresh build.
                dialog.ticket = None;
            }
            dialog.error = None;
            self.send_theme_action(data, cx);
        }
    }

    pub(super) fn package_failure(&mut self, code: &str, cx: &mut Context<Self>) {
        let state = &mut self.settings.appearance.themes;
        if let Some(d) = state.dialog.as_mut() {
            d.local_busy = false;
            d.transfer = None;
            d.error = Some(view::error(self.theme, code).to_owned());
        } else {
            self.theme_notice(code, cx);
        }
        cx.notify()
    }

    pub(super) fn receive_theme_package(
        &mut self,
        op: Op,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.settings.appearance.themes;
        state.pending = None;
        state.request = RequestKind::default();
        cx.notify();
        if std::mem::take(&mut state.reload) {
            state.dialog = None;
            self.refresh_native_themes(cx);
            self.theme_notice("conflict", cx);
            return;
        }
        let mut data = match result {
            Ok(data) => data,
            Err(code) => {
                if let Some(d) = &mut state.dialog
                    && op == Op::Publish
                {
                    d.review = None
                }
                self.package_failure(&code, cx);
                return;
            }
        };
        if op == Op::Release {
            if data["released"] != true {
                self.theme_notice("request_failed", cx)
            }
            return;
        }
        let Some(dialog) = state.dialog.as_mut() else {
            return;
        };
        if let Some(code) = data["issue"].as_str() {
            if op == Op::Publish {
                dialog.review = None
            }
            self.package_failure(code, cx);
            return;
        }
        match op {
            Op::Prepare => {
                let Some(info) = dialog.editor.as_ref().and_then(|editor| {
                    Bundle::checked(data["bundle"].take(), &dialog.id, editor.format)
                        .filter(|bundle| bundle.name == editor.name.value(cx))
                }) else {
                    self.package_failure("export", cx);
                    return;
                };
                dialog.ticket = Some(info.ticket.clone());
                self.choose_package_target(info, cx);
            }
            Op::Page => {
                let Some(mut transfer) = dialog.transfer.take() else {
                    self.package_failure("export", cx);
                    return;
                };
                match transfer.append(data["page"].take()) {
                    Some(true) => self.write_theme_package(transfer, cx),
                    Some(false) => {
                        let data = transfer.action();
                        dialog.transfer = Some(transfer);
                        self.send_theme_action(data, cx);
                    }
                    None => self.package_failure("export", cx),
                }
            }
            Op::Review => {
                if let Some(review) = Review::new(data["review"].take(), self.theme, window, cx) {
                    dialog.review = Some(review);
                    dialog.scroll = ScrollHandle::new();
                    dialog.focus(window, cx);
                } else {
                    self.package_failure("market-check", cx)
                }
            }
            Op::Publish => {
                dialog.review = None;
                if let Ok(result) = serde_json::from_value::<Published>(data["published"].take()) {
                    dialog.published = Some(result);
                    dialog.focus.focus(window, cx);
                } else {
                    self.package_failure("market-publish", cx)
                }
            }
            Op::Release => unreachable!(),
        }
    }

    fn choose_package_target(&mut self, info: Bundle, cx: &mut Context<Self>) {
        let Some(home) = std::env::home_dir() else {
            self.package_failure("export", cx);
            return;
        };
        let downloads = home.join("Downloads");
        let initial = if downloads.is_dir() { downloads } else { home };
        let Some(dialog) = self.settings.appearance.themes.dialog.as_mut() else {
            return;
        };
        let key = dialog.key.clone();
        dialog.local_busy = true;
        let folder = (info.format == Format::Folder).then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: None,
            })
        });
        let zip = (info.format == Format::Zip)
            .then(|| cx.prompt_for_new_path(&initial, Some(&format!("{}.zip", info.stem()))));
        cx.spawn(async move |view, cx| {
            let selected = if let Some(folder) = folder {
                match folder.await {
                    Ok(Ok(None)) => Ok(None),
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => Ok(paths.pop()),
                    _ => Err(()),
                }
            } else if let Some(zip) = zip {
                match zip.await {
                    Ok(Ok(value)) => Ok(value),
                    _ => Err(()),
                }
            } else {
                Err(())
            };
            let _ = view.update(cx, |this, cx| {
                if this.live.is_none()
                    || this.is_remote_workspace()
                    || this.page != Page::Marketplace
                {
                    return;
                }
                let Some(dialog) = this
                    .settings
                    .appearance
                    .themes
                    .dialog
                    .as_mut()
                    .filter(|d| Arc::ptr_eq(&d.key, &key))
                else {
                    return;
                };
                dialog.local_busy = false;
                cx.notify();
                match selected {
                    Ok(None) => {}
                    Ok(Some(path)) => {
                        let transfer = Transfer::new(info, path);
                        let data = transfer.action();
                        dialog.transfer = Some(transfer);
                        this.send_theme_action(data, cx);
                    }
                    Err(()) => this.package_failure("export", cx),
                }
            });
        })
        .detach();
    }

    fn write_theme_package(&mut self, transfer: Transfer, cx: &mut Context<Self>) {
        let Some(dialog) = self.settings.appearance.themes.dialog.as_mut() else {
            return;
        };
        let key = dialog.key.clone();
        dialog.local_busy = true;
        let task = cx
            .background_executor()
            .spawn(async move { transfer.save() });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                let Some(d) = this
                    .settings
                    .appearance
                    .themes
                    .dialog
                    .as_mut()
                    .filter(|d| Arc::ptr_eq(&d.key, &key))
                else {
                    return;
                };
                d.local_busy = false;
                match result {
                    Ok((info, path)) => {
                        let message = this
                            .theme
                            .setting("marketplace:themes.tweaks.saveDialog.exportedToast")
                            .replace("{{name}}", &info.name)
                            .replace("{{count}}", &info.files.len().to_string());
                        d.saved = Some(Saved { info, path });
                        d.editor = None;
                        d.scroll = ScrollHandle::new();
                        this.notice(message, cx);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                        this.package_failure("exists", cx)
                    }
                    Err(_) => this.package_failure("export", cx),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
