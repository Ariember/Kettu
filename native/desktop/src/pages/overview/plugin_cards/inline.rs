//! The viewport owns inline views. A recycled message row must never send
//! actions using the project or session of a newly focused split.
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    time::Instant,
};

use gpui::{App, IntoElement, RenderOnce, WeakEntity};

use super::{
    CardCache, CardLoadState, CardSlotKind, Context, Div, Entry, PluginCardsState, Value, Window,
    Workbench, div, json,
};
use gpui::prelude::*;

const INLINE_CACHE_SIZE: usize = 96;

#[derive(Debug, PartialEq)]
struct Place {
    row: usize,
    session: Option<String>,
    project: Option<String>,
    about: Value,
}

pub(super) struct Binding {
    place: Place,
    used: Instant,
}

impl Place {
    fn request(&self, mut payload: Value) -> (usize, Value) {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("about".into(), self.about.clone());
            for (name, value) in [("sessionId", &self.session), ("projectPath", &self.project)] {
                if let Some(value) = value {
                    obj.insert(name.into(), Value::String(value.clone()));
                } else {
                    obj.remove(name);
                }
            }
        }
        (self.row, payload)
    }
}

impl PluginCardsState {
    fn mount(&mut self, key: &str, place: Place) {
        if let Some(binding) = self.bindings.get_mut(key) {
            binding.used = Instant::now();
            if binding.place == place {
                return;
            }
            self.bindings.remove(key);
        }
        if self.bindings.len() >= INLINE_CACHE_SIZE
            && let Some(oldest) = self
                .bindings
                .iter()
                .filter(|(k, _)| {
                    !self
                        .cards
                        .get(*k)
                        .is_some_and(|c| c.pending_action.is_some())
                })
                .min_by_key(|(_, b)| b.used)
                .map(|(k, _)| k.clone())
        {
            self.bindings.remove(&oldest);
        }
        if self.cards.len() > self.bindings.len() {
            self.prune_missing(&self.bindings.keys().cloned().collect());
        }
        self.bindings.insert(
            key.into(),
            Binding {
                place,
                used: Instant::now(),
            },
        );
    }
}

#[derive(IntoElement)]
struct InlineView {
    owner: WeakEntity<Workbench>,
    row: usize,
    anchor: String,
    entry: Entry,
    about: Value,
}

impl RenderOnce for InlineView {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(owner) = self.owner.upgrade() else {
            return div();
        };
        owner.update(cx, |this, cx| this.render_inline_slot(self, cx))
    }
}

impl Workbench {
    pub(crate) fn inline_plugin_slot(
        row: usize,
        anchor: String,
        entry: Entry,
        about: Value,
        cx: &mut Context<Self>,
    ) -> Div {
        div().w_full().min_w_0().child(InlineView {
            owner: cx.weak_entity(),
            row,
            anchor,
            entry,
            about,
        })
    }

    pub(super) fn plugin_card_about(&self, kind: CardSlotKind, entry: &Entry) -> Value {
        if let Some(binding) = self.plugin_cards_state(kind).bindings.get(&entry.key) {
            return binding.place.about.clone();
        }
        json!({"kind":"card","entry":entry.id})
    }

    pub(super) fn contextual_card_request(
        &self,
        kind: CardSlotKind,
        key: &str,
        row: usize,
        payload: Value,
    ) -> (usize, Value) {
        if let Some(binding) = self.plugin_cards_state(kind).bindings.get(key) {
            return binding.place.request(payload);
        }
        (row, payload)
    }

