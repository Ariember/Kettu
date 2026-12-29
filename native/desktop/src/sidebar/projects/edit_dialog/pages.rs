use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ProjectPage {
    General,
    Folders,
    Skills,
    Mcp,
    Worktrees,
}

impl ProjectPage {
    pub(super) fn available(worktrees: bool) -> &'static [Self] {
        static ALL: [ProjectPage; 5] = [
            ProjectPage::General,
            ProjectPage::Folders,
            ProjectPage::Skills,
            ProjectPage::Mcp,
            ProjectPage::Worktrees,
        ];
        if worktrees { &ALL } else { &ALL[..4] }
    }

    pub(super) fn or_general(self, pages: &[Self]) -> Self {
        if pages.contains(&self) {
            self
        } else {
            Self::General
        }
    }

    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::General => t.tr("General", "常规"),
            Self::Folders => t.tr("Folders", "文件夹"),
            Self::Skills => t.tr("Skills", "技能"),
            Self::Mcp => "MCP",
            Self::Worktrees => t.tr("Worktrees", "工作树"),
        }
    }

    fn mark(self) -> &'static str {
        match self {
            Self::General => "Settings02Icon",
            Self::Folders => "Folder01Icon",
            Self::Skills => "SparklesIcon",
            Self::Mcp => "PlugSocketIcon",
            Self::Worktrees => "GitBranchIcon",
        }
    }

    fn count(self, dialog: &EditProjectDialogState, folders: usize) -> Option<usize> {
        match self {
            Self::Folders => Some(folders),
            Self::Skills => dialog.skills.count(),
            Self::Mcp => dialog.mcp.loaded.then(|| dialog.mcp.active_count()),
            _ => None,
        }
    }
}

impl Workbench {
    fn select_project_page(&mut self, page: ProjectPage, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.sidebar.projects.edit_dialog {
            d.page = page;
            d.picker.open = false;
            d.icon_picker_open = false;
            cx.notify();
        }
    }

