//! Native launcher layout and illustrations. Reference:
//! https://github.com/KettuAI/Kettu/tree/b72a0ba64/src/renderer/src/features/shell

use super::{Item, Unavailable, selection};
use crate::{
    Pane, Workbench,
    files_live::{ChangeStatus, Kind, Workspace},
    git_live::{Change, Repo},
    pages::kit::mix,
    ui::{Theme, col, icon, paint_rotated_rounded_rect, row, test_target},
};
use gpui::{
    AnyElement, BoxShadow, Context, Div, Hsla, Rgba, Role, canvas, div, linear_color_stop,
    linear_gradient, point, prelude::*, px, relative,
};
use gpui_component::tooltip::Tooltip;

const CARDS: [Pane; 6] = [
    Pane::Terminal,
    Pane::Browser,
    Pane::Files,
    Pane::Git,
    Pane::Artifacts,
    Pane::Devices,
];

pub(super) fn arrange_launcher(items: &mut Vec<Item>) {
    // Inactive session tools are still listed with their reasons in the + menu.
    items.retain(|item| !matches!(item.tab, Pane::Computer | Pane::SideChat) || item.off.is_none());
    items.sort_by_key(|item| match item.tab {
        Pane::Computer => CARDS.len(),
        tab => CARDS
            .iter()
            .position(|&card| card == tab)
            .unwrap_or(CARDS.len() + 1),
    });
}

#[derive(Clone, Copy)]
pub(super) struct Grid {
    pub(super) columns: usize,
    pub(super) cards: usize,
}

impl Grid {
    pub(super) fn new(columns: usize, items: &[Item]) -> Self {
        Self {
            columns,
            cards: items
                .iter()
                .take_while(|item| CARDS.contains(&item.tab))
                .count(),
        }
    }

    pub(super) fn position(self, index: usize) -> (usize, usize) {
        if index < self.cards {
            (index / self.columns, index % self.columns)
        } else {
            (self.cards.div_ceil(self.columns) + index - self.cards, 0)
        }
    }

    pub(super) fn navigate(
        self,
        items: &[Item],
        selected: Option<Pane>,
        key: &str,
    ) -> Option<Pane> {
        let forward = match key {
            "down" => true,
            "up" => false,
            "left" => return selection(items, selected, "up"),
            "right" => return selection(items, selected, "down"),
            _ => return selection(items, selected, key),
        };
        let at =
            selected.and_then(|tab| items.iter().position(|item| item.available() == Some(tab)));
        let wrap = || selection(items, selected, if forward { "home" } else { "end" });
        let Some(at) = at else { return wrap() };
        let (line, col) = self.position(at);
        items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                let tab = item.available()?;
                let (y, x) = self.position(index);
                (if forward { y > line } else { y < line })
                    .then_some(((y.abs_diff(line), x.abs_diff(col)), tab))
            })
            .min_by_key(|&(distance, _)| distance)
            .map(|(_, tab)| tab)
            .or_else(wrap)
    }
}

pub(super) const GAP: f32 = 10.;

pub(super) struct Launcher {
    pub(super) grid: Grid,
    compact: bool,
    pub(super) width: f32,
    card_width: f32,
    pub(super) top: f32,
}

impl Launcher {
    pub(super) fn new(
        items: &[Item],
        plugin_count: usize,
        width: f32,
        height: f32,
        scale: f32,
    ) -> Self {
        let available = (width - 40.).max(1.);
        let wide = available >= 560.;
        let grid = Grid::new(if wide { 3 } else { 2 }, items);
        let width = available.min(if wide { 640. } else { 440. } * scale);
        let card_width = (width - GAP * (grid.columns - 1) as f32) / grid.columns as f32;
        let lines = grid.cards.div_ceil(grid.columns);
        let rows = items.len() - grid.cards + plugin_count;
        let used = lines as f32 * (132. * scale)
            + lines.saturating_sub(1) as f32 * GAP
            + if rows > 0 {
                12. + rows as f32 * row_height(scale)
            } else {
                0.
            };
        let top = 24. + (height - 48. - used).clamp(0., 96. * scale);
        Self {
            grid,
            compact: available <= 380.,
            width,
            card_width,
            top,
        }
    }
}

