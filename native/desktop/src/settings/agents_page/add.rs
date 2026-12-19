//! Add-agent form. A chosen path stays in the dialog; submission uses the
//! matching host-issued selection so stale or replaced directories fail closed.
mod setup;
use super::*;
use crate::settings::select;
use gpui::{FocusHandle, PathPromptOptions, Role, Subscription};
use gpui_component::input::InputEvent;
use serde::Deserialize;

const ADD_HARNESS: &str = "agent-add-harness";
const MAX_AGENT_NAME: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Folder {
    Default,
    New,
    Existing,
}

#[derive(Deserialize)]
struct Probe {
    usable: bool,
    email: Option<String>,
}

#[derive(Deserialize)]
struct Selected {
    key: String,
    probe: Option<Probe>,
}

pub(crate) struct AddDialog {
    setup: setup::Setup,
    scroll: gpui::ScrollHandle,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    _watch: Subscription,
    harness: String,
    folder: Folder,
    picking: bool,
    pending: Option<(u32, String)>,
    picked: Option<(String, Selected)>,
    shared: bool,
}

impl AddDialog {
    pub(crate) fn key_input(&self) -> &Entity<InputState> {
        &self.setup.key.input
    }

    fn pending(&self) -> bool {
        self.picking || self.pending.is_some()
    }
    fn usable(&self) -> bool {
        self.folder == Folder::Existing
            && self
                .picked
                .as_ref()
                .and_then(|(_, s)| s.probe.as_ref())
                .is_some_and(|p| p.usable)
    }
    fn valid(&self, name: &str, chosen: &LiveAddableHarness) -> bool {
        if self.pending() || self.harness != chosen.harness_id {
            return false;
        }
        if self.folder == Folder::Default {
            return chosen.can_use_default;
        }
        !name.is_empty()
            && name.chars().count() <= MAX_AGENT_NAME
            && !name.chars().any(char::is_control)
            && chosen.multi_agent
            && chosen.isolation_minimum.is_none()
            && (self.folder != Folder::Existing || self.picked.is_some())
    }
}

// Installing a program and registering an account are separate actions.
// An empty preview must be able to register its first account without a
// profile to clone, and a new account must not inherit another user's data.
fn preview_profile(id: &str, agents: &[PreviewAgentProfile]) -> Option<PreviewAgentProfile> {
    let &(harness_id, harness_name) = crate::settings::harnesses::PREVIEW_PROGRAMS
        .iter()
        .find(|(program, _)| *program == id)?;
    let installed = agents.iter().find(|agent| agent.harness_id == id);
    Some(PreviewAgentProfile {
        id: harness_id.into(),
        name: harness_name.into(),
        harness_id,
        harness_name,
        version: installed.map_or("", |agent| agent.version),
        is_default: true,
        disabled: false,
        color: None,
        account_email: None,
        account_label: None,
        account_tier: None,
        account_kind: "none",
        reports_limits: installed.is_some_and(|agent| agent.reports_limits),
        primary_window: None,
        model_idx: 0,
        start_mode: None,
        autocompact_pct: 85,
    })
}

fn preview_id(harness: &str, name: &str, agents: &[PreviewAgentProfile]) -> String {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() == 32 {
            break;
        }
    }
    let base = slug.trim_end_matches('-');
    let stem = format!("{harness}~{}", if base.is_empty() { "agent" } else { base });
    let mut id = stem.clone();
    let mut index = 2;
    while agents.iter().any(|a| a.id == id) {
        id = format!("{stem}-{index}");
        index += 1;
    }
    id
}

impl Workbench {
    fn addable_harnesses(&self) -> Vec<LiveAddableHarness> {
        if self.live.is_none() {
            return preview_addable(&self.settings);
        }
        self.live_settings
            .agents_overview
            .as_ref()
            .map(|o| o.addable.clone())
            .unwrap_or_default()
    }