    pub(super) fn project_settings_navigation(
        &self,
        dialog: &EditProjectDialogState,
        pages: &'static [ProjectPage],
        folders: usize,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = self.theme;
        let scale = t.ui_scale();
        let current = dialog.page.or_general(pages);
        let project = self.live.as_ref().and_then(|l| l.project(&dialog.path));
        let image = self.sidebar.projects.meta.icon_images.get(&dialog.path);
        let title = dialog.name_input.read(cx).value();
        let title = if title.trim().is_empty() {
            path_basename(&dialog.path).to_owned()
        } else {
            title.to_string()
        };
        let who = row()
            .px(px(8.))
            .py(px(10.))
            .gap(px(9.))
            .min_w_0()
            .child(render_project_icon_mark(
                dialog.icon.as_ref(),
                image,
                project.is_some_and(|p| p.has_git_repository()),
                24. * scale,
                t.c("project-folder-body"),
                t,
            ))
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13. * scale))
                            .text_color(t.c("shell-strong"))
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11. * scale))
                            .text_color(t.c("shell-muted"))
                            .child(compact_display_path(&dialog.path)),
                    ),
            );
        let mut nav = div()
            .id("project-settings-pages")
            .flex()
            .flex_shrink_0()
            .when(!compact, |el| {
                el.flex_col()
                    .h_full()
                    .w(px(184. * scale))
                    .border_r_1()
                    .overflow_y_scroll()
                    .child(who)
            })
            .when(compact, |el| el.w_full().items_center().border_b_1())
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-subtle"))
            .p(px(8.))
            .gap(px(3.))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                let forward = match ev.keystroke.key.as_str() {
                    "down" | "right" => true,
                    "up" | "left" => false,
                    _ => return,
                };
                let Some(d) = &this.sidebar.projects.edit_dialog else {
                    return;
                };
                let at = pages.iter().position(|p| *p == d.page).unwrap_or(0);
                let step = if forward { 1 } else { pages.len() - 1 };
                this.select_project_page(pages[(at + step) % pages.len()], cx);
                window.prevent_default();
                cx.stop_propagation();
            }));
        for &page in pages {
            let active = page == current;
            let show_label = !compact || active;
            let label = page.label(t);
            nav = nav.child(
                row()
                    .id(("project-settings-tab", page as usize))
                    .role(Role::Button)
                    .aria_label(label)
                    .focusable()
                    .tab_stop(true)
                    .h(px(32. * scale))
                    .flex_shrink_0()
                    .when(compact, |el| el.flex_1().min_w_0().justify_center())
                    .when(compact && active, |el| {
                        el.flex_none().max_w(px(114. * scale))
                    })
                    .px(px(8.))
                    .gap(px(8.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .text_size(px(12.5 * scale))
                    .text_color(t.c(if active { "shell-strong" } else { "shell-ink" }))
                    .when(active, |el| {
                        el.bg(t.c("bg-selected")).font_weight(FontWeight::MEDIUM)
                    })
                    .when(!active, |el| el.hover(|s| s.bg(t.c("bg-hover"))))
                    .on_click(cx.listener(move |this, _, _, cx| this.select_project_page(page, cx)))
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            this.select_project_page(page, cx);
                            window.prevent_default();
                            cx.stop_propagation();
                        }
                    }))
                    .child(icon(
                        page.mark(),
                        15. * scale,
                        t.c(if active { "shell-ink" } else { "shell-muted" }),
                    ))
                    .when(show_label, |el| {
                        el.child(div().truncate().when(!compact, |d| d.flex_1()).child(label))
                    })
                    .when_some(page.count(dialog, folders).filter(|_| !compact), |el, n| {
                        el.child(
                            div()
                                .text_size(px(11. * scale))
                                .text_color(t.c("shell-muted"))
                                .child(n.to_string()),
                        )
                    }),
            );
        }
        nav
    }

    pub(super) fn project_settings_summary(
        &self,
        dialog: &EditProjectDialogState,
        pages: &[ProjectPage],
        folders: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let path = dialog.path.clone();
        let change_allowed = !dialog.saving && self.services_ready() && !self.is_remote_workspace();
        let mut summary = col().w_full().gap(px(6.)).child(
            row()
                .w_full()
                .p(px(8.))
                .gap(px(8.))
                .child(
                    col()
                        .min_w_0()
                        .flex_1()
                        .gap(px(3.))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(12.))
                                .text_color(t.c("shell-ink"))
                                .child(t.tr("Main folder", "主文件夹")),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-muted"))
                                .child(path.clone()),
                        ),
                )
                .child(
                    button_base(
                        "edit-project-change-main",
                        t.tr("Change…", "更换…"),
                        None,
                        BtnVariant::Secondary,
                        BtnSize::Xs,
                        t,
                    )
                    .when(!change_allowed, |el| el.opacity(0.45))
                    .when(change_allowed, |el| {
                        el.on_click(cx.listener(move |this, _, window, cx| {
                            this.pick_project_change_folder(path.clone(), window, cx)
                        }))
                    }),
                ),
        );
        for &page in pages.iter().skip(1) {
            let hint = match page {
                ProjectPage::Folders => t.tr("Source folders and repositories", "源文件夹和仓库"),
                ProjectPage::Skills => t.tr("Skills available to sessions", "会话可用的技能"),
                ProjectPage::Mcp => t.tr(
                    "Connected servers and project files",
                    "已连接的服务器和项目配置",
                ),
                ProjectPage::Worktrees => t.tr("Branches and setup scripts", "分支和初始化脚本"),
                _ => continue,
            };
            summary = summary.child(
                row()
                    .id(("project-settings-link", page as usize))
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .gap(px(10.))
                    .rounded(px(8.))
                    .role(Role::Button)
                    .aria_label(page.label(t))
                    .cursor_pointer()
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .hover(|el| el.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| this.select_project_page(page, cx)))
                    .child(icon(page.mark(), 16., t.c("shell-muted")))
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-ink"))
                                    .child(page.label(t)),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(hint),
                            ),
                    )
                    .when_some(page.count(dialog, folders), |el, n| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(n.to_string()),
                        )
                    })
                    .child(icon("ArrowRight01Icon", 13., t.c("shell-muted"))),
            );
        }
        summary
    }
}