pub(super) fn row_height(scale: f32) -> f32 {
    34_f32.max(20. * scale)
}

impl Unavailable {
    fn short(self, t: Theme) -> &'static str {
        match self {
            Self::Project => t.tr("No project", "未选项目"),
            Self::FirstMessage => t.tr("Send a message", "先发消息"),
            Self::NoSdk => t.tr("Needs an SDK", "缺 SDK"),
            other => other.notice(t),
        }
    }
}

impl Workbench {
    pub(super) fn surface_card(
        &self,
        item: Item,
        layout: &Launcher,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let tab = item.tab;
        let off = item.off;
        let enabled = off.is_none();
        let failed = enabled
            && matches!(tab, Pane::Files | Pane::Git)
            && self.surfaces.preview.as_ref().is_some_and(|s| s.failed);
        let selected = enabled && focused && self.surfaces.selected == Some(tab);
        let scale = t.ui_scale();
        let radius = px(crate::settings::themes::radius("radius-card", 12.));
        let label = item.label(t);
        let ink = t.c("shell-ink");
        let mut footer = row()
            .w_full()
            .h(px(36. * scale))
            .flex_none()
            .px(px(if layout.compact { 9. } else { 11. }))
            .gap(px(if layout.compact { 6. } else { 8. }))
            .text_color(ink)
            .rounded_b(radius)
            .when(enabled, |r| {
                r.group_hover(item.id, |s| s.bg(t.c("bg-hover")))
            })
            .child(
                icon(tab.icon(), 16., t.c("icon-default"))
                    .flex_none()
                    .when(enabled, |i| i.group_hover(item.id, |s| s.text_color(ink)))
                    .when(!enabled, |i| i.opacity(0.5)),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(!enabled, |d| {
                        d.flex_shrink_0().max_w(relative(0.75)).opacity(0.5)
                    })
                    .child(label),
            );
        if let Some(reason) = off {
            footer = footer.child(
                div()
                    .ml_auto()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12. * scale))
                    .text_color(t.c("text-tertiary"))
                    .child(
                        if matches!(reason, Unavailable::NoSdk) && layout.card_width < 224. * scale
                        {
                            t.tr("No SDK", "缺 SDK")
                        } else {
                            reason.short(t)
                        },
                    ),
            );
        } else if let Some(key) = item.key {
            footer = footer.child(
                div()
                    .ml_auto()
                    .flex_none()
                    .font(self.settings.code_font())
                    .text_size(px(11. * scale))
                    .text_color(t.c("text-disabled"))
                    .child(key),
            );
        }
        test_target(col(), item.id)
            .id(item.id)
            .group(item.id)
            .role(Role::MenuItem)
            .aria_label(label)
            .flex_none()
            .w(px(layout.card_width))
            .rounded(radius)
            .bg(t.c("bg-app"))
            .shadow(if selected {
                vec![ring(t.c("control-on"), 3.), ring(t.c("bg-app"), 1.)]
            } else {
                vec![ring(t.c("border-default"), 0.5)]
            })
            .when(selected, |d| d.aria_active_descendant())
            .when(failed, |d| {
                let notice = t.tr(
                    "Preview unavailable. Open the panel to retry.",
                    "预览不可用。打开面板重试。",
                );
                d.aria_description(notice)
                    .tooltip(move |window, cx| Tooltip::new(notice).build(window, cx))
            })
            .when_some(off, |d, reason| {
                d.aria_description(reason.notice(t))
                    .tooltip(move |window, cx| Tooltip::new(reason.notice(t)).build(window, cx))
            })
            .when(enabled, |d| {
                d.cursor_pointer()
                    .active(|s| s.opacity(0.87))
                    .when_some(item.key, |d, key| d.aria_keyshortcuts(key))
                    .on_click(cx.listener(move |app, _, window, cx| {
                        cx.stop_propagation();
                        app.choose_surface(tab, window, cx);
                    }))
            })
            .child(
                self.surface_picture(item, layout.compact, cx)
                    .rounded_t(radius)
                    // Fade the composited picture once. GPUI opacity otherwise
                    // exposes the tablet through the overlapping phone.
                    .when(!enabled, |d| {
                        d.child(
                            div()
                                .absolute()
                                .inset_0()
                                .rounded_t(radius)
                                .bg(t.c("bg-app").opacity(0.55)),
                        )
                    }),
            )
            .child(footer)
            .into_any_element()
    }

    fn surface_picture(&self, item: Item, compact: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let scale = t.ui_scale();
        let off = item.off.is_some();
        let color = |name: &str| {
            let c = t.c(name);
            if off { gray(c) } else { c }
        };
        let hue = color(match item.tab {
            Pane::Terminal => "project-icon-slate",
            Pane::Browser => "project-icon-blue",
            Pane::Files => "limit-warn",
            Pane::Git => "project-icon-purple",
            Pane::Artifacts => "attention-dot",
            Pane::Devices => "context-3",
            _ => unreachable!(),
        });
        let base = color("bg-surface");
        let rule = mix(base, color("text-tertiary"), 0.22);
        let picture = div()
            .relative()
            .w_full()
            .flex_none()
            .h(px(96. * scale))
            .bg(mix(color("bg-app"), hue, if t.dark { 0.32 } else { 0.20 }))
            .overflow_hidden();
        if item.tab == Pane::Devices {
            return picture.child(devices(t, off));
        }
        if item.tab == Pane::Artifacts {
            return picture.child(self.artifact_picture(compact, rule, cx));
        }
        let inset = px(if compact { 11. } else { 16. });
        let mut paper = col()
            .absolute()
            .top(px(15. * scale))
            .bottom(px(-8.))
            .left(inset)
            .right(inset)
            .rounded(px(8.))
            .bg(base)
            .shadow(lift(t))
            .overflow_hidden()
            .font(self.settings.code_font())
            .text_size(px(10.5 * scale))
            .line_height(px(17. * scale))
            .text_color(color("text-secondary"));
        if item.tab == Pane::Browser {
            return picture.child(browser(paper, t, rule));
        }
        paper = paper.px(px(if compact { 8. } else { 10. })).py(px(8.));
        let workspace = self.sessions[self.active]
            .workspace_folder()
            .filter(|_| !off);
        let content = match item.tab {
            Pane::Terminal => {
                let folder =
                    workspace.and_then(|path| path.rsplit(['/', '\\']).find(|s| !s.is_empty()));
                let fill = color("on-fill");
                paper
                    .bg(color("night"))
                    .when_some(folder, |p, name| {
                        p.child(
                            div()
                                .truncate()
                                .flex_none()
                                .text_color(mix(fill, color("project-icon-blue"), 0.55))
                                .child(name.to_owned()),
                        )
                    })
                    .child(
                        row()
                            .gap(px(5.))
                            .h(px(17. * scale))
                            .flex_none()
                            .text_color(mix(fill, color("context-3"), 0.7))
                            .child("❯")
                            .child(div().w(px(6.)).h(px(12.)).bg(fill.opacity(0.85))),
                    )
            }
            Pane::Files | Pane::Git => {
                let Some(path) = workspace else {
                    return picture.child(blank(paper, rule, 9.));
                };
                let preview = Preview::for_project(self, path);
                if item.tab == Pane::Files {
                    preview.files(paper, rule, compact, t)
                } else {
                    preview.git(paper, rule, t, self.settings.ui_font())
                }
            }
            _ => blank(paper, rule, 9.),
        };
        picture.child(content)
    }
}

