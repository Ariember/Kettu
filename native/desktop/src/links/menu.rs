use super::{Prompt, Workbench, local};
use crate::{
    keys::matches_binding,
    ui::{MENU_PADDING, col, icon, menu_item_radius, menu_radius, row, test_target},
};
use gpui::{
    AnyElement, ClipboardItem, Context, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point,
    Role, Window, anchored, deferred, div, prelude::*, px,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileLinkAction {
    Open,
    Reveal,
    CopyPath,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    File(FileLinkAction),
    Browser,
    Session,
    Copy,
    Markdown,
}

enum Target {
    File {
        workspace: String,
        resolution: local::LinkResolution,
    },
    Web {
        url: String,
        label: String,
        prompt: Box<Prompt>,
    },
}

pub(super) struct Menu {
    session: usize,
    position: Point<Pixels>,
    target: Target,
    selected: Option<Action>,
}

impl Menu {
    fn actions(&self) -> &'static [Action] {
        use Action::*;
        match self.target {
            Target::File { .. } => &[
                File(FileLinkAction::Open),
                File(FileLinkAction::Reveal),
                File(FileLinkAction::CopyPath),
            ],
            Target::Web { .. } => &[Browser, Session, Copy, Markdown],
        }
    }

    fn enabled(&self, action: Action, app: &Workbench) -> bool {
        match (&self.target, action) {
            (Target::File { .. }, Action::File(FileLinkAction::CopyPath)) => true,
            (Target::File { workspace, .. }, Action::File(_)) => {
                app.link_workspace(self.session) == Some(workspace)
                    && app.thread_local_actions_available(workspace)
            }
            #[cfg(windows)]
            (Target::Web { prompt, .. }, Action::Session) => {
                !prompt.userinfo && app.builtin_browser_available(self.session)
            }
            (Target::Web { .. }, Action::Browser | Action::Copy | Action::Markdown) => true,
            _ => false,
        }
    }

    fn step(&self, reverse: bool, app: &Workbench) -> Option<Action> {
        let actions = self.actions();
        let len = actions.len();
        let current = actions
            .iter()
            .position(|a| Some(*a) == self.selected)
            .unwrap_or(if reverse { 0 } else { len - 1 });
        (1..=len)
            .map(|i| actions[(current + if reverse { len - i } else { i }) % len])
            .find(|action| self.enabled(*action, app))
    }

    pub(super) fn render(&self, app: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
        let t = app.theme;
        let scale = t.ui_scale();
        let width = match self.target {
            Target::File { .. } => 248.,
            Target::Web { .. } if t.zh => 280.,
            Target::Web { .. } => 306.,
        };
        let mut panel = col()
            .id("thread-link-menu")
            .role(Role::Menu)
            .aria_label(t.tr("Link actions", "链接操作"))
            .w(px(width * scale))
            .p(px(MENU_PADDING))
            .rounded(menu_radius())
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .shadow_lg()
            .text_size(px(t.ui + 1.))
            .text_color(t.c("text-primary"))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());
        for &action in self.actions() {
            if action == Action::Copy {
                panel = panel.child(
                    div()
                        .h(px(1.))
                        .mx(px(4.))
                        .my(px(5.))
                        .bg(t.c("border-subtle")),
                );
            }
            let symbol = |glyph| icon(glyph, 16. * scale, t.c("text-secondary")).into_any_element();
            let (id, symbol, label, hint) = match action {
                Action::File(FileLinkAction::Open) => (
                    "link-menu-open",
                    symbol("LinkSquare02Icon"),
                    t.tr("Open with default app", "使用默认应用打开").to_owned(),
                    None,
                ),
                Action::File(FileLinkAction::Reveal) => (
                    "link-menu-reveal",
                    symbol("FolderOpenIcon"),
                    t.tr("Show in File Explorer", "在资源管理器中显示")
                        .to_owned(),
                    None,
                ),
                Action::File(FileLinkAction::CopyPath) => (
                    "link-menu-path",
                    symbol("Link01Icon"),
                    t.tr("Copy path", "复制路径").to_owned(),
                    None,
                ),
                Action::Browser => (
                    "link-menu-browser",
                    app.default_browser_icon(16. * scale),
                    app.browser_open_label(),
                    Some("Enter"),
                ),
                Action::Session => (
                    "link-menu-session",
                    symbol("Globe02Icon"),
                    t.tr("Open in session browser", "在会话浏览器中打开")
                        .to_owned(),
                    Some("Ctrl+Enter"),
                ),
                Action::Copy => (
                    "link-menu-copy",
                    symbol("Copy01Icon"),
                    t.tr("Copy link", "复制链接").to_owned(),
                    None,
                ),
                Action::Markdown => (
                    "link-menu-markdown",
                    symbol("Link01Icon"),
                    t.tr("Copy as Markdown", "复制为 Markdown").to_owned(),
                    None,
                ),
            };
            let enabled = self.enabled(action, app);
            let item = test_target(row(), id)
                .id(id)
                .role(Role::MenuItem)
                .aria_label(label.clone())
                .w_full()
                .h(px(35. * scale))
                .px(px(9. * scale))
                .gap(px(10. * scale))
                .rounded(menu_item_radius())
                .when(!enabled, |d| {
                    d.opacity(0.45)
                        .aria_description(t.tr("Unavailable", "不可用"))
                })
                .when(enabled, |d| {
                    d.cursor_pointer()
                        .when(self.selected == Some(action), |d| {
                            d.bg(t.c("bg-hover")).aria_active_descendant()
                        })
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .active(|s| s.bg(t.c("bg-subtle")))
                        .on_click(cx.listener(move |app, _, window, cx| {
                            cx.stop_propagation();
                            app.run_link_menu_action(action, window, cx);
                        }))
                })
                .child(symbol)
                .child(div().min_w_0().flex_1().truncate().child(label))
                .when_some(hint, |d, hint| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(t.ui))
                            .text_color(t.c("text-tertiary"))
                            .child(hint),
                    )
                });
            panel = panel.child(item);
        }
        let backdrop = div()
            .absolute()
            .inset_0()
            .occlude()
            .on_any_mouse_down(cx.listener(|app, _, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
                app.take_link_menu(window, cx);
            }))
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                anchored()
                    .position(self.position)
                    .snap_to_window_with_margin(px(8.))
                    .child(panel),
            );
        deferred(backdrop).with_priority(190).into_any_element()
    }
}

