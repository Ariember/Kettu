//! Workbench RPC dispatchers, response handling, background preview decoding,
//! native folder picking, and Bot avatar picker integration for `crate::market_live::avatars`.

use std::sync::Arc;

use gpui::{AppContext as _, Context, Entity, Image, PathPromptOptions, Window};
use gpui_component::input::{InputEvent, InputState};
use serde_json::{Value, json};

use crate::{
    Page, Workbench,
    bots_live::{LiveDetailTab, palette_as_wire},
    market_live::market_error_label,
    pages::kit::BotPalette,
};

use super::model::{
    ActiveDialog, AvatarApplyToBotResponse, AvatarAssetResponse, AvatarDetailResponse,
    AvatarInstallFolderResponse, AvatarInstallMarketplaceResponse, AvatarPreviewAssetResponse,
    AvatarReadResponse, AvatarState, AvatarsStateResponse, AvatarsTab, BotChooserMode,
    MarketAvatarAssetRef, PendingKind, decode_pack_data_url, pack_asset_cache_key,
    pack_bundle_state_cache_key, pack_idle_cache_key, preview_asset_cache_key,
    sample_inline_cache_key,
};

impl Workbench {
    pub(super) fn ensure_avatars_search_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.live_market.avatars.search_input.clone() {
            return existing;
        }
        let ph = self
            .theme
            .tr("Search avatar packs or characters…", "搜索头像包或角色…")
            .to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub = cx.subscribe_in(&input, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.live_market.avatars.search_input = Some(input.clone());
        self.live_market.avatars._search_sub = Some(sub);
        input
    }