fn gray(color: Hsla) -> Hsla {
    let c = Rgba::from(color);
    let v = c.r * 0.2126 + c.g * 0.7152 + c.b * 0.0722;
    Rgba {
        r: v,
        g: v,
        b: v,
        a: c.a,
    }
    .into()
}

fn ring(color: Hsla, width: f32) -> BoxShadow {
    BoxShadow::new(px(0.), px(0.), color).spread_radius(px(width))
}

fn lift(t: Theme) -> Vec<BoxShadow> {
    vec![
        ring(t.c("border-default"), 0.5),
        BoxShadow::new(
            px(0.),
            px(3.),
            Hsla {
                a: 0.08,
                ..t.c("scrim")
            },
        )
        .blur_radius(px(5.)),
    ]
}

fn blank(paper: Div, rule: Hsla, gap: f32) -> Div {
    paper
        .pt(px(12.))
        .gap(px(gap))
        .children([1., 0.65, 0.80].map(|width| {
            div()
                .flex_none()
                .w(relative(width))
                .h(px(5.))
                .rounded(px(3.))
                .bg(rule)
        }))
}

fn browser(paper: Div, t: Theme, rule: Hsla) -> Div {
    paper
        .child(
            row()
                .h(px(19.))
                .flex_none()
                .gap(px(4.))
                .px(px(8.))
                .border_b_1()
                .border_color(rule)
                .children(
                    ["limit-bad", "limit-warn", "status-dot-live"]
                        .map(|name| div().size(px(5.)).rounded_full().bg(t.c(name))),
                )
                .child(div().ml(px(5.)).flex_1().h(px(7.)).rounded_full().bg(rule)),
        )
        .child(
            row().px(px(9.)).py(px(8.)).gap(px(7.)).children(
                ["attention-dot", "project-icon-blue", "context-3"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, name)| {
                        let c = t.c(name);
                        row()
                            .flex_1()
                            .justify_center()
                            .h(px(40. * t.ui_scale()))
                            .rounded(px(5.))
                            .bg(mix(t.c("bg-surface"), c, 0.24))
                            .child(
                                div()
                                    .size(px(18.))
                                    .bg(c)
                                    .rounded_t(px(if i == 0 { 6. } else { 9. }))
                                    .rounded_b(px([6., 9., 3.][i])),
                            )
                    }),
            ),
        )
}

