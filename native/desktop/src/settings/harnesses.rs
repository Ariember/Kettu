//! Harness catalog. Installation belongs to a program, independent of whether
//! the user has registered any agent accounts for it.
use super::{
    SectionId, SubPage,
    agents_page::{agent_tile, render_agent_task_confirm_card, render_host_cli_toolbar},
    controls::{
        PillTone, card, danger_btn, empty_state_card, first_group_head, ghost_btn, group_head,
        nav_row, page_header, primary_btn, secondary_btn, setting_row, status_pill, subpage_header,
        switch_btn,
    },
};
use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, Role, SharedString, Subscription, Window, div,
    prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Harness {
    pub(super) id: String,
    pub(super) name: String,
    state: String,
    pub(super) installed: bool,
    pub(super) version: Option<String>,
    package_name: Option<String>,
    package_installed: bool,
    sdk: bool,
    command: Option<String>,
    on_path: bool,
    pub(super) custom_program: bool,
    #[serde(default)]
    pub(super) can_choose_program: bool,
    #[serde(default)]
    kettu_copy: bool,
    #[serde(default)]
    program_method: Option<String>,
    #[serde(default)]
    has_unused_program: bool,
    #[serde(default)]
    pub(super) missing_custom_program: bool,
    #[serde(default)]
    pub(super) has_found_program: bool,
    can_remove_program: bool,
    managed: bool,
    auto_update: Option<bool>,
    can_install: bool,
    can_update: bool,
    can_update_cli: bool,
    update_version: Option<String>,
    checked: bool,
    task_state: Option<String>,
    updating: bool,
    warning: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Operation {
    Install,
    UpdateCli,
    Reinstall,
    Uninstall,
}

#[derive(Default)]
pub(crate) struct State {
    pub(super) filter: Option<Entity<InputState>>,
    filter_watch: Option<Subscription>,
    confirmation: Option<(String, Operation)>,
    remove_program: bool,
    advanced: bool,
    preview_installed: BTreeMap<String, bool>,
    preview_automatic: BTreeMap<String, bool>,
}

impl State {
    pub(super) fn mount_filter(
        &mut self,
        section: SectionId,
        t: Theme,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        if section != SectionId::Harnesses {
            self.filter = None;
            self.filter_watch = None;
        } else if self.filter.is_none() {
            let input = cx.new(|cx| {
                InputState::new(window, cx).placeholder(t.setting("harnesses.searchPlaceholder"))
            });
            self.filter_watch = Some(cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }));
            self.filter = Some(input);
        }
    }

    pub(super) fn cancel(&mut self) -> bool {
        self.remove_program = false;
        self.confirmation.take().is_some()
    }
    pub(super) fn registered(&mut self, id: &str) {
        self.preview_installed.entry(id.to_owned()).or_insert(true);
    }

    pub(super) fn clear_detail(&mut self) {
        self.cancel();
        self.advanced = false;
    }
}

pub(super) const PREVIEW_PROGRAMS: &[(&str, &str)] = &[
    ("claude-code", "Claude Code"),
    ("codex", "Codex"),
    ("antigravity", "Google Antigravity"),
    ("opencode", "OpenCode"),
    ("pi", "Pi"),
    ("cline", "Cline"),
    ("gemini", "Gemini CLI"),
    ("copilot", "GitHub Copilot"),
];

pub(super) fn previews(this: &Workbench) -> Vec<Harness> {
    programs(&this.settings)
}

pub(super) fn programs(settings: &super::Settings) -> Vec<Harness> {
    PREVIEW_PROGRAMS
        .iter()
        .copied()
        .map(|(id, name)| {
            let profile = settings.preview_agents.iter().find(|a| a.harness_id == id);
            let state = &settings.harness;
            let installed = state
                .preview_installed
                .get(id)
                .copied()
                .unwrap_or(profile.is_some());
            Harness {
                id: id.into(),
                name: name.into(),
                installed,
                version: profile
                    .filter(|p| installed && !p.version.is_empty())
                    .map(|a| a.version.to_owned()),
                auto_update: installed
                    .then(|| state.preview_automatic.get(id).copied().unwrap_or(true)),
                command: Some(id.into()),
                on_path: installed,
                can_choose_program: true,
                can_install: !installed,
                checked: installed,
                ..Default::default()
            }
        })
        .collect()
}

fn account_names(this: &Workbench, id: &str) -> Vec<String> {
    if this.live.is_none() {
        return this
            .settings
            .preview_agents
            .iter()
            .filter(|a| a.harness_id == id)
            .map(|a| a.name.clone())
            .collect();
    }
    this.live_settings
        .agents_overview
        .iter()
        .flat_map(|o| &o.agents)
        .filter(|a| a.harness_id == id)
        .map(|a| a.name.clone())
        .collect()
}

impl Harness {
    fn title(&self, t: Theme, key: &str) -> String {
        t.setting(key).replace("{{name}}", &self.name)
    }
    fn summary(&self, t: Theme, count: usize) -> String {
        if self.task_state.as_deref() == Some("running") {
            return if self.updating {
                t.setting("agents.update.updating")
            } else {
                t.setting("agents.install.installing")
            }
            .to_owned();
        }
        if !self.installed {
            return if self.sdk {
                t.setting("agents.installsOnFirstUse").into()
            } else {
                self.title(t, "harnesses.missingLine")
            };
        }
        let mut parts = Vec::new();
        if let Some(version) = &self.version {
            parts.push(version.clone());
        }
        if self.sdk && !self.package_installed {
            parts.push(t.setting("harnesses.sdkOnFirstUse").into());
        }
        if count > 0 {
            let key = if count == 1 && !t.zh {
                "harnesses.agentCount_one"
            } else {
                "harnesses.agentCount_other"
            };
            parts.push(t.setting(key).replace("{{count}}", &count.to_string()));
        }
        parts.join(" · ")
    }
}

fn request(this: &mut Workbench, id: &str, op: Operation, cx: &mut Context<Workbench>) {
    this.settings.harness.confirmation = Some((id.to_owned(), op));
    this.settings.harness.remove_program = false;
    cx.notify();
}

