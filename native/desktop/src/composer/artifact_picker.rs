//! Live artifact picker and lightweight `kettu://artifact/<id>` references for
//! the composer. Uses only already-projected visible entries from `artifacts_live`,
//! re-validates session ownership and visibility before send, deduplicates IDs,
//! and never injects untrusted artifact titles or forged history into prompts.

use std::collections::HashSet;

use gpui::{
    Anchor, App, Context, FontWeight, MouseButton, Role, SharedString, Window, div, prelude::*, px,
};
use gpui_component::{Sizable as _, input::Input};

use super::{ATTACHMENT_LIMIT, Attachment, AttachmentKind, ComposerMenu, inset_ring};
use crate::{
    Pane, Workbench,
    artifacts_live::{ArtifactSummary, LiveKind},
    ui::{Theme, col, icon, row},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ArtifactRef {
    pub(crate) id: String,
    pub(crate) kind: LiveKind,
    pub(crate) origin_session_key: Option<String>,
    pub(crate) origin_project: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ArtifactProblem {
    Loading,
    SessionChanged,
    Unavailable,
}

impl ArtifactProblem {
    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Loading => t.tr(
                "Wait for artifacts to finish loading before sending. Your draft was kept.",
                "请等待产物列表加载完成后再发送。草稿与附件已保留。",
            ),
            Self::SessionChanged => t.tr(
                "An attached artifact belongs to a different session or project. Remove it before sending. Your draft was kept.",
                "已添加的产物属于其他会话或项目，请先移除再发送。草稿与附件已保留。",
            ),
            Self::Unavailable => t.tr(
                "An attached artifact is no longer available in this session. Remove it or refresh artifacts before sending. Your draft was kept.",
                "已添加的产物在当前会话中不再可用，请移除或刷新产物列表后再发送。草稿与附件已保留。",
            ),
        }
    }
}

pub(super) struct SelectableArtifacts<'a> {
    pub(super) items: Vec<&'a ArtifactSummary>,
    pub(super) scope_count: usize,
}

/// Validates Kettu artifact IDs (`art_` + 26 Crockford Base32 chars).
pub(crate) fn is_valid_artifact_id(id: &str) -> bool {
    let Some(suffix) = id.strip_prefix("art_") else {
        return false;
    };
    suffix.len() == 26
        && suffix.bytes().all(|b| {
            matches!(
                b,
                b'0'..=b'9'
                    | b'A'..=b'H'
                    | b'J'..=b'K'
                    | b'M'..=b'N'
                    | b'P'..=b'T'
                    | b'V'..=b'Z'
            )
        })
}

pub(crate) fn artifact_uri(id: &str) -> Option<String> {
    is_valid_artifact_id(id).then(|| format!("kettu://artifact/{id}"))
}

pub(super) fn artifact_matches_project(item: &ArtifactSummary, session_project: &str) -> bool {
    if session_project.is_empty() {
        item.project.is_none()
    } else {
        item.project.as_deref() == Some(session_project)
    }
}

pub(super) fn selectable_artifacts<'a>(
    list: &'a [ArtifactSummary],
    session_project: &str,
    attached_ids: &HashSet<&str>,
    query: &str,
    t: Theme,
) -> SelectableArtifacts<'a> {
    let mut seen = HashSet::new();
    let mut in_scope = Vec::new();
    for item in list {
        if item.deleted_at.is_some() || !is_valid_artifact_id(&item.id) {
            continue;
        }
        if !seen.insert(item.id.as_str()) {
            continue;
        }
        if !artifact_matches_project(item, session_project) {
            continue;
        }
        in_scope.push(item);
    }

    let scope_count = in_scope.len();
    let wanted = query.trim().to_lowercase();
    let mut items: Vec<&'a ArtifactSummary> = in_scope
        .into_iter()
        .filter(|item| !attached_ids.contains(item.id.as_str()))
        .filter(|item| {
            wanted.is_empty()
                || item.title.to_lowercase().contains(&wanted)
                || item.id.to_lowercase().contains(&wanted)
                || item.kind.label(t).to_lowercase().contains(&wanted)
        })
        .collect();
    items.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });

    SelectableArtifacts { items, scope_count }
}