impl Workbench {
    pub(crate) fn show_thread_link_menu(
        &mut self,
        session: usize,
        raw: &str,
        label: &str,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.links.showing()
            || self.overlay.is_some()
            || !self.focus_link_session(session, window, cx)
        {
            return;
        }
        let target = match local::classify_link(raw) {
            local::LinkIntent::Web => {
                let Some(prompt) = Prompt::parse_for_source(raw, session, true) else {
                    return;
                };
                self.load_default_browser(cx);
                Target::Web {
                    url: raw.to_owned(),
                    label: label.to_owned(),
                    prompt: Box::new(prompt),
                }
            }
            _ => {
                let workspace = self.sessions[session].workspace_folder();
                let resolution = match workspace {
                    Some(root) => {
                        local::resolve_link_scope(raw, root, self.cached_agent_folder(root))
                    }
                    // Scratch chats can copy a validated absolute path without a file service.
                    None => local::parse_outside_target(raw)
                        .map(local::LinkResolution::OutsideCandidate)
                        .unwrap_or(local::LinkResolution::Rejected(
                            local::RejectReason::WorkspaceUnavailable,
                        )),
                };
                if let local::LinkResolution::Rejected(reason) = resolution {
                    self.notice(local::reject_message(reason, self.theme), cx);
                    return;
                }
                Target::File {
                    workspace: workspace.unwrap_or_default().to_owned(),
                    resolution,
                }
            }
        };
        event_handled(window, cx);
        self.links.previous = window.focused(cx);
        self.links.menu = Some(Menu {
            session,
            target,
            position: event.position,
            selected: None,
        });
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn take_link_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Menu> {
        let menu = self.links.menu.take()?;
        if let Some(previous) = self.links.previous.take() {
            window.focus(&previous, cx);
        }
        cx.notify();
        Some(menu)
    }

    fn run_link_menu_action(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.take_link_menu(window, cx) else {
            return;
        };
        if menu.session != self.active
            || !menu.enabled(action, self)
            || self
                .sessions
                .get(menu.session)
                .is_none_or(|s| !s.session_available())
        {
            return;
        }
        match (menu.target, action) {
            (
                Target::File {
                    workspace,
                    resolution,
                },
                Action::File(action),
            ) => {
                self.run_thread_file_action(&workspace, resolution, action, cx);
            }
            (Target::Web { mut prompt, .. }, Action::Browser | Action::Session) => {
                if action == Action::Session {
                    prompt.in_session_browser = true;
                    prompt.can_remember = false;
                }
                self.review_link(*prompt, window, cx);
            }
            (Target::Web { url, label, .. }, Action::Copy | Action::Markdown) => {
                let text = if action == Action::Markdown {
                    markdown_link(&label, &url)
                } else {
                    url
                };
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.notice(self.theme.tr("Link copied", "已复制链接"), cx);
            }
            _ => {}
        }
    }

    pub(super) fn link_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.links.menu.as_ref() else {
            return;
        };
        let key = &event.keystroke;
        event_handled(window, cx);
        if matches!(key.key.as_str(), "down" | "up" | "tab") {
            let selected = menu.step(key.key == "up" || key.modifiers.shift, self);
            if let Some(menu) = self.links.menu.as_mut() {
                menu.selected = selected;
            }
            cx.notify();
        } else if !event.is_held {
            if matches_binding(key, "Esc") {
                self.take_link_menu(window, cx);
            } else if matches_binding(key, "Ctrl+Enter") && menu.enabled(Action::Session, self) {
                self.run_link_menu_action(Action::Session, window, cx);
            } else if matches_binding(key, "Enter") || matches_binding(key, "Space") {
                let action = menu.selected.unwrap_or(menu.actions()[0]);
                if menu.enabled(action, self) {
                    self.run_link_menu_action(action, window, cx);
                }
            }
        }
    }
}