fn action(this: &Workbench, h: &Harness, idx: usize, cx: &mut Context<Workbench>) -> AnyElement {
    let t = this.theme;
    let id = h.id.clone();
    let local = this.live_settings.agents_extra.running_task_for(&id);
    let status = h.task_state.as_deref();
    if local.is_some() || status == Some("running") || status == Some("failed") {
        let running = local.is_some() || status == Some("running");
        let updating = local.map_or(h.updating, |task| task.is_update);
        let label = if running {
            t.tr("Cancel", "取消")
        } else {
            t.setting("agents.task.dismiss")
        };
        return row()
            .gap(px(6.))
            .when(!running, |el| {
                el.child(status_pill(
                    t,
                    PillTone::Warning,
                    if updating {
                        t.setting("agents.update.failedTitle")
                    } else {
                        t.setting("agents.install.failedTitle")
                    },
                ))
            })
            .child(ghost_btn(
                t,
                ("harness-cancel", idx),
                label,
                cx,
                move |this, _, cx| {
                    this.cancel_live_agent_task(
                        &id,
                        if running { "running" } else { "failed" },
                        updating,
                        cx,
                    );
                },
            ))
            .into_any_element();
    }
    if h.can_install || h.can_update || h.can_update_cli {
        let install = h.can_install;
        let cli = h.can_update_cli && !h.can_update;
        let label = if install {
            t.setting("agents.install.button").to_owned()
        } else if let Some(version) = &h.update_version {
            t.setting("harnesses.updateTo")
                .replace("{{version}}", version)
        } else {
            t.setting("agents.update.button").to_owned()
        };
        return secondary_btn(
            t,
            ("harness-task", idx),
            &label,
            None,
            cx,
            move |this, _, cx| {
                if this.live_settings.agents_extra.has_running_task() {
                    return;
                }
                if this.live.is_none() {
                    request(this, &id, Operation::Install, cx);
                } else if install {
                    this.open_live_agent_install_confirm(&id, cx);
                } else if cli {
                    request(this, &id, Operation::UpdateCli, cx);
                } else {
                    this.open_live_agent_update_confirm(&id, cx);
                }
            },
        )
        .into_any_element();
    }
    if let Some(warning) = &h.warning {
        let label = if warning == "broken" {
            t.setting("harnesses.versionWarning.pillBroken")
        } else {
            t.setting("harnesses.versionWarning.pillUnsupported")
        };
        return status_pill(t, PillTone::Warning, label).into_any_element();
    }
    if let Some(version) = &h.update_version {
        return status_pill(
            t,
            PillTone::Warning,
            &t.setting("harnesses.versionOut")
                .replace("{{version}}", version),
        )
        .into_any_element();
    }
    if h.checked || h.installed {
        let title = if h.checked {
            t.setting("agents.update.upToDate")
        } else {
            t.setting("harnesses.groups.installed")
        };
        return div()
            .id(("harness-state", idx))
            .aria_label(title)
            .size(px(7.))
            .rounded_full()
            .bg(t.c("code-success"))
            .into_any_element();
    }
    div().into_any_element()
}

fn confirm(this: &Workbench, h: &Harness, op: Operation, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let remove = this.settings.harness.remove_program;
    let (title, desc, button) = match op {
        Operation::Uninstall => (
            h.title(t, "harnesses.uninstall.title"),
            h.title(t, "harnesses.uninstall.body"),
            t.setting("harnesses.uninstall.button"),
        ),
        Operation::Reinstall => (
            t.setting("agents.reinstall").to_owned(),
            t.setting("harnesses.reinstallBody").to_owned(),
            t.setting("agents.reinstall"),
        ),
        Operation::Install => (
            h.title(t, "harnesses.install.title"),
            h.title(t, "harnesses.install.bodyPlain"),
            t.setting("agents.install.button"),
        ),
        Operation::UpdateCli => (
            h.name.clone(),
            t.setting("harnesses.updateTo")
                .replace("{{version}}", h.update_version.as_deref().unwrap_or("")),
            t.setting("agents.update.button"),
        ),
    };
    let id = h.id.clone();
    let perform = move |this: &mut Workbench, _: &mut gpui::Window, cx: &mut Context<Workbench>| {
        this.settings.harness.cancel();
        if this.live.is_none() {
            this.settings
                .harness
                .preview_installed
                .insert(id.clone(), op != Operation::Uninstall);
            this.settings.open_section(SectionId::Harnesses);
            cx.notify();
            return;
        }
        let action = match op {
            Operation::Uninstall => "harnessUninstall",
            Operation::Reinstall => "harnessReinstall",
            Operation::UpdateCli => "harnessUpdateCli",
            Operation::Install => return,
        };
        let mut payload = json!({"action":action,"agentId":id,"confirmed":true});
        if op == Operation::Uninstall {
            payload["removeProgram"] = json!(remove);
        }
        this.run_live_agent_action_for(action, Some(id.clone()), payload, cx);
    };
    let confirm = if op == Operation::Uninstall {
        danger_btn(t, "confirm-harness-action", button, true, cx, perform)
    } else {
        primary_btn(t, "confirm-harness-action", button, None, cx, perform)
    };
    card(t, false)
        .gap(px(10.))
        .p(px(14.))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(desc),
        )
        .when(op == Operation::Uninstall && h.can_remove_program, |el| {
            el.child(
                row()
                    .gap(px(10.))
                    .child(switch_btn(
                        t,
                        "harness-also-remove",
                        remove,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.harness.remove_program =
                                !this.settings.harness.remove_program;
                            cx.notify();
                        },
                    ))
                    .child(t.tr("Also uninstall my own program", "同时卸载本机程序")),
            )
        })
        .child(
            row()
                .justify_end()
                .gap(px(8.))
                .child(secondary_btn(
                    t,
                    "cancel-harness-action",
                    t.tr("Cancel", "取消"),
                    None,
                    cx,
                    |this, _, cx| {
                        this.settings.harness.cancel();
                        cx.notify();
                    },
                ))
                .child(confirm),
        )
}

