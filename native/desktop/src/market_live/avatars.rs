//! Independent Marketplace Bot Avatar Packs submodule (`crate::market_live::avatars`).
//! Owns avatar pack state, `"avatars.*"` service protocol handling, community discovery,
//! listing detail & 5-state expression preview, one-click install, local folder install,
//! installed pack management, and Bot avatar picker integration.

mod actions;
mod dialogs;
mod model;
mod view;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::{Entity, Image, ScrollHandle, Subscription};
use gpui_component::input::InputState;

use self::model::{
    ActiveDialog, AvatarState, AvatarsStateResponse, AvatarsTab, CommunityAvatarDetail, PendingKind,
};

#[derive(Default)]
pub(crate) struct State {
    pending: HashMap<(usize, u32), PendingKind>,
    snapshot: Option<AvatarsStateResponse>,
    error: Option<String>,
    notice: Option<String>,

    active_tab: AvatarsTab,
    card_states: HashMap<String, AvatarState>,
    dialog: Option<ActiveDialog>,
    community_detail: Option<CommunityAvatarDetail>,
    community_detail_error: Option<String>,

    /// Decoded preview images keyed by logical cache key (`pack:<pack_id>:<asset_path>` or
    /// `preview:<sha256>` or `idle:<pack_id>:<avatar_id>` or `sample:<listing_id>:<avatar_id>:<state>`).
    images: HashMap<String, Arc<Image>>,
    /// Keys currently being decoded on background threads or fetched from the host.
    in_flight_assets: HashSet<String>,

    scroll: ScrollHandle,
    search_input: Option<Entity<InputState>>,
    _search_sub: Option<Subscription>,
    folder_input: Option<Entity<InputState>>,
    _folder_sub: Option<Subscription>,
}

impl State {
    pub(crate) fn is_busy(&self) -> bool {
        self.pending.values().any(|kind| {
            !matches!(
                kind,
                PendingKind::Asset(_)
                    | PendingKind::PreviewAsset(_)
                    | PendingKind::ReadAvatar(_, _)
            )
        })
    }

    fn is_state_loading(&self) -> bool {
        self.pending
            .values()
            .any(|kind| matches!(kind, PendingKind::State))
    }

    fn is_detail_loading(&self, listing_id: &str) -> bool {
        self.pending
            .values()
            .any(|kind| matches!(kind, PendingKind::Detail(id) if id == listing_id))
    }

    fn is_installing_listing(&self, listing_id: &str) -> bool {
        self.pending
            .values()
            .any(|kind| matches!(kind, PendingKind::InstallMarketplace(id) if id == listing_id))
    }

    fn is_removing_pack(&self, pack_id: &str) -> bool {
        self.pending
            .values()
            .any(|kind| matches!(kind, PendingKind::Remove(id) if id == pack_id))
    }

    fn is_installing_folder(&self) -> bool {
        self.pending
            .values()
            .any(|kind| matches!(kind, PendingKind::InstallFolder))
    }

    fn is_applying_to_bot(&self) -> bool {
        self.pending
            .values()
            .any(|kind| matches!(kind, PendingKind::ApplyToBot))
    }

    fn card_state_for(&self, key: &str) -> AvatarState {
        self.card_states
            .get(key)
            .copied()
            .unwrap_or(AvatarState::Idle)
    }
}

#[cfg(test)]
mod tests {
    use super::model::{
        AvatarState, AvatarsStateResponse, CommunityAvatarPack, InstalledAvatarPack,
        community_matches_query, decode_pack_data_url, installed_matches_query,
    };
    use super::*;
    use serde_json::json;

    const TINY_PNG_URL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    const SAFE_SVG_URL: &str = "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAxNiAxNiI+PGNpcmNsZSBjeD0iOCIgY3k9IjgiIHI9IjYiLz48L3N2Zz4=";
    const UNSAFE_SVG_URL: &str =
        "data:image/svg+xml;base64,PHN2Zz48c2NyaXB0PmFsZXJ0KDEpPC9zY3JpcHQ+PC9zdmc+";

