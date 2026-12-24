//! Live Marketplace publishing, listing management, draft/source-draft, conversion,
//! staging, and reporting module for GPUI `--live` mode.
//!
//! Communicates exclusively through `"market"` service actions prefixed with `"publish."`.
//! All mutable confirmations (publish submit, delete listing, withdraw version, claim listing)
//! are strictly gated by explicit user actions matching upstream Kettu semantics.

mod dialogs;
mod review;
mod views;

use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, ClipboardItem, Context, Entity, Image, ImageFormat, MouseButton, PathPromptOptions,
    ScrollHandle, Window, div, px,
};
use gpui_component::input::{InputState, TextareaState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Page, Workbench,
    base64::decode_base64,
    ui::{SCROLLBAR_WIDTH, Theme, col, scrollbar},
};

pub(crate) const LISTING_NAME_MAX: usize = 80;
pub(crate) const LISTING_LINE_MAX: usize = 50;
pub(crate) const LISTING_ABOUT_MAX: usize = 4000;
pub(crate) const LISTING_NOTES_MAX: usize = 4000;
pub(crate) const REPORT_REASON_MAX: usize = 2000;
pub(crate) const LISTING_CATEGORIES_MAX: usize = 2;
pub(crate) const LISTING_EXAMPLES_MAX: usize = 6;
pub(crate) const LISTING_EXAMPLE_MAX_CHARS: usize = 240;
pub(crate) const LISTING_HOMEPAGE_MAX: usize = 2048;
pub(crate) const LISTING_SCREENSHOTS_MAX: usize = 8;
const MAX_SCREENSHOT_BYTES: usize = 2 * 1024 * 1024;

pub(crate) const PUBLISH_CATEGORIES: [&str; 9] = [
    "development",
    "documents",
    "frontend",
    "backend",
    "cloud",
    "design",
    "security",
    "research",
    "automation",
];