    pub(super) fn open_add_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let list = self.addable_harnesses();
        let Some(chosen) = list.first() else {
            self.settings.open_section(SectionId::Harnesses);
            cx.notify();
            return;
        };
        let Some(input) = self.settings.agent_name_input.clone() else {
            return;
        };
        self.ensure_agent_proxy(None, None, window, cx);
        let previous = window.focused(cx);
        let focus = cx.focus_handle();
        self.settings.add_agent_open = true;
        self.settings.add_agent_error = None;
        self.settings.open_menu = None;
        self.settings.add_agent_color = AGENT_COLORS
            .iter()
            .copied()
            .find(|color| {
                if self.live.is_some() {
                    !self
                        .live_settings
                        .agents_overview
                        .as_ref()
                        .is_some_and(|o| {
                            o.agents.iter().any(|a| a.color.as_deref() == Some(*color))
                        })
                } else {
                    !self
                        .settings
                        .preview_agents
                        .iter()
                        .any(|a| a.color == Some(*color))
                }
            })
            .unwrap_or(AGENT_COLORS[0]);
        input.update(cx, |s, cx| s.set_value("", window, cx));
        let watch = cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if input.read(cx).is_composing() {
                    return;
                }
                match event {
                    InputEvent::PressEnter { .. } => this.submit_agent_form(window, cx),
                    InputEvent::Change => {
                        this.settings.add_agent_error = None;
                        cx.notify();
                    }
                    _ => {}
                }
            },
        );
        if chosen.can_use_default {
            focus.focus(window, cx)
        } else {
            input.update(cx, |s, cx| s.focus(window, cx));
        }
        let setup = setup::Setup::new(self, window, cx);
        self.settings.agent_dialog = Some(AddDialog {
            setup,
            scroll: gpui::ScrollHandle::new(),
            focus,
            previous,
            _watch: watch,
            harness: chosen.harness_id.clone(),
            folder: if chosen.can_use_default {
                Folder::Default
            } else {
                Folder::New
            },
            pending: None,
            picked: None,
            picking: false,
            shared: false,
        });
        cx.notify();
    }

    pub(crate) fn close_add_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.settings.agent_dialog.take() else {
            return;
        };
        form.setup
            .key
            .input
            .update(cx, |field, cx| field.set_value("", window, cx));
        self.settings.agent_proxy = None;
        self.settings.add_agent_open = false;
        self.settings.add_agent_error = None;
        if matches!(
            self.settings.open_menu,
            Some(ADD_HARNESS | setup::SITE_MENU)
        ) {
            self.settings.open_menu = None;
        }
        if let Some(previous) = form.previous {
            previous.focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn cycle_agent_dialog(
        &self,
        backward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(form) = &self.settings.agent_dialog else {
            return false;
        };
        if backward {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
        if !form.focus.contains_focused(window, cx) {
            form.focus.focus(window, cx);
            window.focus_next(cx);
        }
        true
    }

    fn choose_agent_folder(&mut self, cx: &mut Context<Self>) {
        if self.is_remote_workspace() || self.live_settings.agents_action_token.is_some() {
            return;
        }
        let Some(form) = &mut self.settings.agent_dialog else {
            return;
        };
        if form.pending() {
            return;
        }
        form.picking = true;
        self.settings.add_agent_error = None;
        let scope = form.focus.clone();
        let harness = form.harness.clone();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let selected = picker.await;
            let _ = this.update(cx, |this, cx| {
                if this.is_remote_workspace() {
                    return;
                }
                let Some(form) = this
                    .settings
                    .agent_dialog
                    .as_mut()
                    .filter(|f| f.focus == scope && f.harness == harness)
                else {
                    return;
                };
                form.picking = false;
                cx.notify();
                let path = match selected {
                    Ok(Ok(None)) => return,
                    Ok(Ok(Some(paths))) if paths.len() == 1 => paths[0].to_str().map(str::to_owned),
                    _ => None,
                };
                let Some(path) = path else {
                    this.settings.add_agent_error = Some(
                        this.theme
                            .tr(
                                "Could not open the selected folder.",
                                "无法打开所选文件夹。",
                            )
                            .into(),
                    );
                    return;
                };
                form.folder = Folder::Existing;
                form.picked = None;
                if this.live.is_none() {
                    form.picked = Some((
                        path,
                        Selected {
                            key: String::new(),
                            probe: None,
                        },
                    ));
                    return;
                }
                let data = json!({"action":"agentPickFolder","harnessId":harness,"path":path});
                let token = this.send_service("settings", this.active, data, cx);
                if let Some(form) = &mut this.settings.agent_dialog {
                    form.pending = token.map(|id| (id, path));
                    if token.is_none() {
                        this.settings.add_agent_error =
                            Some(crate::settings_live::localize_agent_error(
                                "request_failed",
                                None,
                                this.theme,
                            ));
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn receive_agent_folder(
        &mut self,
        token: u32,
        result: &Result<serde_json::Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(form) = &mut self.settings.agent_dialog else {
            return false;
        };
        let Some((_, path)) = form.pending.take_if(|(id, _)| *id == token) else {
            return false;
        };
        match result.as_ref().ok().and_then(|v|serde_json::from_value::<Selected>(v.clone()).ok()){
            Some(selected)=>form.picked=Some((path,selected)),
            None=>self.settings.add_agent_error=Some(self.theme.tr(
                "That folder is unavailable or belongs to another agent. Choose a different folder.",
                "此文件夹不可用或已被其他智能体使用。请另选文件夹。").to_owned()),
        }
        cx.notify();
        true
    }

    pub(super) fn submit_agent_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.settings.agent_dialog else {
            return;
        };
        if self.live_settings.agents_action_token.is_some() || self.settings.open_menu.is_some() {
            return;
        }
        let name = self
            .settings
            .agent_name_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        let Some(chosen) = self
            .addable_harnesses()
            .into_iter()
            .find(|h| h.harness_id == form.harness)
        else {
            return;
        };
        if !form.valid(&name, &chosen)
            || !form
                .setup
                .valid(&chosen, form.folder == Folder::Default, cx)
        {
            return;
        }
        let color = self.settings.add_agent_color;
        let Some(proxy) = self.settings.agent_proxy.as_ref() else {
            return;
        };
        let Ok((next, proxy_data)) = proxy.draft(cx) else {
            return;
        };
        if self.live.is_some() {
            let mut data = if form.folder == Folder::Default {
                json!({"action":"agentAdd","mode":"default","harnessId":form.harness})
            } else {
                json!({"action":"agentAdd","mode":"new","harnessId":form.harness,"color":color,"name":name})
            };
            if form.folder == Folder::Existing
                && let Some((_, picked)) = &form.picked
            {
                data["folderKey"] = json!(picked.key);
            }
            if form.harness == "antigravity" && form.folder != Folder::Default {
                data["sharedConfig"] = json!(form.shared);
            }
            if proxy.mode != crate::settings::ProxyMode::System {
                data["proxy"] = proxy_data;
            }
            if let Some(setup) = form
                .setup
                .payload(&chosen, form.folder == Folder::Default, cx)
            {
                data["setup"] = setup;
            }
            self.run_live_agent_action("add", data, cx);
            return;
        }
        let default = form.folder == Folder::Default;
        let Some(mut item) = preview_profile(&form.harness, &self.settings.preview_agents) else {
            self.settings.add_agent_error = Some(crate::settings_live::localize_agent_error(
                "not_found",
                Some("add"),
                self.theme,
            ));
            cx.notify();
            return;
        };
        let name = if default {
            item.harness_name.to_owned()
        } else {
            name
        };
        let id = if default {
            form.harness.clone()
        } else {
            preview_id(&form.harness, &name, &self.settings.preview_agents)
        };
        if chosen.providers
            && let Err(code) = self.live_providers.attach_preview_sources(
                &id,
                &name,
                &form.harness,
                &form.setup.selected,
                !form.setup.official,
            )
        {
            self.settings.add_agent_error = Some(crate::settings_live::localize_agent_error(
                code,
                Some("add"),
                self.theme,
            ));
            cx.notify();
            return;
        }
        item.id = id.clone();
        item.name = name;
        item.color = Some(color);
        item.disabled = false;
        item.is_default = default;
        self.settings.harness.registered(item.harness_id);
        if form.shared {
            self.live_settings
                .agents_extra
                .shared_preview
                .insert(id.clone(), true);
        }
        self.live_settings
            .agents_extra
            .preview_proxy
            .insert(id.clone(), next);
        self.settings.preview_agents.push(item);
        self.close_add_agent(window, cx);
        self.open_settings_agent(&id, false, false, cx);
    }
}

fn hint(t: Theme, text: &str) -> Div {
    div()
        .text_size(px(t.ui - 1.))
        .line_height(px((t.ui - 1.) * 1.45))
        .text_color(t.c("shell-muted"))
        .child(text.to_owned())
}

fn field(t: Theme, title: &str, detail: Option<&str>) -> Div {
    row()
        .flex_wrap()
        .gap(px(6.))
        .justify_between()
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .child(title.to_owned()),
        )
        .when_some(detail, |el, text| el.child(hint(t, text)))
}

fn harness_menu(
    this: &Workbench,
    list: &[LiveAddableHarness],
    selected: usize,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let items = list
        .iter()
        .enumerate()
        .map(|(i, agent)| {
            let id = agent.harness_id.clone();
            let default = agent.can_use_default;
            let detail = if agent.harness_id == "antigravity" {
                Some(t.setting("agents.antigravity.harnessMenuHint"))
            } else if agent.multi_agent {
                Some(t.setting("agents.add.harnessMultiHint"))
            } else {
                None
            };
            row()
                .id(("add-harness-opt", i))
                .role(Role::MenuItem)
                .aria_label(agent.harness_name.clone())
                .aria_selected(selected == i)
                .min_h(px(32.))
                .px(px(8.))
                .py(px(6.))
                .gap(px(8.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("shell-hover")))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(form) = &mut this.settings.agent_dialog {
                        form.setup.reset(window, cx);
                        form.scroll.set_offset(gpui::point(px(0.), px(0.)));
                        form.harness = id.clone();
                        form.folder = if default {
                            Folder::Default
                        } else {
                            Folder::New
                        };
                        form.pending = None;
                        form.picked = None;
                        form.picking = false;
                        form.shared = false;
                    }
                    this.settings.add_agent_error = None;
                    this.settings.open_menu = None;
                    this.settings.select_anchor.restore_focus(window, cx);
                    cx.notify();
                }))
                .child(agent_mark(&agent.harness_id, 16., t))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            row()
                                .gap(px(6.))
                                .child(div().min_w_0().truncate().child(agent.harness_name.clone()))
                                .when_some(agent.version.as_ref(), |el, version| {
                                    el.child(hint(t, &format!("v{version}")))
                                }),
                        )
                        .when_some(detail, |el, text| el.child(hint(t, text))),
                )
                .when(selected == i, |el| {
                    el.child(icon("Tick02Icon", 14., t.c("control-on")))
                })
        })
        .collect();
    select::menu(t, "agent-add-harness-options", items, selected, cx)
}