fn feedback(this: &Workbench, rows: &[Harness], cx: &mut Context<Workbench>) -> Div {
    let mut out = col();
    if let Some((id, op)) = &this.settings.harness.confirmation
        && let Some(h) = rows.iter().find(|h| h.id == *id)
    {
        out = out.child(confirm(this, h, *op, cx));
    }
    if this.live.is_some() && this.live_settings.agents_extra.task_confirm.is_some() {
        out = out.child(render_agent_task_confirm_card(this, cx));
    }
    if this.live_settings.agents_action_token.is_some() {
        out = out.child(
            div()
                .mt(px(10.))
                .text_color(this.theme.c("shell-muted"))
                .child(this.theme.tr("Working…", "处理中…")),
        );
    }
    out
}

fn program_method_label(method: &str, t: Theme) -> &str {
    match method {
        "brew" => "Homebrew",
        "winget" => "WinGet",
        "npm" => "npm",
        "pnpm" => "pnpm",
        "bun" => "bun",
        "yarn" => "yarn",
        "cargo" => "Cargo",
        "pip" => "pip",
        "uv" => "uv",
        "scoop" => "Scoop",
        "choco" => "Chocolatey",
        "native" => t.tr("Native installer", "原生安装器"),
        "script" => t.tr("Install script", "安装脚本"),
        other => other,
    }
}

fn program_description(
    t: Theme,
    h: &Harness,
    custom_program: bool,
    method: Option<&str>,
    kettu_copy: bool,
    has_unused: bool,
) -> String {
    if custom_program {
        t.setting("harnesses.programChosen").to_owned()
    } else if let Some(method) = method {
        t.setting("harnesses.installedWith")
            .replace("{{method}}", program_method_label(method, t))
    } else if h.sdk {
        t.setting("harnesses.programSdk").to_owned()
    } else if kettu_copy {
        t.setting(if has_unused {
            "harnesses.programUnused"
        } else {
            "harnesses.programKettuCopy"
        })
        .to_owned()
    } else if h.managed {
        t.setting("harnesses.programKettu").to_owned()
    } else {
        t.setting("harnesses.programOwn").to_owned()
    }
}

fn plugin_line(t: Theme, plugin: &crate::settings_live::DshPlugin) -> Div {
    let name = plugin.name.as_deref().unwrap_or_default();
    let title = plugin.title.as_deref().unwrap_or(name);
    let mut caption = title.to_owned();
    if title != name && !name.is_empty() {
        caption.push_str(&format!(" ({name})"));
    }
    if let Some(version) = &plugin.version {
        caption.push_str(&format!(" · {version}"));
    }
    let details = [
        plugin.description.as_deref(),
        plugin
            .client_ui
            .then(|| t.setting("harnesses.deepseek.clientUiInline")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let mut badges = row().flex_wrap().gap(px(5.));
    if let Some(status) = plugin.status.as_deref() {
        let (tone, label) = match status {
            "enabled" => (PillTone::Success, "harnesses.deepseek.status.enabled"),
            "disabled" => (PillTone::Neutral, "harnesses.deepseek.status.disabled"),
            _ => (PillTone::Neutral, "harnesses.deepseek.status.installed"),
        };
        badges = badges.child(status_pill(t, tone, t.setting(label)));
    }
    for profile in &plugin.profiles {
        badges = badges.child(status_pill(t, PillTone::Neutral, profile));
    }
    row()
        .gap(px(10.))
        .px(px(16.))
        .py(px(10.))
        .flex_wrap()
        .border_t(px(0.5))
        .border_color(t.c("border-subtle"))
        .child(super::controls::row_label(
            t,
            &caption,
            (!details.is_empty()).then_some(details.as_str()),
        ))
        .child(badges)
}

fn dsh_section(this: &Workbench, h: &Harness, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let page = &this.live_settings.agents_extra.controls.page;
    let epoch = this.settings.scroll_epoch;
    let version = format!(
        "{}:{}:{}",
        h.state,
        h.version.as_deref().unwrap_or_default(),
        h.task_state.as_deref().unwrap_or_default()
    );
    let current = page
        .dsh_key
        .as_ref()
        .is_some_and(|(e, v)| *e == epoch && *v == version);
    if !current && page.dsh_token.is_none() && this.services_ready() {
        let key = version.clone();
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = view.update(cx, |this, cx| {
                if this.settings.scroll_epoch == epoch {
                    this.load_dsh_diagnostics(key, cx);
                }
            });
        });
    }
    let busy = !current || page.dsh_token.is_some();
    let refresh = if busy {
        status_pill(t, PillTone::Neutral, t.tr("Reading…", "读取中…")).into_any_element()
    } else {
        secondary_btn(
            t,
            "dsh-refresh",
            t.tr("Refresh", "刷新"),
            Some("RefreshIcon"),
            cx,
            move |this, _, cx| this.load_dsh_diagnostics(version.clone(), cx),
        )
        .aria_label(t.setting("harnesses.deepseek.refresh"))
        .into_any_element()
    };
    let mut content = col().child(group_head(
        t,
        t.setting("harnesses.deepseek.group"),
        None,
        Some(refresh),
        None,
    ));
    let Some(dsh) = page.dsh.as_ref().filter(|_| current) else {
        return if busy {
            content.child(
                card(t, false).child(
                    col()
                        .p(px(16.))
                        .gap(px(8.))
                        .child(
                            div()
                                .w(px(140.))
                                .h(px(12.))
                                .rounded(px(5.))
                                .bg(t.c("shell-hover")),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(10.))
                                .rounded(px(5.))
                                .bg(t.c("shell-hover")),
                        ),
                ),
            )
        } else {
            content.child(empty_state_card(
                t,
                "AiBrain01Icon",
                t.setting("harnesses.deepseek.unavailableTitle"),
                page.dsh_error
                    .as_deref()
                    .unwrap_or(t.setting("harnesses.deepseek.unavailableBody")),
                None,
            ))
        };
    };
    let hint = match (dsh.supports_presets, dsh.profile_exists) {
        (true, true) => "harnesses.deepseek.profilePresetHint",
        (true, false) => "harnesses.deepseek.profilePresetUninitialized",
        (false, true) => "harnesses.deepseek.profileLegacyHint",
        (false, false) => "harnesses.deepseek.profileLegacyUninitialized",
    };
    let mut active = card(t, false).child(setting_row(
        t,
        "dsh-plugins",
        this.settings.row_state(),
        true,
        t.setting("harnesses.deepseek.profileName"),
        Some(t.setting(hint)),
        status_pill(t, PillTone::Neutral, &dsh.profile),
    ));
    if dsh.active.is_empty() {
        active = active.child(
            div()
                .px(px(16.))
                .py(px(10.))
                .child(super::controls::row_label(
                    t,
                    t.setting("harnesses.deepseek.emptyActiveTitle"),
                    Some(
                        &t.setting("harnesses.deepseek.emptyActiveBody")
                            .replace("{{profile}}", &dsh.profile),
                    ),
                )),
        );
    }
    for plugin in &dsh.active {
        active = active.child(plugin_line(t, plugin));
    }
    content = content.child(active);
    if !dsh.others.is_empty() {
        let mut others = card(t, false);
        for plugin in &dsh.others {
            others = others.child(plugin_line(t, plugin));
        }
        content = content
            .child(group_head(
                t,
                t.setting("harnesses.deepseek.otherProfilesGroup"),
                Some(dsh.others.len()),
                None,
                Some(
                    &t.setting("harnesses.deepseek.otherProfilesHint")
                        .replace("{{profile}}", &dsh.profile),
                ),
            ))
            .child(others);
    }
    if dsh.active.iter().chain(&dsh.others).any(|p| p.client_ui) {
        content = content.child(
            div()
                .mt(px(6.))
                .text_color(t.c("shell-muted"))
                .text_size(px(t.ui - 1.))
                .child(t.setting("harnesses.deepseek.nativeUiNote")),
        );
    }
    if !dsh.warnings.is_empty() {
        let mut warnings = card(t, false);
        for warning in &dsh.warnings {
            let key = match warning.kind.as_str() {
                "failed" => "harnesses.deepseek.warningKind.failed",
                "incompatible" => "harnesses.deepseek.warningKind.incompatible",
                "skipped" => "harnesses.deepseek.warningKind.skipped",
                _ => "harnesses.deepseek.warningKind.warning",
            };
            warnings = warnings.child(
                row()
                    .px(px(16.))
                    .py(px(10.))
                    .gap(px(8.))
                    .child(super::controls::row_label(
                        t,
                        warning
                            .plugin
                            .as_deref()
                            .unwrap_or(t.setting("harnesses.deepseek.warningGeneric")),
                        warning.message.as_deref(),
                    ))
                    .child(status_pill(t, PillTone::Warning, t.setting(key))),
            );
        }
        content = content
            .child(group_head(
                t,
                t.setting("harnesses.deepseek.warningsGroup"),
                Some(dsh.warnings.len()),
                None,
                None,
            ))
            .child(warnings);
    }
    content
}

