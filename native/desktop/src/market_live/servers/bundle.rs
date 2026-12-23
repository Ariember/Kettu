//! GPUI review & configuration panel for two-step `.mcpb` MCP bundle installation and updates
//! (both Kettu community bundles and local `.mcpb` archives). Matches upstream
//! `bundle-install.tsx`: shows what will run, blocks incompatible bundles with host reasons,
//! lets users pick target agents and fill typed `user_config` fields (including masked secrets,
//! booleans, numbers with min/max bounds, and multi-value lists), and cancels staging on dismiss.

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, Window, div, px};
use gpui_component::input::InputState;
use serde_json::{Map, Value, json};

use crate::Workbench;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, kettu_input, status_pill,
    text_medium, toggle_switch,
};
use crate::host::live as host_live;
use crate::ui::{Theme, col, icon, row};

use super::model::{BundleInputSpec, BundlePlan, PendingKind};
use super::render::section_heading;

impl Workbench {
    /// Initialize GPUI `InputState` / toggle state for a newly staged `.mcpb` `BundlePlan`.
    pub(super) fn prepare_bundle_form_inputs(
        &mut self,
        plan: &BundlePlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        self.live_market.servers.bundle_inputs.clear();
        self.live_market.servers.bundle_list_inputs.clear();
        self.live_market.servers.bundle_bool_values.clear();
        self.live_market.servers.bundle_error = None;
        self.live_market.servers.install_agents_all = true;
        self.live_market.servers.install_agents_selected =
            plan.available_agents.iter().map(|a| a.id.clone()).collect();

        for input in &plan.inputs {
            let seed = input
                .previous_value
                .clone()
                .or_else(|| {
                    if input.secret {
                        None
                    } else {
                        input.default_value.clone()
                    }
                })
                .unwrap_or_default();

            if input.input_type == "boolean" {
                self.live_market
                    .servers
                    .bundle_bool_values
                    .insert(input.key.clone(), seed == "true");
                continue;
            }

            if input.multiple && !input.secret {
                let initial_rows: Vec<String> = if seed.is_empty() {
                    vec![String::new()]
                } else {
                    seed.split('\n').map(str::to_owned).collect()
                };
                let mut entities = Vec::with_capacity(initial_rows.len());
                for row_val in initial_rows {
                    let ph = bundle_input_placeholder(input, t);
                    let ent = cx.new(|cx| {
                        let mut st = InputState::new(window, cx).placeholder(ph);
                        if !row_val.is_empty() {
                            st.set_value(row_val, window, cx);
                        }
                        st
                    });
                    entities.push(ent);
                }
                self.live_market
                    .servers
                    .bundle_list_inputs
                    .insert(input.key.clone(), entities);
                continue;
            }

            let ph = bundle_input_placeholder(input, t);
            let masked = input.secret;
            let ent = cx.new(|cx| {
                let mut st = InputState::new(window, cx).placeholder(ph);
                if masked {
                    st = st.masked(true);
                } else if !seed.is_empty() {
                    st.set_value(seed, window, cx);
                }
                st
            });
            self.live_market
                .servers
                .bundle_inputs
                .insert(input.key.clone(), ent);
        }
    }

    pub(super) fn cancel_staged_bundle(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self
            .live_market
            .servers
            .bundle_plan
            .as_ref()
            .and_then(|p| p.handle.clone())
        {
            self.send_servers_action(
                json!({
                    "action": "servers.bundleCancel",
                    "handle": handle,
                }),
                PendingKind::BundleCancel,
                cx,
            );
        }
        self.live_market.servers.clear_bundle_state();
    }

