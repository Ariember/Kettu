//! Wire models, UI state types, search filters, and bounded image/SVG decoding
//! for Marketplace Bot Avatar Packs (`crate::market_live::avatars`).

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;

use gpui::{Image, ImageFormat};
use serde::Deserialize;

use crate::{
    base64::decode_base64, bots_live::palette_from_wire, pages::kit::BotPalette, ui::Theme,
};

const MAX_AVATAR_ASSET_BYTES: usize = 128 * 1024;
const AVATAR_THUMB_EDGE: u32 = 128;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(super) enum AvatarsTab {
    #[default]
    Discover,
    Installed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(super) enum AvatarState {
    #[default]
    Idle,
    Working,
    Needs,
    Paused,
    Done,
}

impl AvatarState {
    pub(super) const ALL: [Self; 5] = [
        Self::Idle,
        Self::Working,
        Self::Needs,
        Self::Paused,
        Self::Done,
    ];

    pub(super) fn as_wire(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Needs => "needs",
            Self::Paused => "paused",
            Self::Done => "done",
        }
    }

    pub(super) fn label(self, t: Theme, compact: bool) -> &'static str {
        match self {
            Self::Idle => t.tr("Idle", "空闲"),
            Self::Working => t.tr("Working", "干活中"),
            Self::Needs => {
                if compact {
                    t.tr("Needs", "等你")
                } else {
                    t.tr("Needs you", "等你")
                }
            }
            Self::Paused => t.tr("Paused", "暂停"),
            Self::Done => t.tr("Done", "完成"),
        }
    }

    pub(super) fn dot_token(self) -> &'static str {
        match self {
            Self::Idle => "shell-faint",
            Self::Working => "info",
            Self::Needs => "tone-amber",
            Self::Paused => "shell-muted",
            Self::Done => "success",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PackAvatar {
    pub(super) id: String,
    pub(super) name: String,
    #[serde(default)]
    pub(super) mode: String,
    #[serde(default)]
    pub(super) default_palette: Option<String>,
    #[serde(default)]
    pub(super) states: HashMap<String, String>,
    #[serde(default)]
    pub(super) idle_preview: Option<String>,
    #[serde(default)]
    pub(super) has_rig: bool,
}

impl PackAvatar {
    pub(super) fn asset_path_for(&self, state: AvatarState) -> Option<&str> {
        self.states
            .get(state.as_wire())
            .or_else(|| self.states.get("idle"))
            .map(String::as_str)
    }

    pub(super) fn palette_or(&self, fallback: BotPalette) -> BotPalette {
        self.default_palette
            .as_deref()
            .map(palette_from_wire)
            .unwrap_or(fallback)
    }

    pub(super) fn is_tinted(&self) -> bool {
        self.mode != "fullBleed"
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct InstalledAvatarPack {
    pub(super) id: String,
    pub(super) name: String,
    #[serde(default)]
    pub(super) description: String,
    #[serde(default)]
    pub(super) version: String,
    #[serde(default)]
    pub(super) license: Option<String>,
    #[serde(default)]
    pub(super) source_kind: String,
    #[serde(default)]
    pub(super) source_label: Option<String>,
    #[serde(default)]
    pub(super) official: bool,
    #[serde(default)]
    pub(super) states: Vec<String>,
    #[serde(default)]
    pub(super) used_count: usize,
    #[serde(default)]
    pub(super) avatars: Vec<PackAvatar>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MarketAvatarAssetRef {
    pub(super) url: String,
    #[serde(rename = "type")]
    pub(super) mime: String,
    pub(super) sha256: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CommunityAvatarSample {
    pub(super) id: String,
    pub(super) name: String,
    #[serde(default)]
    pub(super) mode: String,
    #[serde(default)]
    pub(super) palette: Option<String>,
    #[serde(default)]
    pub(super) states: HashMap<String, MarketAvatarAssetRef>,
    #[serde(default)]
    pub(super) previews: HashMap<String, String>,
}

impl CommunityAvatarSample {
    pub(super) fn asset_ref_for(&self, state: AvatarState) -> Option<&MarketAvatarAssetRef> {
        self.states
            .get(state.as_wire())
            .or_else(|| self.states.get("idle"))
    }

    pub(super) fn palette_or_default(&self) -> BotPalette {
        self.palette
            .as_deref()
            .map(palette_from_wire)
            .unwrap_or(BotPalette::Indigo)
    }

    pub(super) fn is_tinted(&self) -> bool {
        self.mode != "fullBleed"
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CommunityAvatarPack {
    pub(super) id: String,
    pub(super) handle: String,
    #[serde(default)]
    pub(super) slug: String,
    pub(super) name: String,
    #[serde(default)]
    pub(super) description: String,
    #[serde(default)]
    pub(super) official: bool,
    #[serde(default)]
    pub(super) version: Option<String>,
    #[serde(default)]
    pub(super) installs: Option<u64>,
    #[serde(default)]
    pub(super) count: usize,
    #[serde(default)]
    pub(super) states: Vec<String>,
    #[serde(default)]
    pub(super) installed_pack_id: Option<String>,
    #[serde(default)]
    pub(super) sample: Vec<CommunityAvatarSample>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CommunityAvatarDetail {
    pub(super) id: String,
    pub(super) state: String,
    #[serde(default)]
    pub(super) handle: String,
    #[serde(default)]
    pub(super) name: String,
    #[serde(default)]
    pub(super) description: String,
    #[serde(default)]
    pub(super) about: Option<String>,
    #[serde(default)]
    pub(super) official: bool,
    #[serde(default)]
    pub(super) version: Option<String>,
    #[serde(default)]
    pub(super) installs: Option<u64>,
    #[serde(default)]
    pub(super) installed_pack_id: Option<String>,
    #[serde(default)]
    pub(super) count: usize,
    #[serde(default)]
    pub(super) states: Vec<String>,
    #[serde(default)]
    pub(super) sample: Vec<CommunityAvatarSample>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BotChoice {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) handle: String,
    #[serde(default)]
    pub(super) paused: bool,
    #[serde(default)]
    pub(super) avatar_pack_id: Option<String>,
    #[serde(default)]
    pub(super) avatar_id: Option<String>,
    #[serde(default)]
    pub(super) avatar_palette: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AvatarsStateResponse {
    #[serde(default)]
    pub(super) installed: Vec<InstalledAvatarPack>,
    #[serde(default)]
    pub(super) community: Vec<CommunityAvatarPack>,
    #[serde(default)]
    pub(super) yours: Vec<CommunityAvatarPack>,
    #[serde(default)]
    pub(super) bots: Vec<BotChoice>,
    #[serde(default)]
    pub(super) cloud_off: bool,
    #[serde(default)]
    pub(super) community_error: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AvatarDetailResponse {
    pub(super) detail: CommunityAvatarDetail,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AvatarInstallMarketplaceResponse {
    pub(super) pack: InstalledAvatarPack,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AvatarProblem {
    #[serde(default)]
    pub(super) path: Option<String>,
    pub(super) message: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AvatarInstallFolderResponse {
    pub(super) ok: bool,
    #[serde(default)]
    pub(super) pack: Option<InstalledAvatarPack>,
    #[serde(default)]
    pub(super) problems: Vec<AvatarProblem>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AvatarAssetResponse {
    pub(super) pack_id: String,
    pub(super) path: String,
    #[serde(default)]
    pub(super) data_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AvatarPreviewAssetResponse {
    pub(super) sha256: String,
    #[serde(default)]
    pub(super) data_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AvatarReadResponse {
    pub(super) pack_id: String,
    pub(super) avatar_id: String,
    #[serde(default)]
    pub(super) previews: HashMap<String, String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AvatarApplyToBotResponse {
    pub(super) bot: BotChoice,
}

#[derive(Clone, Debug)]
pub(super) enum PendingKind {
    State,
    Detail(String),
    InstallMarketplace(String),
    InstallFolder,
    Remove(String),
    Asset(String),
    PreviewAsset(String),
    ReadAvatar(String, String),
    ApplyToBot,
}

#[derive(Clone, Debug)]
pub(super) enum BotChooserMode {
    /// Mirrors upstream "Change in Bot settings": jumps to Bot Overview with avatar picker open.
    OpenSettings,
    /// Applies a specific character from an installed pack straight to the chosen Bot.
    ApplyCharacter {
        pack_id: String,
        pack_name: String,
        avatar_id: String,
        avatar_name: String,
        tinted: bool,
        palette: BotPalette,
    },
}

#[derive(Clone, Debug)]
pub(super) enum ActiveDialog {
    InstalledDetail {
        pack_id: String,
        state: AvatarState,
        selected_avatar_id: Option<String>,
    },
    CommunityDetail {
        listing_id: String,
        state: AvatarState,
        selected_avatar_id: Option<String>,
    },
    AddFolder {
        picking: bool,
        problems: Vec<AvatarProblem>,
        error: Option<String>,
    },
    BotChooser {
        mode: BotChooserMode,
    },
}

pub(super) fn pack_asset_cache_key(pack_id: &str, rel_path: &str) -> String {
    format!("pack:{pack_id}:{rel_path}")
}

pub(super) fn pack_idle_cache_key(pack_id: &str, avatar_id: &str) -> String {
    format!("idle:{pack_id}:{avatar_id}")
}

pub(super) fn pack_bundle_state_cache_key(
    pack_id: &str,
    avatar_id: &str,
    state: AvatarState,
) -> String {
    format!("bundle:{pack_id}:{avatar_id}:{}", state.as_wire())
}

pub(super) fn preview_asset_cache_key(sha256: &str) -> String {
    format!("preview:{}", sha256.to_ascii_lowercase())
}

pub(super) fn sample_inline_cache_key(
    listing_id: &str,
    avatar_id: &str,
    state: AvatarState,
) -> String {
    format!("sample:{listing_id}:{avatar_id}:{}", state.as_wire())
}

pub(super) fn installed_matches_query(pack: &InstalledAvatarPack, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    pack.name.to_lowercase().contains(&q)
        || pack.description.to_lowercase().contains(&q)
        || pack.id.to_lowercase().contains(&q)
        || pack
            .source_label
            .as_deref()
            .is_some_and(|s| s.to_lowercase().contains(&q))
        || pack
            .avatars
            .iter()
            .any(|av| av.name.to_lowercase().contains(&q) || av.id.to_lowercase().contains(&q))
}

pub(super) fn community_matches_query(item: &CommunityAvatarPack, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    item.name.to_lowercase().contains(&q)
        || item.description.to_lowercase().contains(&q)
        || item.handle.to_lowercase().contains(&q)
        || item.slug.to_lowercase().contains(&q)
        || item
            .sample
            .iter()
            .any(|s| s.name.to_lowercase().contains(&q) || s.id.to_lowercase().contains(&q))
}

pub(super) fn format_publisher(handle: &str, official: bool) -> String {
    if official && handle == "kettu-labs" {
        "Kettu".to_owned()
    } else if handle.starts_with('@') {
        handle.to_owned()
    } else {
        format!("@{handle}")
    }
}

fn is_safe_svg_bytes(bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes.len() > MAX_AVATAR_ASSET_BYTES {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let lower = text.trim().to_ascii_lowercase();
    if !lower.contains("<svg") || !lower.ends_with("</svg>") {
        return false;
    }
    for banned in [
        "<!doctype",
        "<!entity",
        "<script",
        "<foreignobject",
        "<iframe",
        "<object",
        "<embed",
        "javascript:",
        "vbscript:",
    ] {
        if lower.contains(banned) {
            return false;
        }
    }
    true
}

/// Decodes a validated avatar-pack `data:` URL (PNG, WebP, or sanitized SVG) into a GPUI `Image`.
/// Intended to run on a background executor thread.
pub(super) fn decode_pack_data_url(data_url: &str) -> Option<Arc<Image>> {
    let (header, encoded) = data_url.split_once(',')?;
    match header {
        "data:image/svg+xml;base64" => {
            let bytes = decode_base64(encoded, MAX_AVATAR_ASSET_BYTES)?;
            if !is_safe_svg_bytes(&bytes) {
                return None;
            }
            Some(Arc::new(Image::from_bytes(ImageFormat::Svg, bytes)))
        }
        "data:image/png;base64" | "data:image/webp;base64" => {
            let format = if header == "data:image/png;base64" {
                image::ImageFormat::Png
            } else {
                image::ImageFormat::WebP
            };
            let bytes = decode_base64(encoded, MAX_AVATAR_ASSET_BYTES)?;
            let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(1024);
            limits.max_image_height = Some(1024);
            limits.max_alloc = Some(16 * 1024 * 1024);
            reader.limits(limits);
            let decoded = reader.decode().ok()?;
            let side = decoded.width().min(decoded.height());
            if side == 0 {
                return None;
            }
            let square = decoded.crop_imm(
                (decoded.width() - side) / 2,
                (decoded.height() - side) / 2,
                side,
                side,
            );
            let thumb = square.thumbnail(AVATAR_THUMB_EDGE, AVATAR_THUMB_EDGE);
            let mut png = Cursor::new(Vec::new());
            thumb.write_to(&mut png, image::ImageFormat::Png).ok()?;
            Some(Arc::new(Image::from_bytes(
                ImageFormat::Png,
                png.into_inner(),
            )))
        }
        _ => None,
    }
}