fn detail(this: &Workbench, h: &Harness, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    this.queue_live_agent_program_load(&h.id, cx);
    let controls = &this.live_settings.agents_extra.controls;
    let live_program = controls.agent_programs.get(&h.id);
    let preview_override = (this.live.is_none())
        .then(|| controls.preview_custom_programs.get(&h.id))
        .flatten();
    let custom_program = if this.live.is_some() {
        live_program.map_or(h.custom_program, |p| p.custom_program)
    } else {
        preview_override.is_some()
    };
    let can_choose = if this.live.is_some() {
        live_program.map_or(h.can_choose_program, |p| p.can_choose)
    } else {
        h.can_choose_program
    };
    let kettu_copy = if this.live.is_some() {
        live_program.map_or(h.kettu_copy, |p| p.kettu_copy)
    } else {
        h.kettu_copy
    };
    let method = if this.live.is_some() {
        live_program
            .and_then(|p| p.method.as_deref())
            .or(h.program_method.as_deref())
    } else {
        h.program_method.as_deref()
    };
    let has_unused = if this.live.is_some() {
        live_program.map_or(h.has_unused_program, |p| p.unused_command.is_some())
    } else {
        h.has_unused_program
    };
    let resolved_path = if this.live.is_some() {
        live_program.and_then(|p| p.path.as_deref())
    } else {
        preview_override.map(String::as_str)
    };
    let found_path = if this.live.is_some() {
        live_program.and_then(|p| p.found_path.as_deref())
    } else {
        None
    };
    let missing_path = if this.live.is_some() {
        live_program.and_then(|p| p.missing_path.as_deref())
    } else {
        None
    };
    let binary_busy = controls.binary_busy_for(&h.id);
    let binary_err = controls.agent_binary_error.get(&h.id).cloned();

    let accounts = account_names(this, &h.id);
    let mut page = col()
        .child(subpage_header(
            t,
            "back-from-harness",
            t.setting("sections.harnesses"),
            &h.name,
            &h.summary(t, accounts.len()),
            cx,
            |this, _, cx| {
                this.settings.open_section(SectionId::Harnesses);
                cx.notify();
            },
        ))
        .child(feedback(this, std::slice::from_ref(h), cx));

    if missing_path.is_some() || h.missing_custom_program || found_path.is_some() {
        let missing_note = match missing_path {
            Some(path) => {
                if t.zh {
                    format!("之前选择的程序已不在该位置：{path}")
                } else {
                    format!("The previously chosen program is no longer at {path}.")
                }
            }
            None => t
                .tr(
                    "The previously chosen program could not be found.",
                    "之前选择的程序已找不到。",
                )
                .to_owned(),
        };
        let mut notice = card(t, false)
            .p(px(14.))
            .gap(px(8.))
            .border_1()
            .border_color(t.c("warning"))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-strong"))
                    .child(t.tr("Selected program not found", "找不到所选程序")),
            )
            .child(
                div()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(18.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(missing_note)),
            );
        if let Some(found) = found_path {
            let found_label = if t.zh {
                format!("在 PATH 中找到：{found}")
            } else {
                format!("Found on PATH: {found}")
            };
            notice = notice.child(
                div()
                    .font_family(this.settings.code_family())
                    .text_size(px(t.ui - 1.5))
                    .line_height(px(17.))
                    .text_color(t.c("shell-ink"))
                    .child(SharedString::from(found_label)),
            );
        }
        let mut actions = row().flex_wrap().justify_end().gap(px(8.));
        if custom_program {
            let reset_target = h.id.clone();
            actions = actions.child(ghost_btn(
                t,
                "harness-missing-reset",
                t.setting("agents.reset"),
                cx,
                move |this, _, cx| {
                    if !binary_busy {
                        this.reset_live_agent_binary(&reset_target, cx);
                    }
                },
            ));
        }
        if can_choose {
            let choose_target = h.id.clone();
            let choose_label = if binary_busy {
                t.tr("Choosing…", "处理中…")
            } else {
                t.setting("agents.chooseBinary")
            };
            actions = actions.child(if found_path.is_some() {
                secondary_btn(
                    t,
                    "harness-missing-choose",
                    choose_label,
                    None,
                    cx,
                    move |this, _, cx| {
                        if !binary_busy {
                            this.pick_live_agent_binary(&choose_target, cx);
                        }
                    },
                )
            } else {
                primary_btn(
                    t,
                    "harness-missing-choose",
                    choose_label,
                    None,
                    cx,
                    move |this, _, cx| {
                        if !binary_busy {
                            this.pick_live_agent_binary(&choose_target, cx);
                        }
                    },
                )
            });
        }
        if let Some(found) = found_path {
            let use_target = h.id.clone();
            let found_owned = found.to_owned();
            actions = actions.child(primary_btn(
                t,
                "harness-use-found",
                t.tr("Use the one on PATH", "改用 PATH 中的"),
                None,
                cx,
                move |this, _, cx| {
                    if !binary_busy {
                        this.use_found_live_agent_binary(&use_target, &found_owned, cx);
                    }
                },
            ));
        }
        notice = notice.child(actions);
        page = page.child(notice);
    }

    let program_desc = program_description(t, h, custom_program, method, kettu_copy, has_unused);
    let id = h.id.clone();
    let mut version = card(t, false).child(setting_row(
        t,
        "harness-version",
        state,
        true,
        h.command.as_deref().unwrap_or(&h.name),
        Some(&program_desc),
        action(this, h, 0, cx),
    ));
    if !h.installed && can_choose {
        let elsewhere_id = id.clone();
        version = version.child(
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(8.))
                .px(px(16.))
                .py(px(10.))
                .border_t(px(0.5))
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(t.setting("agents.install.elsewhere")),
                )
                .child(secondary_btn(
                    t,
                    "harness-install-elsewhere",
                    if binary_busy {
                        t.tr("Choosing…", "处理中…")
                    } else {
                        t.setting("agents.chooseBinary")
                    },
                    None,
                    cx,
                    move |this, _, cx| {
                        if !binary_busy {
                            this.pick_live_agent_binary(&elsewhere_id, cx);
                        }
                    },
                )),
        );
    }
    if h.state == "failed" {
        let name = h.title(t, "harnesses.startFailedTitle");
        let target = id.clone();
        version = version.child(setting_row(
            t,
            "harness-retry",
            state,
            false,
            &name,
            None,
            secondary_btn(
                t,
                "harness-retry-btn",
                t.setting("harnesses.recheck"),
                None,
                cx,
                move |this, _, cx| {
                    this.run_live_agent_action_for(
                        "checkOne",
                        Some(target.clone()),
                        json!({"action":"agentRetry","agentId":target}),
                        cx,
                    );
                },
            ),
        ));
    }
    if let Some(on) = h.auto_update {
        let target = id.clone();
        let desc = if h.sdk {
            let key = if on {
                "harnesses.autoUpdate.onSdk"
            } else {
                "harnesses.autoUpdate.offSdk"
            };
            t.setting(key)
                .replace("{{command}}", h.command.as_deref().unwrap_or(&h.name))
        } else if on {
            t.setting("harnesses.autoUpdate.on").into()
        } else {
            t.setting("harnesses.autoUpdate.off").into()
        };
        version = version.child(setting_row(
            t,
            "harness-auto-update",
            state,
            false,
            t.setting("harnesses.autoUpdate.name"),
            Some(&desc),
            switch_btn(
                t,
                "sw-harness-auto",
                on,
                this.live_settings.agents_action_token.is_some(),
                cx,
                move |this, _, cx| {
                    if this.live.is_none() {
                        this.settings
                            .harness
                            .preview_automatic
                            .insert(target.clone(), !on);
                        cx.notify();
                    } else {
                        this.run_live_agent_action_for(
                            "harnessAutoUpdate",
                            Some(target.clone()),
                            json!({"action":"harnessAutoUpdate","agentId":target,"enabled":!on}),
                            cx,
                        );
                    }
                },
            ),
        ));
    }
    page = page
        .child(first_group_head(
            t,
            t.setting("agents.versionGroup"),
            None,
            None,
            None,
        ))
        .child(version);

    if can_choose || h.command.is_some() || resolved_path.is_some() {
        let cmd_name = live_program
            .and_then(|p| p.command.as_deref())
            .or(h.command.as_deref())
            .unwrap_or(&h.name);
        let program_title = t
            .setting("harnesses.programName")
            .replace("{{command}}", cmd_name);
        let mut program_controls = row().flex_wrap().gap(px(6.));
        if custom_program {
            let reset_target = h.id.clone();
            program_controls = program_controls.child(ghost_btn(
                t,
                "harness-program-reset",
                t.setting("agents.reset"),
                cx,
                move |this, _, cx| {
                    if !binary_busy {
                        this.reset_live_agent_binary(&reset_target, cx);
                    }
                },
            ));
        }
        if can_choose {
            let choose_target = h.id.clone();
            program_controls = program_controls.child(secondary_btn(
                t,
                "harness-program-choose",
                if binary_busy {
                    t.tr("Choosing…", "处理中…")
                } else {
                    t.setting("agents.chooseBinary")
                },
                None,
                cx,
                move |this, _, cx| {
                    if !binary_busy {
                        this.pick_live_agent_binary(&choose_target, cx);
                    }
                },
            ));
        }

        let mut program_card = card(t, false).child(setting_row(
            t,
            "harness-program",
            state,
            true,
            &program_title,
            Some(&program_desc),
            program_controls,
        ));

        let path_line = if let Some(path) = resolved_path {
            let ver = live_program
                .and_then(|p| p.version.as_deref())
                .or(h.version.as_deref());
            Some(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .px(px(16.))
                    .py(px(10.))
                    .border_t(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(this.settings.code_family())
                            .text_size(px(t.ui - 1.5))
                            .line_height(px(17.))
                            .text_color(t.c("shell-ink"))
                            .child(SharedString::from(path.to_owned())),
                    )
                    .when_some(ver, |el, v| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .font_family(this.settings.code_family())
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(v.to_owned())),
                        )
                    }),
            )
        } else if h.on_path && !kettu_copy {
            let label = t
                .setting("agents.programOnPath")
                .replace("{{command}}", cmd_name);
            Some(
                row()
                    .px(px(16.))
                    .py(px(10.))
                    .border_t(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(label)),
                    ),
            )
        } else {
            None
        };
        if let Some(line) = path_line {
            program_card = program_card.child(line);
        }

        let program_note = live_program.and_then(|p| {
            if let Some(env) = p.env_variable.as_deref() {
                return Some(t.setting("agents.setBy").replace("{{env}}", env));
            }
            match p.problem_kind.as_deref() {
                Some("unsupported") => Some(
                    t.setting(if p.problem_reason.as_deref() == Some("windows-shim") {
                        "agents.cli.unsupportedWindowsShim"
                    } else {
                        "agents.cli.unsupported"
                    })
                    .replace("{{command}}", cmd_name),
                ),
                Some("failed") => p.problem_reason.clone(),
                _ => {
                    if p.path.is_none() && p.on_path && !p.kettu_copy {
                        Some(
                            t.setting("agents.cli.notFound")
                                .replace("{{command}}", cmd_name),
                        )
                    } else {
                        None
                    }
                }
            }
        });
        if let Some(note) = program_note {
            program_card = program_card.child(
                div()
                    .px(px(16.))
                    .pb(px(10.))
                    .text_size(px(t.ui - 1.))
                    .line_height(px(17.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(note)),
            );
        }
        if let Some(err) = binary_err {
            program_card = program_card.child(
                div()
                    .px(px(16.))
                    .pb(px(10.))
                    .text_size(px(t.ui - 1.))
                    .line_height(px(17.))
                    .text_color(t.c("danger"))
                    .child(SharedString::from(err)),
            );
        }

        page = page
            .child(group_head(t, t.setting("agents.program"), None, None, None))
            .child(program_card);
    }
    if let Some(name) = &h.package_name {
        let detail = if !h.package_installed {
            t.setting("agents.installsOnFirstUse").to_owned()
        } else {
            let key = if h.sdk {
                "harnesses.sdkLine"
            } else {
                "harnesses.adapterLine"
            };
            t.setting(key)
                .replace("{{version}}", h.version.as_deref().unwrap_or(""))
        };
        page = page
            .child(group_head(
                t,
                t.setting("harnesses.packageGroup"),
                None,
                None,
                None,
            ))
            .child(card(t, false).child(setting_row(
                t,
                "harness-package",
                state,
                true,
                name,
                Some(&detail),
                div(),
            )));
    }
    if this.live.is_some() && h.id == "deepseek" {
        page = page.child(dsh_section(this, h, cx));
    }
    if !accounts.is_empty() {
        let names = accounts.join(t.setting("harnesses.listSeparator"));
        page = page
            .child(group_head(
                t,
                t.setting("harnesses.usedBy"),
                Some(accounts.len()),
                None,
                None,
            ))
            .child(card(t, false).child(nav_row(
                t,
                ("harness-agents", true, state.narrow),
                None,
                (t.setting("harnesses.manageAgents"), Some(&names)),
                None,
                cx,
                |this, _, cx| {
                    this.settings.open_section(SectionId::Agents);
                    cx.notify();
                },
            )));
    }
    if h.package_installed {
        let open = this.settings.harness.advanced;
        let target = id.clone();
        page = page
            .child(
                row()
                    .id("harness-advanced")
                    .mt(px(20.))
                    .gap(px(6.))
                    .cursor_pointer()
                    .role(Role::Button)
                    .aria_expanded(open)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings.harness.advanced = !this.settings.harness.advanced;
                        cx.notify();
                    }))
                    .child(crate::ui::chevron(
                        "harness-advanced-chev",
                        open,
                        14.,
                        t.c("shell-muted"),
                        t,
                    ))
                    .child(t.setting("agents.advanced")),
            )
            .child(crate::ui::disclosure_enter(
                "harness-advanced-body",
                open,
                t,
                open.then(|| {
                    card(t, false)
                        .child(setting_row(
                            t,
                            "harness-reinstall",
                            state,
                            true,
                            h.package_name.as_deref().unwrap_or(&h.name),
                            Some(t.setting("harnesses.reinstallBody")),
                            secondary_btn(
                                t,
                                "harness-reinstall-btn",
                                t.setting("agents.reinstall"),
                                None,
                                cx,
                                move |this, _, cx| {
                                    request(this, &target, Operation::Reinstall, cx);
                                },
                            ),
                        ))
                        .into_any_element()
                }),
            ));
    }
    if h.installed {
        let title = h.title(t, "harnesses.uninstall.name");
        page = page.child(div().mt(px(14.)).child(card(t, false).child(setting_row(
            t,
            "harness-uninstall",
            state,
            true,
            &title,
            Some(t.setting("harnesses.uninstall.description")),
            danger_btn(
                t,
                "harness-uninstall-btn",
                t.setting("harnesses.uninstall.button"),
                false,
                cx,
                move |this, _, cx| {
                    request(this, &id, Operation::Uninstall, cx);
                },
            ),
        ))));
    }
    page
}

