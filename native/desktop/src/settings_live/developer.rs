//! Paths come from a native picker and use a local-only service request.
//! They never participate in ordinary preference snapshots or patch retries.
use crate::{Workbench, actions::Overlay, settings::SectionId};
use gpui::{Context, PathPromptOptions};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum CliState {
    NotInstalled,
    SignedOut,
    Ready,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GitTools {
    pub(crate) git_found: bool,
    pub(crate) git_version: Option<String>,
    pub(crate) gh_state: CliState,
    pub(crate) gh_version: Option<String>,
    pub(crate) gh_account: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Paths {
    pub(crate) shell_path: Option<String>,
    pub(crate) worktree_root: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PathKind {
    Shell,
    Worktree,
}

impl PathKind {
    fn wire(self) -> &'static str {
        match self {
            Self::Shell => "shellPath",
            Self::Worktree => "worktreeRoot",
        }
    }

    fn assign(self, paths: &mut Paths, path: Option<String>) {
        match self {
            Self::Shell => paths.shell_path = path,
            Self::Worktree => paths.worktree_root = path,
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) tools: Option<GitTools>,
    pub(crate) tools_failed: bool,
    pending_tools: Option<u32>,
    pub(crate) paths: Option<Paths>,
    pub(crate) paths_failed: bool,
    pending_path: Option<(u32, Option<PathKind>)>,
    dialog: Option<(PathKind, usize)>,
    pub(crate) invalid_path: Option<PathKind>,
}

impl State {
    pub(crate) fn update_tools(&mut self, data: &Value) {
        self.tools = serde_json::from_value(data.clone()).ok();
        self.tools_failed = self.tools.is_none();
        self.pending_tools = None;
    }

    pub(crate) fn picking(&self) -> bool {
        self.pending_path.is_some() || self.dialog.is_some()
    }

    fn finish_dialog(&mut self, kind: PathKind, epoch: usize) -> bool {
        self.dialog.take_if(|pick| *pick == (kind, epoch)).is_some()
    }
}

impl Workbench {
    pub(crate) fn ensure_developer_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() {
            return;
        }
        let dev = &self.live_settings.developer;
        if dev.tools.is_none() && !dev.tools_failed && dev.pending_tools.is_none() {
            self.refresh_developer_tools(cx);
        }
        let dev = &self.live_settings.developer;
        if dev.paths.is_none() && !dev.paths_failed && !dev.picking() {
            self.refresh_developer_paths(cx);
        }
    }

    pub(crate) fn refresh_developer_tools(&mut self, cx: &mut Context<Self>) {
        let token = self.send_service("settings", self.active, json!({"action":"gitTools"}), cx);
        let dev = &mut self.live_settings.developer;
        dev.pending_tools = token;
        dev.tools_failed = token.is_none();
    }

    pub(crate) fn refresh_developer_paths(&mut self, cx: &mut Context<Self>) {
        let token = self.send_service(
            "settings",
            self.active,
            json!({"action":"developerPaths"}),
            cx,
        );
        let dev = &mut self.live_settings.developer;
        dev.pending_path = token.map(|id| (id, None));
        dev.paths_failed = token.is_none();
    }

    fn can_pick_developer_path(&self) -> bool {
        self.overlay == Some(Overlay::Settings)
            && self.settings.section == SectionId::Devtools
            && self.settings.subpage.is_none()
            && self.settings.host_scope.is_none()
            && self.settings.search_query().is_empty()
            && !self.is_remote_workspace()
            && (self.live.is_none() || self.services_ready())
            && !self.live_settings.developer.picking()
    }

    pub(crate) fn pick_developer_path(&mut self, kind: PathKind, cx: &mut Context<Self>) {
        if !self.can_pick_developer_path() {
            return;
        }
        let epoch = self.settings.scroll_epoch;
        let row = self.active;
        let live = self.live.is_some();
        self.live_settings.developer.dialog = Some((kind, epoch));
        self.live_settings.developer.invalid_path = None;
        cx.notify();
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: kind == PathKind::Shell,
            directories: kind == PathKind::Worktree,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let selected = dialog.await;
            let _ = this.update(cx, |this, cx| {
                if !this.live_settings.developer.finish_dialog(kind, epoch) {
                    return;
                }
                // A native chooser can outlive the section that opened it.
                // Never carry its executable or path into another context.
                cx.notify();
                if live != this.live.is_some()
                    || this.active != row
                    || this.settings.scroll_epoch != epoch
                    || !this.can_pick_developer_path()
                {
                    return;
                }
                match selected {
                    Ok(Ok(None)) => return,
                    Ok(Ok(Some(paths))) if paths.len() == 1 && paths[0].to_str().is_some() => {
                        this.save_developer_path(kind, paths[0].to_str().map(str::to_owned), cx);
                    }
                    _ => this.live_settings.developer.invalid_path = Some(kind),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn save_developer_path(
        &mut self,
        kind: PathKind,
        path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if !self.can_pick_developer_path() {
            return;
        }
        self.live_settings.developer.invalid_path = None;
        if self.live.is_none() {
            kind.assign(
                self.live_settings.developer.paths.get_or_insert_default(),
                path,
            );
        } else {
            let data = json!({"action":"pickDeveloperPath", "field":kind.wire(), "path":path});
            let token = self.send_service("settings", self.active, data, cx);
            let dev = &mut self.live_settings.developer;
            dev.pending_path = token.map(|id| (id, Some(kind)));
            if token.is_none() {
                dev.invalid_path = Some(kind);
            }
        }
        cx.notify();
    }

    pub(super) fn receive_developer_service(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let dev = &mut self.live_settings.developer;
        if dev.pending_tools == Some(token) {
            match result {
                Ok(value) => dev.update_tools(value),
                Err(_) => {
                    dev.pending_tools = None;
                    dev.tools_failed = true;
                }
            }
        } else if let Some((_, field)) = dev.pending_path.take_if(|(id, _)| *id == token) {
            match result.as_ref().ok().and_then(|value| {
                (value.get("worktreeRoot").is_some() && value.get("shellPath").is_some())
                    .then(|| serde_json::from_value(value.clone()).ok())
                    .flatten()
            }) {
                Some(paths) => {
                    dev.paths = Some(paths);
                    dev.paths_failed = false;
                    dev.invalid_path = None;
                }
                None if field.is_some() => dev.invalid_path = field,
                None => dev.paths_failed = true,
            }
        } else {
            return false;
        }
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use crate::settings_live::{Snapshot, capture, delta};

    #[test]
    fn preferences_round_trip_and_clear_a_terminal_font() {
        let mut settings = Settings::default();
        let before = capture(&settings);
        settings.terminal_font_family = Some("Cascadia Mono".to_owned());
        settings.autofix_max_failures = 20;
        settings.auto_update_extensions = false;
        let after = capture(&settings);
        assert_eq!(
            delta(&before, &after),
            Some(json!({
                "git": {"autoFixMaxFailures":20},
                "terminal":{"fontFamily":"Cascadia Mono"},
                "updates":{"autoUpdateSafeExtensions":false}
            }))
        );
        let saved: Snapshot = serde_json::from_value(after.clone()).unwrap();
        let mut restored = Settings::default();
        saved.install(&mut restored);
        assert_eq!(restored.terminal_family().as_ref(), "Cascadia Mono");
        assert_eq!(restored.autofix_max_failures, 20);
        assert!(!restored.auto_update_extensions);
        restored.terminal_font_family = None;
        assert_eq!(restored.terminal_family().as_ref(), restored.code_family());
        assert_eq!(
            delta(&after, &capture(&restored)),
            Some(json!({"terminal":{"fontFamily":null}}))
        );
    }

    #[test]
    fn a_late_chooser_cannot_consume_another_kind_or_another_visit() {
        let mut state = State {
            dialog: Some((PathKind::Worktree, 2)),
            ..State::default()
        };
        assert!(state.picking());
        assert!(!state.finish_dialog(PathKind::Worktree, 1));
        assert!(!state.finish_dialog(PathKind::Shell, 2));
        assert!(state.picking());
        assert!(state.finish_dialog(PathKind::Worktree, 2));
        assert!(!state.picking());
        assert!(!state.finish_dialog(PathKind::Worktree, 2));
    }

    #[test]
    fn invalid_cli_results_show_a_retry_instead_of_a_missing_executable() {
        let mut state = State::default();
        state.update_tools(&json!({"gitFound":true,"ghState":"unavailable"}));
        assert!(state.tools_failed);
        assert!(state.tools.is_none());
        state.update_tools(&json!({"gitFound":false,"ghState":"signed-out"}));
        assert!(!state.tools_failed);
        let tools = state.tools.unwrap();
        assert_eq!(tools.gh_state, CliState::SignedOut);
        assert!(!tools.git_found);
    }
}