fn radio(t: Theme, active: bool) -> Div {
    row()
        .size(px(15.))
        .flex_shrink_0()
        .rounded(px(10.))
        .justify_center()
        .border_1()
        .border_color(t.c(if active {
            "control-on"
        } else {
            "border-strong"
        }))
        .when(active, |el| {
            el.child(div().size(px(9.)).rounded(px(6.)).bg(t.c("control-on")))
        })
}

fn folder_options(
    t: Theme,
    form: &AddDialog,
    chosen: &LiveAddableHarness,
    cx: &mut Context<Workbench>,
) -> Div {
    let agy = chosen.harness_id == "antigravity" && form.folder != Folder::Default;
    let mut rows = col().gap(px(10.));
    if agy {
        rows = rows.child(field(
            t,
            t.setting("agents.antigravity.configModeLabel"),
            Some(t.setting("agents.antigravity.configModeAux")),
        ));
        for (shared, title, detail) in [
            (
                false,
                "agents.antigravity.configIsolatedTitle",
                "agents.antigravity.configIsolatedHint",
            ),
            (
                true,
                "agents.antigravity.configSharedTitle",
                "agents.antigravity.configSharedHint",
            ),
        ] {
            rows = rows.child(
                row()
                    .id(("add-agent-isolation", usize::from(shared)))
                    .role(Role::Button)
                    .aria_selected(form.shared == shared)
                    .cursor_pointer()
                    .gap(px(8.))
                    .items_start()
                    .child(radio(t, form.shared == shared))
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .child(t.setting(title))
                            .child(hint(t, t.setting(detail))),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(f) = &mut this.settings.agent_dialog {
                            f.shared = shared;
                            cx.notify();
                        }
                    })),
            );
        }
    }
    rows = rows.child(field(
        t,
        t.setting(if agy {
            "agents.antigravity.storageLabel"
        } else {
            "agents.add.folder"
        }),
        None,
    ));
    for (i, (folder, title, desc)) in [
        (
            Folder::Default,
            "agents.add.folderDefault",
            "agents.add.folderDefaultHint",
        ),
        (
            Folder::New,
            "agents.add.folderNew",
            "agents.add.folderNewHint",
        ),
        (
            Folder::Existing,
            "agents.add.folderExisting",
            "agents.add.folderExistingHint",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        if (folder == Folder::Default && !chosen.can_use_default)
            || (folder != Folder::Default && !chosen.multi_agent)
        {
            continue;
        }
        let active = form.folder == folder;
        if agy && folder != Folder::Default {
            continue;
        }
        let text = t.setting(desc).replace("{{name}}", &chosen.harness_name);
        rows = rows.child(
            row()
                .id(("agent-add-folder", i))
                .role(Role::Button)
                .aria_selected(active)
                .gap(px(8.))
                .items_start()
                .cursor_pointer()
                .child(radio(t, active))
                .child(
                    col()
                        .min_w_0()
                        .flex_1()
                        .child(t.setting(title))
                        .child(hint(t, &text)),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(f) = &mut this.settings.agent_dialog
                        && !f.pending()
                    {
                        if folder != f.folder && folder == Folder::Default {
                            f.setup
                                .key
                                .input
                                .update(cx, |field, cx| field.set_value("", window, cx));
                        }
                        f.folder = folder;
                        this.settings.add_agent_error = None;
                        cx.notify();
                    }
                })),
        );
    }
    if agy || form.folder == Folder::Existing {
        let selected = form.folder == Folder::Existing && form.picked.is_some();
        let label = t.setting(if agy {
            if selected {
                "agents.antigravity.changeFolder"
            } else {
                "agents.antigravity.switchExistingFolder"
            }
        } else {
            "agents.add.choose"
        });
        let text = if selected {
            form.picked
                .as_ref()
                .map(|(path, _)| path.as_str())
                .unwrap_or_default()
        } else if agy {
            t.setting("agents.antigravity.autoManaged")
        } else {
            ""
        };
        let pick = if agy && selected {
            crate::settings::controls::secondary_btn_small(
                t,
                "pick-agent-folder",
                label,
                None,
                cx,
                |this, _, cx| this.choose_agent_folder(cx),
            )
        } else {
            secondary_btn(
                t,
                "pick-agent-folder",
                label,
                Some("FolderOpenIcon"),
                cx,
                |this, _, cx| this.choose_agent_folder(cx),
            )
        }
        .when(form.pending(), |el| el.opacity(0.4).cursor_default());
        rows = rows.child(
            row()
                .flex_wrap()
                .gap(px(6.))
                .child(hint(t, text).flex_1().min_w_0().truncate())
                .child(pick),
        );
        if agy && selected {
            rows = rows.child(row().child(ghost_btn(
                t,
                "restore-agent-auto-folder",
                t.setting("agents.antigravity.restoreAutoFolder"),
                cx,
                |this, _, cx| {
                    if let Some(f) = &mut this.settings.agent_dialog {
                        f.folder = Folder::New;
                        f.picked = None;
                        cx.notify();
                    }
                },
            )));
            if let Some(probe) = form.picked.as_ref().and_then(|(_, p)| p.probe.as_ref()) {
                let text = if probe.usable {
                    probe
                        .email
                        .as_ref()
                        .map(|email| {
                            t.setting("agents.antigravity.folderHasToken")
                                .replace("{{email}}", email)
                        })
                        .unwrap_or_else(|| {
                            t.setting("agents.antigravity.folderHasTokenUnknown")
                                .to_owned()
                        })
                } else {
                    t.setting("agents.antigravity.folderEmpty").to_owned()
                };
                rows = rows.child(hint(t, &text));
            }
        }
        if form.pending() {
            rows = rows.child(hint(t, t.setting("agents.antigravity.folderProbing")));
        }
    }
    rows
}