    fn render_inline_slot(&mut self, slot: InlineView, cx: &mut Context<Self>) -> Div {
        let InlineView {
            row,
            anchor,
            mut entry,
            about,
            ..
        } = slot;
        let Some(session) = self.sessions.get(row) else {
            return div();
        };
        let Some(view) = entry.view.as_ref().filter(|s| !s.is_empty()) else {
            return div();
        };
        let session_id = about
            .get("sessionId")
            .and_then(Value::as_str)
            .or_else(|| session.live.session_key())
            .map(str::to_owned);
        let project = about
            .get("projectPath")
            .and_then(Value::as_str)
            .or_else(|| session.workspace_folder())
            .map(str::to_owned);
        let revision = self.surface_revision_for(&entry.plugin_id);
        let mut hasher = DefaultHasher::new();
        (
            row,
            &entry.key,
            &anchor,
            &entry.slot,
            view,
            &session_id,
            &project,
            &revision,
        )
            .hash(&mut hasher);
        let index = hasher.finish() as usize;
        let key = format!("inline-{index:x}/");
        let kind = CardSlotKind::Inline;
        let zh = self.theme.zh;
        let ready =
            self.services_ready() && self.surface_missing_settings(&entry.plugin_id).is_empty();
        let state = self.plugin_cards_state_mut(kind);
        state.mount(
            &key,
            Place {
                row,
                session: session_id,
                project,
                about,
            },
        );
        let card = state.cards.entry(key.clone()).or_insert_with(|| {
            CardCache::new(
                entry.plugin_id.clone(),
                entry.id.clone(),
                view.clone(),
                zh,
                revision,
            )
        });
        if card.locale_zh != zh {
            card.locale_zh = zh;
            card.needs_refresh = true;
        }
        if ready
            && card.pending_data.is_none()
            && (card.needs_refresh || matches!(card.state, CardLoadState::Idle))
        {
            let quiet = matches!(card.state, CardLoadState::Ready(_));
            card.needs_refresh = false;
            self.request_plugin_card_data(
                kind,
                key.clone(),
                entry.plugin_id.clone(),
                entry.id.clone(),
                view.clone(),
                quiet,
                cx,
            );
        }
        entry.key = key;
        self.render_embedded_plugin_view_body(kind, index, &entry, None, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_place() -> Place {
        Place {
            row: 3,
            session: Some("build".into()),
            project: Some("/orbit".into()),
            about: json!({"kind":"file", "entry":"graph", "path":"map.dot","projectPath":"/orbit","sessionId":"build"}),
        }
    }

    #[test]
    fn inline_actions_keep_the_source_session_and_subject_after_focus_changes() {
        let place = file_place();
        for action in ["views.data", "views.action"] {
            let (row, payload) = place.request(json!({"action":action,"projectPath":"/other","about":{"kind":"card"},"row":"node-2"}));
            assert_eq!(row, 3);
            assert_eq!(payload["about"], place.about);
            assert_eq!(payload["sessionId"], "build");
            assert_eq!(payload["projectPath"], "/orbit");
            assert_eq!(payload["row"], "node-2");
        }
        let standalone = Place {
            row: 0,
            session: None,
            project: None,
            about: json!({"kind":"code","language":"csv","code":"a,b","entry":"fence"}),
        };
        let (_, payload) = standalone.request(json!({"sessionId":"old","projectPath":"/other"}));
        assert!(payload.get("projectPath").is_none() && payload.get("sessionId").is_none());
        assert_eq!(payload["about"]["code"], "a,b");
    }

    #[test]
    fn recycled_inline_rows_discard_late_results_for_the_old_subject() {
        let mut state = PluginCardsState::default();
        let place = file_place();
        state.mount("key", place);
        let mut card = CardCache::new(
            "plugin".into(),
            "graph".into(),
            "map".into(),
            true,
            String::new(),
        );
        card.pending_data = Some((3, 1));
        state.cards.insert("key".into(), card);
        state.mount("key", file_place());
        assert_eq!(state.cards["key"].pending_data, Some((3, 1)));
        let mut next = file_place();
        next.about["path"] = json!("diagram.dot");
        state.mount("key", next);
        assert!(state.apply_data_result(3, 1, &Ok(json!({}))).is_none());
        assert!(state.cards.is_empty());
        for i in 0..=INLINE_CACHE_SIZE {
            state.mount(&i.to_string(), file_place());
        }
        assert_eq!(state.bindings.len(), INLINE_CACHE_SIZE);
        assert!(state.bindings.contains_key(&INLINE_CACHE_SIZE.to_string()));
    }
}
