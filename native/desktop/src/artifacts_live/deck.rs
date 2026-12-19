//! Isolated per-session state and safe preview loading for the live `Pane::Deck` sidebar.
//! Keeps side-pane slide reading, version switching, and image caching strictly scoped to
//! the active local live session so it never leaks across sessions, never runs on remote
//! workspaces, and never clobbers unsaved drafts in the full Artifacts page.
use std::collections::HashMap;

use gpui::{Context, FocusHandle, ScrollHandle, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Pane, Workbench,
    artifacts_live::{
        ArtifactContent, ArtifactDetail, ArtifactSummary, LiveKind,
        images::{
            ImageCache, ImageEntry, ParsedImageOutcome, PendingImage, decode_ready_image,
            is_artifact_image_path, parse_image_response,
        },
    },
};

const MAX_TRACKED_SESSIONS: usize = 32;

/// Active, readable slide decks genuinely belonging to `session_key`, newest first.
pub(crate) fn session_slides<'a>(
    items: &'a [ArtifactSummary],
    session_key: &str,
) -> Vec<&'a ArtifactSummary> {
    let mut slides: Vec<&'a ArtifactSummary> = items
        .iter()
        .filter(|item| {
            item.deleted_at.is_none()
                && item.kind == LiveKind::Slides
                && item.supported
                && item.session_id.as_deref() == Some(session_key)
        })
        .collect();
    slides.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    slides
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SessionDeckSelection {
    pub(crate) artifact_id: Option<String>,
    pub(crate) selected_slide: usize,
    pub(crate) grid: bool,
    pub(crate) notes_hidden: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingDeckRead {
    pub(crate) token: u32,
    pub(crate) row_id: usize,
    pub(crate) session_key: String,
    pub(crate) artifact_id: String,
}

#[derive(Deserialize)]
struct DeckReadPayload {
    detail: ArtifactDetail,
}

#[derive(Default)]
pub(crate) struct DeckState {
    per_session: HashMap<String, SessionDeckSelection>,
    session_order: Vec<String>,
    pub(crate) active_session_key: Option<String>,
    pub(crate) active_artifact_id: Option<String>,
    pub(crate) detail: Option<ArtifactDetail>,
    pub(crate) detail_error: Option<String>,
    pub(crate) requested_version: Option<u64>,
    pub(crate) read_in_flight: Option<PendingDeckRead>,
    pub(crate) dirty: bool,
    pub(crate) images: ImageCache,
    pub(crate) focus: Option<FocusHandle>,
    pub(crate) scroll: ScrollHandle,
    pub(crate) version_picker_open: bool,
}

impl DeckState {
    pub(crate) fn is_loading(&self) -> bool {
        self.read_in_flight.is_some()
    }

    pub(crate) fn matches_read_token(&self, token: u32) -> bool {
        token != 0
            && self
                .read_in_flight
                .as_ref()
                .is_some_and(|p| p.token == token)
    }

    pub(crate) fn clear_active(&mut self) {
        self.active_session_key = None;
        self.active_artifact_id = None;
        self.detail = None;
        self.detail_error = None;
        self.requested_version = None;
        self.read_in_flight = None;
        self.dirty = false;
        self.version_picker_open = false;
        self.images.clear();
    }

    fn slot_mut(&mut self, session_key: &str) -> &mut SessionDeckSelection {
        if !self.per_session.contains_key(session_key) {
            while self.session_order.len() >= MAX_TRACKED_SESSIONS {
                let oldest = self.session_order.remove(0);
                self.per_session.remove(&oldest);
            }
            self.session_order.push(session_key.to_owned());
        }
        self.per_session.entry(session_key.to_owned()).or_default()
    }

    pub(crate) fn current_selection(&self) -> SessionDeckSelection {
        self.active_session_key
            .as_deref()
            .and_then(|k| self.per_session.get(k))
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn set_selected_slide(&mut self, idx: usize) {
        if let Some(key) = self.active_session_key.clone() {
            self.slot_mut(&key).selected_slide = idx;
        }
    }

    pub(crate) fn set_grid(&mut self, grid: bool) {
        if let Some(key) = self.active_session_key.clone() {
            self.slot_mut(&key).grid = grid;
        }
    }

    pub(crate) fn set_notes_hidden(&mut self, hidden: bool) {
        if let Some(key) = self.active_session_key.clone() {
            self.slot_mut(&key).notes_hidden = hidden;
        }
    }

    pub(crate) fn remember_artifact(&mut self, session_key: &str, artifact_id: &str) {
        let slot = self.slot_mut(session_key);
        if slot.artifact_id.as_deref() != Some(artifact_id) {
            slot.artifact_id = Some(artifact_id.to_owned());
            slot.selected_slide = 0;
            slot.grid = false;
        }
    }

    /// Synchronizes active deck state against the current local session and its slide list.
    /// Returns `Some(artifact_id)` when a fresh `artifacts.read` should be requested.
    pub(crate) fn sync_session(
        &mut self,
        session_key: Option<&str>,
        slides: &[&ArtifactSummary],
    ) -> Option<String> {
        let Some(key) = session_key else {
            self.clear_active();
            return None;
        };
        if slides.is_empty() {
            self.clear_active();
            return None;
        }

        let preferred = self
            .per_session
            .get(key)
            .and_then(|slot| slot.artifact_id.as_deref())
            .filter(|id| slides.iter().any(|item| item.id == *id))
            .map(str::to_owned)
            .unwrap_or_else(|| slides[0].id.clone());

        let switched = self.active_session_key.as_deref() != Some(key)
            || self.active_artifact_id.as_deref() != Some(preferred.as_str());
        if switched {
            self.remember_artifact(key, &preferred);
            self.active_session_key = Some(key.to_owned());
            self.active_artifact_id = Some(preferred.clone());
            self.detail = None;
            self.detail_error = None;
            self.requested_version = None;
            self.read_in_flight = None;
            self.dirty = false;
            self.version_picker_open = false;
            self.images.clear();
            self.scroll.set_offset(Default::default());
            return Some(preferred);
        }

        if self.read_in_flight.is_some() {
            return None;
        }
        let needs_load = self.dirty
            || (self.detail.is_none() && self.detail_error.is_none())
            || self
                .detail
                .as_ref()
                .is_some_and(|d| d.summary.id != preferred);
        needs_load.then_some(preferred)
    }

    pub(crate) fn apply_read_response(
        &mut self,
        row_id: usize,
        token: u32,
        active_row: usize,
        current_session_key: Option<&str>,
        remote_workspace: bool,
        result: Result<Value, String>,
    ) -> bool {
        let Some(pending) = &self.read_in_flight else {
            return false;
        };
        if pending.token != token || pending.row_id != row_id {
            return false;
        }
        let pending = self.read_in_flight.take().unwrap();
        if remote_workspace
            || row_id != active_row
            || current_session_key != Some(pending.session_key.as_str())
            || self.active_session_key.as_deref() != Some(pending.session_key.as_str())
            || self.active_artifact_id.as_deref() != Some(pending.artifact_id.as_str())
        {
            return false;
        }

        match result {
            Ok(value) => match serde_json::from_value::<DeckReadPayload>(value) {
                Ok(payload) => {
                    let detail = payload.detail;
                    // Never show deleted, non-slide, or wrong-session artifacts in this session's Deck.
                    if detail.summary.id != pending.artifact_id
                        || detail.summary.kind != LiveKind::Slides
                        || detail.summary.deleted_at.is_some()
                        || detail.summary.session_id.as_deref()
                            != Some(pending.session_key.as_str())
                    {
                        self.detail = None;
                        self.detail_error = Some("not_found".into());
                        return true;
                    }
                    let target_changed = self.detail.as_ref().is_none_or(|prev| {
                        prev.summary.id != detail.summary.id || prev.version != detail.version
                    });
                    if target_changed {
                        self.images.reset_for(&detail.summary.id, detail.version);
                    }
                    let slide_count = match &detail.content {
                        ArtifactContent::Slides { slides, .. } => slides.len(),
                        _ => 0,
                    };
                    let slot = self.slot_mut(&pending.session_key);
                    slot.artifact_id = Some(detail.summary.id.clone());
                    if slide_count == 0 {
                        slot.selected_slide = 0;
                        slot.grid = false;
                    } else if slot.selected_slide >= slide_count {
                        slot.selected_slide = slide_count - 1;
                    }
                    self.detail = Some(detail);
                    self.detail_error = None;
                    self.dirty = false;
                }
                Err(_) => {
                    self.detail_error = Some("invalid_response".into());
                }
            },
            Err(code) => {
                self.detail_error = Some(code);
            }
        }
        true
    }

    pub(crate) fn note_push_version(&mut self, id: &str, version: u64) -> bool {
        let Some(detail) = &mut self.detail else {
            return false;
        };
        if detail.summary.id != id {
            return false;
        }
        let was_latest = detail.version >= detail.latest_version;
        detail.latest_version = detail.latest_version.max(version);
        detail.summary.version = detail.summary.version.max(version);
        if was_latest && version > detail.version {
            self.dirty = true;
        }
        true
    }

    pub(crate) fn note_list_updated(&mut self, items: &[ArtifactSummary]) {
        let Some(detail) = &mut self.detail else {
            return;
        };
        if let Some(updated) = items.iter().find(|item| item.id == detail.summary.id) {
            let was_latest = detail.version >= detail.latest_version;
            detail.summary = updated.clone();
            detail.title = updated.title.clone();
            detail.latest_version = detail.latest_version.max(updated.version);
            if was_latest && updated.version > detail.version {
                self.dirty = true;
            }
        }
    }
}

impl Workbench {
    /// Returns the active session's key only when running on a local live workspace.
    pub(crate) fn current_local_live_session_key(&self) -> Option<&str> {
        if self.live.is_none() || self.is_remote_workspace() {
            return None;
        }
        let session = self.sessions.get(self.active)?;
        if session.archived {
            return None;
        }
        session.live.session_key()
    }

    /// True only when the active local live session genuinely has readable Slides artifacts.
    pub(crate) fn live_deck_available(&self) -> bool {
        self.current_local_live_session_key()
            .is_some_and(|key| !session_slides(&self.live_artifacts.items, key).is_empty())
    }

    /// Opens `Pane::Deck` focused on a specific Slides artifact belonging to the current local session.
    pub(crate) fn open_live_deck_artifact(&mut self, artifact_id: String, cx: &mut Context<Self>) {
        let Some(session_key) = self.current_local_live_session_key().map(str::to_owned) else {
            return;
        };
        let valid = session_slides(&self.live_artifacts.items, &session_key)
            .into_iter()
            .any(|item| item.id == artifact_id);
        if !valid {
            return;
        }
        self.live_artifacts
            .deck
            .remember_artifact(&session_key, &artifact_id);
        self.live_artifacts.deck.active_session_key = Some(session_key);
        self.live_artifacts.deck.active_artifact_id = Some(artifact_id.clone());
        self.live_artifacts.deck.detail = None;
        self.live_artifacts.deck.detail_error = None;
        self.live_artifacts.deck.requested_version = None;
        self.live_artifacts.deck.read_in_flight = None;
        self.live_artifacts.deck.dirty = false;
        self.live_artifacts.deck.version_picker_open = false;
        self.live_artifacts.deck.images.clear();
        self.show_pane(Some(Pane::Deck), cx);
        self.request_live_deck_read(artifact_id, None, cx);
    }

    pub(crate) fn select_live_deck_artifact(
        &mut self,
        artifact_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(session_key) = self.current_local_live_session_key().map(str::to_owned) else {
            return;
        };
        let valid = session_slides(&self.live_artifacts.items, &session_key)
            .into_iter()
            .any(|item| item.id == artifact_id);
        if !valid {
            return;
        }
        if self.live_artifacts.deck.active_artifact_id.as_deref() == Some(artifact_id.as_str())
            && self.live_artifacts.deck.detail.is_some()
        {
            return;
        }
        self.live_artifacts
            .deck
            .remember_artifact(&session_key, &artifact_id);
        self.live_artifacts.deck.active_session_key = Some(session_key);
        self.live_artifacts.deck.active_artifact_id = Some(artifact_id.clone());
        self.live_artifacts.deck.detail = None;
        self.live_artifacts.deck.detail_error = None;
        self.live_artifacts.deck.requested_version = None;
        self.live_artifacts.deck.read_in_flight = None;
        self.live_artifacts.deck.dirty = false;
        self.live_artifacts.deck.version_picker_open = false;
        self.live_artifacts.deck.images.clear();
        self.request_live_deck_read(artifact_id, None, cx);
    }

    pub(crate) fn request_live_deck_read(
        &mut self,
        artifact_id: String,
        version: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() {
            return;
        }
        let Some(session_key) = self.current_local_live_session_key().map(str::to_owned) else {
            return;
        };
        let row_id = self.active;
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("read"));
        payload.insert("id".into(), json!(artifact_id));
        if let Some(ver) = version {
            payload.insert("version".into(), json!(ver));
        } else {
            payload.insert("markSeen".into(), json!(true));
        }
        if let Some(token) = self.send_service("artifacts", row_id, Value::Object(payload), cx) {
            self.live_artifacts.deck.requested_version = version;
            self.live_artifacts.deck.read_in_flight = Some(PendingDeckRead {
                token,
                row_id,
                session_key,
                artifact_id,
            });
            self.live_artifacts.deck.detail_error = None;
            self.live_artifacts.deck.dirty = false;
            self.live_artifacts.deck.version_picker_open = false;
            cx.notify();
        } else {
            self.live_artifacts.deck.detail_error = Some("disconnected".into());
            cx.notify();
        }
    }

    pub(crate) fn request_live_deck_image(&mut self, path: String, cx: &mut Context<Self>) {
        if !self.services_ready() || !is_artifact_image_path(&path) {
            return;
        }
        if self.current_local_live_session_key().is_none() {
            return;
        }
        let Some(detail) = self.live_artifacts.deck.detail.as_ref() else {
            return;
        };
        if !detail.files.iter().any(|f| f.path == path) {
            return;
        }
        let artifact_id = detail.summary.id.clone();
        let version = detail.version;
        self.live_artifacts
            .deck
            .images
            .reset_for(&artifact_id, version);
        if matches!(
            self.live_artifacts.deck.images.entry(&path),
            Some(ImageEntry::Loading | ImageEntry::Ready(_))
        ) {
            return;
        }
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "image",
                "id": artifact_id,
                "version": version,
                "path": path,
            }),
            cx,
        ) {
            self.live_artifacts
                .deck
                .images
                .insert(path.clone(), ImageEntry::Loading);
            self.live_artifacts.deck.images.track_pending(PendingImage {
                token,
                row_id,
                artifact_id,
                version,
                path,
            });
            cx.notify();
        }
    }

    pub(crate) fn retry_live_deck_image(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some(detail) = self.live_artifacts.deck.detail.as_ref() {
            self.live_artifacts
                .deck
                .images
                .reset_for(&detail.summary.id, detail.version);
            self.live_artifacts.deck.images.remove(&path);
        }
        self.request_live_deck_image(path, cx);
    }

    pub(crate) fn open_live_deck_image_lightbox(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ImageEntry::Ready(preview)) = self.live_artifacts.deck.images.entry(path).cloned()
        else {
            return;
        };
        let name = path
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(path)
            .to_owned();
        self.open_image_lightbox(name, preview, window, cx);
    }

    pub(crate) fn handle_live_deck_image_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.live_artifacts.deck.images.take_pending(token) else {
            return;
        };
        let Some(session_key) = self.current_local_live_session_key().map(str::to_owned) else {
            return;
        };
        let target_current = id == pending.row_id
            && self.active == pending.row_id
            && self.pane == Some(Pane::Deck)
            && self.live_artifacts.deck.active_session_key.as_deref() == Some(session_key.as_str())
            && self.live_artifacts.deck.images.artifact_id.as_deref()
                == Some(pending.artifact_id.as_str())
            && self.live_artifacts.deck.images.version == pending.version
            && self.live_artifacts.deck.detail.as_ref().is_some_and(|d| {
                d.summary.id == pending.artifact_id && d.version == pending.version
            });
        if !target_current {
            return;
        }
        let outcome = parse_image_response(&pending, result);
        match outcome {
            ParsedImageOutcome::Immediate(entry) => {
                self.live_artifacts.deck.images.insert(pending.path, entry);
                cx.notify();
            }
            ParsedImageOutcome::DecodeReady {
                mime_type,
                size,
                dimensions,
                base64,
            } => {
                let expected_gen = self.live_artifacts.deck.images.generation;
                let expected_row = pending.row_id;
                let expected_id = pending.artifact_id;
                let expected_ver = pending.version;
                let path = pending.path;
                cx.spawn(async move |this, cx| {
                    let decoded =
                        cx.background_executor()
                            .spawn(async move {
                                decode_ready_image(&mime_type, size, dimensions, &base64)
                            })
                            .await;
                    let _ = this.update(cx, |app, cx| {
                        let still_current = app.active == expected_row
                            && app.pane == Some(Pane::Deck)
                            && app.current_local_live_session_key() == Some(session_key.as_str())
                            && app.live_artifacts.deck.images.generation == expected_gen
                            && app.live_artifacts.deck.images.artifact_id.as_deref()
                                == Some(expected_id.as_str())
                            && app.live_artifacts.deck.images.version == expected_ver;
                        if !still_current {
                            return;
                        }
                        app.live_artifacts.deck.images.insert(path, decoded);
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    /// Jumps from the live Deck side pane to the full Artifacts page without clobbering
    /// any unsaved draft on another artifact.
    pub(crate) fn open_live_deck_in_full_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(art_id) = self.live_artifacts.deck.active_artifact_id.clone() else {
            return;
        };
        if self.live_artifacts_has_unsaved_draft(Some(&art_id), cx) {
            self.notice(
                self.theme.tr(
                    "Save or cancel your unsaved artifact edit before opening another artifact.",
                    "打开其他产物前，请先保存或取消产物页中未保存的编辑或评论。",
                ),
                cx,
            );
            return;
        }
        self.open_live_artifact_from_panel(art_id, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slide_summary(
        id: &str,
        session_id: Option<&str>,
        updated_at: i64,
        deleted_at: Option<i64>,
        kind: &str,
    ) -> ArtifactSummary {
        serde_json::from_value(json!({
            "id": id,
            "title": format!("Deck {id}"),
            "kind": kind,
            "project": "/repo/kettu",
            "projectName": "kettu",
            "sessionId": session_id,
            "sessionTitle": "Session",
            "version": 2,
            "size": 1024,
            "updatedAt": updated_at,
            "deletedAt": deleted_at,
            "unseen": false,
            "editing": false,
            "supported": true,
        }))
        .unwrap()
    }

    fn deck_detail_payload(id: &str, session_id: Option<&str>, version: u64) -> Value {
        json!({
            "detail": {
                "summary": {
                    "id": id,
                    "title": "Q4 Deck",
                    "kind": "slides",
                    "project": "/repo/kettu",
                    "projectName": "kettu",
                    "sessionId": session_id,
                    "sessionTitle": "Session",
                    "version": version,
                    "size": 1024,
                    "updatedAt": 2000,
                    "deletedAt": null,
                    "unseen": false,
                    "editing": false,
                    "supported": true,
                },
                "version": version,
                "latestVersion": version,
                "title": "Q4 Deck",
                "files": [{ "path": "slides.json", "size": 256, "type": "application/json" }],
                "content": {
                    "kind": "slides",
                    "deckTitle": "Q4 Deck",
                    "aspect": "16:9",
                    "totalSlides": 2,
                    "truncated": false,
                    "slides": [
                        { "index": 1, "layout": "title", "title": "Intro", "subtitle": null, "notes": null },
                        { "index": 2, "layout": "bullets", "title": "Plan", "subtitle": null, "bullets": ["Step 1"], "notes": "Note" }
                    ]
                },
                "versions": [{ "version": version, "createdAt": 2000, "byAgent": true, "note": null, "size": 256 }],
                "comments": [],
                "commentsError": null
            }
        })
    }

    #[test]
    fn session_slides_filters_by_session_kind_and_deleted_newest_first() {
        let items = vec![
            slide_summary("art_old", Some("sess-1"), 1000, None, "slides"),
            slide_summary("art_new", Some("sess-1"), 3000, None, "slides"),
            slide_summary("art_del", Some("sess-1"), 4000, Some(5000), "slides"),
            slide_summary("art_doc", Some("sess-1"), 5000, None, "document"),
            slide_summary("art_other", Some("sess-2"), 6000, None, "slides"),
        ];
        let s1 = session_slides(&items, "sess-1");
        assert_eq!(s1.len(), 2);
        assert_eq!(s1[0].id, "art_new");
        assert_eq!(s1[1].id, "art_old");

        let s2 = session_slides(&items, "sess-2");
        assert_eq!(s2.len(), 1);
        assert_eq!(s2[0].id, "art_other");

        assert!(session_slides(&items, "sess-empty").is_empty());
    }

    #[test]
    fn deck_state_isolates_sessions_and_rejects_remote_or_wrong_session_responses() {
        let items = vec![
            slide_summary("art_1", Some("sess-1"), 2000, None, "slides"),
            slide_summary("art_2", Some("sess-2"), 3000, None, "slides"),
        ];
        let mut deck = DeckState::default();

        // Sync session 1 -> requests art_1.
        let s1 = session_slides(&items, "sess-1");
        assert_eq!(
            deck.sync_session(Some("sess-1"), &s1).as_deref(),
            Some("art_1")
        );
        deck.read_in_flight = Some(PendingDeckRead {
            token: 10,
            row_id: 0,
            session_key: "sess-1".into(),
            artifact_id: "art_1".into(),
        });

        // Remote workspace must drop read response cleanly.
        assert!(!deck.apply_read_response(
            0,
            10,
            0,
            Some("sess-1"),
            true,
            Ok(deck_detail_payload("art_1", Some("sess-1"), 2))
        ));
        assert!(deck.detail.is_none());

        // Host returning wrong-session artifact must never display it in sess-1.
        deck.read_in_flight = Some(PendingDeckRead {
            token: 11,
            row_id: 0,
            session_key: "sess-1".into(),
            artifact_id: "art_1".into(),
        });
        assert!(deck.apply_read_response(
            0,
            11,
            0,
            Some("sess-1"),
            false,
            Ok(deck_detail_payload("art_1", Some("sess-2"), 2))
        ));
        assert!(deck.detail.is_none());
        assert_eq!(deck.detail_error.as_deref(), Some("not_found"));

        // Valid response for sess-1 loads and remembers slide position.
        deck.read_in_flight = Some(PendingDeckRead {
            token: 12,
            row_id: 0,
            session_key: "sess-1".into(),
            artifact_id: "art_1".into(),
        });
        assert!(deck.apply_read_response(
            0,
            12,
            0,
            Some("sess-1"),
            false,
            Ok(deck_detail_payload("art_1", Some("sess-1"), 2))
        ));
        assert_eq!(deck.detail.as_ref().unwrap().summary.id, "art_1");
        deck.set_selected_slide(1);
        assert_eq!(deck.current_selection().selected_slide, 1);

        // Switching to a session without slides clears active detail immediately (no leak!).
        let empty: Vec<&ArtifactSummary> = Vec::new();
        assert_eq!(deck.sync_session(Some("sess-empty"), &empty), None);
        assert!(deck.detail.is_none());
        assert!(deck.active_artifact_id.is_none());

        // Switching back to sess-1 restores its remembered slide index.
        assert_eq!(
            deck.sync_session(Some("sess-1"), &s1).as_deref(),
            Some("art_1")
        );
        assert_eq!(deck.current_selection().selected_slide, 1);
    }
}