    pub(super) fn render_bundle_panel(&self, _narrow: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let busy = self.live_market.servers.is_mutating();
        let Some(plan) = self.live_market.servers.bundle_plan.clone() else {
            return card_surface(t).p(px(18.)).child(
                row()
                    .gap(px(8.))
                    .child(icon("RefreshIcon", 15., t.c("shell-muted")))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr("Preparing MCP bundle…", "正在校验并解压 MCP 扩展包…")),
                    ),
            );
        };

        if let Some(reason) = plan.blocked.clone() {
            return card_surface(t)
                .p(px(18.))
                .gap(px(12.))
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .child(section_heading(
                            if t.zh {
                                format!("无法安装 {}", plan.name)
                            } else {
                                format!("Cannot install {}", plan.name)
                            },
                            t,
                        ))
                        .child(status_pill(t, t.tr("Blocked", "已阻止"), PillTone::Bad)),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .text_color(t.c("tone-red"))
                        .child(reason),
                )
                .child(
                    row().justify_end().child(
                        button_base(
                            "srv-bun-blocked-close",
                            t.tr("Close", "关闭"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dismiss_bundle_panel(cx);
                        })),
                    ),
                );
        }

        let runs_display = if plan.bundle_type == "node" && plan.runs.starts_with("node ") {
            let prefix = t.tr("Bundled Node.js", "内置 Node.js");
            format!("{prefix} · {}", &plan.runs[5..])
        } else {
            plan.runs.clone()
        };

        let title_str = if plan.update {
            if t.zh {
                format!("更新 {} · v{}", plan.name, plan.version)
            } else {
                format!("Update {} · v{}", plan.name, plan.version)
            }
        } else if t.zh {
            format!("安装 {} · v{}", plan.name, plan.version)
        } else {
            format!("Install {} · v{}", plan.name, plan.version)
        };

        let source_pill = if plan.source == "local" {
            t.tr("Local .mcpb", "本地 .mcpb")
        } else {
            t.tr("Community .mcpb", "社区 .mcpb")
        };

        let mut card = card_surface(t)
            .p(px(18.))
            .gap(px(14.))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(section_heading(title_str, t))
                    .child(status_pill(t, source_pill, PillTone::Info)),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "This MCP server will run with your account permissions. Review the command before installing.",
                        "该 MCP 服务器将以你的账户权限运行，安装前请确认将执行的命令。",
                    )),
            )
            .child(
                col()
                    .w_full()
                    .gap(px(4.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(7.))
                    .bg(t.c("bg-code-block"))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.c("shell-faint"))
                            .child(t.tr("Command to run", "将运行的命令")),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.))
                            .text_color(t.c("shell-ink"))
                            .child(runs_display),
                    ),
            );

        // Agent picker on fresh install (updates preserve existing agent assignments).
        if !plan.update && !plan.available_agents.is_empty() {
            let agents_all = self.live_market.servers.install_agents_all;
            let mut pills = row().flex_wrap().gap(px(6.));
            for (idx, agent) in plan.available_agents.iter().enumerate() {
                let picked = agents_all
                    || self
                        .live_market
                        .servers
                        .install_agents_selected
                        .contains(&agent.id);
                let aid = agent.id.clone();
                pills = pills.child(
                    row()
                        .id(("srv-bun-agent", idx))
                        .h(px(28.))
                        .px(px(10.))
                        .gap(px(6.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .bg(if picked {
                            t.c("control-on-tint")
                        } else {
                            t.c("bg-subtle")
                        })
                        .border_1()
                        .border_color(if picked {
                            t.c("control-on")
                        } else {
                            t.c("border-subtle")
                        })
                        .text_size(px(12.))
                        .text_color(if picked {
                            t.c("control-on")
                        } else {
                            t.c("shell-muted")
                        })
                        .child(icon(host_live::mark(&agent.id), 13., t.c("shell-ink")))
                        .child(agent.name.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.live_market.servers.install_agents_all {
                                this.live_market.servers.install_agents_all = false;
                            }
                            let set = &mut this.live_market.servers.install_agents_selected;
                            if set.contains(&aid) {
                                if set.len() > 1 {
                                    set.remove(&aid);
                                }
                            } else {
                                set.insert(aid.clone());
                            }
                            cx.notify();
                        })),
                );
            }
            card = card.child(
                col()
                    .gap(px(8.))
                    .child(
                        row()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(text_medium(t.tr("Who can use it", "适用智能体")))
                                    .text_color(t.c("shell-ink"))
                                    .child(t.tr("Who can use it", "适用智能体")),
                            )
                            .child(
                                button_base(
                                    "srv-bun-agents-all",
                                    if agents_all {
                                        t.tr("All agents ✓", "全部智能体 ✓")
                                    } else {
                                        t.tr("Select all", "全选")
                                    },
                                    None,
                                    if agents_all {
                                        BtnVariant::SolidInk
                                    } else {
                                        BtnVariant::Secondary
                                    },
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_market.servers.install_agents_all =
                                            !this.live_market.servers.install_agents_all;
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(pills),
            );
        }

        // Typed manifest user_config fields.
        if !plan.inputs.is_empty() {
            let mut fields = col().gap(px(12.));
            for (idx, input) in plan.inputs.iter().enumerate() {
                fields = fields.child(self.render_bundle_input_field(idx, input, cx));
            }
            card = card.child(fields);
        }

        if let Some(err) = self.live_market.servers.bundle_error.clone() {
            card = card.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("tone-red"))
                    .child(err),
            );
        }

        let plan_submit = plan.clone();
        let can_submit = plan.can_mutate && plan.handle.is_some() && !busy;
        card.child(
            row()
                .w_full()
                .justify_end()
                .gap(px(8.))
                .child(
                    button_base(
                        "srv-bun-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dismiss_bundle_panel(cx);
                    })),
                )
                .child(
                    button_base(
                        "srv-bun-submit",
                        if busy {
                            if plan.update {
                                t.tr("Updating…", "更新中…")
                            } else {
                                t.tr("Installing…", "安装中…")
                            }
                        } else if plan.update {
                            t.tr("Update", "更新")
                        } else {
                            t.tr("Add & check", "添加并检查")
                        },
                        Some("PlugSocketIcon"),
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(!can_submit, |el| el.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !can_submit {
                            return;
                        }
                        this.submit_bundle_commit(&plan_submit, cx);
                    })),
                ),
        )
    }

    fn render_bundle_input_field(
        &self,
        idx: usize,
        input: &BundleInputSpec,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let required_now = input.required && !input.kept_in_store;
        let hint = if !input.description.is_empty() {
            input.description.clone()
        } else if input.kept_in_store {
            t.tr(
                "Saved in key store. Leave blank to keep the existing value.",
                "密钥库已有保存值，留空则保留原值。",
            )
            .to_owned()
        } else if input.secret {
            t.tr(
                "Stored encrypted in the key store.",
                "将加密保存在密钥库中。",
            )
            .to_owned()
        } else if input.multiple {
            t.tr("One value per row.", "每行填写一个值。").to_owned()
        } else if input.input_type == "number" {
            match (input.min, input.max) {
                (Some(lo), Some(hi)) => format!("{lo} – {hi}"),
                (Some(lo), None) => format!("≥ {lo}"),
                (None, Some(hi)) => format!("≤ {hi}"),
                (None, None) => t.tr("Numeric value", "数字值").to_owned(),
            }
        } else if input.input_type == "directory" {
            t.tr("Absolute folder path.", "填写文件夹绝对路径。")
                .to_owned()
        } else if input.input_type == "file" {
            t.tr("Absolute file path.", "填写文件绝对路径。").to_owned()
        } else {
            String::new()
        };

        let header = row()
            .gap(px(6.))
            .flex_wrap()
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-ink"))
                    .child(input.title.clone()),
            )
            .child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(11.))
                    .text_color(t.c("shell-faint"))
                    .child(input.key.clone()),
            )
            .when(required_now, |el| {
                el.child(status_pill(t, t.tr("Required", "必填"), PillTone::Warn))
            })
            .when(input.secret, |el| {
                el.child(status_pill(t, t.tr("Secret", "密钥"), PillTone::Info))
            })
            .when(input.kept_in_store, |el| {
                el.child(status_pill(t, t.tr("Saved", "已保存"), PillTone::Ok))
            });

        if input.input_type == "boolean" {
            let checked = self
                .live_market
                .servers
                .bundle_bool_values
                .get(&input.key)
                .copied()
                .unwrap_or(false);
            let key = input.key.clone();
            return row()
                .w_full()
                .justify_between()
                .gap(px(12.))
                .child(
                    col()
                        .flex_1()
                        .gap(px(2.))
                        .child(header)
                        .when(!hint.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-faint"))
                                    .child(hint),
                            )
                        }),
                )
                .child(
                    toggle_switch(("srv-bun-bool", idx), checked, t).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let cur = this
                                .live_market
                                .servers
                                .bundle_bool_values
                                .get(&key)
                                .copied()
                                .unwrap_or(false);
                            this.live_market
                                .servers
                                .bundle_bool_values
                                .insert(key.clone(), !cur);
                            cx.notify();
                        },
                    )),
                );
        }

        if input.multiple && !input.secret {
            let mut list_col = col().gap(px(6.)).child(header);
            if let Some(entities) = self
                .live_market
                .servers
                .bundle_list_inputs
                .get(&input.key)
                .cloned()
            {
                let count = entities.len();
                for (row_idx, ent) in entities.into_iter().enumerate() {
                    let key_rm = input.key.clone();
                    list_col = list_col.child(
                        row()
                            .w_full()
                            .gap(px(6.))
                            .child(div().flex_1().child(kettu_input(&ent, None, false, 32., t)))
                            .when(count > 1, |el| {
                                el.child(
                                    button_base(
                                        ("srv-bun-list-rm", idx * 100 + row_idx),
                                        "−",
                                        None,
                                        BtnVariant::Ghost,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if let Some(vec) = this
                                                .live_market
                                                .servers
                                                .bundle_list_inputs
                                                .get_mut(&key_rm)
                                                && row_idx < vec.len()
                                                && vec.len() > 1
                                            {
                                                vec.remove(row_idx);
                                                cx.notify();
                                            }
                                        },
                                    )),
                                )
                            }),
                    );
                }
            }
            let key_add = input.key.clone();
            let input_clone = input.clone();
            list_col = list_col.child(
                row().child(
                    button_base(
                        ("srv-bun-list-add", idx),
                        t.tr("Add value", "添加一项"),
                        Some("PlusSignIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let ph = bundle_input_placeholder(&input_clone, this.theme);
                        let ent = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
                        this.live_market
                            .servers
                            .bundle_list_inputs
                            .entry(key_add.clone())
                            .or_default()
                            .push(ent);
                        cx.notify();
                    })),
                ),
            );
            if !hint.is_empty() {
                list_col = list_col.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("shell-faint"))
                        .child(hint),
                );
            }
            return list_col;
        }

        let mut field = col().gap(px(5.)).child(header);
        if let Some(ent) = self.live_market.servers.bundle_inputs.get(&input.key) {
            field = field.child(kettu_input(ent, None, false, 32., t));
        }
        if !hint.is_empty() {
            field = field.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("shell-faint"))
                    .child(hint),
            );
        }
        field
    }

    fn dismiss_bundle_panel(&mut self, cx: &mut Context<Self>) {
        let was_local = matches!(
            self.live_market.servers.target,
            Some(super::model::ActiveTarget::LocalBundle)
        );
        self.cancel_staged_bundle(cx);
        if was_local {
            self.close_market_servers(cx);
        } else {
            self.live_market.servers.active_panel = None;
            cx.notify();
        }
    }

    fn submit_bundle_commit(&mut self, plan: &BundlePlan, cx: &mut Context<Self>) {
        let t = self.theme;
        let Some(handle) = plan.handle.clone() else {
            return;
        };

        let mut values_map = Map::new();
        for input in &plan.inputs {
            let val = if input.input_type == "boolean" {
                let on = self
                    .live_market
                    .servers
                    .bundle_bool_values
                    .get(&input.key)
                    .copied()
                    .unwrap_or(false);
                if on {
                    "true".to_owned()
                } else {
                    "false".to_owned()
                }
            } else if input.multiple && !input.secret {
                self.live_market
                    .servers
                    .bundle_list_inputs
                    .get(&input.key)
                    .map(|vec| {
                        vec.iter()
                            .map(|e| e.read(cx).value().trim().to_owned())
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default()
            } else {
                self.live_market
                    .servers
                    .bundle_inputs
                    .get(&input.key)
                    .map(|e| e.read(cx).value().trim().to_owned())
                    .unwrap_or_default()
            };

            if input.required
                && val.is_empty()
                && !input.kept_in_store
                && input.default_value.as_deref().unwrap_or("").is_empty()
            {
                self.live_market.servers.bundle_error = Some(if t.zh {
                    format!("请填写必填项：{}", input.title)
                } else {
                    format!("Required field missing: {}", input.title)
                });
                cx.notify();
                return;
            }

            if !val.is_empty() && input.input_type == "number" {
                let parts: Vec<&str> = if input.multiple && !input.secret {
                    val.split('\n').collect()
                } else {
                    vec![val.as_str()]
                };
                for part in parts {
                    let parsed = part.parse::<f64>();
                    let ok = parsed.is_ok_and(|n| {
                        n.is_finite()
                            && input.min.is_none_or(|lo| n >= lo)
                            && input.max.is_none_or(|hi| n <= hi)
                    });
                    if !ok {
                        self.live_market.servers.bundle_error = Some(if t.zh {
                            format!("数值超出范围或无效：{}", input.title)
                        } else {
                            format!("Invalid number for {}", input.title)
                        });
                        cx.notify();
                        return;
                    }
                }
            }

            if !val.is_empty() || input.input_type == "boolean" {
                values_map.insert(input.key.clone(), Value::String(val));
            }
        }

        self.live_market.servers.bundle_error = None;
        let mut payload = Map::new();
        payload.insert("action".into(), json!("servers.bundleCommit"));
        payload.insert("handle".into(), json!(handle));
        payload.insert("confirm".into(), json!(true));
        if !plan.update {
            let agents_val = if self.live_market.servers.install_agents_all
                || self.live_market.servers.install_agents_selected.is_empty()
            {
                json!("all")
            } else {
                json!(
                    self.live_market
                        .servers
                        .install_agents_selected
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                )
            };
            payload.insert("agents".into(), agents_val);
        }
        payload.insert("values".into(), Value::Object(values_map));

        self.send_servers_action(Value::Object(payload), PendingKind::BundleCommit, cx);
        cx.notify();
    }
}

fn bundle_input_placeholder(input: &BundleInputSpec, t: Theme) -> &'static str {
    if input.kept_in_store {
        t.tr("Leave blank to keep saved value…", "留空以保留已保存值…")
    } else if input.secret {
        t.tr("Enter secret value…", "输入密钥值…")
    } else if input.input_type == "directory" {
        t.tr("/path/to/folder", "文件夹路径")
    } else if input.input_type == "file" {
        t.tr("/path/to/file", "文件路径")
    } else if input.input_type == "number" {
        t.tr("Enter number…", "输入数字…")
    } else {
        t.tr("Enter value…", "输入配置值…")
    }
}