fn devices(t: Theme, off: bool) -> Div {
    let color = |name: &str| if off { gray(t.c(name)) } else { t.c(name) };
    let device = |phone: bool| {
        let (top, left, w, h, pad, gap, radius, a, b, angle, stop) = if phone {
            (
                14.,
                -58.,
                42.,
                100.,
                6.,
                4.,
                10.,
                "context-3",
                "project-icon-blue",
                170.,
                0.75,
            )
        } else {
            (
                26.,
                -26.,
                84.,
                96.,
                10.,
                6.,
                9.,
                "project-icon-purple",
                "project-icon-pink",
                150.,
                0.9,
            )
        };
        let size = if phone { 5.333 } else { 10. };
        col()
            .absolute()
            .top(px(top * t.ui_scale()))
            .left(relative(0.5))
            .ml(px(left))
            .w(px(w))
            .h(px(h))
            .rounded(px(radius))
            .border(px(3.))
            .border_color(color("night"))
            .shadow(lift(t))
            .bg(linear_gradient(
                angle,
                linear_color_stop(color(a), 0.),
                linear_color_stop(color(b), stop),
            ))
            .pl(px(if phone { pad } else { 26. }))
            .pt(px(if phone { 14. } else { 12. }))
            .gap(px(gap))
            .children((0..2).map(|i| {
                row().gap(px(gap)).children((0..3).map(move |j| {
                    div()
                        .flex_none()
                        .size(px(size))
                        .rounded(px(size * 0.28))
                        .bg(if i == 0 && j == 1 {
                            color("limit-warn")
                        } else {
                            color("on-fill").opacity(0.88)
                        })
                }))
            }))
    };
    div()
        .absolute()
        .inset_0()
        .child(device(false))
        .child(device(true))
}