    pub(super) fn ensure_avatars_folder_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.live_market.avatars.folder_input.clone() {
            return existing;
        }
        let ph = if self.is_remote_workspace() {
            self.theme.tr(
                "Remote host folder path with avatars.json and assets/",
                "输入远端主机上包含 avatars.json 与 assets/ 的绝对路径",
            )
        } else {
            self.theme.tr(
                "Folder path containing avatars.json and assets/",
                "输入包含 avatars.json 与 assets/ 的文件夹路径",
            )
        }
        .to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub = cx.subscribe_in(&input, window, |this, inp, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) && !inp.read(cx).is_composing() {
                let path = inp.read(cx).value().trim().to_owned();
                if !path.is_empty() {
                    this.request_avatars_install_folder(path, cx);
                }
            } else if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.live_market.avatars.folder_input = Some(input.clone());
        self.live_market.avatars._folder_sub = Some(sub);
        input
    }

    fn send_avatars_request(
        &mut self,
        kind: PendingKind,
        payload: Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none() || !self.services_ready() {
            self.live_market.avatars.error = Some("request_failed".to_owned());
            cx.notify();
            return false;
        }
        let id = self.active;
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.avatars.pending.insert((id, token), kind);
            cx.notify();
            true
        } else {
            self.live_market.avatars.error = Some("request_failed".to_owned());
            cx.notify();
            false
        }
    }

    /// Public entry point for host/market navigation: opens and refreshes Bot Avatar Packs.
    pub(crate) fn open_market_avatars_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.ensure_avatars_search_input(window, cx);
        self.live_market.avatars.dialog = None;
        self.live_market.avatars.error = None;
        self.refresh_market_avatars(false, cx);
        cx.notify();
    }

    /// Public entry point for `+` Add menus: opens the local folder avatar-pack installer dialog.
    pub(crate) fn open_market_avatars_add_folder(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.ensure_avatars_folder_input(window, cx);
        self.live_market.avatars.dialog = Some(ActiveDialog::AddFolder {
            picking: false,
            problems: Vec::new(),
            error: None,
        });
        cx.notify();
    }

    /// Refreshes installed avatar packs, marketplace community avatar packs, and Bot usage counts.
    pub(crate) fn refresh_market_avatars(
        &mut self,
        refresh_community: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live_market.avatars.is_state_loading() {
            return;
        }
        self.live_market.avatars.error = None;
        let payload = if refresh_community {
            json!({ "action": "avatars.state", "refresh": true })
        } else {
            json!({ "action": "avatars.state" })
        };
        self.send_avatars_request(PendingKind::State, payload, cx);
    }

    pub(crate) fn request_avatars_community_detail(
        &mut self,
        listing_id: String,
        cx: &mut Context<Self>,
    ) {
        self.live_market.avatars.community_detail = None;
        self.live_market.avatars.community_detail_error = None;
        self.live_market.avatars.dialog = Some(ActiveDialog::CommunityDetail {
            listing_id: listing_id.clone(),
            state: AvatarState::Working,
            selected_avatar_id: None,
        });
        self.send_avatars_request(
            PendingKind::Detail(listing_id.clone()),
            json!({ "action": "avatars.detail", "id": listing_id }),
            cx,
        );
    }

    pub(crate) fn open_installed_avatar_pack_detail(
        &mut self,
        pack_id: String,
        cx: &mut Context<Self>,
    ) {
        let first_avatar_id = self
            .live_market
            .avatars
            .snapshot
            .as_ref()
            .and_then(|s| s.installed.iter().find(|p| p.id == pack_id))
            .and_then(|p| p.avatars.first())
            .map(|a| a.id.clone());
        self.live_market.avatars.dialog = Some(ActiveDialog::InstalledDetail {
            pack_id: pack_id.clone(),
            state: AvatarState::Working,
            selected_avatar_id: first_avatar_id.clone(),
        });
        self.prefetch_installed_pack_state(&pack_id, AvatarState::Working, cx);
        if let Some(av_id) = first_avatar_id {
            let _ = self.request_avatar_pack_bundle(pack_id, av_id, cx);
        }
        cx.notify();
    }

    pub(super) fn request_avatars_install_marketplace(
        &mut self,
        listing_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live_market.avatars.is_installing_listing(&listing_id) {
            return;
        }
        self.live_market.avatars.error = None;
        self.live_market.avatars.notice = None;
        self.send_avatars_request(
            PendingKind::InstallMarketplace(listing_id.clone()),
            json!({ "action": "avatars.installMarketplace", "id": listing_id }),
            cx,
        );
    }

    pub(super) fn request_avatars_install_folder(&mut self, path: String, cx: &mut Context<Self>) {
        if self.live_market.avatars.is_installing_folder() {
            return;
        }
        if let Some(ActiveDialog::AddFolder {
            problems, error, ..
        }) = &mut self.live_market.avatars.dialog
        {
            problems.clear();
            *error = None;
        }
        self.send_avatars_request(
            PendingKind::InstallFolder,
            json!({ "action": "avatars.installFolder", "path": path }),
            cx,
        );
    }

    pub(super) fn pick_avatar_pack_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Never open the local OS folder picker when connected to a remote host workspace.
        if self.is_remote_workspace() {
            return;
        }
        if let Some(ActiveDialog::AddFolder { picking, error, .. }) =
            &mut self.live_market.avatars.dialog
        {
            *picking = true;
            *error = None;
        }
        let input = self.ensure_avatars_folder_input(window, cx);
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let picked = picker.await.ok().and_then(|r| r.ok()).flatten();
            let chosen = picked.and_then(|mut list| list.drain(..).next());
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(ActiveDialog::AddFolder { picking, .. }) =
                    &mut this.live_market.avatars.dialog
                {
                    *picking = false;
                }
                if let Some(path) = chosen {
                    let text = path.to_string_lossy().into_owned();
                    input.update(cx, |state, cx| {
                        state.set_value(text.clone(), window, cx);
                    });
                    this.request_avatars_install_folder(text, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn request_avatars_remove(&mut self, pack_id: String, cx: &mut Context<Self>) {
        if self.live_market.avatars.is_removing_pack(&pack_id) {
            return;
        }
        self.live_market.avatars.error = None;
        self.live_market.avatars.notice = None;
        self.send_avatars_request(
            PendingKind::Remove(pack_id.clone()),
            json!({ "action": "avatars.remove", "id": pack_id }),
            cx,
        );
    }

    pub(super) fn ensure_pack_asset_loaded(
        &mut self,
        pack_id: &str,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) {
        let key = pack_asset_cache_key(pack_id, rel_path);
        if self.live_market.avatars.images.contains_key(&key)
            || self.live_market.avatars.in_flight_assets.contains(&key)
        {
            return;
        }
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        self.live_market
            .avatars
            .in_flight_assets
            .insert(key.clone());
        let id = self.active;
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({
                "action": "avatars.asset",
                "packId": pack_id,
                "path": rel_path,
            }),
            cx,
        ) {
            self.live_market
                .avatars
                .pending
                .insert((id, token), PendingKind::Asset(key));
        } else {
            self.live_market.avatars.in_flight_assets.remove(&key);
        }
    }

    pub(super) fn ensure_preview_asset_loaded(
        &mut self,
        asset: &MarketAvatarAssetRef,
        cx: &mut Context<Self>,
    ) {
        let key = preview_asset_cache_key(&asset.sha256);
        if self.live_market.avatars.images.contains_key(&key)
            || self.live_market.avatars.in_flight_assets.contains(&key)
        {
            return;
        }
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self
            .live_market
            .avatars
            .snapshot
            .as_ref()
            .is_some_and(|s| s.cloud_off)
        {
            return;
        }
        self.live_market
            .avatars
            .in_flight_assets
            .insert(key.clone());
        let id = self.active;
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({
                "action": "avatars.previewAsset",
                "asset": {
                    "url": asset.url,
                    "type": asset.mime,
                    "sha256": asset.sha256,
                }
            }),
            cx,
        ) {
            self.live_market
                .avatars
                .pending
                .insert((id, token), PendingKind::PreviewAsset(key));
        } else {
            self.live_market.avatars.in_flight_assets.remove(&key);
        }
    }

    /// Loads a full multi-state bundle for one character (`avatarPacks.readAvatar`), caching
    /// every state preview for detail inspection and Bot picker reuse.
    pub(crate) fn request_avatar_pack_bundle(
        &mut self,
        pack_id: String,
        avatar_id: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let sentinel = format!("bundle:{pack_id}:{avatar_id}");
        if self
            .live_market
            .avatars
            .in_flight_assets
            .contains(&sentinel)
        {
            return false;
        }
        if self.live.is_none() || !self.services_ready() {
            return false;
        }
        self.live_market.avatars.in_flight_assets.insert(sentinel);
        self.send_avatars_request(
            PendingKind::ReadAvatar(pack_id.clone(), avatar_id.clone()),
            json!({
                "action": "avatars.readAvatar",
                "packId": pack_id,
                "avatarId": avatar_id,
            }),
            cx,
        )
    }

    pub(super) fn prefetch_installed_pack_state(
        &mut self,
        pack_id: &str,
        state: AvatarState,
        cx: &mut Context<Self>,
    ) {
        if state == AvatarState::Idle {
            return;
        }
        let targets: Vec<String> = self
            .live_market
            .avatars
            .snapshot
            .as_ref()
            .and_then(|s| s.installed.iter().find(|p| p.id == pack_id))
            .map(|pack| {
                pack.avatars
                    .iter()
                    .filter_map(|av| av.asset_path_for(state).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        for rel in targets {
            self.ensure_pack_asset_loaded(pack_id, &rel, cx);
        }
    }

    pub(super) fn prefetch_community_pack_state(
        &mut self,
        listing_id: &str,
        state: AvatarState,
        cx: &mut Context<Self>,
    ) {
        let refs: Vec<MarketAvatarAssetRef> = {
            let from_detail = self
                .live_market
                .avatars
                .community_detail
                .as_ref()
                .filter(|d| d.id == listing_id)
                .map(|d| {
                    d.sample
                        .iter()
                        .filter_map(|s| s.asset_ref_for(state).cloned())
                        .collect::<Vec<_>>()
                });
            if let Some(list) = from_detail {
                list
            } else {
                self.live_market
                    .avatars
                    .snapshot
                    .as_ref()
                    .and_then(|s| {
                        s.community
                            .iter()
                            .chain(s.yours.iter())
                            .find(|c| c.id == listing_id)
                    })
                    .map(|c| {
                        c.sample
                            .iter()
                            .filter_map(|s| s.asset_ref_for(state).cloned())
                            .collect()
                    })
                    .unwrap_or_default()
            }
        };
        for asset in refs {
            self.ensure_preview_asset_loaded(&asset, cx);
        }
    }

    pub(super) fn request_apply_avatar_to_bot(
        &mut self,
        bot_id: String,
        pack_id: String,
        avatar_id: String,
        palette: Option<BotPalette>,
        cx: &mut Context<Self>,
    ) {
        if self.live_market.avatars.is_applying_to_bot() {
            return;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("avatars.applyToBot"));
        payload.insert("botId".into(), json!(bot_id));
        payload.insert("packId".into(), json!(pack_id));
        payload.insert("avatarId".into(), json!(avatar_id));
        if let Some(pal) = palette {
            payload.insert("palette".into(), json!(palette_as_wire(pal)));
        }
        self.send_avatars_request(PendingKind::ApplyToBot, Value::Object(payload), cx);
    }

    /// Integrates with the Bots page avatar picker:
    /// - If `bot_id` is given (or exactly 1 Bot exists), navigates to `Page::Bots`, selects it,
    ///   opens Overview, and expands its avatar picker.
    /// - If multiple Bots exist, opens the Bot chooser overlay.
    /// - If no Bots exist, navigates to `Page::Bots` and opens Create Bot with packs ready.
    pub(crate) fn open_bot_avatar_picker_from_market(
        &mut self,
        bot_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = bot_id {
            self.jump_to_bot_avatar_picker(id, window, cx);
            return;
        }
        let bots = self
            .live_market
            .avatars
            .snapshot
            .as_ref()
            .map(|s| s.bots.as_slice())
            .unwrap_or(&[]);
        match bots.len() {
            0 => {
                self.live_market.avatars.dialog = None;
                self.navigate(Page::Bots, window, cx);
                self.open_live_bot_create(window, cx);
            }
            1 => {
                let target_id = bots[0].id.clone();
                self.jump_to_bot_avatar_picker(target_id, window, cx);
            }
            _ => {
                self.live_market.avatars.dialog = Some(ActiveDialog::BotChooser {
                    mode: BotChooserMode::OpenSettings,
                });
                cx.notify();
            }
        }
    }

    pub(super) fn jump_to_bot_avatar_picker(
        &mut self,
        bot_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.live_market.avatars.dialog = None;
        self.navigate(Page::Bots, window, cx);
        self.select_live_bot(bot_id, window, cx);
        self.live_bots.detail_tab = LiveDetailTab::Overview;
        self.live_bots.overview_avatar_open = true;
        self.live_bots.avatar_packs_loaded = false;
        self.ensure_live_bot_avatar_packs(cx);
        cx.notify();
    }

    pub(super) fn open_apply_character_chooser(
        &mut self,
        mode: BotChooserMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bots = self
            .live_market
            .avatars
            .snapshot
            .as_ref()
            .map(|s| s.bots.as_slice())
            .unwrap_or(&[]);
        if bots.is_empty() {
            self.live_market.avatars.dialog = None;
            self.navigate(Page::Bots, window, cx);
            self.open_live_bot_create(window, cx);
            return;
        }
        self.live_market.avatars.dialog = Some(ActiveDialog::BotChooser { mode });
        cx.notify();
    }

    fn sync_bots_live_after_pack_change(&mut self, cx: &mut Context<Self>) {
        self.live_bots.avatar_packs_loaded = false;
        self.live_bots.pack_preview_images.clear();
        self.ensure_live_bot_avatar_packs(cx);
    }

    fn queue_decode_data_urls(&mut self, pairs: Vec<(String, String)>, cx: &mut Context<Self>) {
        let pending: Vec<(String, String)> = pairs
            .into_iter()
            .filter(|(key, url)| {
                !url.is_empty()
                    && !self.live_market.avatars.images.contains_key(key)
                    && !self.live_market.avatars.in_flight_assets.contains(key)
            })
            .collect();
        if pending.is_empty() {
            return;
        }
        for (key, _) in &pending {
            self.live_market
                .avatars
                .in_flight_assets
                .insert(key.clone());
        }
        let keys: Vec<String> = pending.iter().map(|(k, _)| k.clone()).collect();
        cx.spawn(async move |this, cx| {
            let decoded: Vec<(String, Option<Arc<Image>>)> = cx
                .background_executor()
                .spawn(async move {
                    pending
                        .into_iter()
                        .map(|(k, url)| {
                            let img = decode_pack_data_url(&url);
                            (k, img)
                        })
                        .collect()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                for key in keys {
                    this.live_market.avatars.in_flight_assets.remove(&key);
                }
                let mut changed = false;
                for (key, img) in decoded {
                    if let Some(im) = img {
                        this.live_market.avatars.images.insert(key, im);
                        changed = true;
                    }
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn decode_snapshot_previews(
        &mut self,
        snapshot: &AvatarsStateResponse,
        cx: &mut Context<Self>,
    ) {
        let mut batch = Vec::new();
        for pack in &snapshot.installed {
            for av in &pack.avatars {
                if let Some(url) = &av.idle_preview {
                    batch.push((pack_idle_cache_key(&pack.id, &av.id), url.clone()));
                    if let Some(idle_rel) = av.asset_path_for(AvatarState::Idle) {
                        batch.push((pack_asset_cache_key(&pack.id, idle_rel), url.clone()));
                    }
                }
            }
        }
        for item in snapshot.community.iter().chain(snapshot.yours.iter()) {
            for sample in &item.sample {
                for st in AvatarState::ALL {
                    if let Some(url) = sample.previews.get(st.as_wire()) {
                        batch.push((
                            sample_inline_cache_key(&item.id, &sample.id, st),
                            url.clone(),
                        ));
                        if let Some(asset_ref) = sample.states.get(st.as_wire()) {
                            batch.push((preview_asset_cache_key(&asset_ref.sha256), url.clone()));
                        }
                    }
                }
            }
        }
        self.queue_decode_data_urls(batch, cx);
    }

    /// Consumes push events belonging to the Avatar Packs submodule (e.g. `avatarsChanged`).
    pub(crate) fn receive_market_avatars_event(
        &mut self,
        data: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(event) = data.get("event").and_then(Value::as_str) else {
            return false;
        };
        if event != "avatarsChanged" {
            return false;
        }
        if self.live_market.avatars.snapshot.is_some()
            && !self.live_market.avatars.is_state_loading()
        {
            self.refresh_market_avatars(false, cx);
        }
        true
    }

    /// Receives service responses for the Avatar Packs submodule.
    /// Strictly consumes only tokens registered in `self.live_market.avatars.pending`
    /// and returns `false` for all other tokens.
    pub(crate) fn receive_market_avatars(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(kind) = self.live_market.avatars.pending.remove(&(id, token)) else {
            return false;
        };

        let t = self.theme;
        match kind {
            PendingKind::State => match result {
                Ok(val) => match serde_json::from_value::<AvatarsStateResponse>(val.clone()) {
                    Ok(snap) => {
                        self.decode_snapshot_previews(&snap, cx);
                        self.live_market.avatars.snapshot = Some(snap);
                        self.live_market.avatars.error = None;
                    }
                    Err(_) => {
                        self.live_market.avatars.error = Some("request_failed".to_owned());
                    }
                },
                Err(code) => {
                    self.live_market.avatars.error = Some(code.clone());
                }
            },
            PendingKind::Detail(listing_id) => match result {
                Ok(val) => match serde_json::from_value::<AvatarDetailResponse>(val.clone()) {
                    Ok(resp) => {
                        let mut batch = Vec::new();
                        for sample in &resp.detail.sample {
                            for st in AvatarState::ALL {
                                if let Some(url) = sample.previews.get(st.as_wire()) {
                                    batch.push((
                                        sample_inline_cache_key(&resp.detail.id, &sample.id, st),
                                        url.clone(),
                                    ));
                                    if let Some(asset_ref) = sample.states.get(st.as_wire()) {
                                        batch.push((
                                            preview_asset_cache_key(&asset_ref.sha256),
                                            url.clone(),
                                        ));
                                    }
                                }
                            }
                        }
                        self.queue_decode_data_urls(batch, cx);
                        let first_id = resp.detail.sample.first().map(|s| s.id.clone());
                        if let Some(ActiveDialog::CommunityDetail {
                            listing_id: active_id,
                            selected_avatar_id,
                            state,
                        }) = &mut self.live_market.avatars.dialog
                            && *active_id == listing_id
                            && selected_avatar_id.is_none()
                        {
                            *selected_avatar_id = first_id;
                            let current_state = *state;
                            self.live_market.avatars.community_detail = Some(resp.detail);
                            self.live_market.avatars.community_detail_error = None;
                            self.prefetch_community_pack_state(&listing_id, current_state, cx);
                        } else {
                            self.live_market.avatars.community_detail = Some(resp.detail);
                            self.live_market.avatars.community_detail_error = None;
                        }
                    }
                    Err(_) => {
                        self.live_market.avatars.community_detail_error =
                            Some("request_failed".to_owned());
                    }
                },
                Err(code) => {
                    self.live_market.avatars.community_detail_error = Some(code.clone());
                }
            },
            PendingKind::InstallMarketplace(_) => match result {
                Ok(val) => {
                    if let Ok(resp) =
                        serde_json::from_value::<AvatarInstallMarketplaceResponse>(val.clone())
                    {
                        let name = resp.pack.name.clone();
                        self.live_market.avatars.notice = Some(if t.zh {
                            format!("已安装「{name}」头像包。")
                        } else {
                            format!("Installed {name} avatar pack.")
                        });
                        if matches!(
                            self.live_market.avatars.dialog,
                            Some(ActiveDialog::CommunityDetail { .. })
                        ) {
                            self.live_market.avatars.dialog = None;
                        }
                        self.sync_bots_live_after_pack_change(cx);
                        self.refresh_market_avatars(false, cx);
                    } else {
                        self.live_market.avatars.error = Some("request_failed".to_owned());
                    }
                }
                Err(code) => {
                    self.live_market.avatars.error = Some(code.clone());
                }
            },
            PendingKind::InstallFolder => match result {
                Ok(val) => {
                    if let Ok(resp) =
                        serde_json::from_value::<AvatarInstallFolderResponse>(val.clone())
                    {
                        if resp.ok {
                            let name = resp
                                .pack
                                .as_ref()
                                .map(|p| p.name.clone())
                                .unwrap_or_default();
                            self.live_market.avatars.dialog = None;
                            self.live_market.avatars.active_tab = AvatarsTab::Installed;
                            self.live_market.avatars.notice = Some(if t.zh {
                                format!("已安装「{name}」头像包。")
                            } else {
                                format!("Installed {name} avatar pack.")
                            });
                            self.sync_bots_live_after_pack_change(cx);
                            self.refresh_market_avatars(false, cx);
                        } else if let Some(ActiveDialog::AddFolder {
                            problems, error, ..
                        }) = &mut self.live_market.avatars.dialog
                        {
                            *problems = resp.problems;
                            *error = None;
                        }
                    } else if let Some(ActiveDialog::AddFolder { error, .. }) =
                        &mut self.live_market.avatars.dialog
                    {
                        *error = Some(market_error_label("request_failed", t).to_owned());
                    }
                }
                Err(code) => {
                    if let Some(ActiveDialog::AddFolder { error, .. }) =
                        &mut self.live_market.avatars.dialog
                    {
                        *error = Some(market_error_label(code, t).to_owned());
                    } else {
                        self.live_market.avatars.error = Some(code.clone());
                    }
                }
            },
            PendingKind::Remove(pack_id) => match result {
                Ok(_) => {
                    let removed_name = self
                        .live_market
                        .avatars
                        .snapshot
                        .as_ref()
                        .and_then(|s| s.installed.iter().find(|p| p.id == pack_id))
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| pack_id.clone());
                    let prefix = format!("pack:{pack_id}:");
                    let idle_prefix = format!("idle:{pack_id}:");
                    let bundle_prefix = format!("bundle:{pack_id}:");
                    self.live_market.avatars.images.retain(|k, _| {
                        !k.starts_with(&prefix)
                            && !k.starts_with(&idle_prefix)
                            && !k.starts_with(&bundle_prefix)
                    });
                    if matches!(
                        &self.live_market.avatars.dialog,
                        Some(ActiveDialog::InstalledDetail { pack_id: active, .. }) if active == &pack_id
                    ) {
                        self.live_market.avatars.dialog = None;
                    }
                    self.live_market.avatars.notice = Some(if t.zh {
                        format!("已移除「{removed_name}」头像包。")
                    } else {
                        format!("Removed {removed_name} avatar pack.")
                    });
                    self.sync_bots_live_after_pack_change(cx);
                    self.refresh_market_avatars(false, cx);
                }
                Err(code) => {
                    self.live_market.avatars.error = Some(code.clone());
                }
            },
            PendingKind::Asset(cache_key) => {
                self.live_market.avatars.in_flight_assets.remove(&cache_key);
                if let Ok(val) = result
                    && let Ok(resp) = serde_json::from_value::<AvatarAssetResponse>(val.clone())
                    && let Some(url) = resp.data_url
                {
                    let key = pack_asset_cache_key(&resp.pack_id, &resp.path);
                    self.queue_decode_data_urls(vec![(key, url)], cx);
                }
            }
            PendingKind::PreviewAsset(cache_key) => {
                self.live_market.avatars.in_flight_assets.remove(&cache_key);
                if let Ok(val) = result
                    && let Ok(resp) =
                        serde_json::from_value::<AvatarPreviewAssetResponse>(val.clone())
                    && let Some(url) = resp.data_url
                {
                    let key = preview_asset_cache_key(&resp.sha256);
                    self.queue_decode_data_urls(vec![(key, url)], cx);
                }
            }
            PendingKind::ReadAvatar(pack_id, avatar_id) => {
                let sentinel = format!("bundle:{pack_id}:{avatar_id}");
                self.live_market.avatars.in_flight_assets.remove(&sentinel);
                if let Ok(val) = result
                    && let Ok(resp) = serde_json::from_value::<AvatarReadResponse>(val.clone())
                {
                    let mut batch = Vec::new();
                    for st in AvatarState::ALL {
                        if let Some(url) = resp.previews.get(st.as_wire()) {
                            batch.push((
                                pack_bundle_state_cache_key(&resp.pack_id, &resp.avatar_id, st),
                                url.clone(),
                            ));
                        }
                    }
                    self.queue_decode_data_urls(batch, cx);
                }
            }
            PendingKind::ApplyToBot => match result {
                Ok(val) => {
                    if let Ok(resp) =
                        serde_json::from_value::<AvatarApplyToBotResponse>(val.clone())
                    {
                        self.live_market.avatars.dialog = None;
                        self.live_market.avatars.notice = Some(if t.zh {
                            format!("已将新头像应用到「{}」。", resp.bot.name)
                        } else {
                            format!("Applied avatar to “{}”.", resp.bot.name)
                        });
                        self.refresh_live_bots(cx);
                        self.refresh_market_avatars(false, cx);
                    } else {
                        self.live_market.avatars.error = Some("request_failed".to_owned());
                    }
                }
                Err(code) => {
                    self.live_market.avatars.error = Some(code.clone());
                }
            },
        }

        cx.notify();
        true
    }
}