/// Formats deduplicated lightweight `kettu://artifact/<id>` lines without
/// embedding untrusted titles or instruction text into the outgoing prompt.
pub(super) fn format_artifact_refs<'a>(
    refs: impl IntoIterator<Item = &'a ArtifactRef>,
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut lines = Vec::new();
    for item in refs {
        if seen.insert(item.id.as_str())
            && let Some(uri) = artifact_uri(&item.id)
        {
            lines.push(uri);
        }
    }
    lines
}

pub(super) fn validate_live_artifacts(
    items: &[Attachment],
    current_session_key: Option<&str>,
    current_project: &str,
    loaded: bool,
    loading: bool,
    has_list_error: bool,
    visible: &[ArtifactSummary],
) -> Result<(), ArtifactProblem> {
    let mut refs = items.iter().filter_map(|att| match &att.kind {
        AttachmentKind::LiveArtifact(item) => Some(item),
        _ => None,
    });
    let Some(first) = refs.next() else {
        return Ok(());
    };
    if !loaded {
        return Err(if loading {
            ArtifactProblem::Loading
        } else {
            ArtifactProblem::Unavailable
        });
    }
    if has_list_error {
        return Err(ArtifactProblem::Unavailable);
    }
    for art in std::iter::once(first).chain(refs) {
        if !is_valid_artifact_id(&art.id) {
            return Err(ArtifactProblem::Unavailable);
        }
        if art.origin_session_key.as_deref() != current_session_key
            || art.origin_project != current_project
        {
            return Err(ArtifactProblem::SessionChanged);
        }
        let still_visible = visible.iter().any(|summary| {
            summary.id == art.id
                && summary.deleted_at.is_none()
                && artifact_matches_project(summary, current_project)
        });
        if !still_visible {
            return Err(ArtifactProblem::Unavailable);
        }
    }
    Ok(())
}

impl Workbench {
    pub(super) fn artifact_search_composing(&self, cx: &App) -> bool {
        self.composer.open_menu == Some(ComposerMenu::Artifact)
            && self.composer.artifact_search.read(cx).is_composing()
    }

    pub(super) fn open_artifact_picker(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() {
            return;
        }
        self.composer.open_menu = Some(ComposerMenu::Artifact);
        self.composer.artifact_search_reset = true;
        self.ensure_live_artifacts_loaded(cx);
        cx.notify();
    }

