//! Surface status and paint transitions. A tab keeps the same hit area while its mark fades.
use super::{Pane, Theme, Workbench, motion};
use crate::{
    board_live::TaskStatus,
    terminal_live::{Control, Info, Panel},
    ui::{icon, row, test_target},
};
use gpui::{AnyElement, Context, Div, Hsla, Rgba, SharedString, Window, div, prelude::*, px};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
};

#[derive(Default)]
pub(super) struct BoardActivity {
    seen: HashMap<usize, (String, HashSet<Work>)>,
}

#[derive(Hash, PartialEq, Eq)]
enum Work {
    Child(String, bool),
    Task(String),
}

#[derive(Default)]
pub(super) struct Mark {
    control: Control,
    dot: Option<Hsla>,
    pub(super) number: Option<(SharedString, Hsla)>,
    note: Option<SharedString>,
}

impl Workbench {
    pub(super) fn tab_terminal_panel(&self) -> Option<&Panel> {
        if !self.services_ready() {
            return None;
        }
        let owner = self.sessions.get(self.active)?;
        let panel = self.live_terminal.panels.get(&self.active)?;
        let bound = panel.home_sign_in
            || owner.workspace_folder().is_some_and(|folder| {
                panel.matches_binding(
                    folder,
                    owner.live.is_draft(),
                    owner.live.session_key(),
                    self.is_remote_workspace(),
                )
            });
        (!panel.restricted && bound).then_some(panel)
    }

    pub(super) fn tab_mark(&mut self, tab: Pane, selected: bool) -> Mark {
        let t = self.theme;
        let session = &self.sessions[self.active];
        match tab {
            Pane::Swarm => {
                let running = session
                    .host_info
                    .swarm
                    .as_ref()
                    .map_or(0, |s| s.active_count());
                if running > 0 {
                    return Mark {
                        dot: Some(t.c("status-dot-live")),
                        note: Some(
                            if t.zh {
                                format!("{running} 个成员工作中")
                            } else {
                                format!("{running} working")
                            }
                            .into(),
                        ),
                        ..Default::default()
                    };
                }
            }
            Pane::Terminal => {
                if let Some(panel) = self.tab_terminal_panel()
                    && let Some(tab) = panel.focused().and_then(|id| panel.tab(id))
                {
                    return Mark::terminal(&tab.info, t);
                }
            }
            Pane::Board => {
                let Some(owner) = session.live.session_key() else {
                    return Mark::default();
                };
                let mut work = HashSet::new();
                for child in &self.sessions {
                    if child.live.parent_key() == Some(owner)
                        && child.subagent_running()
                        && child.project == session.project
                        && child.live.is_scratch() == session.live.is_scratch()
                        && child.session_available()
                        && !child.is_draft()
                        && matches!(
                            child.live.source.origin.as_deref(),
                            None | Some("user" | "subagent")
                        )
                        && let Some(id) = child.live.session_key()
                        && id != owner
                    {
                        let waiting = child.waiting
                            || matches!(
                                child.host_info.status,
                                Some(crate::host::live::Status::AwaitingPermission)
                            );
                        work.insert(Work::Child(id.to_owned(), waiting));
                    }
                }
                if let Some(key) = self.live_board_row_key(self.active)
                    && let Some(row) = self.live_board.row_for(self.active, &key)
                {
                    work.extend(
                        row.tasks
                            .iter()
                            .filter(|task| task.status == TaskStatus::Running)
                            .map(|task| Work::Task(task.id.clone())),
                    );
                }
                let seen = &mut self.tab_strip.seen_board.seen;
                let baseline = seen.get(&self.active).filter(|(key, _)| key == owner);
                // Work already present when the tab first appears counts as seen.
                let needs = work
                    .iter()
                    .filter(|key| matches!(key, Work::Child(_, true)))
                    .count();
                let news = baseline.is_some_and(|(_, before)| !work.is_subset(before));
                if baseline.is_none_or(|(_, before)| selected && *before != work) {
                    seen.insert(self.active, (owner.to_owned(), work));
                }
                if !selected && needs > 0 {
                    return Mark {
                        number: Some((needs.to_string().into(), t.c("attention"))),
                        note: Some(
                            if t.zh {
                                format!("{needs} 个任务需要你处理")
                            } else {
                                format!("{needs} need your attention")
                            }
                            .into(),
                        ),
                        ..Default::default()
                    };
                }
                if !selected && news {
                    return Mark {
                        dot: Some(t.c("status-dot-active")),
                        note: Some(t.tr("New board activity", "看板有新动态").into()),
                        ..Default::default()
                    };
                }
            }
            _ => {}
        }
        Mark::default()
    }
}