fn grid_columns(content_width: f32, count: usize) -> usize {
    if count > 1 && content_width >= 2. * 320. + 12. {
        2
    } else {
        1
    }
}

fn matches_query(item: &Harness, needle: &str) -> bool {
    needle.is_empty()
        || item.name.to_lowercase().contains(needle)
        || item.id.to_lowercase().contains(needle)
}

pub(crate) fn render(this: &Workbench, detected: &[String], cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let overview = this.live_settings.agents_overview.as_ref();
    let preview_data;
    let rows = if this.live.is_none() {
        preview_data = previews(this);
        preview_data.as_slice()
    } else if let Some(overview) = overview {
        overview.harnesses.as_slice()
    } else {
        &[]
    };
    if let Some(SubPage::HarnessDetail(id)) = &this.settings.subpage
        && let Some(item) = rows.iter().find(|h| &h.id == id)
    {
        return detail(this, item, cx);
    }
    let mut page = col().child(page_header(
        t,
        t.setting("sections.harnesses"),
        t.setting("pages.harnesses"),
    ));
    if this.live.is_some() && overview.is_none() {
        if !this.live_settings.agents_overview_failed {
            return page.child(
                div()
                    .mt(px(24.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Detecting harnesses…", "正在检测 Harness…")),
            );
        }
        return page.child(empty_state_card(
            t,
            "PackageIcon",
            t.tr("Could not read harnesses", "无法读取 Harness 列表"),
            t.tr(
                "Check the host connection and try again.",
                "请检查主机连接后重试。",
            ),
            Some(
                secondary_btn(
                    t,
                    "retry-harnesses",
                    t.tr("Retry", "重试"),
                    None,
                    cx,
                    |this, _, cx| {
                        this.refresh_live_agents_overview(cx);
                        this.refresh_admin_harnesses(cx);
                    },
                )
                .into_any_element(),
            ),
        ));
    }
    page = page.child(feedback(this, rows, cx));
    let checking_updates = this.live_settings.active_agent_action() == Some("checkUpdates");
    let update_count = rows.iter().filter(|h| h.update_version.is_some()).count();
    let check_updates_status = this
        .live_settings
        .agents_extra
        .last_updates_note
        .clone()
        .or_else(|| {
            if update_count > 0 {
                Some(if t.zh {
                    format!("发现 {update_count} 个可用更新")
                } else if update_count == 1 {
                    "1 update available".to_owned()
                } else {
                    format!("{update_count} updates available")
                })
            } else if rows.iter().any(|h| h.checked) {
                Some(t.setting("agents.update.allCurrent").to_owned())
            } else {
                None
            }
        });
    let check_updates_body = row()
        .flex_wrap()
        .gap(px(10.))
        .child(secondary_btn(
            t,
            "btn-harnesses-check-updates",
            if checking_updates {
                t.tr("Checking…", "检查中…")
            } else {
                t.setting("agents.update.check")
            },
            Some("RefreshIcon"),
            cx,
            move |this, _, cx| {
                if this.live.is_some() && !checking_updates {
                    this.run_live_agent_action(
                        "checkUpdates",
                        json!({ "action": "agentCheckUpdates" }),
                        cx,
                    );
                }
            },
        ))
        .when_some(check_updates_status, |el, note| {
            el.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(note)),
            )
        });
    let mut check = Some(check_updates_body.into_any_element());
    let filter = this.settings.harness.filter.as_ref();
    let query = filter
        .map(|input| input.read(cx).value().trim().to_lowercase())
        .unwrap_or_default();
    for installed in [true, false] {
        let mut items = rows
            .iter()
            .filter(|item| item.installed == installed)
            .collect::<Vec<_>>();
        let total = items.len();
        if total == 0 {
            continue;
        }
        if this.live.is_none() {
            items.sort_by_cached_key(|h| h.name.to_lowercase());
        }
        let filtering = !installed && !query.is_empty();
        if filtering {
            items.retain(|item| matches_query(item, &query));
        }
        let label = if installed {
            t.setting("harnesses.groups.installed")
        } else {
            t.setting("harnesses.groups.notInstalled")
        };
        let row_id = if installed {
            "harnesses-installed"
        } else {
            "harnesses-missing"
        };
        let header_action = if installed {
            check.take()
        } else {
            filter.map(|input| {
                row()
                    .w(px(if this.settings.narrow_page {
                        146.
                    } else {
                        218.
                    }))
                    .min_w_0()
                    .min_h(px(28.))
                    .gap(px(6.))
                    .px(px(8.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(icon("Search01Icon", 14., t.c("shell-muted")))
                    .child(
                        Input::new(input)
                            .cleanable(true)
                            .appearance(false)
                            .bordered(false)
                            .flex_1()
                            .min_w_0()
                            .text_size(px(t.ui)),
                    )
                    .into_any_element()
            })
        };
        let title = if filtering {
            format!("{label}  {} / {total}", items.len())
        } else {
            label.to_owned()
        };
        let heading = if installed {
            first_group_head
        } else {
            group_head
        };
        let mut group = col().id(row_id).child(heading(
            t,
            &title,
            (!filtering).then_some(total),
            header_action,
            None,
        ));
        let columns = grid_columns(this.settings.body_width, items.len());
        let mut list = col().mt(px(12.)).gap(px(12.)).min_w_0().w_full();
        for (row_index, cells) in items.chunks(columns).enumerate() {
            let mut line = row().w_full().min_w_0().items_stretch().gap(px(12.));
            for (offset, item) in cells.iter().enumerate() {
                let i = row_index * columns + offset;
                let count = account_names(this, &item.id).len();
                let id = item.id.clone();
                let summary = item.summary(t, count);
                let button = row()
                    .id(("harness-row", i))
                    .flex_1()
                    .min_w_0()
                    .min_h(px(60.))
                    .gap(px(12.))
                    .pl(px(16.))
                    .py(px(10.))
                    .role(Role::Button)
                    .aria_label(item.name.clone())
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings.harness.clear_detail();
                        this.settings.subpage = Some(SubPage::HarnessDetail(id.clone()));
                        this.settings.scroll_epoch += 1;
                        this.load_live_agent_program(&id, cx);
                        cx.notify();
                    }))
                    .child(agent_tile(&item.id, 32., None, false, t))
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .gap(px(2.))
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(item.name.clone()),
                            )
                            .when(!summary.is_empty(), |el| {
                                el.child(
                                    div()
                                        .truncate()
                                        .text_size(px(t.ui - 1.))
                                        .line_height(px(16.))
                                        .text_color(t.c("shell-muted"))
                                        .child(summary),
                                )
                            }),
                    );
                line = line.child(
                    card(t, false).mt_0().min_w_0().flex_1().child(
                        row()
                            .id(("harness-entry", i))
                            .min_w_0()
                            .w_full()
                            .pr(px(12.))
                            .gap(px(12.))
                            .hover(|s| s.bg(t.c("shell-hover")))
                            .child(button)
                            .child(action(this, item, i, cx))
                            .child(icon("ArrowRight01Icon", 14., t.c("shell-faint"))),
                    ),
                );
            }
            // CSS auto-fit collapses empty columns only when all rows leave them vacant.
            for _ in cells.len()..columns {
                line = line.child(div().flex_1().min_w_0());
            }
            list = list.child(line);
        }
        if !items.is_empty() {
            group = group.child(list);
        } else {
            group = group.child(
                div()
                    .mt(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("harnesses.noMatches")),
            );
        }
        page = page.child(
            this.settings
                .row_state()
                .apply(group, row_id, t, true, label),
        );
    }
    if let Some(overview) = overview {
        let count = rows.iter().filter(|h| h.update_version.is_some()).count();
        let footer = col()
            .id("harnesses-environment")
            .mt(px(14.))
            .child(render_host_cli_toolbar(
                this,
                overview.environment.as_ref(),
                count,
                cx,
            ));
        page = page.child(this.settings.row_state().apply(
            footer,
            "harnesses-environment",
            t,
            true,
            t.setting("agents.environment.reload"),
        ));
        if rows.is_empty() && !detected.is_empty() {
            page = page.child(
                div()
                    .mt(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(detected.join(t.setting("harnesses.listSeparator"))),
            );
        }
    }
    page
}

