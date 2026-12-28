pub(crate) mod artifacts;
mod data;
mod files;
mod git;
mod local_fs;
pub(crate) mod markdown;
mod terminal;
mod widgets;

pub(crate) use markdown::render_embedded as side_markdown;
pub(crate) use widgets::file_kind_icon;

use crate::{Page, Pane, Workbench};
use gpui::{AnyElement, Context, FontWeight, Window, div, prelude::*, px};

/// Isolated synthetic and read-only local state for the right-hand Files, Git, and Terminal panes.
#[derive(Default)]
pub(crate) struct Panes {
    demo: bool,
    projects: Vec<data::ProjectData>,
    files: files::FilesPaneState,
    git: git::GitPaneState,
    terminal: terminal::TerminalPaneState,
}

#[derive(Clone)]
pub(super) struct SessionCtx {
    pub(super) title: String,
    pub(super) agent: &'static str,
    pub(super) on_chat_page: bool,
}

impl Panes {
    pub(crate) fn new(demo: bool) -> Self {
        Self {
            demo,
            ..Default::default()
        }
    }

    pub(crate) fn board_project(&self, name: &str) -> Option<crate::board::ProjectInfo> {
        let p = self.projects.iter().find(|p| p.key == name.trim())?;
        let branch = p.branches.get(p.active_branch);
        let path = p
            .local_root
            .as_ref()
            .map(|p| p.display().to_string())
            .or_else(|| branch.and_then(|_| p.folder_choices.first().cloned()));
        let (changed, insertions, deletions) = p
            .files
            .iter()
            .filter(|f| f.change.is_some())
            .fold((0, 0, 0), |(n, ins, del), f| {
                (n + 1, ins + f.insertions, del + f.deletions)
            });
        Some(crate::board::ProjectInfo {
            path,
            branch: branch.map(|b| b.name.clone()),
            ahead: branch.map_or(0, |b| b.ahead),
            behind: branch.map_or(0, |b| b.behind),
            changed,
            insertions,
            deletions,
        })
    }

    pub(super) fn ensure_project(&mut self, project: &str) -> usize {
        let key = project.trim();
        if let Some(idx) = self.projects.iter().position(|p| p.key == key) {
            return idx;
        }
        let seeded = data::ProjectData::seed(key, self.demo);
        let idx = self.projects.len();
        self.files.push_project(&seeded);
        self.git.push_project(&seeded);
        self.terminal.push_project(&seeded);
        self.projects.push(seeded);
        idx
    }

    pub(super) fn bind_local_project(
        &mut self,
        name: &str,
        folder: std::path::PathBuf,
    ) -> Option<(String, u64)> {
        let key = name.trim();
        if key.is_empty() {
            return None;
        }
        let idx = self.ensure_project(key);
        let seeded = data::ProjectData::seed_local(key, folder);
        let generation = self.files.reset_for_local(idx);
        self.git.reset_project(idx, &seeded);
        self.terminal.reset_project(idx, &seeded);
        self.projects[idx] = seeded;
        Some((key.to_string(), generation))
    }

    /// Opens a project file in the Files workspace, optionally pinning the tab
    /// and switching directly into the inline diff comparison mode for synthetic files.
    pub(crate) fn open_project_file(
        &mut self,
        project: &str,
        path: &str,
        pin: bool,
        show_diff: bool,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        let proj_idx = self.ensure_project(project);
        files::open_file_at(self, proj_idx, path, pin, show_diff, window, cx);
    }
}

fn pane_project_key(session: &crate::session::Session, pane: Pane, live: bool) -> &str {
    if live
        && matches!(
            pane,
            Pane::Files | Pane::Git | Pane::Diff | Pane::Terminal | Pane::Plugin
        )
    {
        session.workspace_folder().unwrap_or("")
    } else {
        session.project.trim()
    }
}