fn event_handled(window: &mut Window, cx: &mut Context<Workbench>) {
    window.prevent_default();
    cx.stop_propagation();
}

fn markdown_link(label: &str, url: &str) -> String {
    let mut text = String::new();
    for ch in label.chars() {
        if matches!(ch, '\\' | '[' | ']' | '*' | '_' | '~' | '`' | '<' | '>') {
            text.push('\\');
        }
        text.push(ch);
    }
    let destination = url
        .replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)")
        .replace(' ', "%20");
    format!("[{text}]({destination})")
}

#[cfg(test)]
mod tests {
    use super::markdown_link;
    use pulldown_cmark::{Event, Parser, Tag};

    #[test]
    fn copying_a_named_link_keeps_one_literal_label_and_the_original_destination() {
        let label = r"Guide [v2] \ *preview*";
        let url = "https://example.org/a)b?q=1&part=2#read";
        let markdown = markdown_link(label, url);
        let mut links = Vec::new();
        let mut text = String::new();
        for event in Parser::new(&markdown) {
            match event {
                Event::Start(Tag::Link { dest_url, .. }) => links.push(dest_url.to_string()),
                Event::Text(s) => text.push_str(&s),
                _ => {}
            }
        }
        assert_eq!(links, [url]);
        assert_eq!(text, label);
    }
}