impl Workbench {
    fn artifact_picture(&self, compact: bool, rule: Hsla, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let top = 15. * t.ui_scale();
        let (width, shift) = if compact { (66., 30.) } else { (84., 42.) };
        let paper = t.c("bg-surface");
        let back = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let y = bounds.top() + px(top + 7. + 48.);
                for side in [-1., 1.] {
                    paint_rotated_rounded_rect(
                        window,
                        point(bounds.center().x + px(side * shift), y),
                        width,
                        96.,
                        6.,
                        side * 8.,
                        paper,
                        Some((1., t.c("border-default"))),
                    );
                }
            },
        )
        .absolute()
        .inset_0();
        let front = col()
            .absolute()
            .top(px(top))
            .left(relative(0.5))
            .ml(px(-width * 0.5))
            .w(px(width))
            .h(px(96.))
            .rounded(px(6.))
            .bg(paper)
            .shadow(lift(t))
            .overflow_hidden();
        let latest = self.current_local_live_session_key().and_then(|key| {
            self.live_artifacts
                .items
                .iter()
                .filter(|a| {
                    a.deleted_at.is_none() && a.supported && a.session_id.as_deref() == Some(key)
                })
                .max_by_key(|a| a.updated_at)
        });
        let sheet = match latest {
            Some(item) => front
                .items_center()
                .justify_center()
                .child(icon(item.kind.icon_name(), 20., t.c("text-tertiary")))
                .child(self.live_artifact_thumbnail(item, cx)),
            None => blank(front.px(px(10.)), rule, 6.),
        };
        div().absolute().inset_0().child(back).child(sheet)
    }
}

// The pane caches provide the initial picture while the current snapshot loads.
struct Preview<'a> {
    project: &'a str,
    snapshot: Option<&'a super::preview::Snapshot>,
    repo: Option<&'a Repo>,
    files: Option<&'a Workspace>,
    branch: Option<&'a str>,
    clean: bool,
}

struct ChangeLine<'a> {
    path: &'a str,
    status: ChangeStatus,
    added: usize,
    removed: usize,
}

impl<'a> Preview<'a> {
    fn for_project(app: &'a Workbench, project: &'a str) -> Self {
        if let Some(snapshot) = app
            .surfaces
            .preview
            .as_ref()
            .filter(|state| state.matches(app.active, project))
            .and_then(|s| s.snapshot.as_ref())
        {
            return Self {
                project,
                snapshot: Some(snapshot),
                repo: None,
                files: None,
                branch: snapshot.branch.as_deref(),
                clean: snapshot.clean,
            };
        }
        let git = &app.live_git;
        let bound = git.matches_target(app.active, project);
        let repo = bound.then(|| git.repo()).flatten();
        let files = app
            .file_project_index()
            .and_then(|i| app.live_files.projects.get(&i));
        let draft = app
            .composer
            .worktree
            .repo(project)
            .filter(|r| r.has_local_git() && (!bound || git.status.is_none()));
        let branch = repo
            .and_then(|r| r.branch.as_deref().or_else(|| r.oid.as_deref()?.get(..7)))
            .or_else(|| {
                draft.and_then(|r| r.branch.as_deref().or_else(|| r.oid.as_deref()?.get(..7)))
            });
        let clean = repo.map_or_else(
            || draft.is_some_and(|r| r.uncommitted == 0),
            |r| r.files.is_empty() && r.omitted == 0,
        );
        Self {
            project,
            snapshot: None,
            repo,
            files,
            branch,
            clean,
        }
    }