impl Workbench {
    /// Registers an explicitly user-selected local project folder for read-only native file browsing.
    /// Scans directory entries asynchronously on `background_executor` without auto-reading file contents.
    pub(crate) fn register_local_project(
        &mut self,
        name: String,
        folder: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        let Some((project_key, generation)) = self.panes.bind_local_project(&name, folder.clone())
        else {
            return;
        };
        files::spawn_local_root_scan(project_key, folder, generation, cx);
        cx.notify();
    }

    fn render_remote_unavailable_pane(&self, pane: Pane, width: f32, height: f32) -> AnyElement {
        let t = self.theme;
        crate::ui::col()
            .w(px(width.max(1.0)))
            .h(px(height.max(1.0)))
            .bg(t.c("bg-surface"))
            .items_center()
            .justify_center()
            .text_center()
            .gap(px(6.0))
            .p(px(24.0))
            .child(
                crate::ui::row()
                    .h(px(24.0))
                    .mb(px(6.0))
                    .child(crate::ui::icon(pane.icon(), 20.0, t.c("text-disabled"))),
            )
            .child(
                div()
                    .text_size(px(t.ui))
                    .line_height(px(20.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(t.tr("Unavailable in remote window", "远端主机窗口暂不支持")),
            )
            .child(
                div()
                    .max_w(px(280.0))
                    .whitespace_normal()
                    .text_size(px(t.ui - 0.5))
                    .line_height(px(19.0))
                    .text_color(t.c("text-tertiary"))
                    .child(crate::layout::remote_pane_unavailable_notice(pane, t)),
            )
            .into_any_element()
    }

    fn render_unavailable_devices_pane(
        &self,
        after_first_message: bool,
        width: f32,
        height: f32,
    ) -> AnyElement {
        let t = self.theme;
        let (title, detail) = if after_first_message {
            (
                t.tr("Available after the first message", "发出第一条消息后可用"),
                t.tr(
                    "Send a message to start the session and use this pane.",
                    "发送消息开始会话后，即可使用此面板。",
                ),
            )
        } else {
            (
                t.tr("Currently unavailable", "当前不可用"),
                t.tr(
                    "Mobile devices are available only in a started local live session.",
                    "移动设备仅在已开始的本机实时会话中可用。",
                ),
            )
        };
        crate::ui::col()
            .w(px(width.max(1.0)))
            .h(px(height.max(1.0)))
            .bg(t.c("bg-surface"))
            .items_center()
            .justify_center()
            .text_center()
            .gap(px(6.0))
            .p(px(24.0))
            .child(
                crate::ui::row()
                    .h(px(24.0))
                    .mb(px(6.0))
                    .child(crate::ui::icon(
                        Pane::Devices.icon(),
                        20.0,
                        t.c("text-disabled"),
                    )),
            )
            .child(
                div()
                    .text_size(px(t.ui))
                    .line_height(px(20.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(title),
            )
            .child(
                div()
                    .max_w(px(280.0))
                    .whitespace_normal()
                    .text_size(px(t.ui - 0.5))
                    .line_height(px(19.0))
                    .text_color(t.c("text-tertiary"))
                    .child(detail),
            )
            .into_any_element()
    }

    pub(crate) fn render_pane_content(
        &mut self,
        pane: Pane,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.live.is_some() {
            match pane {
                Pane::Diff => return self.render_live_diff_pane(width, height, window, cx),
                Pane::Deck => return self.render_live_deck_pane(width, height, window, cx),
                other if self.is_remote_workspace() && !other.available_in_remote() => {
                    return self.render_remote_unavailable_pane(other, width, height);
                }
                Pane::Devices => {
                    if self.sessions[self.active].messages.is_empty() {
                        return self.render_unavailable_devices_pane(true, width, height);
                    }
                    return self.render_live_devices(width, height, window, cx);
                }
                _ => {}
            }
        }
        if pane == Pane::Diff {
            return self.render_working_diff(cx);
        }
        if pane == Pane::Devices {
            return self.render_unavailable_devices_pane(false, width, height);
        }
        // A reply preview has no project binding. Never seed a demo workspace
        // or open a local file to render adapter-provided diffs.
        if pane == Pane::Git
            && let Some(review) = self.render_turn_review(width, cx)
        {
            return review;
        }
        let session = &self.sessions[self.active];
        let project = pane_project_key(session, pane, self.live.is_some());
        let has_project = !project.is_empty();
        let has_messages = !session.messages.is_empty();
        let session_ctx = SessionCtx {
            title: session.title.clone(),
            agent: session.agent,
            on_chat_page: self.page == Page::Chat,
        };
        let proj_idx = self.panes.ensure_project(project);
        let safe_w = width.max(240.0);
        let safe_h = height.max(180.0);

        match pane {
            #[cfg(windows)]
            Pane::Browser => self.render_builtin_browser(width, height, window, cx),
            #[cfg(not(windows))]
            Pane::Browser => crate::ui::col()
                .size_full()
                .items_center()
                .justify_center()
                .text_color(self.theme.c("text-secondary"))
                .child(self.theme.tr(
                    "The built-in browser requires Windows.",
                    "内置浏览器仅支持 Windows。",
                ))
                .into_any_element(),
            Pane::Computer => {
                let t = self.theme;
                let banner = self.render_computer_session_banner((width - 32.).max(1.), cx);
                crate::ui::col()
                    .id("computer-pane")
                    .size_full()
                    .p(px(16.))
                    .overflow_y_scroll()
                    .when(banner.is_none(), |pane| {
                        pane.items_center()
                            .justify_center()
                            .gap(px(12.))
                            .text_color(t.c("text-tertiary"))
                            .text_size(px(t.ui))
                            .child(crate::ui::icon("ComputerIcon", 20., t.c("text-disabled")))
                            .child(t.tr(
                                "No agent is using the computer.",
                                "当前没有智能体在使用电脑。",
                            ))
                    })
                    .children(banner)
                    .into_any_element()
            }
            Pane::Diff => unreachable!("working file previews have no demo project"),
            Pane::Devices => unreachable!("mobile devices require a started local live session"),
            Pane::Surfaces => self.render_surfaces(width, height, window, cx),
            Pane::Artifacts => artifacts::content(self, width, height, window, cx),
            Pane::Requests => self.render_requests(width, height, cx),
            Pane::Board => self.render_board(width, height, None, window, cx),
            Pane::Files => {
                files::render_files_pane(self, proj_idx, has_messages, safe_w, safe_h, window, cx)
            }
            Pane::Git => git::render_git_pane(
                self,
                proj_idx,
                has_project,
                &session_ctx,
                safe_w,
                safe_h,
                window,
                cx,
            ),
            Pane::Terminal => terminal::render_terminal_pane(
                self,
                proj_idx,
                &session_ctx,
                safe_w,
                height.max(1.),
                window,
                cx,
            ),
            Pane::Deck => self.render_deck(width, height, cx).into_any_element(),
            Pane::SideChat | Pane::Swarm => self.render_channel(pane, width, height, window, cx),
            Pane::Plugin => self.render_plugin_side_pane(width, height, window, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn isolates_local_projects_and_preserves_synthetic_demo_workspaces() {
        let mut panes = Panes::new(true);
        let demo_idx = panes.ensure_project("habit-tracker");
        assert!(panes.projects[demo_idx].local_root.is_none());
        assert!(!panes.projects[demo_idx].files.is_empty());
        assert!(!panes.projects[demo_idx].branches.is_empty());
        assert!(!panes.files.per_project[demo_idx].tabs.is_empty());

        // Blank names are ignored safely.
        assert!(
            panes
                .bind_local_project("   ", PathBuf::from("ignored"))
                .is_none()
        );

        // Registering two distinct local projects keeps them isolated and starts with 0 auto-opened tabs.
        let (key_a, gen_a1) = panes
            .bind_local_project("alpha-repo", PathBuf::from("alpha"))
            .expect("bind alpha");
        let (key_b, gen_b1) = panes
            .bind_local_project("beta-repo", PathBuf::from("beta"))
            .expect("bind beta");
        assert_eq!(key_a, "alpha-repo");
        assert_eq!(key_b, "beta-repo");
        assert_ne!(gen_a1, gen_b1);

        let idx_a = panes.ensure_project("alpha-repo");
        let idx_b = panes.ensure_project("beta-repo");
        assert_ne!(idx_a, idx_b);
        assert_ne!(idx_a, demo_idx);

        assert_eq!(
            panes.projects[idx_a].local_root.as_deref(),
            Some(std::path::Path::new("alpha"))
        );
        assert!(panes.projects[idx_a].branches.is_empty());
        assert!(panes.projects[idx_a].commits.is_empty());
        assert!(panes.files.per_project[idx_a].tabs.is_empty());
        assert!(panes.files.per_project[idx_a].is_local());

        // Re-binding the same project name advances its generation to invalidate in-flight tasks.
        let (_, gen_a2) = panes
            .bind_local_project("alpha-repo", PathBuf::from("alpha-v2"))
            .expect("rebind alpha");
        assert!(gen_a2 > gen_a1);
        assert_eq!(
            panes.projects[idx_a].local_root.as_deref(),
            Some(std::path::Path::new("alpha-v2"))
        );

        // Sibling demo workspace remains completely untouched.
        assert!(panes.projects[demo_idx].local_root.is_none());
        assert!(!panes.projects[demo_idx].files.is_empty());
        assert!(!panes.projects[demo_idx].branches.is_empty());
    }

    #[test]
    fn live_workspace_panes_index_by_workspace_folder_without_main_repo_fallback() {
        let mut session =
            crate::session::Session::new("/repo/main".into(), "Work", "CodexMark", Vec::new());

        // Plain live session uses its non-empty project for Files/Git/Diff/Terminal.
        for pane in [Pane::Files, Pane::Git, Pane::Diff, Pane::Terminal] {
            assert_eq!(pane_project_key(&session, pane, true), "/repo/main");
        }

        // Ready worktree with distinct `cwd` indexes workspace panes by `cwd`,
        // while keeping `Session.project` for Board / Artifacts / Deck and demo mode.
        session.worktree = Some(crate::composer::worktree::SessionWorktree {
            branch: "kettu/task".into(),
            path: "/wt/task".into(),
            cwd: Some("/wt/task/sub".into()),
            base: "main".into(),
            state: "ready".into(),
        });
        for pane in [Pane::Files, Pane::Git, Pane::Diff, Pane::Terminal] {
            assert_eq!(pane_project_key(&session, pane, true), "/wt/task/sub");
            assert_eq!(pane_project_key(&session, pane, false), "/repo/main");
        }
        for pane in [Pane::Board, Pane::Artifacts, Pane::Deck, Pane::Devices] {
            assert_eq!(pane_project_key(&session, pane, true), "/repo/main");
        }

        // Switching between main project and ready worktree isolates pane indices.
        let mut panes = Panes::new(false);
        let main_idx = panes.ensure_project("/repo/main");
        let wt_idx = panes.ensure_project(pane_project_key(&session, Pane::Files, true));
        assert_ne!(main_idx, wt_idx);

        // Unready or corrupted worktree maps workspace panes to empty key "", never "/repo/main".
        session.worktree.as_mut().unwrap().state = "setup-failed".into();
        for pane in [Pane::Files, Pane::Git, Pane::Diff, Pane::Terminal] {
            assert_eq!(pane_project_key(&session, pane, true), "");
        }
        assert_eq!(pane_project_key(&session, Pane::Board, true), "/repo/main");
        assert_eq!(pane_project_key(&session, Pane::Deck, true), "/repo/main");
        assert_eq!(
            pane_project_key(&session, Pane::Devices, true),
            "/repo/main"
        );
    }
}
