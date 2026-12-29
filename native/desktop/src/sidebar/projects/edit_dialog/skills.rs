use super::*;
use crate::sidebar::projects::project_error_label;
use serde::Deserialize;
use std::rc::Rc;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Managed {
    id: String,
    title: String,
    description: String,
    scope: String,
    active: bool,
    can_toggle: bool,
    plugin_disabled: bool,
}

#[derive(Deserialize)]
struct Local {
    name: String,
    description: String,
    folder: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SkillsReply {
    action: String,
    path: String,
    managed: Vec<Managed>,
    managed_supported: bool,
    own: Option<Vec<Local>>,
    own_supported: bool,
}

pub(crate) struct ProjectSkills {
    pub(super) input: Entity<InputState>,
    pub(crate) token: Option<u32>,
    pub(crate) error: Option<String>,
    loaded: bool,
    managed_supported: bool,
    own_supported: bool,
    managed: Rc<Vec<Managed>>,
    own: Rc<Vec<Local>>,
    scroll: gpui::UniformListScrollHandle,
}

impl ProjectSkills {
    pub(super) fn count(&self) -> Option<usize> {
        self.loaded
            .then(|| self.own.len() + self.managed.iter().filter(|s| s.active).count())
    }

    pub(crate) fn receive(
        &mut self,
        path: &str,
        expected: &str,
        result: Result<serde_json::Value, String>,
        t: Theme,
    ) {
        self.token = None;
        let parsed = result
            .and_then(|v| {
                serde_json::from_value::<SkillsReply>(v).map_err(|_| "request_failed".to_owned())
            })
            .and_then(|reply| {
                if reply.path == path
                    && reply.action == expected
                    && (expected == "toggleSkills" || reply.own.is_some())
                {
                    Ok(reply)
                } else {
                    Err("conflict".to_owned())
                }
            });
        match parsed {
            Ok(mut reply) => {
                if let Some(own) = reply.own {
                    self.own = Rc::new(own);
                    self.own_supported = reply.own_supported;
                }
                // Keep the same row under the pointer when its switch changes scope.
                if self.loaded {
                    let order: std::collections::HashMap<_, _> = self
                        .managed
                        .iter()
                        .enumerate()
                        .map(|(i, row)| (row.id.as_str(), i))
                        .collect();
                    reply.managed.sort_by_key(|row| {
                        order.get(row.id.as_str()).copied().unwrap_or(usize::MAX)
                    });
                }
                self.managed = Rc::new(reply.managed);
                self.managed_supported = reply.managed_supported;
                self.loaded = true;
                self.error = None;
            }
            Err(code) => self.error = Some(project_error_label(&code, t).to_owned()),
        }
    }
}

impl Workbench {
    pub(super) fn new_project_skills_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (ProjectSkills, Subscription) {
        let placeholder = self.theme.tr("Search skills", "搜索技能");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(d) = &this.sidebar.projects.edit_dialog
            {
                d.skills.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                cx.notify();
            }
        });
        (
            ProjectSkills {
                input,
                token: None,
                error: None,
                loaded: false,
                managed_supported: false,
                own_supported: false,
                managed: Rc::new(Vec::new()),
                own: Rc::new(Vec::new()),
                scroll: gpui::UniformListScrollHandle::new(),
            },
            sub,
        )
    }

    pub(super) fn render_project_skills_page(
        &self,
        d: &EditProjectDialogState,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let state = &d.skills;
        let busy = state.token.is_some() || d.saving;
        let mut body = col()
            .w_full()
            .gap(px(8.))
            .text_size(px(12.))
            .text_color(t.c("shell-muted"));
        if let Some(message) = &state.error {
            let path = d.path.clone();
            body = body.child(
                row()
                    .gap(px(8.))
                    .w_full()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_color(t.c("danger"))
                            .child(message.clone()),
                    )
                    .child(
                        button_base(
                            "edit-project-skills-retry",
                            t.tr("Retry", "重试"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.load_live_project_skills(&path, cx)
                            }))
                        }),
                    ),
            );
        }
        if !state.loaded {
            return body.when(state.token.is_some(), |el| {
                el.child(t.tr("Loading skills…", "正在加载技能…"))
            });
        }
        let query = state.input.read(cx).value().trim().to_lowercase();
        let matches = |title: &str, description: &str| {
            query.is_empty()
                || title.to_lowercase().contains(&query)
                || description.to_lowercase().contains(&query)
        };
        let managed = state.managed.clone();
        let own = state.own.clone();
        let mut rows = Vec::new();
        let mut on = Vec::new();
        let mut off = Vec::new();
        for (i, item) in managed.iter().enumerate() {
            if matches(&item.title, &item.description) {
                rows.push((true, i));
                if item.can_toggle {
                    if item.active {
                        on.push(item.id.clone());
                    } else {
                        off.push(item.id.clone());
                    }
                }
            }
        }
        for (i, item) in own.iter().enumerate() {
            if matches(&item.name, &item.description) || item.folder.to_lowercase().contains(&query)
            {
                rows.push((false, i));
            }
        }
        let enable = on.is_empty();
        let ids = if enable { off } else { on };
        let path = d.path.clone();
        let label = if enable {
            t.tr("Enable all", "全部启用")
        } else {
            t.tr("Disable all", "全部停用")
        };
        body = body.child(
            row()
                .w_full()
                .gap(px(8.))
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(&state.input)
                            .id("edit-project-skills-query")
                            .aria_label(t.tr("Search skills", "搜索技能"))
                            .h(px(30.)),
                    ),
                )
                .when(!ids.is_empty(), |r| {
                    r.child(
                        button_base(
                            "edit-project-skill-bulk",
                            label,
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .when(busy, |el| el.opacity(0.45))
                        .when(!busy, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.request_live_project_skills(&path, Some((&ids, enable)), cx)
                            }))
                        }),
                    )
                }),
        );
        if !state.own_supported {
            body = body.child(t.tr(
                "This host cannot list skills in the project folder.",
                "此主机不支持列出项目文件夹内的技能。",
            ));
        }
        if !state.managed_supported {
            body = body.child(t.tr(
                "The skill library is unavailable on this host.",
                "此主机的技能库不可用。",
            ));
        }
        if rows.is_empty() {
            body = body.child(div().p(px(12.)).child(if query.is_empty() {
                t.tr("No skills here yet.", "此项目暂无技能。")
            } else {
                t.tr("No matching skills.", "没有匹配的技能。")
            }));
        } else {
            let path = d.path.clone();
            let count = rows.len();
            let list = gpui::uniform_list(
                "edit-project-skill-rows",
                count,
                cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|index| {
                            let (library, i) = rows[index];
                            let (name, hint) = if library {
                                let s = &managed[i];
                                (s.title.clone(), s.description.clone())
                            } else {
                                let s = &own[i];
                                (s.name.clone(), s.folder.clone())
                            };
                            let mut entry = row()
                                .w_full()
                                .h(px(54.))
                                .px(px(8.))
                                .gap(px(8.))
                                .border_b_1()
                                .border_color(t.c("border-subtle"))
                                .child(icon(
                                    if library {
                                        "SparklesIcon"
                                    } else {
                                        "Folder01Icon"
                                    },
                                    15.,
                                    t.c("shell-muted"),
                                ))
                                .child(
                                    col()
                                        .min_w_0()
                                        .flex_1()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .truncate()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("shell-ink"))
                                                .child(name),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(t.c("shell-muted"))
                                                .child(hint),
                                        ),
                                );
                            if library {
                                let skill = &managed[i];
                                let id = skill.id.clone();
                                let path = path.clone();
                                let enabled = !skill.active;
                                let mut toggle = toggle_switch(
                                    ("edit-project-skill-toggle", i),
                                    skill.active,
                                    t,
                                );
                                if busy || !skill.can_toggle {
                                    toggle = toggle.opacity(0.45).cursor_default();
                                    if !skill.can_toggle {
                                        let reason = if skill.plugin_disabled {
                                            t.tr("Enable this plugin first.", "请先启用所属插件。")
                                        } else {
                                            t.tr(
                                                "Enable this skill in Marketplace first.",
                                                "请先在市场中启用此技能。",
                                            )
                                        };
                                        toggle = toggle.tooltip(move |window, cx| {
                                            Tooltip::new(reason).build(window, cx)
                                        });
                                    }
                                } else {
                                    toggle = toggle.on_click(cx.listener(move |this, _, _, cx| {
                                        this.request_live_project_skills(
                                            &path,
                                            Some((std::slice::from_ref(&id), enabled)),
                                            cx,
                                        );
                                    }));
                                }
                                entry = entry
                                    .child(status_pill(
                                        t,
                                        scope_pill_label(&skill.scope, t),
                                        scope_pill_tone(&skill.scope),
                                    ))
                                    .child(toggle);
                            } else {
                                entry = entry.child(status_pill(
                                    t,
                                    t.tr("Project folder", "项目文件夹"),
                                    PillTone::Neutral,
                                ));
                            }
                            entry
                        })
                        .collect()
                }),
            )
            .track_scroll(&state.scroll)
            .w_full()
            .h(px(54. * count.min(5) as f32));
            body = body.child(list);
        }
        body.child(
            row()
                .id("edit-project-manage-skills")
                .role(Role::Button)
                .aria_label(t.tr("Manage skills", "管理技能"))
                .cursor_pointer()
                .rounded(px(6.))
                .w_full()
                .px(px(8.))
                .py(px(6.))
                .gap(px(8.))
                .hover(|el| el.bg(t.c("bg-hover")))
                .child(icon("SparklesIcon", 14., t.c("shell-muted")))
                .child(
                    div()
                        .flex_1()
                        .child(t.tr("Manage skills in Marketplace", "在市场中管理技能")),
                )
                .child(icon("ArrowUpRight01Icon", 12., t.c("shell-muted")))
                .when(!busy, |el| {
                    el.on_click(cx.listener(|this, _, window, cx| {
                        this.close_edit_project_dialog(cx);
                        this.catalog.market_space = MarketSpace::Installed;
                        this.catalog.discover_kind = MarketKindFilter::Skills;
                        this.catalog.market_view = MarketSubView::Directory;
                        this.navigate(Page::Marketplace, window, cx);
                        this.open_market_skills_page(window, cx);
                    }))
                }),
        )
    }
}