    #[test]
    fn pending_tokens_consume_exact_row_and_token_only() {
        let mut state = State::default();
        state.pending.insert(
            (3, 42),
            PendingKind::InstallMarketplace("abcdefgh23".into()),
        );
        assert!(state.is_installing_listing("abcdefgh23"));
        assert!(!state.is_installing_listing("other12345"));
        assert!(state.pending.remove(&(2, 42)).is_none());
        assert!(state.pending.remove(&(3, 41)).is_none());
        assert!(state.pending.remove(&(3, 42)).is_some());
        assert!(!state.is_busy());
    }

    #[test]
    fn decode_pack_data_url_accepts_png_and_safe_svg_and_rejects_unsafe() {
        assert!(decode_pack_data_url(TINY_PNG_URL).is_some());
        assert!(decode_pack_data_url(SAFE_SVG_URL).is_some());
        assert!(decode_pack_data_url(UNSAFE_SVG_URL).is_none());
        assert!(decode_pack_data_url("https://example.invalid/avatar.png").is_none());
    }

    #[test]
    fn avatars_state_deserializes_and_filters_packs() {
        let raw = json!({
            "action": "avatars.state",
            "installed": [{
                "id": "kettu-origami",
                "name": "Origami Friends",
                "description": "Paper animals",
                "version": "1.0.0",
                "license": "MIT",
                "sourceKind": "marketplace",
                "sourceLabel": "@kettu-labs",
                "listingId": "abcdefgh23",
                "handle": "kettu-labs",
                "slug": "kettu-origami",
                "official": true,
                "states": ["idle", "working"],
                "modes": ["tinted"],
                "installedAt": 1730000000000u64,
                "usedCount": 2,
                "avatars": [{
                    "id": "kitsune",
                    "name": "Kitsune",
                    "mode": "tinted",
                    "defaultPalette": "fox",
                    "states": { "idle": "assets/kitsune-idle.png", "working": "assets/kitsune-work.png" },
                    "idlePreview": TINY_PNG_URL,
                    "hasRig": false
                }]
            }],
            "community": [{
                "id": "mnopqrst45",
                "handle": "studio-pixel",
                "slug": "pixel-cats",
                "name": "Pixel Cats",
                "description": "Retro cats",
                "official": false,
                "version": "2.0.0",
                "installs": 90,
                "updatedAt": "2026-10-01T00:00:00Z",
                "category": "appearance",
                "count": 4,
                "states": ["idle", "working", "needs", "paused", "done"],
                "modes": ["fullBleed"],
                "installedPackId": null,
                "sample": []
            }],
            "yours": [],
            "bots": [],
            "cloudOff": false,
            "signedIn": true,
            "communityError": null
        });
        let parsed: AvatarsStateResponse = serde_json::from_value(raw).expect("valid state");
        assert_eq!(parsed.installed.len(), 1);
        assert_eq!(parsed.installed[0].used_count, 2);
        assert!(installed_matches_query(&parsed.installed[0], "kitsune"));
        assert!(!installed_matches_query(&parsed.installed[0], "dragon"));
        assert!(community_matches_query(&parsed.community[0], "pixel"));
        assert!(!community_matches_query(&parsed.community[0], "origami"));
    }

    #[test]
    fn avatar_state_roundtrip_and_asset_lookup() {
        let pack: InstalledAvatarPack = serde_json::from_value(json!({
            "id": "demo",
            "name": "Demo",
            "description": "",
            "version": "1.0.0",
            "sourceKind": "local",
            "states": ["idle", "done"],
            "modes": ["tinted"],
            "installedAt": 0,
            "usedCount": 0,
            "avatars": [{
                "id": "fox",
                "name": "Fox",
                "mode": "tinted",
                "states": { "idle": "assets/fox-idle.png", "done": "assets/fox-done.png" }
            }]
        }))
        .expect("valid pack");
        let av = &pack.avatars[0];
        assert_eq!(
            av.asset_path_for(AvatarState::Done),
            Some("assets/fox-done.png")
        );
        assert_eq!(
            av.asset_path_for(AvatarState::Paused),
            Some("assets/fox-idle.png")
        );

        let comm: CommunityAvatarPack = serde_json::from_value(json!({
            "id": "abcdefgh23",
            "handle": "kettu-labs",
            "slug": "demo",
            "name": "Demo",
            "description": "",
            "official": true,
            "updatedAt": "",
            "count": 1,
            "states": ["idle"],
            "modes": ["tinted"],
            "sample": []
        }))
        .expect("valid community");
        assert_eq!(comm.count, 1);
    }
}