#[cfg(test)]
mod tests {
    #[test]
    fn harness_query_accepts_the_display_name_and_the_program_id() {
        let item = super::Harness {
            id: "antigravity".into(),
            name: "Google Antigravity".into(),
            ..Default::default()
        };
        assert!(super::matches_query(&item, "google"));
        assert!(super::matches_query(&item, "gravity"));
        assert!(super::matches_query(&item, ""));
        assert!(!super::matches_query(&item, "code"));
    }
    use super::*;
    #[test]
    fn auto_fit_harness_cards_need_two_cells_and_the_full_gap() {
        assert_eq!(grid_columns(651.99, 2), 1);
        assert_eq!(grid_columns(652., 1), 1);
        assert_eq!(grid_columns(652., 2), 2);
        assert_eq!(grid_columns(663., 5), 2);
    }
    #[test]
    fn dismiss_discards_remove_program_and_advanced_on_navigation() {
        let mut state = State {
            confirmation: Some(("codex".into(), Operation::Uninstall)),
            remove_program: true,
            advanced: true,
            ..Default::default()
        };
        assert!(state.cancel());
        assert!(!state.remove_program);
        assert!(state.advanced);
        state.clear_detail();
        assert!(!state.advanced);
        assert!(state.confirmation.is_none());
    }
    #[test]
    fn harness_wire_parses_program_selection_metadata_with_safe_defaults() {
        let minimal: Harness = serde_json::from_value(json!({
            "id": "codex",
            "name": "Codex",
            "state": "ready",
            "installed": true,
            "version": "1.0.0",
            "packageName": null,
            "packageInstalled": false,
            "sdk": false,
            "command": "codex",
            "onPath": true,
            "customProgram": false,
            "canRemoveProgram": false,
            "managed": false,
            "autoUpdate": null,
            "canInstall": false,
            "canUpdate": false,
            "canUpdateCli": false,
            "updateVersion": null,
            "checked": true,
            "taskState": null,
            "updating": false,
            "warning": null
        }))
        .unwrap();
        assert!(!minimal.can_choose_program);
        assert!(!minimal.missing_custom_program);
        assert!(!minimal.has_found_program);

        let full: Harness = serde_json::from_value(json!({
            "id": "zcode",
            "name": "ZCode",
            "state": "missing",
            "installed": false,
            "version": null,
            "packageName": null,
            "packageInstalled": false,
            "sdk": false,
            "command": "zcode",
            "onPath": true,
            "customProgram": true,
            "canChooseProgram": true,
            "kettuCopy": false,
            "programMethod": "npm",
            "hasUnusedProgram": false,
            "missingCustomProgram": true,
            "hasFoundProgram": true,
            "canRemoveProgram": false,
            "managed": false,
            "autoUpdate": null,
            "canInstall": false,
            "canUpdate": false,
            "canUpdateCli": false,
            "updateVersion": null,
            "checked": false,
            "taskState": null,
            "updating": false,
            "warning": null
        }))
        .unwrap();
        assert!(full.can_choose_program);
        assert!(full.missing_custom_program);
        assert!(full.has_found_program);
        assert_eq!(full.program_method.as_deref(), Some("npm"));
    }
}