impl Workbench {
    pub(crate) fn add_agent_dialog(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let form = self.settings.agent_dialog.as_ref()?;
        let t = self.theme;
        let list = self.addable_harnesses();
        let idx = list.iter().position(|a| a.harness_id == form.harness)?;
        let chosen = &list[idx];
        let input = self.settings.agent_name_input.as_ref()?;
        let color = self.settings.add_agent_color;
        let value = input.read(cx).value();
        let use_default = form.folder == Folder::Default;
        let agy = !use_default && form.harness == "antigravity";
        let busy = self.live_settings.agents_action_token.is_some();
        let valid = !busy
            && form.valid(value.trim(), chosen)
            && form.setup.valid(chosen, use_default, cx)
            && self
                .settings
                .agent_proxy
                .as_ref()
                .is_some_and(|editor| editor.draft(cx).is_ok());
        let title = t.setting("agents.add.title");
        let header = row()
            .gap(px(10.))
            .items_start()
            .px(px(18.))
            .pt(px(18.))
            .pb(px(12.))
            .child(agent_tile(
                &form.harness,
                36.,
                (!use_default).then_some(color),
                false,
                t,
            ))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(t.ui + 3.))
                            .child(title),
                    )
                    .child(hint(
                        t,
                        t.setting(if agy {
                            "agents.antigravity.addDescription"
                        } else {
                            "agents.add.description"
                        }),
                    )),
            )
            .child(
                ghost_btn(t, "btn-add-agent-close", "", cx, |this, window, cx| {
                    this.close_add_agent(window, cx)
                })
                .aria_label(t.tr("Close", "关闭"))
                .child(icon("Cancel01Icon", 16., t.c("shell-muted"))),
            );
        let mut body = col()
            .id("agent-add-scroll")
            .min_h_0()
            .track_scroll(&form.scroll)
            .overflow_y_scroll()
            .px(px(18.))
            .py(px(6.))
            .gap(px(16.))
            .child(
                col()
                    .gap(px(6.))
                    .child(field(t, t.setting("agents.add.harness"), None))
                    .child(
                        select_trigger_lead(
                            t,
                            ADD_HARNESS,
                            self.settings.open_menu,
                            Some(agent_mark(&form.harness, 16., t)),
                            &chosen.harness_name,
                            cx,
                        )
                        .w_full(),
                    ),
            )
            .when(self.settings.open_menu == Some(ADD_HARNESS), |el| {
                el.child(harness_menu(self, &list, idx, cx))
            });
        if !use_default {
            let mut colors = row().gap(px(6.));
            for (index, choice) in AGENT_COLORS.into_iter().enumerate() {
                colors = colors.child(
                    div()
                        .id(("add-agent-color", index))
                        .role(Role::Button)
                        .aria_label(choice)
                        .aria_selected(color == choice)
                        .size(px(16.))
                        .rounded(px(9.))
                        .cursor_pointer()
                        .bg(agent_badge_color(choice, t))
                        .when(color == choice, |el| {
                            el.border(px(2.)).border_color(t.c("shell-strong"))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.settings.add_agent_color = choice;
                            cx.notify();
                        })),
                );
            }
            body = body.child(
                col()
                    .gap(px(6.))
                    .child(field(
                        t,
                        t.setting("agents.add.nameAndColor"),
                        Some(t.setting("agents.add.nameAndColorHint")),
                    ))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(10.))
                            .child(
                                row()
                                    .h(px(34.))
                                    .px(px(9.))
                                    .rounded(px(8.))
                                    .border_1()
                                    .border_color(t.c("border-default"))
                                    .min_w(px(125.))
                                    .flex_1()
                                    .child(
                                        Input::new(input)
                                            .w_full()
                                            .px_0()
                                            .py_0()
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .text_size(px(t.ui)),
                                    ),
                            )
                            .child(colors),
                    )
                    .when(value.trim().chars().count() > MAX_AGENT_NAME, |el| {
                        el.child(
                            hint(
                                t,
                                &t.setting("agents.add.nameTooLong_other")
                                    .replace("{{count}}", &MAX_AGENT_NAME.to_string()),
                            )
                            .text_color(t.c("danger")),
                        )
                    }),
            );
        }
        if agy && let Some(minimum) = &chosen.isolation_minimum {
            body = body.child(
                hint(
                    t,
                    &t.setting("agents.antigravity.versionTooOld")
                        .replace("{{minVersion}}", minimum),
                )
                .text_color(t.c("danger")),
            );
        }
        body = body
            .child(folder_options(t, form, chosen, cx))
            .children(form.setup.render(self, chosen, use_default, cx));
        if let Some(proxy) = &self.settings.agent_proxy {
            body = body.child(proxy.add(self, cx));
        }
        if let Some(error) = &self.settings.add_agent_error {
            body = body.child(hint(t, error).text_color(t.c("danger")));
        }
        let add = t.setting(if agy && !form.usable() {
            "agents.antigravity.submitAndSignIn"
        } else {
            "agents.add.submit"
        });
        let foot = row()
            .justify_end()
            .gap(px(8.))
            .px(px(18.))
            .py(px(14.))
            .child(secondary_btn(
                t,
                "btn-add-agent-cancel",
                t.tr("Cancel", "取消"),
                None,
                cx,
                |this, window, cx| this.close_add_agent(window, cx),
            ))
            .child(
                primary_btn(
                    t,
                    "btn-add-agent-submit",
                    if busy {
                        t.tr("Adding…", "正在添加…")
                    } else {
                        add
                    },
                    None,
                    cx,
                    |this, window, cx| this.submit_agent_form(window, cx),
                )
                .when(!valid, |el| el.opacity(0.5).cursor_default()),
            );
        let dialog = col()
            .id("agent-add-dialog")
            .role(Role::Dialog)
            .aria_label(title)
            .track_focus(&form.focus)
            .w(px((width - 32.).clamp(240., 552.)))
            .max_h(px((height - 36.).max(220.)))
            .rounded(px(16.))
            .text_size(px(t.ui))
            .text_color(t.c("shell-ink"))
            .bg(t.c("bg-app"))
            .shadow(crate::ui::dialog_shadow(t))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(header)
            .child(
                col()
                    .relative()
                    .min_h_0()
                    .w_full()
                    .child(body)
                    .child(crate::ui::scrollbar("agent-add-scrollbar", &form.scroll, t)),
            )
            .child(foot);
        Some(
            row()
                .absolute()
                .inset_0()
                .justify_center()
                .child(
                    row()
                        .id("agent-add-backdrop")
                        .absolute()
                        .inset_0()
                        .rounded(px(16.))
                        .bg(gpui::black().opacity(0.26))
                        .occlude()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.close_add_agent(window, cx)),
                        ),
                )
                .child(dialog),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_preview_registers_installed_harness_without_copying_an_account() {
        let mut settings = crate::settings::Settings::default();
        assert_eq!(preview_addable(&settings).len(), 3);
        assert!(
            preview_addable(&settings)
                .iter()
                .all(|h| !h.can_use_default)
        );
        let new = preview_profile("codex", &settings.preview_agents).unwrap();
        assert!(new.account_email.is_none());
        assert!(new.account_label.is_none());
        settings.preview_agents.clear();
        assert!(preview_addable(&settings).is_empty());
        settings.harness.registered("opencode");
        let options = preview_addable(&settings);
        assert_eq!(options.len(), 1);
        assert!(options[0].can_use_default && !options[0].multi_agent);
        let first = preview_profile("opencode", &settings.preview_agents).unwrap();
        assert!(first.is_default);
        assert_eq!(first.name, "OpenCode");
        settings.preview_agents.push(first);
        assert!(preview_addable(&settings).is_empty());
        settings.preview_agents.clear();
        assert!(preview_addable(&settings)[0].can_use_default);
    }
    #[test]
    fn preview_ids_preserve_repeated_names_and_non_ascii_profiles() {
        let agents = crate::settings::Settings::default().preview_agents;
        assert_eq!(preview_id("codex", "测试", &agents), "codex~agent");
        let mut item = agents[0].clone();
        item.id = "codex~agent".to_owned();
        assert_eq!(preview_id("codex", "另一个", &[item]), "codex~agent-2");
    }
}