    fn changes(&self) -> impl Iterator<Item = ChangeLine<'a>> {
        let project = self.project;
        let git = self.repo.into_iter().flat_map(move |repo| {
            repo.files.iter().filter_map(move |file| {
                let path = crate::git_live::workspace_relative_from_repo_path(
                    project,
                    repo.workspace_prefix.as_deref(),
                    &file.path,
                )?;
                let status = match file.status {
                    Change::Added => ChangeStatus::Added,
                    Change::Modified => ChangeStatus::Modified,
                    Change::Untracked => ChangeStatus::Untracked,
                    Change::Deleted => ChangeStatus::Deleted,
                    Change::Renamed => ChangeStatus::Renamed,
                    Change::Copied => ChangeStatus::Copied,
                    Change::Conflicted => ChangeStatus::Conflicted,
                    Change::Typechange => ChangeStatus::Typechange,
                };
                Some(ChangeLine {
                    path,
                    status,
                    added: file.insertions.unwrap_or_default(),
                    removed: file.deletions.unwrap_or_default(),
                })
            })
        });
        let files = self
            .files
            .filter(|ws| self.repo.is_none() && ws.changes_loaded)
            .into_iter()
            .flat_map(|ws| ws.changes.files.iter())
            .map(|file| ChangeLine {
                path: &file.path,
                status: file.status,
                added: file.insertions.unwrap_or_default() as usize,
                removed: file.deletions.unwrap_or_default() as usize,
            });
        let fresh = self
            .snapshot
            .into_iter()
            .flat_map(|s| &s.changes)
            .map(|file| ChangeLine {
                path: &file.path,
                status: file.status,
                added: file.insertions.unwrap_or_default(),
                removed: file.deletions.unwrap_or_default(),
            });
        fresh.chain(git).chain(files)
    }

    fn files(&self, paper: Div, rule: Hsla, compact: bool, t: Theme) -> Div {
        let mut lines = Vec::with_capacity(4);
        let mut previous = None;
        for file in self.changes() {
            let path = file.path;
            let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
            if !folder.is_empty() && previous != Some(folder) {
                if lines.len() >= 3 {
                    break;
                }
                let short = folder
                    .rsplitn(3, '/')
                    .nth(2)
                    .map_or(folder, |parent| &folder[parent.len() + 1..]);
                lines.push((short, true, false, None));
            }
            previous = Some(folder);
            lines.push((name, false, !folder.is_empty(), Some(file.status)));
            if lines.len() == 4 {
                break;
            }
        }
        let show_changes = !lines.is_empty();
        if let Some(snapshot) = self.snapshot.filter(|_| !show_changes) {
            lines.extend(
                snapshot
                    .roots
                    .iter()
                    .map(|r| (r.name.as_str(), r.folder, false, None)),
            );
        }
        if !show_changes
            && let Some(root) = self
                .files
                .and_then(|workspace| workspace.tree.as_ref())
                .and_then(|tree| tree.children.get(""))
        {
            lines.extend(
                root.iter()
                    .take(4)
                    .map(|e| (e.path.as_ref(), e.kind != Kind::File, false, None)),
            );
        }
        if lines.is_empty() {
            return blank(paper, rule, 9.);
        }
        paper.children(lines.into_iter().map(|(name, folder, inside, status)| {
            row()
                .flex_none()
                .h(px(17. * t.ui_scale()))
                .gap(px(5.))
                .when(inside, |r| r.pl(px(if compact { 7. } else { 14. })))
                .child(if folder {
                    icon("Folder01Icon", 14., t.c("icon-default")).for_panel_path(
                        name,
                        true,
                        show_changes,
                        t,
                    )
                } else {
                    crate::panes::file_kind_icon(name, t)
                })
                .child(div().min_w_0().truncate().child(name.to_string()))
                .when_some(status, |r, s| {
                    let color = t.c(match s {
                        ChangeStatus::Added | ChangeStatus::Untracked => "pane-added",
                        ChangeStatus::Deleted | ChangeStatus::Conflicted => "danger",
                        _ => "pane-modified",
                    });
                    r.child(
                        row()
                            .ml_auto()
                            .flex_none()
                            .size(px(16.))
                            .justify_center()
                            .rounded(px(4.))
                            .bg(color.opacity(0.13))
                            .text_color(color)
                            .text_size(px(10.))
                            .child(s.short_badge()),
                    )
                })
        }))
    }
}

fn squares(insertions: usize, deletions: usize) -> (usize, usize) {
    let total = insertions.saturating_add(deletions);
    if total == 0 {
        return (0, 0);
    }
    let filled = total.min(5);
    let added = (insertions as f64 / total as f64 * filled as f64).round() as usize;
    (
        added.clamp(
            usize::from(insertions > 0),
            filled - usize::from(deletions > 0),
        ),
        filled,
    )
}