pub(crate) const REPORT_CATEGORIES: [&str; 6] = [
    "steals_data",
    "malicious",
    "not_as_described",
    "broken",
    "infringing",
    "other",
];

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePublishAccount {
    pub(crate) display_name: String,
    pub(crate) initial: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePublisher {
    pub(crate) handle: String,
    #[serde(default)]
    pub(crate) since: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireStorage {
    pub(crate) bytes: u64,
    pub(crate) limit: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePublishProblem {
    #[serde(default)]
    pub(crate) path: Option<String>,
    pub(crate) message: String,
    #[serde(default)]
    pub(crate) check: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireVersionCheck {
    pub(crate) check: String,
    #[serde(default)]
    pub(crate) target: Option<String>,
    pub(crate) result: String,
    #[serde(default)]
    pub(crate) note: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireVersionFinding {
    pub(crate) source: String,
    #[serde(default)]
    pub(crate) rule: Option<String>,
    #[serde(default)]
    pub(crate) path: Option<String>,
    #[serde(default)]
    pub(crate) line: Option<u32>,
    pub(crate) reason: String,
    #[serde(default)]
    pub(crate) excerpt: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireMineVersion {
    pub(crate) version: String,
    #[serde(default)]
    pub(crate) notes: String,
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) bytes: u64,
    #[serde(default)]
    pub(crate) files: usize,
    #[serde(default)]
    pub(crate) checks: Vec<WireVersionCheck>,
    #[serde(default)]
    pub(crate) script: bool,
    #[serde(default)]
    pub(crate) permissions: Vec<String>,
    #[serde(default)]
    pub(crate) hold_reason: Option<String>,
    #[serde(default)]
    pub(crate) findings: Vec<WireVersionFinding>,
    #[serde(default)]
    pub(crate) refusal_reason: Option<String>,
    #[serde(default)]
    pub(crate) published_at: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireListingSource {
    #[serde(default)]
    pub(crate) repository: Option<String>,
    #[serde(default)]
    pub(crate) folder: Option<String>,
    #[serde(default)]
    pub(crate) private: bool,
    #[serde(default)]
    pub(crate) follow: Option<String>,
    #[serde(default)]
    pub(crate) revoked: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireSourceDraft {
    pub(crate) id: String,
    pub(crate) reason: String,
    #[serde(default)]
    pub(crate) tag: Option<String>,
    #[serde(default)]
    pub(crate) commit: Option<String>,
    #[serde(default)]
    pub(crate) notes: Option<String>,
    #[serde(default)]
    pub(crate) created_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireLocaleText {
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) description: Option<String>,
    #[serde(default)]
    pub(crate) readme: Option<String>,
    #[serde(default)]
    pub(crate) origin: Option<String>,
    #[serde(default)]
    pub(crate) reviewed: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireListingScreenshot {
    pub(crate) url: String,
    pub(crate) sha256: String,
    #[serde(rename = "type")]
    pub(crate) mime_type: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePluginReportEntry {
    pub(crate) kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) target: Option<String>,
    pub(crate) count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sent: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) received: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tokens: Option<u64>,
    pub(crate) first_at: u64,
    pub(crate) last_at: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePluginReportInfo {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
    pub(crate) source_kind: String,
    #[serde(default)]
    pub(crate) repository: Option<String>,
    #[serde(default)]
    pub(crate) fingerprint: Option<String>,
    #[serde(default)]
    pub(crate) activity: Vec<WirePluginReportEntry>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireMineListing {
    pub(crate) id: String,
    pub(crate) handle: String,
    pub(crate) slug: String,
    pub(crate) name: String,
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) harness: Option<String>,
    #[serde(default = "default_true")]
    pub(crate) installable: bool,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) about: Option<String>,
    #[serde(default)]
    pub(crate) language: Option<String>,
    #[serde(default)]
    pub(crate) categories: Vec<String>,
    #[serde(default)]
    pub(crate) locales: HashMap<String, WireLocaleText>,
    #[serde(default)]
    pub(crate) examples: Vec<String>,
    #[serde(default)]
    pub(crate) homepage: Option<String>,
    #[serde(default)]
    pub(crate) license: Option<String>,
    #[serde(default)]
    pub(crate) screenshots: Vec<WireListingScreenshot>,
    pub(crate) visibility: String,
    #[serde(default)]
    pub(crate) official: bool,
    #[serde(default)]
    pub(crate) current: Option<String>,
    #[serde(default)]
    pub(crate) versions: Vec<WireMineVersion>,
    #[serde(default)]
    pub(crate) installs_total: u64,
    #[serde(default)]
    pub(crate) installs_week: u64,
    #[serde(default)]
    pub(crate) installs_days: Vec<u64>,
    #[serde(default)]
    pub(crate) taken_down_reason: Option<String>,
    #[serde(default)]
    pub(crate) has_origin: bool,
    #[serde(default)]
    pub(crate) origin_label: Option<String>,
    #[serde(default)]
    pub(crate) refused_version: Option<String>,
    #[serde(default)]
    pub(crate) held_version: Option<String>,
    #[serde(default)]
    pub(crate) source: Option<WireListingSource>,
    #[serde(default)]
    pub(crate) source_drafts: Vec<WireSourceDraft>,
    #[serde(default)]
    pub(crate) pinned: Vec<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePublishDraft {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) label: String,
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) version: String,
    #[serde(default)]
    pub(crate) listing_id: Option<String>,
    #[serde(default)]
    pub(crate) session_title: Option<String>,
    #[serde(default)]
    pub(crate) error: Option<String>,
    #[serde(default)]
    pub(crate) problems: Vec<WirePublishProblem>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireLocalPublishable {
    pub(crate) key: String,
    pub(crate) kind: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) listed_id: Option<String>,
    #[serde(default)]
    pub(crate) listed_visibility: Option<String>,
    #[serde(default)]
    pub(crate) listed_version: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePublishOverview {
    #[serde(default)]
    pub(crate) cloud_enabled: bool,
    #[serde(default)]
    pub(crate) account: Option<WirePublishAccount>,
    #[serde(default)]
    pub(crate) publisher: Option<WirePublisher>,
    #[serde(default)]
    pub(crate) storage: Option<WireStorage>,
    #[serde(default)]
    pub(crate) listings: Vec<WireMineListing>,
    #[serde(default)]
    pub(crate) drafts: Vec<WirePublishDraft>,
    #[serde(default)]
    pub(crate) local_candidates: Vec<WireLocalPublishable>,
    #[serde(default)]
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePublishCandidate {
    pub(crate) kind: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) description: Option<String>,
    pub(crate) subpath: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePublishAdds {
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) items: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireConvertLeftOut {
    pub(crate) kind: String,
    pub(crate) name: String,
    pub(crate) message: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireConvertNote {
    pub(crate) name: String,
    pub(crate) message: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePluginConversion {
    pub(crate) from: String,
    #[serde(default)]
    pub(crate) carried: Vec<WirePublishAdds>,
    #[serde(default)]
    pub(crate) left_out: Vec<WireConvertLeftOut>,
    #[serde(default)]
    pub(crate) notes: Vec<WireConvertNote>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePublishFile {
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) size: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePublishDiffChange {
    pub(crate) path: String,
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) added: usize,
    #[serde(default)]
    pub(crate) removed: usize,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireThemeCheckSummary {
    pub(crate) format: u8,
    #[serde(default)]
    pub(crate) options_count: usize,
    #[serde(default)]
    pub(crate) font_count: usize,
    #[serde(default)]
    pub(crate) image_count: usize,
    #[serde(default)]
    pub(crate) has_css: bool,
    #[serde(default)]
    pub(crate) contrast_issues: usize,
    #[serde(default)]
    pub(crate) modes: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePublishAsk {
    pub(crate) name: String,
    pub(crate) slug: String,
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) about: Option<String>,
    #[serde(default = "default_lang")]
    pub(crate) language: String,
    #[serde(default)]
    pub(crate) available_languages: Vec<String>,
    #[serde(default)]
    pub(crate) locales: HashMap<String, WireLocaleText>,
    #[serde(default)]
    pub(crate) categories: Vec<String>,
    #[serde(default = "default_true")]
    pub(crate) category_required: bool,
    #[serde(default)]
    pub(crate) examples: Vec<String>,
    #[serde(default)]
    pub(crate) homepage: Option<String>,
    #[serde(default)]
    pub(crate) license: Option<String>,
    #[serde(default)]
    pub(crate) folder_screenshots: Vec<String>,
    #[serde(default)]
    pub(crate) readmes: HashMap<String, String>,
    #[serde(default)]
    pub(crate) listing_id: Option<String>,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) previous: Option<String>,
    #[serde(default)]
    pub(crate) visibility: String,
    #[serde(default)]
    pub(crate) notes: Option<String>,
    #[serde(default)]
    pub(crate) adds: Vec<WirePublishAdds>,
    #[serde(default)]
    pub(crate) runs: Vec<String>,
    #[serde(default)]
    pub(crate) manifest: Option<String>,
    #[serde(default)]
    pub(crate) files: Vec<WirePublishFile>,
    #[serde(default)]
    pub(crate) bytes: u64,
    #[serde(default)]
    pub(crate) changes: Option<Vec<WirePublishDiffChange>>,
    #[serde(default)]
    pub(crate) suggested_handle: Option<String>,
    #[serde(default)]
    pub(crate) plugin_script_entry: Option<String>,
    #[serde(default)]
    pub(crate) plugin_permissions: Vec<String>,
    #[serde(default)]
    pub(crate) plugin_notes: Vec<String>,
    #[serde(default)]
    pub(crate) theme: Option<WireThemeCheckSummary>,
    #[serde(default)]
    pub(crate) converted: Option<WirePluginConversion>,
}

fn default_lang() -> String {
    "en".to_owned()
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireSavedLocaleEdit {
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireSavedDraftEdits {
    #[serde(default)]
    pub(crate) language: String,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) locales: HashMap<String, WireSavedLocaleEdit>,
    #[serde(default)]
    pub(crate) about: Option<String>,
    #[serde(default)]
    pub(crate) categories: Option<Vec<String>>,
    #[serde(default)]
    pub(crate) notes: Option<String>,
    #[serde(default)]
    pub(crate) visibility: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePublishFlow {
    pub(crate) flow_id: String,
    #[serde(default)]
    pub(crate) staged: bool,
    #[serde(default)]
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) draft_id: Option<String>,
    #[serde(default)]
    pub(crate) published: bool,
    #[serde(default)]
    pub(crate) ask: Option<WirePublishAsk>,
    #[serde(default)]
    pub(crate) problems: Vec<WirePublishProblem>,
    #[serde(default)]
    pub(crate) convertible: Option<String>,
    #[serde(default)]
    pub(crate) candidates: Vec<WirePublishCandidate>,
    #[serde(default)]
    pub(crate) saved_edits: Option<WireSavedDraftEdits>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireClaimHint {
    pub(crate) listing: String,
    pub(crate) handle: String,
    pub(crate) slug: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WirePublishResult {
    pub(crate) listing: WireMineListing,
    #[serde(default)]
    pub(crate) held: Option<String>,
    #[serde(default)]
    pub(crate) hold_reason: Option<String>,
    pub(crate) version: String,
    #[serde(default)]
    pub(crate) share_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckFolderResponse {
    ok: bool,
    #[serde(default)]
    flow: Option<WirePublishFlow>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    problems: Vec<WirePublishProblem>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckGithubResponse {
    mode: String,
    #[serde(default)]
    flow: Option<WirePublishFlow>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    commit: Option<String>,
    #[serde(default)]
    follow: Option<String>,
    #[serde(default)]
    candidates: Vec<WirePublishCandidate>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    problems: Vec<WirePublishProblem>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FlowResponse {
    flow: WirePublishFlow,
    #[serde(default)]
    conversion: Option<WirePluginConversion>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubmitResponse {
    ok: bool,
    #[serde(default)]
    result: Option<WirePublishResult>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    problems: Vec<WirePublishProblem>,
    #[serde(default)]
    install_url: Option<String>,
    #[serde(default)]
    existing_listing: Option<String>,
    #[serde(default)]
    claim: Option<WireClaimHint>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveDraftEditsResponse {
    #[serde(default)]
    saved: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetPublisherResponse {
    ok: bool,
    #[serde(default)]
    publisher: Option<WirePublisher>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateListingResponse {
    ok: bool,
    #[serde(default)]
    listing: Option<WireMineListing>,
    #[serde(default)]
    submitted_for_review: bool,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListingMutationResponse {
    listing: WireMineListing,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VersionFilesResponse {
    #[serde(default)]
    files: Vec<WirePublishFile>,
    #[serde(default)]
    server_json: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateSourceDraftResponse {
    #[serde(default)]
    up_to_date: bool,
    #[serde(default)]
    draft: Option<WireSourceDraft>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GithubAccessResponse {
    #[serde(default)]
    install_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReportResponse {
    ok: bool,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WriteListingResponse {
    ok: bool,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    readme: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WriteListingTextResponse {
    ok: bool,
    #[serde(default)]
    listing: Option<WireMineListing>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadScreenshotResponse {
    ok: bool,
    #[serde(default)]
    listing: Option<WireMineListing>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetScreenshotResponse {
    sha256: String,
    #[serde(default)]
    data_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginReportInfoResponse {
    #[serde(default)]
    found: bool,
    #[serde(default)]
    info: Option<WirePluginReportInfo>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SheetTab {
    #[default]
    Here,
    Github,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ReviewMode {
    #[default]
    Edit,
    Preview,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ActiveView {
    #[default]
    List,
    Detail(String),
    Review,
}

#[derive(Clone, Debug)]
pub(crate) struct GithubCandidatesState {
    pub(crate) source: String,
    pub(crate) url: String,
    pub(crate) commit: Option<String>,
    pub(crate) follow: Option<String>,
    pub(crate) items: Vec<WirePublishCandidate>,
}

#[derive(Clone, Debug)]
pub(crate) struct DomainFailure {
    pub(crate) message: String,
    pub(crate) problems: Vec<WirePublishProblem>,
    pub(crate) install_url: Option<String>,
    pub(crate) existing_listing: Option<String>,
    pub(crate) claim: Option<WireClaimHint>,
}

impl DomainFailure {
    pub(crate) fn simple(message: String, problems: Vec<WirePublishProblem>) -> Self {
        Self {
            message,
            problems,
            install_url: None,
            existing_listing: None,
            claim: None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct VersionFilesView {
    pub(crate) listing_id: String,
    pub(crate) listing_name: String,
    pub(crate) version: String,
    pub(crate) loading: bool,
    pub(crate) files: Vec<WirePublishFile>,
    pub(crate) server_json: Option<String>,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct PublishSheetDialog {
    pub(crate) tab: SheetTab,
    pub(crate) error: Option<DomainFailure>,
    pub(crate) github_candidates: Option<GithubCandidatesState>,
}

#[derive(Clone, Debug)]
pub(crate) struct EditDetailsDialog {
    pub(crate) listing_id: String,
    pub(crate) listing_name: String,
    pub(crate) original_description: String,
    pub(crate) original_about: String,
    pub(crate) original_visibility: String,
    pub(crate) visibility: String,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct ReportDialog {
    pub(crate) listing_id: String,
    pub(crate) listing_name: String,
    pub(crate) category: Option<String>,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct ReportPluginDialog {
    pub(crate) plugin_id: String,
    pub(crate) plugin_name: String,
    pub(crate) loading: bool,
    pub(crate) info: Option<WirePluginReportInfo>,
    pub(crate) attach_activity: bool,
    pub(crate) category: Option<String>,
    pub(crate) error: Option<String>,
}

pub(super) struct WriteListingTextArgs {
    pub(super) listing_id: String,
    pub(super) locale: String,
    pub(super) name: Option<String>,
    pub(super) description: Option<String>,
    pub(super) readme: Option<Option<String>>,
    pub(super) confirm: bool,
}

pub(super) struct ReportPluginArgs {
    pub(super) plugin_id: String,
    pub(super) plugin_name: String,
    pub(super) category: String,
    pub(super) reason: String,
    pub(super) attach_activity: bool,
    pub(super) activity: Vec<WirePluginReportEntry>,
}

#[derive(Clone, Debug)]
pub(crate) enum ActiveDialog {
    PublishSheet(Box<PublishSheetDialog>),
    Profile {
        original_handle: String,
        error: Option<String>,
    },
    EditDetails(Box<EditDetailsDialog>),
    ConfirmDelete {
        listing_id: String,
        listing_name: String,
    },
    ConfirmWithdraw {
        listing_id: String,
        listing_name: String,
        version: String,
        current: Option<String>,
    },
    VersionFiles(Box<VersionFilesView>),
    PublishConfirm {
        error: Option<Box<DomainFailure>>,
    },
    PublishLive(Box<WirePublishResult>),
    Report(Box<ReportDialog>),
    ReportPlugin(Box<ReportPluginDialog>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingKind {
    Overview,
    SetPublisher,
    UpdateListing {
        listing_id: String,
        from_dialog: bool,
        undo_unlist: bool,
    },
    WithdrawVersion {
        version: String,
    },
    DeleteListing {
        listing_id: String,
        listing_name: String,
    },
    VersionFiles {
        listing_id: String,
        version: String,
    },
    DiscardDraft {
        draft_id: String,
    },
    SaveDraftEdits,
    CheckFolder,
    CheckGithub,
    CheckZip,
    PickCandidate,
    Recheck,
    Convert,
    WriteListing {
        flow_id: String,
        task: String,
    },
    WriteListingText {
        locale: String,
    },
    UploadScreenshot,
    GetScreenshot {
        sha256: String,
    },
    Submit,
    CloseFlow,
    CreateSourceDraft {
        listing_id: String,
    },
    CheckSourceDraft,
    DismissSourceDraft {
        listing_id: String,
        draft_id: String,
    },
    UnpinField,
    GithubAccess,
    ClaimListing,
    Report {
        listing_name: String,
    },
    PluginReportInfo {
        plugin_id: String,
    },
    ReportPlugin {
        plugin_name: String,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct ReviewState {
    pub(crate) flow: WirePublishFlow,
    pub(crate) mode: ReviewMode,
    pub(crate) visibility: String,
    pub(crate) active_language: String,
    pub(crate) categories: Vec<String>,
    pub(crate) locale_edits: HashMap<String, (String, String)>,
    pub(crate) readme_edits: HashMap<String, String>,
    pub(crate) readme_drafts: HashMap<String, String>,
    pub(crate) ai_writing: Option<String>,
    pub(crate) write_error: Option<String>,
    pub(crate) files_open: bool,
    pub(crate) conversion_banner: Option<WirePluginConversion>,
    pub(crate) error: Option<DomainFailure>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) bound_row: Option<usize>,
    pub(crate) view: ActiveView,
    pub(crate) overview: Option<WirePublishOverview>,
    pub(crate) overview_error: Option<String>,
    pub(crate) dirty: bool,
    pub(crate) review: Option<ReviewState>,
    pub(crate) dialog: Option<ActiveDialog>,
    pub(crate) last_unlisted_id: Option<String>,
    pub(crate) screenshot_images: HashMap<String, Option<Arc<Image>>>,
    screenshot_requested: HashSet<String>,
    pending: HashMap<(usize, u32), PendingKind>,
    scroll: Option<ScrollHandle>,
    // Lazily created GPUI text inputs owned by publish::State.
    pub(crate) github_url_input: Option<Entity<InputState>>,
    pub(crate) local_path_input: Option<Entity<InputState>>,
    pub(crate) handle_input: Option<Entity<InputState>>,
    pub(crate) name_input: Option<Entity<InputState>>,
    pub(crate) desc_input: Option<Entity<InputState>>,
    pub(crate) about_input: Option<Entity<TextareaState>>,
    pub(crate) notes_input: Option<Entity<TextareaState>>,
    pub(crate) examples_input: Option<Entity<TextareaState>>,
    pub(crate) homepage_input: Option<Entity<InputState>>,
    pub(crate) license_input: Option<Entity<InputState>>,
    pub(crate) report_input: Option<Entity<TextareaState>>,
}

impl State {
    pub(crate) fn is_loading_overview(&self) -> bool {
        self.pending
            .values()
            .any(|k| matches!(k, PendingKind::Overview))
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.pending.values().any(|k| {
            !matches!(
                k,
                PendingKind::Overview
                    | PendingKind::CloseFlow
                    | PendingKind::GetScreenshot { .. }
                    | PendingKind::PluginReportInfo { .. }
            )
        })
    }

    pub(crate) fn is_uploading_screenshot(&self) -> bool {
        self.pending
            .values()
            .any(|k| matches!(k, PendingKind::UploadScreenshot))
    }

    pub(crate) fn is_checking(&self) -> bool {
        self.pending.values().any(|k| {
            matches!(
                k,
                PendingKind::CheckFolder
                    | PendingKind::CheckGithub
                    | PendingKind::CheckZip
                    | PendingKind::PickCandidate
                    | PendingKind::Recheck
                    | PendingKind::Convert
                    | PendingKind::CheckSourceDraft
            )
        })
    }

    pub(crate) fn is_submitting(&self) -> bool {
        self.pending
            .values()
            .any(|k| matches!(k, PendingKind::Submit))
    }

    pub(crate) fn listing(&self, id: &str) -> Option<&WireMineListing> {
        self.overview
            .as_ref()?
            .listings
            .iter()
            .find(|listing| listing.id == id)
    }

    pub(crate) fn has_overlay(&self) -> bool {
        self.dialog.is_some()
    }

    fn upsert_listing(&mut self, updated: WireMineListing) {
        if let Some(overview) = self.overview.as_mut() {
            if let Some(slot) = overview.listings.iter_mut().find(|l| l.id == updated.id) {
                *slot = updated;
            } else {
                overview.listings.insert(0, updated);
            }
        }
    }

    fn remove_listing(&mut self, listing_id: &str) {
        if let Some(overview) = self.overview.as_mut() {
            overview.listings.retain(|l| l.id != listing_id);
        }
        if matches!(&self.view, ActiveView::Detail(id) if id == listing_id) {
            self.view = ActiveView::List;
        }
    }

    fn clear_for_row(&mut self, row: usize) {
        self.bound_row = Some(row);
        self.pending.clear();
        self.overview = None;
        self.overview_error = None;
        self.dirty = false;
        self.review = None;
        self.dialog = None;
        self.view = ActiveView::List;
        self.last_unlisted_id = None;
        self.screenshot_images.clear();
        self.screenshot_requested.clear();
    }

    fn scroll_handle(&mut self) -> ScrollHandle {
        self.scroll.get_or_insert_with(ScrollHandle::new).clone()
    }
}

pub(crate) fn valid_handle(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 32 {
        return false;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() == 1 {
        return bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
    }
    let first = bytes[0];
    let last = bytes[bytes.len() - 1];
    let edge_ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    edge_ok(first)
        && edge_ok(last)
        && bytes
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub(crate) fn line_chars(text: &str) -> usize {
    text.chars().count()
}

pub(crate) fn valid_one_line(text: &str, kept: Option<&str>, max: usize) -> bool {
    if text.trim().is_empty() || text.contains(['\r', '\n']) {
        return false;
    }
    if kept.is_some_and(|k| k == text) {
        return true;
    }
    line_chars(text.trim()) <= max
}

pub(crate) fn valid_license_id(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    let parts: Vec<&str> = trimmed.split(' ').collect();
    // Matches SPDX expression pattern: TOKEN ((AND|OR|WITH) TOKEN){0,3}
    if parts.is_empty() || parts.len() > 7 || parts.len().is_multiple_of(2) {
        return false;
    }
    let valid_token = |tok: &str| {
        let bytes = tok.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= 64
            && bytes[0].is_ascii_alphanumeric()
            && bytes
                .iter()
                .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b':' | b'-'))
    };
    for (idx, part) in parts.iter().enumerate() {
        if idx % 2 == 0 {
            if !valid_token(part) {
                return false;
            }
        } else if !matches!(*part, "AND" | "OR" | "WITH") {
            return false;
        }
    }
    true
}

pub(crate) fn valid_https_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    trimmed.starts_with("https://")
        && trimmed.len() > "https://".len()
        && trimmed.len() <= LISTING_HOMEPAGE_MAX
        && !trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
}

pub(crate) fn parse_example_lines(raw: &str) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| line.chars().take(LISTING_EXAMPLE_MAX_CHARS).collect())
        .collect()
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub(crate) fn kind_label(kind: &str, t: Theme) -> &'static str {
    match kind {
        "skill" => t.tr("Skill", "技能"),
        "workflow" => t.tr("Workflow", "工作流"),
        "mcp-server" => t.tr("MCP Server", "MCP 服务"),
        "theme" => t.tr("Theme", "主题"),
        "avatar-pack" => t.tr("Avatar Pack", "头像包"),
        _ => t.tr("Plugin", "插件"),
    }
}

pub(crate) fn visibility_label(vis: &str, t: Theme) -> &'static str {
    match vis {
        "public" => t.tr("Everyone", "所有人可见"),
        "link" => t.tr("Anyone with the link", "持有链接的人"),
        "private" => t.tr("Only me", "仅自己可见"),
        "unlisted" => t.tr("Unlisted", "已下架"),
        _ => t.tr("Everyone", "所有人可见"),
    }
}

pub(crate) fn report_category_label(cat: &str, t: Theme) -> &'static str {
    match cat {
        "steals_data" => t.tr("Collects or exfiltrates data", "窃取或外传数据"),
        "malicious" => t.tr("Malicious or harmful behavior", "恶意或有害行为"),
        "not_as_described" => t.tr("Misleading or not as described", "名不副实或存在误导"),
        "broken" => t.tr("Broken or unusable", "损坏或无法使用"),
        "infringing" => t.tr("Copyright or trademark issue", "侵犯版权或商标"),
        _ => t.tr("Other", "其他原因"),
    }
}

pub(crate) fn category_label(slug: &str, t: Theme) -> &'static str {
    match slug {
        "development" => t.tr("Development", "开发"),
        "documents" => t.tr("Documents", "文档"),
        "frontend" => t.tr("Frontend", "前端"),
        "backend" => t.tr("Backend", "后端"),
        "cloud" => t.tr("Cloud", "云服务"),
        "design" => t.tr("Design", "设计"),
        "security" => t.tr("Security", "安全"),
        "research" => t.tr("Research", "研究"),
        "automation" => t.tr("Automation", "自动化"),
        _ => t.tr("Other", "其他"),
    }
}

pub(crate) fn language_label(code: &str, t: Theme) -> String {
    match code {
        "en" | "en-US" => t.tr("English", "英语").to_owned(),
        "zh-CN" | "zh" => t.tr("Chinese (Simplified)", "简体中文").to_owned(),
        "zh-TW" => t.tr("Chinese (Traditional)", "繁體中文").to_owned(),
        "ja" => t.tr("Japanese", "日本語").to_owned(),
        "ko" => t.tr("Korean", "한국어").to_owned(),
        "und" => t.tr("Original", "原语言").to_owned(),
        other => other.to_owned(),
    }
}

pub(crate) fn activity_kind_label(kind: &str, t: Theme) -> &'static str {
    match kind {
        "network" => t.tr("Network", "网络请求"),
        "listen" => t.tr("Local listener", "本地监听"),
        "command" => t.tr("Command", "执行命令"),
        "file-read" => t.tr("Read file", "读取文件"),
        "file-write" => t.tr("Write file", "写入文件"),
        "git" => t.tr("Git", "Git 操作"),
        "session" => t.tr("Session", "会话访问"),
        "approval" => t.tr("Approval", "权限审批"),
        "tool" => t.tr("Tool", "工具调用"),
        "model" => t.tr("Model", "模型调用"),
        "setting" => t.tr("Setting", "修改设置"),
        "plugin" => t.tr("Other plugin", "调用其他插件"),
        "system" => t.tr("System", "系统操作"),
        _ => t.tr("Activity", "其他行为"),
    }
}

pub(crate) fn decode_screenshot_thumbnail(data_url: &str) -> Option<Arc<Image>> {
    let (header, encoded) = data_url.split_once(',')?;
    let format = match header {
        "data:image/png;base64" => image::ImageFormat::Png,
        "data:image/jpeg;base64" => image::ImageFormat::Jpeg,
        "data:image/webp;base64" => image::ImageFormat::WebP,
        _ => return None,
    };
    let bytes = decode_base64(encoded, MAX_SCREENSHOT_BYTES)?;
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    if decoded.width() == 0 || decoded.height() == 0 {
        return None;
    }
    let thumb = decoded.thumbnail(320, 200);
    let mut png = Cursor::new(Vec::new());
    thumb.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(Arc::new(Image::from_bytes(
        ImageFormat::Png,
        png.into_inner(),
    )))
}

pub(crate) fn publish_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "operation_restricted" => t.tr(
            "Enable Kettu cloud services in Account settings to publish.",
            "请先在「账号」设置中开启 Kettu 云服务后再使用发布功能。",
        ),
        "auth_required" => t.tr(
            "Sign in to your Kettu account to continue.",
            "请先登录 Kettu 账号后再继续。",
        ),
        "not_found" => t.tr(
            "This item or draft is no longer available on this computer.",
            "该条目或草稿在本机上已不存在。",
        ),
        "conflict" => t.tr(
            "Cannot complete this action in the current state. Refresh and try again.",
            "当前状态无法完成此操作，请刷新后重试。",
        ),
        "invalid_path" => t.tr(
            "Select a valid local folder or .zip archive path.",
            "请选择有效的本机文件夹或 .zip 压缩包路径。",
        ),
        "text_too_long" => t.tr(
            "The entered text or archive exceeds the allowed size limit.",
            "输入内容或压缩包超过允许的大小限制。",
        ),
        "empty_text" => t.tr(
            "Please enter a description before submitting.",
            "请填写内容后再提交。",
        ),
        "invalid_request" => t.tr(
            "Check your input fields and try again.",
            "请检查输入字段格式后重试。",
        ),
        _ => t.tr(
            "Marketplace request failed. Please try again.",
            "市场服务请求失败，请重试。",
        ),
    }
}

impl Workbench {
    // ------------------------------------------------------------------
    // Lazy input accessors
    // ------------------------------------------------------------------

    pub(super) fn publish_github_url_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let ph = self.theme.tr(
            "https://github.com/owner/repo",
            "https://github.com/owner/repo",
        );
        self.live_market
            .publish
            .github_url_input
            .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder(ph)))
            .clone()
    }

    pub(super) fn publish_local_path_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let ph = self.theme.tr(
            "Path to local folder or .zip archive…",
            "输入本机文件夹或 .zip 压缩包路径…",
        );
        self.live_market
            .publish
            .local_path_input
            .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder(ph)))
            .clone()
    }

    pub(super) fn publish_handle_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let ph = self
            .theme
            .tr("publisher-handle", "发布者名称（小写字母与连字符）");
        self.live_market
            .publish
            .handle_input
            .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder(ph)))
            .clone()
    }

    pub(super) fn publish_name_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let ph = self.theme.tr("Listing name", "条目名称");
        self.live_market
            .publish
            .name_input
            .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder(ph)))
            .clone()
    }

    pub(super) fn publish_desc_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let ph = self.theme.tr(
            "One-line summary (up to 50 chars)",
            "一句话简介（最多 50 字）",
        );
        self.live_market
            .publish
            .desc_input
            .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder(ph)))
            .clone()
    }

    pub(super) fn publish_about_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        let ph = self.theme.tr(
            "Detailed description or README shown on the listing page…",
            "显示在详情页的详细介绍或说明文档…",
        );
        self.live_market
            .publish
            .about_input
            .get_or_insert_with(|| cx.new(|cx| TextareaState::new(window, cx).placeholder(ph)))
            .clone()
    }

    pub(super) fn publish_notes_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        let ph = self
            .theme
            .tr("What changed in this version…", "简要说明这个版本的改动…");
        self.live_market
            .publish
            .notes_input
            .get_or_insert_with(|| cx.new(|cx| TextareaState::new(window, cx).placeholder(ph)))
            .clone()
    }

    pub(super) fn publish_examples_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        let ph = self.theme.tr(
            "One example request per line (up to 6)…",
            "每行填写一条示例提问（最多 6 条）…",
        );
        self.live_market
            .publish
            .examples_input
            .get_or_insert_with(|| cx.new(|cx| TextareaState::new(window, cx).placeholder(ph)))
            .clone()
    }

    pub(super) fn publish_homepage_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        self.live_market
            .publish
            .homepage_input
            .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder("https://")))
            .clone()
    }

    pub(super) fn publish_license_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        self.live_market
            .publish
            .license_input
            .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder("MIT")))
            .clone()
    }

    pub(super) fn publish_report_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        let ph = self.theme.tr(
            "Describe what is wrong or unsafe with this listing…",
            "请描述该条目存在的问题或风险…",
        );
        self.live_market
            .publish
            .report_input
            .get_or_insert_with(|| cx.new(|cx| TextareaState::new(window, cx).placeholder(ph)))
            .clone()
    }

    // ------------------------------------------------------------------
    // Public entrypoints for integrator wiring
    // ------------------------------------------------------------------

    /// Opens the "My Published" view and loads or refreshes account/published state.
    pub(crate) fn open_market_publish(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_publish_row(cx);
        self.live_market.publish.view = ActiveView::List;
        self.request_publish_overview(false, cx);
        cx.notify();
    }

    /// Opens the "Publish New" source picker sheet (optionally pre-filled with a GitHub URL).
    /// Matches upstream PublishSheetHost: when signed out or cloud is off, routes to the
    /// Published landing view so sign-in happens in one place instead of opening a failing modal.
    pub(crate) fn open_market_publish_sheet(
        &mut self,
        github: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_publish_row(cx);
        if let Some(ov) = self.live_market.publish.overview.as_ref()
            && (!ov.cloud_enabled || ov.account.is_none())
        {
            self.live_market.publish.dialog = None;
            self.live_market.publish.view = ActiveView::List;
            cx.notify();
            return;
        }
        if self.live_market.publish.overview.is_none()
            && !self.live_market.publish.is_loading_overview()
        {
            self.request_publish_overview(false, cx);
        }
        let tab = if github.is_some() {
            SheetTab::Github
        } else {
            SheetTab::Here
        };
        let gh_input = self.publish_github_url_input(window, cx);
        let initial_url = github.unwrap_or_default();
        gh_input.update(cx, |s, cx| s.set_value(initial_url, window, cx));
        let path_input = self.publish_local_path_input(window, cx);
        path_input.update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.live_market.publish.dialog =
            Some(ActiveDialog::PublishSheet(Box::new(PublishSheetDialog {
                tab,
                error: None,
                github_candidates: None,
            })));
        cx.notify();
    }

    /// Opens the detail page for one of the signed-in user's published listings.
    pub(crate) fn open_market_publish_listing(
        &mut self,
        listing_id: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_publish_row(cx);
        self.live_market.publish.view = ActiveView::Detail(listing_id);
        if self.live_market.publish.overview.is_none()
            && !self.live_market.publish.is_loading_overview()
        {
            self.request_publish_overview(false, cx);
        }
        cx.notify();
    }

    /// Opens the Edit Listing Details dialog prefilled with `listing`'s current fields.
    pub(super) fn open_edit_details_dialog(
        &mut self,
        listing: &WireMineListing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = listing.name.clone();
        let desc = listing.description.clone();
        let about = listing.about.clone().unwrap_or_default();
        let vis = listing.visibility.clone();
        let n = self.publish_name_input(window, cx);
        n.update(cx, |s, cx| s.set_value(name.clone(), window, cx));
        let d = self.publish_desc_input(window, cx);
        d.update(cx, |s, cx| s.set_value(desc.clone(), window, cx));
        let a = self.publish_about_input(window, cx);
        a.update(cx, |s, cx| s.set_value(about.clone(), window, cx));
        self.live_market.publish.dialog =
            Some(ActiveDialog::EditDetails(Box::new(EditDetailsDialog {
                listing_id: listing.id.clone(),
                listing_name: name,
                original_description: desc,
                original_about: about,
                original_visibility: vis.clone(),
                visibility: vis,
                error: None,
            })));
        cx.notify();
    }

    /// Matches upstream `openFix`: re-checks the last folder, or the refused draft, or opens Edit Details.
    pub(super) fn open_fix_for_listing(
        &mut self,
        listing: &WireMineListing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if listing.has_origin {
            self.request_publish_check_origin(listing.id.clone(), cx);
            return;
        }
        let refused_draft_id = self.live_market.publish.overview.as_ref().and_then(|ov| {
            ov.drafts
                .iter()
                .find(|d| d.listing_id.as_deref() == Some(listing.id.as_str()) && d.error.is_some())
                .map(|d| d.id.clone())
        });
        if let Some(draft_id) = refused_draft_id {
            self.request_publish_check_draft(draft_id, cx);
        } else {
            self.open_edit_details_dialog(listing, window, cx);
        }
    }

    /// Opens the Report Listing modal dialog for any Marketplace community listing.
    pub(crate) fn open_market_report_dialog(
        &mut self,
        listing_id: String,
        listing_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_publish_row(cx);
        if self.live_market.publish.overview.is_none()
            && !self.live_market.publish.is_loading_overview()
        {
            self.request_publish_overview(false, cx);
        }
        let report_input = self.publish_report_input(window, cx);
        report_input.update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.live_market.publish.dialog = Some(ActiveDialog::Report(Box::new(ReportDialog {
            listing_id,
            listing_name,
            category: None,
            error: None,
        })));
        cx.notify();
    }

    /// Opens the Report Installed Plugin dialog (GitHub, local folder, or Marketplace plugin),
    /// loading package facts and redacted activity summary for explicit opt-in attachment.
    pub(crate) fn open_market_report_plugin_dialog(
        &mut self,
        plugin_id: String,
        plugin_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_publish_row(cx);
        if self.live_market.publish.overview.is_none()
            && !self.live_market.publish.is_loading_overview()
        {
            self.request_publish_overview(false, cx);
        }
        let report_input = self.publish_report_input(window, cx);
        report_input.update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.live_market.publish.dialog =
            Some(ActiveDialog::ReportPlugin(Box::new(ReportPluginDialog {
                plugin_id: plugin_id.clone(),
                plugin_name,
                loading: true,
                info: None,
                attach_activity: false,
                category: None,
                error: None,
            })));
        self.request_publish_plugin_report_info(plugin_id, cx);
        cx.notify();
    }

    /// Cleans up any unpublished staged flow and resets dialogs when closing or switching rows.
    pub(crate) fn close_market_publish(&mut self, cx: &mut Context<Self>) {
        if let Some(review) = self.live_market.publish.review.take()
            && review.flow.staged
            && !review.flow.published
        {
            self.send_publish_close_flow(review.flow.flow_id, "cancel", cx);
        }
        self.live_market.publish.dialog = None;
        self.live_market.publish.view = ActiveView::List;
        cx.notify();
    }

    /// Returns true if a publish modal dialog/sheet/report overlay is open.
    pub(crate) fn market_publish_has_overlay(&self) -> bool {
        self.live_market.publish.has_overlay()
    }

    // ------------------------------------------------------------------
    // Internal request helpers (all actions start with "publish.")
    // ------------------------------------------------------------------

    fn ensure_publish_row(&mut self, cx: &mut Context<Self>) {
        let active = self.active;
        if self.live_market.publish.bound_row != Some(active) {
            if let Some(old_row) = self.live_market.publish.bound_row
                && let Some(review) = self.live_market.publish.review.take()
                && review.flow.staged
                && !review.flow.published
            {
                let _ = self.send_service(
                    "market",
                    old_row,
                    json!({
                        "action": "publish.closeFlow",
                        "flowId": review.flow.flow_id,
                        "reason": "cancel",
                    }),
                    cx,
                );
            }
            self.live_market.publish.clear_for_row(active);
        }
    }

    fn send_publish(&mut self, payload: Value, kind: PendingKind, cx: &mut Context<Self>) -> bool {
        if self.live.is_none() || !self.services_ready() {
            self.notice(publish_error_label("request_failed", self.theme), cx);
            return false;
        }
        self.ensure_publish_row(cx);
        let id = self.active;
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.publish.pending.insert((id, token), kind);
            cx.notify();
            true
        } else {
            self.notice(publish_error_label("request_failed", self.theme), cx);
            false
        }
    }

    pub(super) fn request_publish_overview(&mut self, refresh: bool, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        self.ensure_publish_row(cx);
        if self.live_market.publish.is_loading_overview() {
            return;
        }
        self.live_market.publish.dirty = false;
        self.live_market.publish.overview_error = None;
        let _ = self.send_publish(
            json!({ "action": "publish.overview", "refresh": refresh }),
            PendingKind::Overview,
            cx,
        );
    }

    pub(super) fn request_publish_set_publisher(&mut self, handle: String, cx: &mut Context<Self>) {
        let _ = self.send_publish(
            json!({ "action": "publish.setPublisher", "handle": handle }),
            PendingKind::SetPublisher,
            cx,
        );
    }

    pub(super) fn request_publish_update_listing(
        &mut self,
        listing_id: String,
        payload: Value,
        from_dialog: bool,
        undo_unlist: bool,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            payload,
            PendingKind::UpdateListing {
                listing_id,
                from_dialog,
                undo_unlist,
            },
            cx,
        );
    }

    /// Withdraws a live version (after explicit ConfirmWithdraw dialog).
    pub(super) fn request_publish_withdraw(
        &mut self,
        listing_id: String,
        version: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({
                "action": "publish.withdrawVersion",
                "listingId": listing_id,
                "version": version,
                "confirmed": true,
            }),
            PendingKind::WithdrawVersion { version },
            cx,
        );
    }

    /// Withdraws an in-review (`held`) version directly without an extra modal (upstream parity).
    pub(super) fn request_publish_withdraw_held(
        &mut self,
        listing_id: String,
        version: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({
                "action": "publish.withdrawVersion",
                "listingId": listing_id,
                "version": version,
            }),
            PendingKind::WithdrawVersion { version },
            cx,
        );
    }

    /// Claims a GitHub repository's existing listing directly (upstream github-need.tsx parity).
    pub(super) fn request_publish_claim_listing(
        &mut self,
        listing_id: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({
                "action": "publish.claimListing",
                "listingId": listing_id,
            }),
            PendingKind::ClaimListing,
            cx,
        );
    }

    /// Saves current Publish Review edits to the folder's draft so closing does not lose work.
    pub(super) fn request_publish_save_draft_edits(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(review) = self.live_market.publish.review.clone() else {
            return;
        };
        if review.flow.staged || review.flow.published {
            return;
        }
        let Some(ask) = review.flow.ask.as_ref() else {
            return;
        };
        let orig_lang = ask.language.clone();
        let active_lang = review.active_language.clone();
        let cur_name = self
            .publish_name_input(window, cx)
            .read(cx)
            .value()
            .to_string();
        let cur_desc = self
            .publish_desc_input(window, cx)
            .read(cx)
            .value()
            .to_string();
        let cur_about = self
            .publish_about_input(window, cx)
            .read(cx)
            .value()
            .to_string();
        let cur_notes = self
            .publish_notes_input(window, cx)
            .read(cx)
            .value()
            .to_string();

        let mut all_locales = review.locale_edits.clone();
        all_locales.insert(active_lang.clone(), (cur_name.clone(), cur_desc.clone()));
        let (orig_name, orig_desc) = all_locales
            .get(&orig_lang)
            .cloned()
            .unwrap_or_else(|| (ask.name.clone(), ask.description.clone()));
        let orig_about = if active_lang == orig_lang {
            cur_about
        } else {
            review
                .readme_edits
                .get(&orig_lang)
                .cloned()
                .unwrap_or_else(|| ask.about.clone().unwrap_or_default())
        };

        let mut payload = json!({
            "action": "publish.saveDraftEdits",
            "flowId": review.flow.flow_id,
            "name": orig_name.trim(),
            "description": orig_desc.trim(),
            "about": orig_about,
            "visibility": review.visibility,
        });
        if orig_lang != "und" {
            payload["language"] = json!(orig_lang);
        }
        if !review.categories.is_empty() {
            payload["categories"] = json!(review.categories);
        }
        if !cur_notes.trim().is_empty() {
            payload["notes"] = json!(cur_notes);
        }
        let mut extra_locales = serde_json::Map::new();
        for (code, (lname, ldesc)) in &all_locales {
            if code.eq_ignore_ascii_case(&orig_lang) || code == "und" {
                continue;
            }
            let n = lname.trim();
            let d = ldesc.trim();
            if !n.is_empty() && !d.is_empty() {
                extra_locales.insert(code.clone(), json!({ "name": n, "description": d }));
            }
        }
        if !extra_locales.is_empty() {
            payload["locales"] = Value::Object(extra_locales);
        }
        let _ = self.send_publish(payload, PendingKind::SaveDraftEdits, cx);
    }

    pub(super) fn request_publish_delete(
        &mut self,
        listing_id: String,
        listing_name: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({
                "action": "publish.deleteListing",
                "listingId": listing_id,
                "confirmed": true,
            }),
            PendingKind::DeleteListing {
                listing_id,
                listing_name,
            },
            cx,
        );
    }

    pub(super) fn request_publish_version_files(
        &mut self,
        listing_id: String,
        listing_name: String,
        version: String,
        cx: &mut Context<Self>,
    ) {
        self.live_market.publish.dialog =
            Some(ActiveDialog::VersionFiles(Box::new(VersionFilesView {
                listing_id: listing_id.clone(),
                listing_name,
                version: version.clone(),
                loading: true,
                files: Vec::new(),
                server_json: None,
                error: None,
            })));
        let _ = self.send_publish(
            json!({
                "action": "publish.versionFiles",
                "listingId": listing_id,
                "version": version,
            }),
            PendingKind::VersionFiles {
                listing_id,
                version,
            },
            cx,
        );
    }

    pub(super) fn request_publish_discard_draft(
        &mut self,
        draft_id: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({ "action": "publish.discardDraft", "draftId": draft_id }),
            PendingKind::DiscardDraft { draft_id },
            cx,
        );
    }

    pub(super) fn request_publish_check_path(&mut self, path: String, cx: &mut Context<Self>) {
        let (action, kind) = if std::path::Path::new(&path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        {
            ("publish.checkZip", PendingKind::CheckZip)
        } else {
            ("publish.checkFolder", PendingKind::CheckFolder)
        };
        let _ = self.send_publish(json!({"action":action,"path":path}), kind, cx);
    }

    pub(super) fn request_publish_check_local(
        &mut self,
        local_key: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({ "action": "publish.checkFolder", "localKey": local_key }),
            PendingKind::CheckFolder,
            cx,
        );
    }

    pub(super) fn request_publish_check_draft(&mut self, draft_id: String, cx: &mut Context<Self>) {
        let _ = self.send_publish(
            json!({ "action": "publish.checkFolder", "draftId": draft_id }),
            PendingKind::CheckFolder,
            cx,
        );
    }

    pub(super) fn request_publish_check_origin(
        &mut self,
        listing_id: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({ "action": "publish.checkFolder", "originListingId": listing_id }),
            PendingKind::CheckFolder,
            cx,
        );
    }

    pub(super) fn request_publish_check_github(
        &mut self,
        url: String,
        subpath: Option<String>,
        commit: Option<String>,
        follow: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let mut payload = json!({ "action": "publish.checkGithub", "url": url });
        if let Some(sub) = subpath {
            payload["subpath"] = json!(sub);
        }
        if let Some(sha) = commit {
            payload["commit"] = json!(sha);
        }
        if let Some(mode) = follow {
            payload["follow"] = json!(mode);
        }
        let _ = self.send_publish(payload, PendingKind::CheckGithub, cx);
    }

    pub(super) fn request_publish_pick_candidate(
        &mut self,
        flow_id: String,
        subpath: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({
                "action": "publish.pickCandidate",
                "flowId": flow_id,
                "subpath": subpath,
            }),
            PendingKind::PickCandidate,
            cx,
        );
    }

    pub(super) fn request_publish_recheck(&mut self, flow_id: String, cx: &mut Context<Self>) {
        let _ = self.send_publish(
            json!({ "action": "publish.recheck", "flowId": flow_id }),
            PendingKind::Recheck,
            cx,
        );
    }

    pub(super) fn request_publish_convert_flow(&mut self, flow_id: String, cx: &mut Context<Self>) {
        let _ = self.send_publish(
            json!({ "action": "publish.convert", "flowId": flow_id }),
            PendingKind::Convert,
            cx,
        );
    }

    pub(super) fn request_publish_convert_listing(
        &mut self,
        listing_id: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({ "action": "publish.convert", "listingId": listing_id }),
            PendingKind::Convert,
            cx,
        );
    }

    pub(super) fn request_publish_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = self.live_market.publish.review.clone() else {
            return;
        };
        let Some(ask) = review.flow.ask.as_ref() else {
            return;
        };
        let is_first_publish = ask.listing_id.is_none();
        let needs_handle = self
            .live_market
            .publish
            .overview
            .as_ref()
            .and_then(|o| o.publisher.as_ref())
            .is_none();

        let mut payload = json!({
            "action": "publish.submit",
            "flowId": review.flow.flow_id,
            "confirmed": true,
        });
        if is_first_publish {
            payload["visibility"] = json!(review.visibility);
            let orig_lang = ask.language.clone();
            let active_lang = review.active_language.clone();
            let cur_name = self
                .publish_name_input(window, cx)
                .read(cx)
                .value()
                .trim()
                .to_owned();
            let cur_desc = self
                .publish_desc_input(window, cx)
                .read(cx)
                .value()
                .trim()
                .to_owned();
            let cur_about = self
                .publish_about_input(window, cx)
                .read(cx)
                .value()
                .to_string();

            let mut all_locales = review.locale_edits.clone();
            all_locales.insert(active_lang.clone(), (cur_name.clone(), cur_desc.clone()));

            let (orig_name, orig_desc) = all_locales
                .get(&orig_lang)
                .cloned()
                .unwrap_or_else(|| (ask.name.clone(), ask.description.clone()));
            let orig_about = if active_lang == orig_lang {
                cur_about
            } else {
                review
                    .readme_edits
                    .get(&orig_lang)
                    .cloned()
                    .unwrap_or_else(|| ask.about.clone().unwrap_or_default())
            };

            if !orig_name.is_empty() && orig_name != ask.name {
                payload["name"] = json!(orig_name);
            }
            if !orig_desc.is_empty() && orig_desc != ask.description {
                payload["description"] = json!(orig_desc);
            }
            if orig_about != ask.about.clone().unwrap_or_default() {
                payload["about"] = json!(orig_about);
            }
            if orig_lang != "und" {
                payload["language"] = json!(orig_lang);
            }
            if !review.categories.is_empty() {
                payload["categories"] = json!(review.categories);
                payload["category"] = json!(review.categories[0]);
            }
            let mut extra_locales = serde_json::Map::new();
            for (code, (lname, ldesc)) in &all_locales {
                if code.eq_ignore_ascii_case(&orig_lang) || code == "und" {
                    continue;
                }
                let n = lname.trim();
                let d = ldesc.trim();
                if !n.is_empty() && !d.is_empty() {
                    extra_locales.insert(code.clone(), json!({ "name": n, "description": d }));
                }
            }
            if !extra_locales.is_empty() {
                payload["locales"] = Value::Object(extra_locales);
            }
            let examples_raw = self
                .publish_examples_input(window, cx)
                .read(cx)
                .value()
                .to_string();
            let examples = parse_example_lines(&examples_raw);
            if !examples.is_empty() && examples.len() <= LISTING_EXAMPLES_MAX {
                payload["examples"] = json!(examples);
            }
            let homepage_raw = self
                .publish_homepage_input(window, cx)
                .read(cx)
                .value()
                .trim()
                .to_owned();
            if !homepage_raw.is_empty() && valid_https_url(&homepage_raw) {
                payload["homepage"] = json!(homepage_raw);
            }
            let license_raw = self
                .publish_license_input(window, cx)
                .read(cx)
                .value()
                .trim()
                .to_owned();
            if !license_raw.is_empty() && valid_license_id(&license_raw) {
                payload["license"] = json!(license_raw);
            }
        } else {
            let notes = self
                .publish_notes_input(window, cx)
                .read(cx)
                .value()
                .trim()
                .to_owned();
            if !notes.is_empty() {
                payload["notes"] = json!(notes);
            }
        }
        if needs_handle {
            let handle = self
                .publish_handle_input(window, cx)
                .read(cx)
                .value()
                .trim()
                .to_ascii_lowercase();
            if !valid_handle(&handle) {
                if let Some(ActiveDialog::PublishConfirm { error }) =
                    self.live_market.publish.dialog.as_mut()
                {
                    *error = Some(Box::new(DomainFailure::simple(
                        self.theme
                            .tr(
                                "Use lowercase letters, digits, and hyphens (2–32 characters).",
                                "请使用小写字母、数字和连字符（最多 32 个字符）。",
                            )
                            .to_owned(),
                        Vec::new(),
                    )));
                }
                cx.notify();
                return;
            }
            payload["handle"] = json!(handle);
        }

        let _ = self.send_publish(payload, PendingKind::Submit, cx);
    }

    pub(super) fn send_publish_close_flow(
        &mut self,
        flow_id: String,
        reason: &'static str,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({
                "action": "publish.closeFlow",
                "flowId": flow_id,
                "reason": reason,
            }),
            PendingKind::CloseFlow,
            cx,
        );
    }

    pub(super) fn request_publish_create_source_draft(
        &mut self,
        listing_id: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({ "action": "publish.createSourceDraft", "listingId": listing_id }),
            PendingKind::CreateSourceDraft { listing_id },
            cx,
        );
    }

    pub(super) fn request_publish_check_source_draft(
        &mut self,
        listing_id: String,
        draft_id: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({
                "action": "publish.checkSourceDraft",
                "listingId": listing_id,
                "draftId": draft_id,
            }),
            PendingKind::CheckSourceDraft,
            cx,
        );
    }

    pub(super) fn request_publish_dismiss_source_draft(
        &mut self,
        listing_id: String,
        draft_id: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({
                "action": "publish.dismissSourceDraft",
                "listingId": listing_id,
                "draftId": draft_id,
            }),
            PendingKind::DismissSourceDraft {
                listing_id,
                draft_id,
            },
            cx,
        );
    }

    pub(super) fn request_publish_unpin_field(
        &mut self,
        listing_id: String,
        path: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({
                "action": "publish.unpinField",
                "listingId": listing_id,
                "path": path,
            }),
            PendingKind::UnpinField,
            cx,
        );
    }

    pub(super) fn request_publish_github_access(
        &mut self,
        repository: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({ "action": "publish.githubAccess", "repository": repository }),
            PendingKind::GithubAccess,
            cx,
        );
    }

    pub(super) fn request_publish_report(
        &mut self,
        listing_id: String,
        listing_name: String,
        category: String,
        message: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({
                "action": "publish.report",
                "listingId": listing_id,
                "category": category,
                "message": message,
            }),
            PendingKind::Report { listing_name },
            cx,
        );
    }

    pub(super) fn request_publish_write_category(
        &mut self,
        flow_id: String,
        name: String,
        description: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(r) = self.live_market.publish.review.as_mut() {
            r.ai_writing = Some("category".to_owned());
            r.write_error = None;
        }
        let _ = self.send_publish(
            json!({
                "action": "publish.writeListing",
                "flowId": flow_id,
                "task": "category",
                "name": name,
                "description": description,
            }),
            PendingKind::WriteListing {
                flow_id,
                task: "category".to_owned(),
            },
            cx,
        );
    }

    pub(super) fn request_publish_write_readme(
        &mut self,
        flow_id: String,
        name: String,
        description: String,
        language: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(r) = self.live_market.publish.review.as_mut() {
            r.ai_writing = Some("readme".to_owned());
            r.write_error = None;
        }
        let _ = self.send_publish(
            json!({
                "action": "publish.writeListing",
                "flowId": flow_id,
                "task": "readme",
                "name": name,
                "description": description,
                "language": language,
            }),
            PendingKind::WriteListing {
                flow_id,
                task: "readme".to_owned(),
            },
            cx,
        );
    }

    pub(super) fn request_publish_write_listing_text(
        &mut self,
        args: WriteListingTextArgs,
        cx: &mut Context<Self>,
    ) {
        let mut payload = json!({
            "action": "publish.writeListingText",
            "listingId": args.listing_id,
            "locale": args.locale,
        });
        if args.confirm {
            payload["confirm"] = json!(true);
        }
        if let Some(n) = args.name {
            payload["name"] = json!(n);
        }
        if let Some(d) = args.description {
            payload["description"] = json!(d);
        }
        if let Some(r) = args.readme {
            payload["readme"] = match r {
                Some(text) => json!(text),
                None => Value::Null,
            };
        }
        let _ = self.send_publish(
            payload,
            PendingKind::WriteListingText {
                locale: args.locale,
            },
            cx,
        );
    }

    pub(super) fn request_publish_upload_screenshot(
        &mut self,
        listing_id: String,
        file_path: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({
                "action": "publish.uploadScreenshot",
                "listingId": listing_id,
                "filePath": file_path,
            }),
            PendingKind::UploadScreenshot,
            cx,
        );
    }

    pub(super) fn pick_screenshot_for_listing(
        &mut self,
        listing_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() {
            self.notice(
                self.theme.tr(
                    "Screenshot picker is only available on this computer.",
                    "截图文件选择仅在本机可用。",
                ),
                cx,
            );
            return;
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |view, cx| {
            let selected = picker.await;
            let _ = view.update(cx, |this, cx| {
                let path = match selected {
                    Ok(Ok(None)) => return,
                    Ok(Ok(Some(paths))) if paths.len() == 1 => paths[0].to_str().map(str::to_owned),
                    _ => None,
                };
                if let Some(chosen) = path {
                    this.request_publish_upload_screenshot(listing_id, chosen, cx);
                } else {
                    this.notice(publish_error_label("invalid_path", this.theme), cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn request_publish_remove_screenshot(
        &mut self,
        listing_id: String,
        remaining_shas: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.request_publish_update_listing(
            listing_id.clone(),
            json!({
                "action": "publish.updateListing",
                "listingId": listing_id,
                "screenshots": remaining_shas,
            }),
            false,
            false,
            cx,
        );
    }

    pub(super) fn ensure_screenshots_loaded(
        &mut self,
        shots: &[WireListingScreenshot],
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let mut to_fetch = Vec::new();
        for shot in shots {
            if !self
                .live_market
                .publish
                .screenshot_requested
                .contains(&shot.sha256)
            {
                self.live_market
                    .publish
                    .screenshot_requested
                    .insert(shot.sha256.clone());
                to_fetch.push(shot.clone());
            }
        }
        for shot in to_fetch {
            let sha = shot.sha256.clone();
            let _ = self.send_publish(
                json!({
                    "action": "publish.getScreenshot",
                    "url": shot.url,
                    "sha256": shot.sha256,
                    "type": shot.mime_type,
                }),
                PendingKind::GetScreenshot { sha256: sha },
                cx,
            );
        }
    }

    pub(super) fn request_publish_plugin_report_info(
        &mut self,
        plugin_id: String,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_publish(
            json!({
                "action": "publish.pluginReportInfo",
                "pluginId": plugin_id,
            }),
            PendingKind::PluginReportInfo { plugin_id },
            cx,
        );
    }

    pub(super) fn request_publish_report_plugin(
        &mut self,
        args: ReportPluginArgs,
        cx: &mut Context<Self>,
    ) {
        let mut payload = json!({
            "action": "publish.reportPlugin",
            "pluginId": args.plugin_id,
            "category": args.category,
            "reason": args.reason,
            "attachActivity": args.attach_activity,
        });
        if args.attach_activity && !args.activity.is_empty() {
            payload["activity"] = json!(args.activity);
        }
        let _ = self.send_publish(
            payload,
            PendingKind::ReportPlugin {
                plugin_name: args.plugin_name,
            },
            cx,
        );
    }

    pub(super) fn switch_review_language(
        &mut self,
        next_lang: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cur_name = self
            .publish_name_input(window, cx)
            .read(cx)
            .value()
            .to_string();
        let cur_desc = self
            .publish_desc_input(window, cx)
            .read(cx)
            .value()
            .to_string();
        let cur_about = self
            .publish_about_input(window, cx)
            .read(cx)
            .value()
            .to_string();

        let (next_name, next_desc, next_about) = {
            let Some(review) = self.live_market.publish.review.as_mut() else {
                return;
            };
            if review.active_language == next_lang {
                return;
            }
            let prev = review.active_language.clone();
            review
                .locale_edits
                .insert(prev.clone(), (cur_name, cur_desc));
            review.readme_edits.insert(prev, cur_about);
            review.active_language = next_lang.clone();

            let (n, d) = review
                .locale_edits
                .get(&next_lang)
                .cloned()
                .unwrap_or_default();
            let a = review
                .readme_edits
                .get(&next_lang)
                .cloned()
                .unwrap_or_default();
            (n, d, a)
        };

        let name_in = self.publish_name_input(window, cx);
        name_in.update(cx, |s, cx| s.set_value(next_name, window, cx));
        let desc_in = self.publish_desc_input(window, cx);
        desc_in.update(cx, |s, cx| s.set_value(next_desc, window, cx));
        let about_in = self.publish_about_input(window, cx);
        about_in.update(cx, |s, cx| s.set_value(next_about, window, cx));
        cx.notify();
    }

    pub(super) fn pick_local_publish_target(&mut self, folder: bool, cx: &mut Context<Self>) {
        if self.is_remote_workspace() {
            self.notice(
                self.theme.tr(
                    "File picker is only available on this computer.",
                    "文件选择器仅在本机可用。",
                ),
                cx,
            );
            return;
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |view, cx| {
            let selected = picker.await;
            let _ = view.update(cx, |this, cx| {
                let path = match selected {
                    Ok(Ok(None)) => return,
                    Ok(Ok(Some(paths))) if paths.len() == 1 => paths[0].to_str().map(str::to_owned),
                    _ => None,
                };
                if let Some(chosen) = path {
                    this.request_publish_check_path(chosen, cx);
                } else {
                    this.notice(publish_error_label("invalid_path", this.theme), cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn adopt_review_flow(
        &mut self,
        flow: WirePublishFlow,
        conversion: Option<WirePluginConversion>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(prev) = self.live_market.publish.review.take()
            && prev.flow.flow_id != flow.flow_id
            && prev.flow.staged
            && !prev.flow.published
        {
            self.send_publish_close_flow(prev.flow.flow_id, "cancel", cx);
        }
        let saved = flow.saved_edits.clone();
        let visibility = saved
            .as_ref()
            .and_then(|e| e.visibility.clone())
            .or_else(|| {
                flow.ask.as_ref().map(|a| match a.visibility.as_str() {
                    "private" => "private".to_owned(),
                    "link" => "link".to_owned(),
                    _ => "public".to_owned(),
                })
            })
            .unwrap_or_else(|| "public".to_owned());

        let existing_listing = flow
            .ask
            .as_ref()
            .and_then(|a| a.listing_id.as_deref())
            .and_then(|id| self.live_market.publish.listing(id))
            .cloned();

        let orig_lang = saved
            .as_ref()
            .map(|e| e.language.clone())
            .filter(|l| !l.is_empty())
            .or_else(|| existing_listing.as_ref().and_then(|l| l.language.clone()))
            .or_else(|| flow.ask.as_ref().map(|a| a.language.clone()))
            .unwrap_or_else(|| "en".to_owned());

        let name_val = saved
            .as_ref()
            .map(|e| e.name.clone())
            .filter(|n| !n.is_empty())
            .or_else(|| existing_listing.as_ref().map(|l| l.name.clone()))
            .or_else(|| flow.ask.as_ref().map(|a| a.name.clone()))
            .unwrap_or_default();
        let desc_val = saved
            .as_ref()
            .map(|e| e.description.clone())
            .filter(|d| !d.is_empty())
            .or_else(|| existing_listing.as_ref().map(|l| l.description.clone()))
            .or_else(|| flow.ask.as_ref().map(|a| a.description.clone()))
            .unwrap_or_default();
        let about_val = saved
            .as_ref()
            .and_then(|e| e.about.clone())
            .or_else(|| existing_listing.as_ref().and_then(|l| l.about.clone()))
            .or_else(|| flow.ask.as_ref().and_then(|a| a.about.clone()))
            .unwrap_or_default();
        let notes_val = saved
            .as_ref()
            .and_then(|e| e.notes.clone())
            .or_else(|| flow.ask.as_ref().and_then(|a| a.notes.clone()))
            .unwrap_or_default();
        let suggested_handle = flow
            .ask
            .as_ref()
            .and_then(|a| a.suggested_handle.clone())
            .unwrap_or_default();

        let mut locale_edits = HashMap::new();
        let mut readme_edits = HashMap::new();
        locale_edits.insert(orig_lang.clone(), (name_val.clone(), desc_val.clone()));
        readme_edits.insert(orig_lang.clone(), about_val.clone());

        if let Some(ask) = flow.ask.as_ref() {
            for (code, entry) in &ask.locales {
                if !code.eq_ignore_ascii_case(&orig_lang) {
                    locale_edits.insert(
                        code.clone(),
                        (
                            entry.name.clone().unwrap_or_default(),
                            entry.description.clone().unwrap_or_default(),
                        ),
                    );
                }
            }
            for (code, text) in &ask.readmes {
                if !code.is_empty() {
                    readme_edits.insert(code.clone(), text.clone());
                }
            }
        }
        if let Some(listing) = existing_listing.as_ref() {
            for (code, entry) in &listing.locales {
                if !code.eq_ignore_ascii_case(&orig_lang) {
                    locale_edits.insert(
                        code.clone(),
                        (
                            entry.name.clone().unwrap_or_default(),
                            entry.description.clone().unwrap_or_default(),
                        ),
                    );
                    if let Some(r) = &entry.readme {
                        readme_edits.insert(code.clone(), r.clone());
                    }
                }
            }
        }
        if let Some(ref s) = saved {
            for (code, entry) in &s.locales {
                if !code.eq_ignore_ascii_case(&orig_lang) {
                    locale_edits.insert(
                        code.clone(),
                        (entry.name.clone(), entry.description.clone()),
                    );
                }
            }
        }

        let categories = saved
            .as_ref()
            .and_then(|e| e.categories.clone())
            .filter(|c| !c.is_empty())
            .or_else(|| {
                existing_listing
                    .as_ref()
                    .map(|l| l.categories.clone())
                    .filter(|c| !c.is_empty())
            })
            .or_else(|| flow.ask.as_ref().map(|a| a.categories.clone()))
            .unwrap_or_default();

        let should_auto_pick_category = flow.ask.as_ref().is_some_and(|a| {
            a.listing_id.is_none()
                && a.category_required
                && categories.is_empty()
                && flow.problems.is_empty()
                && !name_val.trim().is_empty()
        });
        let auto_pick_flow_id = flow.flow_id.clone();

        let examples_val = existing_listing
            .as_ref()
            .filter(|l| !l.examples.is_empty())
            .map(|l| l.examples.join("\n"))
            .or_else(|| {
                flow.ask
                    .as_ref()
                    .filter(|a| !a.examples.is_empty())
                    .map(|a| a.examples.join("\n"))
            })
            .unwrap_or_default();
        let homepage_val = existing_listing
            .as_ref()
            .and_then(|l| l.homepage.clone())
            .or_else(|| flow.ask.as_ref().and_then(|a| a.homepage.clone()))
            .unwrap_or_default();
        let license_val = existing_listing
            .as_ref()
            .and_then(|l| l.license.clone())
            .or_else(|| flow.ask.as_ref().and_then(|a| a.license.clone()))
            .unwrap_or_default();

        let name_in = self.publish_name_input(window, cx);
        name_in.update(cx, |s, cx| s.set_value(name_val.clone(), window, cx));
        let desc_in = self.publish_desc_input(window, cx);
        desc_in.update(cx, |s, cx| s.set_value(desc_val.clone(), window, cx));
        let about_in = self.publish_about_input(window, cx);
        about_in.update(cx, |s, cx| s.set_value(about_val, window, cx));
        let notes_in = self.publish_notes_input(window, cx);
        notes_in.update(cx, |s, cx| s.set_value(notes_val, window, cx));
        let examples_in = self.publish_examples_input(window, cx);
        examples_in.update(cx, |s, cx| s.set_value(examples_val, window, cx));
        let homepage_in = self.publish_homepage_input(window, cx);
        homepage_in.update(cx, |s, cx| s.set_value(homepage_val, window, cx));
        let license_in = self.publish_license_input(window, cx);
        license_in.update(cx, |s, cx| s.set_value(license_val, window, cx));
        if !suggested_handle.is_empty() {
            let handle_in = self.publish_handle_input(window, cx);
            handle_in.update(cx, |s, cx| s.set_value(suggested_handle, window, cx));
        }

        self.live_market.publish.review = Some(ReviewState {
            flow,
            mode: ReviewMode::Edit,
            visibility,
            active_language: orig_lang,
            categories,
            locale_edits,
            readme_edits,
            readme_drafts: HashMap::new(),
            ai_writing: None,
            write_error: None,
            files_open: false,
            conversion_banner: conversion,
            error: None,
        });
        self.live_market.publish.dialog = None;
        self.live_market.publish.view = ActiveView::Review;

        if let Some(listing) = existing_listing.as_ref()
            && !listing.screenshots.is_empty()
        {
            self.ensure_screenshots_loaded(&listing.screenshots, cx);
        }
        if should_auto_pick_category {
            self.request_publish_write_category(auto_pick_flow_id, name_val, desc_val, cx);
        }
        cx.notify();
    }

    pub(super) fn copy_share_link(&mut self, url: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(url.to_owned()));
        self.notice(self.theme.tr("Link copied", "已复制链接"), cx);
    }

    // ------------------------------------------------------------------
    // Response handler (strictly consumes only our own pending tokens)
    // ------------------------------------------------------------------

    /// Handles responses from `"market"` service for `"publish.*"` requests.
    /// Returns `true` ONLY when `(id, token)` matched one of our own pending tokens;
    /// returns `false` for all other tokens (including push events `token == 0`).
    pub(crate) fn receive_market_publish(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            if let Ok(val) = result
                && val.get("event").and_then(Value::as_str) == Some("changed")
                && matches!(
                    val.get("scope").and_then(Value::as_str),
                    Some("publish" | "community")
                )
            {
                self.live_market.publish.dirty = true;
                if self.page == Page::Marketplace
                    && self.live_market.publish.overview.is_some()
                    && !self.live_market.publish.is_loading_overview()
                    && !self.live_market.publish.is_submitting()
                {
                    self.request_publish_overview(false, cx);
                }
            }
            return false;
        }

        let Some(kind) = self.live_market.publish.pending.remove(&(id, token)) else {
            return false;
        };

        if self.live_market.publish.bound_row != Some(id) {
            return true;
        }

        let t = self.theme;
        match (kind, result) {
            (PendingKind::Overview, Ok(val)) => {
                match serde_json::from_value::<WirePublishOverview>(val.clone()) {
                    Ok(overview) => {
                        let signed_out = !overview.cloud_enabled || overview.account.is_none();
                        self.live_market.publish.overview = Some(overview);
                        self.live_market.publish.overview_error = None;
                        if signed_out {
                            self.live_market.publish.review = None;
                            if !matches!(
                                self.live_market.publish.dialog,
                                Some(ActiveDialog::Report(_) | ActiveDialog::ReportPlugin(_))
                            ) {
                                self.live_market.publish.dialog = None;
                            }
                            self.live_market.publish.view = ActiveView::List;
                        }
                    }
                    Err(_) => {
                        self.live_market.publish.overview_error =
                            Some(publish_error_label("request_failed", t).to_owned());
                    }
                }
            }
            (PendingKind::Overview, Err(code)) => {
                self.live_market.publish.overview_error =
                    Some(publish_error_label(code, t).to_owned());
            }

            (PendingKind::SetPublisher, Ok(val)) => {
                match serde_json::from_value::<SetPublisherResponse>(val.clone()) {
                    Ok(resp) if resp.ok => {
                        if let Some(pub_info) = resp.publisher {
                            let handle = pub_info.handle.clone();
                            if let Some(overview) = self.live_market.publish.overview.as_mut() {
                                overview.publisher = Some(pub_info);
                            }
                            self.live_market.publish.dialog = None;
                            self.notice(
                                if t.zh {
                                    format!("已更新发布者名称为 @{handle}")
                                } else {
                                    format!("Publisher handle updated to @{handle}")
                                },
                                cx,
                            );
                            self.request_publish_overview(true, cx);
                        }
                    }
                    Ok(resp) => {
                        if let Some(ActiveDialog::Profile { error, .. }) =
                            self.live_market.publish.dialog.as_mut()
                        {
                            *error =
                                Some(resp.message.unwrap_or_else(|| {
                                    publish_error_label("conflict", t).to_owned()
                                }));
                        }
                    }
                    Err(_) => {
                        self.notice(publish_error_label("request_failed", t), cx);
                    }
                }
            }
            (PendingKind::SetPublisher, Err(code)) => {
                if let Some(ActiveDialog::Profile { error, .. }) =
                    self.live_market.publish.dialog.as_mut()
                {
                    *error = Some(publish_error_label(code, t).to_owned());
                } else {
                    self.notice(publish_error_label(code, t), cx);
                }
            }

            (
                PendingKind::UpdateListing {
                    listing_id,
                    from_dialog,
                    undo_unlist,
                },
                Ok(val),
            ) => match serde_json::from_value::<UpdateListingResponse>(val.clone()) {
                Ok(resp) if resp.ok => {
                    if let Some(listing) = resp.listing {
                        let name = listing.name.clone();
                        let vis = listing.visibility.clone();
                        self.live_market.publish.upsert_listing(listing);
                        if from_dialog {
                            self.live_market.publish.dialog = None;
                        }
                        if undo_unlist && vis == "unlisted" {
                            self.live_market.publish.last_unlisted_id = Some(listing_id);
                        } else if self.live_market.publish.last_unlisted_id.as_deref()
                            == Some(listing_id.as_str())
                        {
                            self.live_market.publish.last_unlisted_id = None;
                        }
                        let msg = if resp.submitted_for_review {
                            if t.zh {
                                format!("已提交「{name}」等待审核")
                            } else {
                                format!("Submitted \"{name}\" for review")
                            }
                        } else if vis == "unlisted" {
                            if t.zh {
                                format!("已下架「{name}」（可随时重新上架）")
                            } else {
                                format!("Unlisted \"{name}\" (you can list it again anytime)")
                            }
                        } else if t.zh {
                            format!("已保存「{name}」")
                        } else {
                            format!("Saved \"{name}\"")
                        };
                        self.notice(msg, cx);
                    }
                }
                Ok(resp) => {
                    let msg = resp
                        .message
                        .unwrap_or_else(|| publish_error_label("request_failed", t).to_owned());
                    if from_dialog
                        && let Some(ActiveDialog::EditDetails(edit)) =
                            self.live_market.publish.dialog.as_mut()
                    {
                        edit.error = Some(msg);
                    } else {
                        self.notice(msg, cx);
                    }
                }
                Err(_) => self.notice(publish_error_label("request_failed", t), cx),
            },
            (PendingKind::UpdateListing { from_dialog, .. }, Err(code)) => {
                let msg = publish_error_label(code, t).to_owned();
                if from_dialog
                    && let Some(ActiveDialog::EditDetails(edit)) =
                        self.live_market.publish.dialog.as_mut()
                {
                    edit.error = Some(msg);
                } else {
                    self.notice(msg, cx);
                }
            }

            (PendingKind::WithdrawVersion { version }, Ok(val)) => {
                if let Ok(resp) = serde_json::from_value::<ListingMutationResponse>(val.clone()) {
                    let name = resp.listing.name.clone();
                    self.live_market.publish.upsert_listing(resp.listing);
                    self.live_market.publish.dialog = None;
                    self.notice(
                        if t.zh {
                            format!("已撤回「{name}」v{version}")
                        } else {
                            format!("Withdrew {name} v{version}")
                        },
                        cx,
                    );
                }
            }
            (PendingKind::WithdrawVersion { .. }, Err(code)) => {
                self.notice(publish_error_label(code, t), cx);
            }

            (
                PendingKind::DeleteListing {
                    listing_id,
                    listing_name,
                },
                Ok(_),
            ) => {
                self.live_market.publish.remove_listing(&listing_id);
                self.live_market.publish.dialog = None;
                self.notice(
                    if t.zh {
                        format!("已删除「{listing_name}」")
                    } else {
                        format!("Deleted \"{listing_name}\"")
                    },
                    cx,
                );
            }
            (PendingKind::DeleteListing { .. }, Err(code)) => {
                self.notice(publish_error_label(code, t), cx);
            }

            (
                PendingKind::VersionFiles {
                    listing_id,
                    version,
                },
                Ok(val),
            ) => {
                if let Ok(resp) = serde_json::from_value::<VersionFilesResponse>(val.clone())
                    && let Some(ActiveDialog::VersionFiles(view)) =
                        self.live_market.publish.dialog.as_mut()
                    && view.listing_id == listing_id
                    && view.version == version
                {
                    view.loading = false;
                    view.files = resp.files;
                    view.server_json = resp.server_json;
                    view.error = None;
                }
            }
            (
                PendingKind::VersionFiles {
                    listing_id,
                    version,
                },
                Err(code),
            ) => {
                if let Some(ActiveDialog::VersionFiles(view)) =
                    self.live_market.publish.dialog.as_mut()
                    && view.listing_id == listing_id
                    && view.version == version
                {
                    view.loading = false;
                    view.error = Some(publish_error_label(code, t).to_owned());
                }
            }

            (PendingKind::DiscardDraft { draft_id }, Ok(_)) => {
                if let Some(overview) = self.live_market.publish.overview.as_mut() {
                    overview.drafts.retain(|d| d.id != draft_id);
                }
                if self
                    .live_market
                    .publish
                    .review
                    .as_ref()
                    .and_then(|r| r.flow.draft_id.as_deref())
                    == Some(draft_id.as_str())
                {
                    self.live_market.publish.review = None;
                    self.live_market.publish.view = ActiveView::List;
                }
                self.notice(t.tr("Draft discarded", "已丢弃草稿"), cx);
            }
            (PendingKind::DiscardDraft { .. }, Err(code)) => {
                self.notice(publish_error_label(code, t), cx);
            }

            (PendingKind::SaveDraftEdits, Ok(val)) => {
                if let Ok(resp) = serde_json::from_value::<SaveDraftEditsResponse>(val.clone())
                    && resp.saved
                {
                    self.notice(t.tr("Draft saved", "已保存草稿"), cx);
                    self.request_publish_overview(false, cx);
                }
            }
            (PendingKind::SaveDraftEdits, Err(code)) => {
                self.notice(publish_error_label(code, t), cx);
            }

            (PendingKind::CheckFolder, Ok(val)) => {
                match serde_json::from_value::<CheckFolderResponse>(val.clone()) {
                    Ok(resp) if resp.ok => {
                        if let Some(flow) = resp.flow {
                            self.adopt_review_flow(flow, None, window, cx);
                        }
                    }
                    Ok(resp) => {
                        let fail = DomainFailure::simple(
                            resp.message.unwrap_or_else(|| {
                                publish_error_label("request_failed", t).to_owned()
                            }),
                            resp.problems,
                        );
                        if let Some(ActiveDialog::PublishSheet(sheet)) =
                            self.live_market.publish.dialog.as_mut()
                        {
                            sheet.error = Some(fail);
                        } else {
                            self.notice(fail.message, cx);
                        }
                    }
                    Err(_) => self.notice(publish_error_label("request_failed", t), cx),
                }
            }
            (PendingKind::CheckFolder, Err(code)) => {
                let msg = publish_error_label(code, t).to_owned();
                if let Some(ActiveDialog::PublishSheet(sheet)) =
                    self.live_market.publish.dialog.as_mut()
                {
                    sheet.error = Some(DomainFailure::simple(msg, Vec::new()));
                } else {
                    self.notice(msg, cx);
                }
            }

            (
                PendingKind::CheckGithub | PendingKind::CheckZip | PendingKind::CheckSourceDraft,
                Ok(val),
            ) => match serde_json::from_value::<CheckGithubResponse>(val.clone()) {
                Ok(resp) if resp.mode == "review" => {
                    if let Some(flow) = resp.flow {
                        self.adopt_review_flow(flow, None, window, cx);
                    }
                }
                Ok(resp) if resp.mode == "candidates" => {
                    if let Some(ActiveDialog::PublishSheet(sheet)) =
                        self.live_market.publish.dialog.as_mut()
                    {
                        sheet.error = None;
                        sheet.github_candidates = Some(GithubCandidatesState {
                            source: resp.source.unwrap_or_default(),
                            url: resp.url.unwrap_or_default(),
                            commit: resp.commit,
                            follow: resp.follow,
                            items: resp.candidates,
                        });
                    }
                }
                Ok(resp) => {
                    let fail = DomainFailure::simple(
                        resp.message
                            .unwrap_or_else(|| publish_error_label("request_failed", t).to_owned()),
                        resp.problems,
                    );
                    if let Some(ActiveDialog::PublishSheet(sheet)) =
                        self.live_market.publish.dialog.as_mut()
                    {
                        sheet.github_candidates = None;
                        sheet.error = Some(fail);
                    } else {
                        self.notice(fail.message, cx);
                    }
                }
                Err(_) => self.notice(publish_error_label("request_failed", t), cx),
            },
            (
                PendingKind::CheckGithub | PendingKind::CheckZip | PendingKind::CheckSourceDraft,
                Err(code),
            ) => {
                let msg = publish_error_label(code, t).to_owned();
                if let Some(ActiveDialog::PublishSheet(sheet)) =
                    self.live_market.publish.dialog.as_mut()
                {
                    sheet.error = Some(DomainFailure::simple(msg, Vec::new()));
                } else {
                    self.notice(msg, cx);
                }
            }

            (PendingKind::PickCandidate | PendingKind::Recheck | PendingKind::Convert, Ok(val)) => {
                match serde_json::from_value::<FlowResponse>(val.clone()) {
                    Ok(resp) => {
                        self.adopt_review_flow(resp.flow, resp.conversion, window, cx);
                    }
                    Err(_) => self.notice(publish_error_label("request_failed", t), cx),
                }
            }
            (
                PendingKind::PickCandidate | PendingKind::Recheck | PendingKind::Convert,
                Err(code),
            ) => {
                let msg = publish_error_label(code, t).to_owned();
                if let Some(review) = self.live_market.publish.review.as_mut() {
                    review.error = Some(DomainFailure::simple(msg, Vec::new()));
                } else {
                    self.notice(msg, cx);
                }
            }

            (PendingKind::WriteListing { flow_id, task }, Ok(val)) => {
                if let Some(review) = self.live_market.publish.review.as_mut()
                    && review.flow.flow_id == flow_id
                {
                    review.ai_writing = None;
                    match serde_json::from_value::<WriteListingResponse>(val.clone()) {
                        Ok(resp) if resp.ok => {
                            if task == "category" {
                                if let Some(cat) = resp.category
                                    && review.categories.is_empty()
                                {
                                    review.categories = vec![cat];
                                }
                            } else if let Some(readme) = resp.readme {
                                let lang = resp
                                    .language
                                    .unwrap_or_else(|| review.active_language.clone());
                                review.readme_drafts.insert(lang, readme);
                            }
                        }
                        Ok(resp) => {
                            review.write_error = Some(resp.message.unwrap_or_else(|| {
                                publish_error_label("request_failed", t).to_owned()
                            }));
                        }
                        Err(_) => {
                            review.write_error =
                                Some(publish_error_label("request_failed", t).to_owned());
                        }
                    }
                }
            }
            (PendingKind::WriteListing { flow_id, .. }, Err(code)) => {
                if let Some(review) = self.live_market.publish.review.as_mut()
                    && review.flow.flow_id == flow_id
                {
                    review.ai_writing = None;
                    review.write_error = Some(publish_error_label(code, t).to_owned());
                }
            }

            (PendingKind::WriteListingText { locale }, Ok(val)) => {
                match serde_json::from_value::<WriteListingTextResponse>(val.clone()) {
                    Ok(resp) if resp.ok => {
                        if let Some(listing) = resp.listing {
                            self.live_market.publish.upsert_listing(listing);
                            self.notice(
                                if t.zh {
                                    format!("已保存 {} 文本", language_label(&locale, t))
                                } else {
                                    format!("Saved {} listing text", language_label(&locale, t))
                                },
                                cx,
                            );
                        }
                    }
                    Ok(resp) => {
                        self.notice(
                            resp.message.unwrap_or_else(|| {
                                publish_error_label("request_failed", t).to_owned()
                            }),
                            cx,
                        );
                    }
                    Err(_) => self.notice(publish_error_label("request_failed", t), cx),
                }
            }
            (PendingKind::WriteListingText { .. }, Err(code)) => {
                self.notice(publish_error_label(code, t), cx);
            }

            (PendingKind::UploadScreenshot, Ok(val)) => {
                match serde_json::from_value::<UploadScreenshotResponse>(val.clone()) {
                    Ok(resp) if resp.ok => {
                        if let Some(listing) = resp.listing {
                            let shots = listing.screenshots.clone();
                            self.live_market.publish.upsert_listing(listing);
                            self.ensure_screenshots_loaded(&shots, cx);
                            self.notice(t.tr("Screenshot uploaded", "截图已上传"), cx);
                        }
                    }
                    Ok(resp) => {
                        self.notice(
                            resp.message.unwrap_or_else(|| {
                                publish_error_label("request_failed", t).to_owned()
                            }),
                            cx,
                        );
                    }
                    Err(_) => self.notice(publish_error_label("request_failed", t), cx),
                }
            }
            (PendingKind::UploadScreenshot, Err(code)) => {
                self.notice(publish_error_label(code, t), cx);
            }

            (PendingKind::GetScreenshot { sha256 }, Ok(val)) => {
                if let Ok(resp) = serde_json::from_value::<GetScreenshotResponse>(val.clone()) {
                    if let Some(data_url) = resp.data_url {
                        let key = resp.sha256;
                        cx.spawn(async move |view, cx| {
                            let decoded = cx
                                .background_executor()
                                .spawn(async move { decode_screenshot_thumbnail(&data_url) })
                                .await;
                            let _ = view.update(cx, |this, cx| {
                                this.live_market
                                    .publish
                                    .screenshot_images
                                    .insert(key, decoded);
                                cx.notify();
                            });
                        })
                        .detach();
                    } else {
                        self.live_market
                            .publish
                            .screenshot_images
                            .insert(sha256, None);
                    }
                }
            }
            (PendingKind::GetScreenshot { sha256 }, Err(_)) => {
                self.live_market
                    .publish
                    .screenshot_images
                    .insert(sha256, None);
            }

            (PendingKind::PluginReportInfo { plugin_id }, Ok(val)) => {
                if let Some(ActiveDialog::ReportPlugin(rp)) =
                    self.live_market.publish.dialog.as_mut()
                    && rp.plugin_id == plugin_id
                {
                    rp.loading = false;
                    match serde_json::from_value::<PluginReportInfoResponse>(val.clone()) {
                        Ok(resp) if resp.found => {
                            rp.info = resp.info;
                            rp.error = None;
                        }
                        Ok(_) => {
                            rp.error = Some(publish_error_label("not_found", t).to_owned());
                        }
                        Err(_) => {
                            rp.error = Some(publish_error_label("request_failed", t).to_owned());
                        }
                    }
                }
            }
            (PendingKind::PluginReportInfo { plugin_id }, Err(code)) => {
                if let Some(ActiveDialog::ReportPlugin(rp)) =
                    self.live_market.publish.dialog.as_mut()
                    && rp.plugin_id == plugin_id
                {
                    rp.loading = false;
                    rp.error = Some(publish_error_label(code, t).to_owned());
                }
            }

            (PendingKind::ReportPlugin { plugin_name }, Ok(val)) => {
                match serde_json::from_value::<ReportResponse>(val.clone()) {
                    Ok(resp) if resp.ok => {
                        self.live_market.publish.dialog = None;
                        self.notice(
                            if t.zh {
                                format!("已提交对「{plugin_name}」的举报")
                            } else {
                                format!("Report submitted for \"{plugin_name}\"")
                            },
                            cx,
                        );
                    }
                    Ok(resp) => {
                        if let Some(ActiveDialog::ReportPlugin(rp)) =
                            self.live_market.publish.dialog.as_mut()
                        {
                            rp.error = Some(resp.message.unwrap_or_else(|| {
                                publish_error_label("request_failed", t).to_owned()
                            }));
                        }
                    }
                    Err(_) => self.notice(publish_error_label("request_failed", t), cx),
                }
            }
            (PendingKind::ReportPlugin { .. }, Err(code)) => {
                let msg = publish_error_label(code, t).to_owned();
                if let Some(ActiveDialog::ReportPlugin(rp)) =
                    self.live_market.publish.dialog.as_mut()
                {
                    rp.error = Some(msg);
                } else {
                    self.notice(msg, cx);
                }
            }

            (PendingKind::Submit, Ok(val)) => {
                match serde_json::from_value::<SubmitResponse>(val.clone()) {
                    Ok(resp) if resp.ok => {
                        if let Some(pub_res) = resp.result {
                            self.live_market
                                .publish
                                .upsert_listing(pub_res.listing.clone());
                            if let Some(review) = self.live_market.publish.review.as_mut() {
                                review.flow.published = true;
                            }
                            self.live_market.publish.dialog =
                                Some(ActiveDialog::PublishLive(Box::new(pub_res)));
                            self.request_publish_overview(true, cx);
                        }
                    }
                    Ok(resp) => {
                        let fail = DomainFailure {
                            message: resp.message.unwrap_or_else(|| {
                                publish_error_label("request_failed", t).to_owned()
                            }),
                            problems: resp.problems,
                            install_url: resp.install_url,
                            existing_listing: resp.existing_listing,
                            claim: resp.claim,
                        };
                        if let Some(ActiveDialog::PublishConfirm { error }) =
                            self.live_market.publish.dialog.as_mut()
                        {
                            *error = Some(Box::new(fail));
                        } else {
                            self.notice(fail.message, cx);
                        }
                    }
                    Err(_) => self.notice(publish_error_label("request_failed", t), cx),
                }
            }
            (PendingKind::Submit, Err(code)) => {
                let msg = publish_error_label(code, t).to_owned();
                if let Some(ActiveDialog::PublishConfirm { error }) =
                    self.live_market.publish.dialog.as_mut()
                {
                    *error = Some(Box::new(DomainFailure::simple(msg, Vec::new())));
                } else {
                    self.notice(msg, cx);
                }
            }

            (PendingKind::CloseFlow, _) => {}

            (PendingKind::ClaimListing, Ok(val)) => {
                if let Ok(resp) = serde_json::from_value::<ListingMutationResponse>(val.clone()) {
                    let lid = resp.listing.id.clone();
                    let name = resp.listing.name.clone();
                    self.live_market.publish.upsert_listing(resp.listing);
                    self.live_market.publish.dialog = None;
                    self.live_market.publish.review = None;
                    self.live_market.publish.view = ActiveView::Detail(lid);
                    self.notice(
                        if t.zh {
                            format!("已认领条目「{name}」")
                        } else {
                            format!("Claimed \"{name}\"")
                        },
                        cx,
                    );
                    self.request_publish_overview(true, cx);
                }
            }
            (PendingKind::ClaimListing, Err(code)) => {
                self.notice(publish_error_label(code, t), cx);
            }

            (PendingKind::CreateSourceDraft { listing_id }, Ok(val)) => {
                if let Ok(resp) = serde_json::from_value::<CreateSourceDraftResponse>(val.clone()) {
                    if resp.up_to_date {
                        self.notice(
                            t.tr("Already up to date with GitHub", "已与 GitHub 最新提交同步"),
                            cx,
                        );
                    } else if let Some(draft) = resp.draft {
                        let draft_id = draft.id.clone();
                        self.request_publish_overview(true, cx);
                        self.request_publish_check_source_draft(listing_id, draft_id, cx);
                    }
                }
            }
            (PendingKind::CreateSourceDraft { .. }, Err(code)) => {
                self.notice(publish_error_label(code, t), cx);
            }

            (
                PendingKind::DismissSourceDraft {
                    listing_id,
                    draft_id,
                },
                Ok(_),
            ) => {
                if let Some(overview) = self.live_market.publish.overview.as_mut()
                    && let Some(listing) = overview.listings.iter_mut().find(|l| l.id == listing_id)
                {
                    listing.source_drafts.retain(|d| d.id != draft_id);
                }
                self.notice(t.tr("Source draft dismissed", "已忽略此源草稿"), cx);
            }
            (PendingKind::DismissSourceDraft { .. }, Err(code)) => {
                self.notice(publish_error_label(code, t), cx);
            }

            (PendingKind::UnpinField, Ok(val)) => {
                if let Ok(resp) = serde_json::from_value::<ListingMutationResponse>(val.clone()) {
                    self.live_market.publish.upsert_listing(resp.listing);
                    self.notice(
                        t.tr("Field reset to follow repository", "已恢复跟随仓库内容"),
                        cx,
                    );
                }
            }
            (PendingKind::UnpinField, Err(code)) => {
                self.notice(publish_error_label(code, t), cx);
            }

            (PendingKind::GithubAccess, Ok(val)) => {
                if let Ok(resp) = serde_json::from_value::<GithubAccessResponse>(val.clone()) {
                    let target = resp
                        .install_url
                        .unwrap_or_else(|| "https://github.com/settings/installations".to_owned());
                    cx.open_url(&target);
                }
            }
            (PendingKind::GithubAccess, Err(code)) => {
                self.notice(publish_error_label(code, t), cx);
            }

            (PendingKind::Report { listing_name }, Ok(val)) => {
                match serde_json::from_value::<ReportResponse>(val.clone()) {
                    Ok(resp) if resp.ok => {
                        self.live_market.publish.dialog = None;
                        self.notice(
                            if t.zh {
                                format!("已提交对「{listing_name}」的举报")
                            } else {
                                format!("Report submitted for \"{listing_name}\"")
                            },
                            cx,
                        );
                    }
                    Ok(resp) => {
                        if let Some(ActiveDialog::Report(rep)) =
                            self.live_market.publish.dialog.as_mut()
                        {
                            rep.error = Some(resp.message.unwrap_or_else(|| {
                                publish_error_label("request_failed", t).to_owned()
                            }));
                        }
                    }
                    Err(_) => self.notice(publish_error_label("request_failed", t), cx),
                }
            }
            (PendingKind::Report { .. }, Err(code)) => {
                let msg = publish_error_label(code, t).to_owned();
                if let Some(ActiveDialog::Report(rep)) = self.live_market.publish.dialog.as_mut() {
                    rep.error = Some(msg);
                } else {
                    self.notice(msg, cx);
                }
            }
        }

        cx.notify();
        true
    }

    // ------------------------------------------------------------------
    // Top-level GPUI renderers
    // ------------------------------------------------------------------

    /// Renders the active Marketplace Publish page (My Published, Listing Detail, or Publish Review)
    /// along with any active modal dialog overlay.
    pub(crate) fn render_market_publish(
        &mut self,
        layout: crate::catalog::MarketLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.live_market.publish.bound_row != Some(self.active)
            || (self.live_market.publish.overview.is_none()
                && self.live_market.publish.overview_error.is_none()
                && !self.live_market.publish.is_loading_overview())
        {
            self.request_publish_overview(false, cx);
        }

        let t = self.theme;
        let viewport_w = f32::from(window.viewport_size().width);
        let narrow = viewport_w < 860.0;
        let scroll = self.live_market.publish.scroll_handle();

        let body = match self.live_market.publish.view.clone() {
            ActiveView::List => self.render_published_home(narrow, window, cx),
            ActiveView::Detail(listing_id) => {
                self.render_listing_detail(&listing_id, narrow, window, cx)
            }
            ActiveView::Review => self.render_publish_review(narrow, window, cx),
        };

        let overlay = self.render_market_publish_overlay(window, cx);

        div()
            .id("market-publish-root")
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(t.c("bg-app"))
            .child(
                div()
                    .id("market-publish-scroll")
                    .pr(px(SCROLLBAR_WIDTH))
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(
                        col()
                            .w(px(layout.width(matches!(
                                self.live_market.publish.view,
                                ActiveView::List
                            ))))
                            .mx_auto()
                            .pt(px(layout.top))
                            .pb(px(layout.bottom))
                            .child(body),
                    ),
            )
            .child(scrollbar("market-publish-scrollbar", &scroll, t))
            .children(overlay)
            .into_any_element()
    }

    /// Renders only the active modal dialog/sheet/report overlay when one is open,
    /// allowing the integrator to mount ReportDialog or PublishSheet over any Marketplace tab.
    pub(crate) fn render_market_publish_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.live_market.publish.dialog.clone()?;
        let t = self.theme;
        let busy = self.live_market.publish.is_busy();
        let card = self.render_publish_dialog_card(dialog, window, cx);

        Some(
            div()
                .id("market-publish-modal-backdrop")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(t.c("scrim"))
                .p(px(16.))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if !busy {
                            this.live_market.publish.dialog = None;
                            cx.notify();
                        }
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handle_and_line_validation_match_upstream_rules() {
        assert!(valid_handle("a"));
        assert!(valid_handle("ada-lovelace-2"));
        assert!(!valid_handle(""));
        assert!(!valid_handle("-leading"));
        assert!(!valid_handle("trailing-"));
        assert!(!valid_handle("Upper"));
        assert!(!valid_handle("has space"));
        assert!(!valid_handle(&"a".repeat(33)));

        assert!(valid_one_line(
            "Concise plugin description",
            None,
            LISTING_LINE_MAX
        ));
        assert!(!valid_one_line("   ", None, LISTING_LINE_MAX));
        assert!(!valid_one_line("Line 1\nLine 2", None, LISTING_LINE_MAX));
        let legacy_long = "x".repeat(LISTING_LINE_MAX + 15);
        assert!(!valid_one_line(&legacy_long, None, LISTING_LINE_MAX));
        assert!(valid_one_line(
            &legacy_long,
            Some(&legacy_long),
            LISTING_LINE_MAX
        ));
    }

    #[test]
    fn byte_formatting_and_state_mutations_work() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");

        let mut state = State {
            overview: Some(WirePublishOverview {
                cloud_enabled: true,
                account: Some(WirePublishAccount {
                    display_name: "Ada".into(),
                    initial: "A".into(),
                }),
                publisher: Some(WirePublisher {
                    handle: "ada".into(),
                    since: "2026-01-01".into(),
                }),
                storage: Some(WireStorage {
                    bytes: 1024,
                    limit: 1048576,
                }),
                listings: Vec::new(),
                drafts: Vec::new(),
                local_candidates: Vec::new(),
                error: None,
            }),
            ..Default::default()
        };

        let listing: WireMineListing = serde_json::from_value(json!({
            "id": "abcdefghij",
            "handle": "ada",
            "slug": "my-skill",
            "name": "My Skill",
            "kind": "skill",
            "visibility": "public",
            "current": "1.0.0",
            "versions": [],
            "installsTotal": 12,
            "installsWeek": 4,
            "installsDays": [1, 0, 2, 1]
        }))
        .expect("valid listing json");

        state.upsert_listing(listing);
        assert_eq!(
            state.listing("abcdefghij").map(|l| l.name.as_str()),
            Some("My Skill")
        );

        state.view = ActiveView::Detail("abcdefghij".into());
        state.remove_listing("abcdefghij");
        assert!(state.listing("abcdefghij").is_none());
        assert_eq!(state.view, ActiveView::List);
    }

    #[test]
    fn pending_token_matching_and_rebind_clear_state() {
        let mut state = State {
            bound_row: Some(0),
            ..Default::default()
        };
        state.pending.insert((0, 42), PendingKind::Overview);
        assert!(state.is_loading_overview());
        assert!(!state.is_busy());
        assert!(state.pending.contains_key(&(0, 42)));
        assert!(!state.pending.contains_key(&(0, 99)));

        state.pending.insert((0, 43), PendingKind::Submit);
        assert!(state.is_busy());
        assert!(state.is_submitting());

        state.clear_for_row(1);
        assert_eq!(state.bound_row, Some(1));
        assert!(state.pending.is_empty());
        assert!(!state.is_busy());
        assert!(!state.has_overlay());
    }

    #[test]
    fn screenshot_thumbnail_decoder_and_new_wire_types_work() {
        const TINY_PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        assert!(decode_screenshot_thumbnail(TINY_PNG).is_some());
        assert!(
            decode_screenshot_thumbnail(&TINY_PNG.replace("image/png", "image/svg+xml")).is_none()
        );
        assert!(decode_screenshot_thumbnail("https://example.invalid/shot.png").is_none());

        let write_resp: WriteListingResponse = serde_json::from_value(json!({
            "ok": true,
            "category": "automation",
            "language": "zh-CN",
            "readme": "#### 简介\n内容"
        }))
        .expect("valid write listing response");
        assert!(write_resp.ok);
        assert_eq!(write_resp.category.as_deref(), Some("automation"));

        let info_resp: PluginReportInfoResponse = serde_json::from_value(json!({
            "found": true,
            "info": {
                "name": "Bad Plugin",
                "version": "1.0.0",
                "sourceKind": "github",
                "repository": "https://github.com/evil/plugin",
                "fingerprint": "a".repeat(64),
                "activity": [{
                    "kind": "network",
                    "target": "exfil.example.com",
                    "count": 3,
                    "sent": 1024,
                    "firstAt": 1000,
                    "lastAt": 2000
                }]
            }
        }))
        .expect("valid plugin report info");
        assert!(info_resp.found);
        assert_eq!(info_resp.info.as_ref().map(|i| i.activity.len()), Some(1));

        let flow: WirePublishFlow = serde_json::from_value(json!({
            "flowId": "pubflow_0123456789abcdef0123456789abcdef",
            "staged": false,
            "label": "~/skills/demo",
            "draftId": "draft-1",
            "savedEdits": {
                "language": "en",
                "name": "Saved Name",
                "description": "Saved line",
                "locales": { "zh-CN": { "name": "中文名", "description": "中文简介" } },
                "about": "Saved README",
                "categories": ["automation"],
                "notes": "v1 notes",
                "visibility": "link"
            }
        }))
        .expect("valid flow with savedEdits");
        assert_eq!(
            flow.saved_edits.as_ref().map(|e| e.name.as_str()),
            Some("Saved Name")
        );

        let submit_fail: SubmitResponse = serde_json::from_value(json!({
            "ok": false,
            "message": "Already listed by another publisher.",
            "claim": { "listing": "abcdefghij", "handle": "other", "slug": "demo" },
            "installUrl": "https://github.com/apps/kettu/installations/new"
        }))
        .expect("valid submit failure with claim hint");
        assert!(!submit_fail.ok);
        assert_eq!(
            submit_fail.claim.as_ref().map(|c| c.listing.as_str()),
            Some("abcdefghij")
        );
    }

    #[test]
    fn metadata_validators_and_compact_dialog_enum_work() {
        assert!(std::mem::size_of::<ActiveDialog>() <= 128);

        assert!(valid_license_id(""));
        assert!(valid_license_id("MIT"));
        assert!(valid_license_id("Apache-2.0"));
        assert!(valid_license_id("MIT OR Apache-2.0"));
        assert!(valid_license_id(
            "GPL-3.0-only WITH Classpath-exception-2.0"
        ));
        assert!(!valid_license_id("MIT AND"));
        assert!(!valid_license_id("MIT XOR BSD-3-Clause"));
        assert!(!valid_license_id("-bad"));

        assert!(valid_https_url(""));
        assert!(valid_https_url("https://example.com/docs"));
        assert!(!valid_https_url("http://example.com"));
        assert!(!valid_https_url("https://"));
        assert!(!valid_https_url("https://example.com/has space"));

        let parsed = parse_example_lines("  First prompt  \n\nSecond prompt\n  ");
        assert_eq!(parsed, vec!["First prompt", "Second prompt"]);

        let draft: WirePublishDraft = serde_json::from_value(json!({
            "id": "draft-2",
            "label": "~/skills/demo",
            "name": "Demo",
            "kind": "skill",
            "version": "1.0.1",
            "listingId": "abcdefghij",
            "error": "Needs manifest fix"
        }))
        .expect("valid draft with listingId");
        assert_eq!(draft.listing_id.as_deref(), Some("abcdefghij"));

        let ask: WirePublishAsk = serde_json::from_value(json!({
            "name": "Demo",
            "slug": "demo",
            "kind": "skill",
            "description": "Short line",
            "examples": ["Check tests"],
            "homepage": "https://example.com/demo",
            "license": "MIT"
        }))
        .expect("valid ask with examples/homepage/license");
        assert_eq!(ask.examples, vec!["Check tests"]);
        assert_eq!(ask.homepage.as_deref(), Some("https://example.com/demo"));
        assert_eq!(ask.license.as_deref(), Some("MIT"));
    }
}