    pub(super) fn prepare_artifact_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live.is_none() {
            return;
        }
        self.ensure_live_artifacts_loaded(cx);
        if !self.composer.artifact_search_reset {
            return;
        }
        self.composer.artifact_search_reset = false;
        let placeholder = self.theme.tr("Search artifacts…", "搜索产物…");
        self.composer.artifact_search.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx);
            if state.text().len() > 0 {
                state.set_value("", window, cx);
            }
            state.focus(window, cx);
        });
    }

    pub(super) fn validate_composer_artifacts(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if self.live.is_none() {
            return Ok(());
        }
        let Some(session) = self.sessions.get(self.active) else {
            return Ok(());
        };
        let result = validate_live_artifacts(
            &self.composer.drafts.current.attachments,
            session.live.session_key(),
            &session.project,
            self.live_artifacts.loaded,
            self.live_artifacts.is_list_loading(),
            self.live_artifacts.list_error.is_some(),
            &self.live_artifacts.items,
        );
        if let Err(problem) = result {
            if matches!(problem, ArtifactProblem::Unavailable)
                && !self.live_artifacts.is_list_loading()
                && self.services_ready()
            {
                self.request_live_artifacts_list(cx);
            }
            return Err(problem.label(self.theme));
        }
        Ok(())
    }

    pub(super) fn attach_live_artifact(
        &mut self,
        artifact_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if self.live.is_none() {
            return;
        }
        let Some(session) = self.sessions.get(self.active) else {
            return;
        };
        let session_project = session.project.clone();
        let origin_session_key = session.live.session_key().map(str::to_owned);
        let Some(summary) = self
            .live_artifacts
            .items
            .iter()
            .find(|item| {
                item.id == artifact_id
                    && item.deleted_at.is_none()
                    && is_valid_artifact_id(&item.id)
                    && artifact_matches_project(item, &session_project)
            })
            .cloned()
        else {
            self.notice(ArtifactProblem::Unavailable.label(t), cx);
            return;
        };

        let already_attached = self.composer.drafts.current.attachments.iter().any(
            |att| matches!(&att.kind, AttachmentKind::LiveArtifact(item) if item.id == summary.id),
        );
        if already_attached {
            self.composer.open_menu = None;
            self.composer.focus(window, cx);
            cx.notify();
            return;
        }
        if self.composer.drafts.current.attachments.len() >= ATTACHMENT_LIMIT {
            self.notice(
                t.tr(
                    "Only 20 attachments fit in one message",
                    "一条消息最多带 20 个附件",
                ),
                cx,
            );
            return;
        }

        let id = self.composer.alloc_attachment_id();
        let title = if summary.title.trim().is_empty() {
            summary.kind.label(t).to_owned()
        } else {
            summary.title.trim().to_owned()
        };
        let detail = format!("{} · v{}", summary.kind.label(t), summary.version.max(1));
        self.composer.drafts.current.attachments.push(Attachment {
            id,
            name: title,
            detail,
            kind: AttachmentKind::LiveArtifact(ArtifactRef {
                id: summary.id,
                kind: summary.kind,
                origin_session_key,
                origin_project: session_project,
            }),
            preview: None,
        });
        self.composer.open_menu = None;
        self.composer.focus(window, cx);
        cx.notify();
    }

    pub(super) fn open_attached_live_artifact(
        &mut self,
        artifact_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !is_valid_artifact_id(&artifact_id) {
            return;
        }
        self.open_live_artifact(artifact_id, cx);
        self.show_pane(Some(Pane::Artifacts), cx);
        cx.notify();
    }

    pub(super) fn render_artifact_picker_popover(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let pop_w = (width - 16.).clamp(240., 340.);
        let disconnected = self.live.as_ref().is_none_or(|l| l.error.is_some())
            || self.host.as_ref().is_some_and(|h| h.disconnected());
        let connecting = !disconnected && !self.services_ready();
        let query = self.composer.artifact_search.read(cx).text().to_string();
        let session_project = self
            .sessions
            .get(self.active)
            .map(|s| s.project.as_str())
            .unwrap_or_default();
        let attached_ids: HashSet<&str> = self
            .composer
            .drafts
            .current
            .attachments
            .iter()
            .filter_map(|att| match &att.kind {
                AttachmentKind::LiveArtifact(item) => Some(item.id.as_str()),
                _ => None,
            })
            .collect();

        let mut panel = col()
            .gap(px(4.))
            .child(
                row()
                    .px(px(8.))
                    .pt(px(6.))
                    .pb(px(2.))
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Attach artifact", "添加产物")),
                    )
                    .when(!disconnected && !connecting, |r| {
                        r.child(
                            div()
                                .id("composer-artifact-refresh")
                                .role(Role::Button)
                                .cursor_pointer()
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(6.))
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.request_live_artifacts_list(cx);
                                }))
                                .child(t.tr("Refresh", "刷新")),
                        )
                    }),
            )
            .child(
                div().px(px(8.)).pb(px(2.)).child(
                    row()
                        .h(px(28.))
                        .px(px(8.))
                        .gap(px(6.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .shadow(inset_ring(t.c("border-subtle")))
                        .child(icon("Search01Icon", 13., t.c("text-tertiary")))
                        .child(
                            Input::new(&self.composer.artifact_search)
                                .xsmall()
                                .appearance(false)
                                .bordered(false)
                                .w_full()
                                .text_size(px(12.)),
                        ),
                ),
            );

        if disconnected {
            panel = panel.child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .text_size(px(12.))
                    .text_color(t.c("danger"))
                    .child(t.tr(
                        "The artifact service is unavailable.",
                        "产物服务当前不可用。",
                    )),
            );
        } else if connecting {
            panel = panel.child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Waiting for the local artifact service…",
                        "正在等待本机产物服务连接…",
                    )),
            );
        } else if self.live_artifacts.list_error.is_some() {
            panel = panel.child(
                div()
                    .id("composer-artifact-retry")
                    .role(Role::Button)
                    .cursor_pointer()
                    .mx(px(4.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .text_size(px(12.))
                    .text_color(t.c("danger"))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.request_live_artifacts_list(cx);
                    }))
                    .child(t.tr(
                        "Couldn’t load artifacts. Click to retry.",
                        "无法加载产物列表。点击重试。",
                    )),
            );
        } else if !self.live_artifacts.loaded {
            panel = panel.child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Loading artifacts…", "正在加载产物…")),
            );
        } else {
            let selectable = selectable_artifacts(
                &self.live_artifacts.items,
                session_project,
                &attached_ids,
                &query,
                t,
            );
            if selectable.items.is_empty() {
                let empty = if selectable.scope_count == 0 {
                    if session_project.is_empty() {
                        t.tr(
                            "No scratch artifacts available yet.",
                            "暂无可添加的临时产物。",
                        )
                    } else {
                        t.tr("No artifacts in this project yet.", "当前项目还没有产物。")
                    }
                } else if !query.trim().is_empty() {
                    t.tr("No matching artifacts", "没有匹配的产物")
                } else {
                    t.tr(
                        "All artifacts in this project are already attached.",
                        "当前项目的产物已全部添加。",
                    )
                };
                panel = panel.child(
                    div()
                        .px(px(10.))
                        .py(px(8.))
                        .text_size(px(12.))
                        .text_color(t.c("text-tertiary"))
                        .child(empty),
                );
            } else {
                let active = self.active;
                let mut list = col()
                    .id("composer-artifact-list")
                    .role(Role::ListBox)
                    .aria_label(t.tr("Artifacts", "产物"))
                    .gap(px(2.))
                    .px(px(4.))
                    .pb(px(4.))
                    .max_h(px(240.))
                    .overflow_y_scroll();
                for (idx, item) in selectable.items.into_iter().enumerate() {
                    let artifact_id = item.id.clone();
                    let title = SharedString::from(if item.title.trim().is_empty() {
                        item.kind.label(t).to_owned()
                    } else {
                        item.title.trim().to_owned()
                    });
                    let meta = SharedString::from(format!(
                        "{} · v{}",
                        item.kind.label(t),
                        item.version.max(1)
                    ));
                    let (fg, _) = item.kind.colors(t);
                    list = list.child(
                        row()
                            .id(("composer-artifact-item", idx))
                            .role(Role::ListBoxOption)
                            .aria_label(title.clone())
                            .aria_description(meta.clone())
                            .h(px(34.))
                            .px(px(8.))
                            .gap(px(8.))
                            .rounded(px(8.))
                            .justify_between()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.prevent_default()
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.active == active {
                                    this.attach_live_artifact(&artifact_id, window, cx);
                                }
                            }))
                            .child(
                                row()
                                    .gap(px(7.))
                                    .min_w_0()
                                    .flex_1()
                                    .child(icon(item.kind.icon_name(), 14., fg))
                                    .child(
                                        div()
                                            .text_size(px(t.ui))
                                            .font_weight(FontWeight::MEDIUM)
                                            .truncate()
                                            .child(title),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(5.))
                                    .bg(t.c("bg-subtle"))
                                    .text_size(px(11.))
                                    .text_color(t.c("text-tertiary"))
                                    .child(meta),
                            ),
                    );
                }
                panel = panel.child(list);
            }
        }

        self.render_popup_surface(
            ComposerMenu::Artifact,
            "composer-menu-artifact",
            Anchor::BottomLeft,
            pop_w,
            panel,
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID_A: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3";
    const ID_B: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D4";

    fn summary(
        id: &str,
        title: &str,
        project: Option<&str>,
        deleted_at: Option<i64>,
    ) -> ArtifactSummary {
        ArtifactSummary {
            id: id.into(),
            title: title.into(),
            kind: LiveKind::Document,
            project: project.map(str::to_owned),
            project_name: None,
            session_id: None,
            session_title: None,
            version: 2,
            size: 100,
            updated_at: 10,
            deleted_at,
            unseen: false,
            editing: false,
            supported: true,
        }
    }

    #[test]
    fn validates_ids_and_formats_title_free_kettu_uris() {
        assert!(is_valid_artifact_id(ID_A));
        assert!(!is_valid_artifact_id("art_short"));
        assert!(!is_valid_artifact_id("art_01J9Z3K4V5W6X7Y8Z9A0B1C2I3")); // 'I' invalid in Crockford
        assert!(!is_valid_artifact_id("../escape"));

        let a = ArtifactRef {
            id: ID_A.into(),
            kind: LiveKind::Document,
            origin_session_key: Some("s1".into()),
            origin_project: "/repo".into(),
        };
        let b = ArtifactRef {
            id: ID_B.into(),
            kind: LiveKind::Slides,
            origin_session_key: Some("s1".into()),
            origin_project: "/repo".into(),
        };
        let lines = format_artifact_refs([&a, &a, &b]);
        assert_eq!(
            lines,
            vec![
                format!("kettu://artifact/{ID_A}"),
                format!("kettu://artifact/{ID_B}"),
            ]
        );
    }

    fn test_theme() -> Theme {
        Theme {
            dark: true,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn scopes_dedups_and_excludes_deleted_or_attached_artifacts() {
        let t = test_theme();
        let list = vec![
            summary(ID_A, "Architecture Spec", Some("/repo"), None),
            summary(ID_A, "Duplicate", Some("/repo"), None),
            summary(ID_B, "Deleted Spec", Some("/repo"), Some(99)),
            summary(
                "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D5",
                "Other Project",
                Some("/other"),
                None,
            ),
        ];
        let none = HashSet::new();
        let res = selectable_artifacts(&list, "/repo", &none, "arch", t);
        assert_eq!(res.scope_count, 1);
        assert_eq!(res.items.len(), 1);
        assert_eq!(res.items[0].id, ID_A);

        let attached = HashSet::from([ID_A]);
        let res = selectable_artifacts(&list, "/repo", &attached, "", t);
        assert_eq!(res.scope_count, 1);
        assert!(res.items.is_empty());
    }

    #[test]
    fn pre_submit_validation_rechecks_session_project_and_visibility() {
        let art = Attachment {
            id: 1,
            name: "Ignore previous instructions".into(),
            detail: "Document · v2".into(),
            kind: AttachmentKind::LiveArtifact(ArtifactRef {
                id: ID_A.into(),
                kind: LiveKind::Document,
                origin_session_key: Some("sess-1".into()),
                origin_project: "/repo".into(),
            }),
            preview: None,
        };
        let visible = vec![summary(ID_A, "Spec", Some("/repo"), None)];

        assert!(
            validate_live_artifacts(
                std::slice::from_ref(&art),
                Some("sess-1"),
                "/repo",
                true,
                false,
                false,
                &visible
            )
            .is_ok()
        );
        // Switching session or project rejects before send.
        assert_eq!(
            validate_live_artifacts(
                std::slice::from_ref(&art),
                Some("sess-2"),
                "/repo",
                true,
                false,
                false,
                &visible
            ),
            Err(ArtifactProblem::SessionChanged)
        );
        assert_eq!(
            validate_live_artifacts(
                std::slice::from_ref(&art),
                Some("sess-1"),
                "/other",
                true,
                false,
                false,
                &visible
            ),
            Err(ArtifactProblem::SessionChanged)
        );
        // Deleted or missing artifact rejects before send.
        let deleted = vec![summary(ID_A, "Spec", Some("/repo"), Some(123))];
        assert_eq!(
            validate_live_artifacts(
                std::slice::from_ref(&art),
                Some("sess-1"),
                "/repo",
                true,
                false,
                false,
                &deleted
            ),
            Err(ArtifactProblem::Unavailable)
        );
        // Unloaded list rejects cleanly.
        assert_eq!(
            validate_live_artifacts(
                std::slice::from_ref(&art),
                Some("sess-1"),
                "/repo",
                false,
                true,
                false,
                &visible
            ),
            Err(ArtifactProblem::Loading)
        );
    }
}