impl Preview<'_> {
    fn git(&self, paper: Div, rule: Hsla, t: Theme, font: gpui::Font) -> Div {
        let mut files = self.changes().take(2).peekable();
        let empty = files.peek().is_none();
        if self.repo.is_none() && self.branch.is_none() && empty {
            return blank(paper, rule, 9.);
        }
        let purple = t.c("project-icon-purple");
        paper
            .gap(px(2.))
            .when_some(self.branch, |d, name| {
                d.child(
                    row().flex_none().child(
                        div()
                            .px(px(6.))
                            .rounded(px(5.))
                            .min_w_0()
                            .truncate()
                            .bg(mix(t.c("bg-surface"), purple, 0.16))
                            .text_color(mix(t.c("text-primary"), purple, 0.78))
                            .child(name.to_string()),
                    ),
                )
            })
            .children(files.map(|file| {
                let (added, filled) = squares(file.added, file.removed);
                row()
                    .gap(px(5.))
                    .flex_none()
                    .h(px(17. * t.ui_scale()))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(file.path.rsplit('/').next().unwrap_or_default().to_string()),
                    )
                    .child(
                        row()
                            .gap(px(2.))
                            .ml_auto()
                            .flex_none()
                            .children((0..5).map(|i| {
                                div().size(px(6.)).rounded(px(1.5)).bg(if i < added {
                                    t.c("pane-added")
                                } else if i < filled {
                                    t.c("danger")
                                } else {
                                    rule
                                })
                            })),
                    )
            }))
            .when(empty && self.clean, |d| {
                d.child(
                    div()
                        .text_color(t.c("text-tertiary"))
                        .text_size(px(12. * t.ui_scale()))
                        .font(font)
                        .child(t.tr("No changes", "没有改动")),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surfaces::Availability;
    #[test]
    fn grid_reserves_room_for_the_rows_before_scrolling() {
        let mut items = Availability {
            project: true,
            live: true,
            browser: true,
            board_floating: true,
            remote: false,
            computer: false,
            requests: false,
            started: false,
            swarm: false,
            swarm_present: false,
            deck: false,
        }
        .items();
        arrange_launcher(&mut items);
        let panel = |w, h| Launcher::new(&items, 0, w, h, 1.);
        let normal = panel(478., 766.);
        assert_eq!((normal.card_width, normal.top), (214., 120.));
        assert_eq!(panel(358., 503.).top, 24.);
        assert_eq!(panel(358., 540.).top, 54.);
        assert_eq!(panel(599., 766.).grid.columns, 2);
        assert_eq!(panel(600., 766.).grid.columns, 3);
        assert_eq!(panel(900., 766.).width, 640.);
        assert_eq!(Launcher::new(&items, 12, 478., 766., 1.).top, 24.);
    }
    #[test]
    fn preview_limits_paths_to_the_workspace_and_preserves_both_change_colors() {
        let repo: Repo = serde_json::from_value(serde_json::json!({
            "workspacePrefix":"src","branch":"main","detached":false,
            "conflicts":0,"insertions":12,"deletions":1,"commits":[],"omitted":0,
            "files":[{"path":"outside.rs","status":"deleted"},
                     {"path":"src/inside.rs","status":"modified","insertions":12,"deletions":1}]
        }))
        .unwrap();
        let preview = Preview {
            project: "E:/repo/src",
            snapshot: None,
            repo: Some(&repo),
            files: None,
            branch: Some("main"),
            clean: false,
        };
        let mut changes = preview.changes();
        let first = changes.next().unwrap();
        assert_eq!(first.path, "inside.rs");
        assert_eq!(squares(first.added, first.removed), (4, 5));
        assert!(changes.next().is_none());
        assert_eq!(squares(1, 32), (1, 5));
        assert_eq!(squares(0, 3), (0, 3));
        assert_eq!(squares(0, 0), (0, 0));
    }
}