impl Mark {
    fn terminal(info: &Info, t: Theme) -> Self {
        let control = if info.agent_asks && info.control == Control::Idle {
            Control::Asks
        } else {
            info.control
        };
        let ownership = match control {
            Control::Agent => Some(t.tr("Agent in control", "智能体正在操作")),
            Control::Asks => Some(t.tr("Awaiting permission", "等待授权")),
            Control::You => Some(t.tr("You are in control", "由你操作")),
            Control::Idle => None,
        };
        let (dot, state) = if let Some(code) = info.exit_code {
            (
                None,
                Some(if t.zh {
                    format!("退出码 {code}")
                } else {
                    format!("Exit code {code}")
                }),
            )
        } else if info.waiting_password {
            (
                Some(t.c("status-dot-active")),
                Some(t.tr("Password required", "需要输入密码").to_owned()),
            )
        } else if info.busy {
            (
                Some(t.c("status-dot-live")),
                Some(t.tr("Running", "运行中").to_owned()),
            )
        } else {
            (None, None)
        };
        let note = [Some(info.name.as_str()), ownership, state.as_deref()]
            .into_iter()
            .flatten()
            .filter(|value| !value.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        Self {
            control,
            dot,
            number: info.exit_code.map(|code| {
                (
                    code.to_string().into(),
                    t.c(if code == 0 { "text-tertiary" } else { "danger" }),
                )
            }),
            note: (!note.is_empty()).then(|| note.into()),
        }
    }

    pub(super) fn title(&self, name: &SharedString) -> SharedString {
        self.note
            .as_ref()
            .map_or_else(|| name.clone(), |note| format!("{name} · {note}").into())
    }

    pub(super) fn has_dot(&self) -> bool {
        self.dot.is_some()
    }

    pub(super) fn dot(&self, tab: Pane, compact: bool, alpha: f32, t: Theme) -> Option<Div> {
        if alpha <= 0. {
            return None;
        }
        let color = self.dot.or_else(|| {
            (compact && self.number.is_some() && tab == Pane::Board)
                .then(|| t.c("status-dot-active"))
        })?;
        let id = format!("tab-status-{tab:?}");
        Some(
            test_target(div(), &id)
                .absolute()
                .size(px(7.))
                .when(compact, |dot| {
                    dot.right(px(-2.))
                        .top(px(-1.))
                        .rounded_full()
                        .bg(t.c("bg-app"))
                        .p(px(1.))
                })
                .when(!compact, |dot| {
                    dot.right(px(10.)).top(px((super::tool_size(t) - 7.) / 2.))
                })
                .opacity(alpha)
                .child(div().size_full().rounded_full().bg(color)),
        )
    }

    pub(super) fn icon(
        &self,
        tab: Pane,
        name: &'static str,
        paint: Paint,
        t: Theme,
        tight: bool,
    ) -> Div {
        let id = ("surface-owner", tab as usize);
        let mark: AnyElement = match self.control {
            Control::Agent => crate::thread::render_working_dots(id, t, 12., paint.icon),
            Control::Asks => crate::thread::render_edit_dots(id, t, 12., paint.icon),
            _ => icon(name, 14., paint.icon).into_any_element(),
        };
        row()
            .relative()
            .size(px(16.))
            .flex_none()
            .justify_center()
            .child(mark)
            .when(tight, |row| row.children(self.dot(tab, true, 1., t)))
    }

    pub(super) fn paint(&self, t: Theme, active: bool, hovered: bool) -> Paint {
        let role = match self.control {
            Control::Agent => Some(("pane-agent", "pane-agent-ink")),
            Control::Asks => Some(("pane-asks", "pane-asks-ink")),
            Control::You => Some(("pane-you", "pane-you-ink")),
            Control::Idle => None,
        };
        if let Some((tone, ink)) = role {
            let color = t.c(tone);
            return Paint {
                background: if active {
                    t.c("pane-tab-card").blend(color.opacity(0.06))
                } else {
                    color.opacity(if hovered { 0.18 } else { 0.12 })
                },
                text: t.c(if active { "pane-tab-ink-active" } else { ink }),
                edge: active.then(|| color.opacity(0.78)),
                icon: color,
                close: color,
            };
        }
        Paint {
            background: if active {
                crate::settings::themes::color("tab-active-bg", t.dark)
                    .map(|rgba| gpui::rgba(rgba).into())
                    .unwrap_or_else(|| t.c("pane-tab-card"))
            } else if hovered {
                t.c("pane-tab-hover")
            } else {
                gpui::transparent_black()
            },
            text: t.c(if active || hovered {
                "pane-tab-ink-active"
            } else {
                "pane-tab-ink"
            }),
            icon: t.c(if active || hovered {
                "pane-tab-icon-active"
            } else {
                "pane-tab-icon"
            }),
            close: t.c("text-tertiary"),
            edge: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Paint {
    pub background: Hsla,
    pub text: Hsla,
    pub icon: Hsla,
    pub close: Hsla,
    pub edge: Option<Hsla>,
}

impl Paint {
    pub(super) fn animate(
        mut self,
        tab: Pane,
        immediate: bool,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        // Premultiplied channels avoid a dark fringe when fading transparent backgrounds.
        let mut target = [0.; 12];
        for (out, color) in target
            .chunks_exact_mut(4)
            .zip([self.background, self.text, self.icon])
        {
            let Rgba { r, g, b, a } = color.into();
            out.copy_from_slice(&[r * a, g * a, b * a, a]);
        }
        let now = cx.background_executor().now();
        let state = window.use_keyed_state(("pane-tab-colors", tab as usize), cx, |_, _| {
            Cell::new(motion::Tween::new(target, now))
        });
        let mut tween = state.read(cx).get();
        let (sample, moving) = tween.sample(target, now, 140., [0.25, 0.1, 0.25, 1.], immediate);
        state.read(cx).set(tween);
        if moving {
            window.request_animation_frame();
            for (dest, rgba) in [&mut self.background, &mut self.text, &mut self.icon]
                .into_iter()
                .zip(sample.chunks_exact(4))
            {
                let a = rgba[3];
                *dest = if a > 0. {
                    Rgba {
                        r: rgba[0] / a,
                        g: rgba[1] / a,
                        b: rgba[2] / a,
                        a,
                    }
                    .into()
                } else {
                    gpui::transparent_black()
                };
            }
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_tab_prioritizes_password_and_shows_completed_exit_status() {
        let t = Theme {
            dark: true,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: true,
            reduce_transparency: false,
        };
        let mut info: Info = serde_json::from_value(serde_json::json!({
            "terminal": "local", "name": "Build", "busy": true,
            "cols": 100, "rows": 30, "agentAsks": true
        }))
        .unwrap();
        let mark = Mark::terminal(&info, t);
        assert_eq!(mark.control, Control::Asks);
        assert_eq!(mark.dot, Some(t.c("status-dot-live")));
        info.waiting_password = true;
        let mark = Mark::terminal(&info, t);
        assert_eq!(mark.dot, Some(t.c("status-dot-active")));
        assert!(mark.title(&"Terminal".into()).contains("Password required"));
        info.exit_code = Some(5);
        let mark = Mark::terminal(&info, t);
        assert!(!mark.has_dot());
        assert_eq!(mark.number, Some(("5".into(), t.c("danger"))));
    }
}
