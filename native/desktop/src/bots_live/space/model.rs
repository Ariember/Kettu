//! Pure state, wire models, image decoding, and validation/formatting helpers for Bot Space.

use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::Arc;

use gpui::{Entity, Image, ImageFormat, ScrollHandle, Subscription};
use gpui_component::input::{InputState, TextareaState};
use serde::Deserialize;

use crate::base64::decode_base64;
use crate::bots_live::bots_error_label;
use crate::ui::Theme;

pub(super) const MAX_SPACE_ADD_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_DROPPED_FILES: usize = 8;
pub(super) const MAX_IMPORT_ZIP_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_IMPORT_FILE_BYTES: usize = 2 * 1024 * 1024;
pub(super) const MAX_IMPORT_TOTAL_BYTES: usize = 10 * 1024 * 1024;
pub(super) const MAX_IMPORT_FILES: usize = 160;
const MAX_INLINE_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const INLINE_IMAGE_MAX_EDGE: u32 = 960;

pub(super) const MEMORY_TITLE_CHARS: usize = 80;
pub(super) const MEMORY_DESCRIPTION_CHARS: usize = 200;
pub(super) const MEMORY_BODY_CHARS: usize = 8_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SpaceSection {
    #[default]
    Files,
    Tasks,
    Memory,
    Transfer,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BotSpaceNeedsYouSummary {
    pub(crate) delivery_choices: usize,
    pub(crate) memory_proposals: usize,
    pub(crate) total: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum TaskSubFilter {
    #[default]
    ActiveAndNeeds,
    Completed,
    NotDone,
    Archived,
    Handoffs,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct SpaceEntry {
    pub(super) name: String,
    pub(super) path: String,
    pub(super) kind: String,
    #[serde(default)]
    pub(super) size: u64,
    #[serde(default)]
    pub(super) item_count: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct SpaceBreadcrumb {
    pub(super) segment: String,
    pub(super) path: String,
    #[serde(default)]
    pub(super) part: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SpaceListSnapshot {
    pub(super) bot_id: String,
    #[serde(default)]
    pub(super) total_bytes: u64,
    #[serde(default)]
    pub(super) notes: Vec<SpaceEntry>,
    #[serde(default)]
    pub(super) inbox: Vec<SpaceEntry>,
    #[serde(default)]
    pub(super) temp: Vec<SpaceEntry>,
    #[serde(default)]
    pub(super) can_reveal: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FolderListSnapshot {
    pub(super) bot_id: String,
    pub(super) current_path: String,
    #[serde(default)]
    pub(super) parent_path: Option<String>,
    #[serde(default)]
    pub(super) breadcrumbs: Vec<SpaceBreadcrumb>,
    #[serde(default)]
    pub(super) total_bytes: u64,
    #[serde(default)]
    pub(super) entries: Vec<SpaceEntry>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FilePreviewSnapshot {
    pub(super) bot_id: String,
    pub(super) path: String,
    #[serde(default)]
    pub(super) content: String,
    #[serde(default)]
    pub(super) truncated: bool,
    #[serde(default)]
    pub(super) size: u64,
    #[serde(default)]
    pub(super) binary: bool,
    #[serde(default)]
    pub(super) media_kind: Option<String>,
    #[serde(default)]
    pub(super) media_mime_type: Option<String>,
    #[serde(default)]
    pub(super) image_data_url: Option<String>,
    #[serde(default)]
    pub(super) media_too_large: bool,
}

#[derive(Clone)]
pub(super) struct DecodedSpaceImage {
    pub(super) image: Arc<Image>,
    pub(super) width: u32,
    pub(super) height: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct MemoryProposal {
    pub(super) session_id: String,
    pub(super) entry_id: String,
    pub(super) title: String,
    #[serde(default)]
    pub(super) description: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct BotMemoryCapabilities {
    #[serde(default)]
    pub(super) semantic_search: bool,
    #[serde(default)]
    pub(super) write: bool,
    #[serde(default)]
    pub(super) update: bool,
    #[serde(default)]
    pub(super) delete: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct BotMemoryLayerStatus {
    #[allow(dead_code)]
    pub(super) backend_id: String,
    pub(super) backend_name: String,
    #[serde(default)]
    pub(super) external: bool,
    #[allow(dead_code)]
    #[serde(default)]
    pub(super) overridden: bool,
    pub(super) state: String,
    #[serde(default)]
    pub(super) capabilities: BotMemoryCapabilities,
}

impl Default for BotMemoryLayerStatus {
    fn default() -> Self {
        Self {
            backend_id: "builtin".to_owned(),
            backend_name: "Built-in".to_owned(),
            external: false,
            overridden: false,
            state: "ready".to_owned(),
            capabilities: BotMemoryCapabilities {
                semantic_search: false,
                write: true,
                update: true,
                delete: true,
            },
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct BotMemoryEntry {
    pub(super) id: String,
    pub(super) title: String,
    #[serde(default)]
    pub(super) description: String,
    #[serde(default)]
    pub(super) body: String,
    #[allow(dead_code)]
    #[serde(default)]
    pub(super) created_at: u64,
    #[serde(default)]
    pub(super) updated_at: u64,
    #[serde(default)]
    pub(super) source_agent_id: Option<String>,
    #[serde(default)]
    pub(super) source_kind: String,
    #[serde(default)]
    pub(super) read_only: bool,
    #[allow(dead_code)]
    #[serde(default)]
    pub(super) external_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BotMemoryListSnapshot {
    pub(super) bot_id: String,
    #[serde(default = "default_true")]
    pub(super) enabled: bool,
    #[serde(default)]
    pub(super) layer: BotMemoryLayerStatus,
    #[serde(default)]
    pub(super) items: Vec<BotMemoryEntry>,
    #[allow(dead_code)]
    #[serde(default)]
    pub(super) has_more: bool,
    #[serde(default)]
    pub(super) total: Option<usize>,
    #[allow(dead_code)]
    #[serde(default)]
    pub(super) mode: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MemoryDocMode {
    Read,
    Edit,
    Create,
}

#[derive(Clone, Debug)]
pub(super) struct MemoryDocView {
    pub(super) mode: MemoryDocMode,
    pub(super) entry_id: Option<String>,
    pub(super) entry: Option<BotMemoryEntry>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeliveryCheck {
    pub(super) name: String,
    pub(super) ok: bool,
    #[serde(default)]
    pub(super) count: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeliveryStep {
    pub(super) kind: String,
    pub(super) state: String,
    #[serde(default)]
    pub(super) pr: Option<u64>,
    #[serde(default)]
    pub(super) passed: Option<u64>,
    #[serde(default)]
    pub(super) total: Option<u64>,
    #[serde(default)]
    pub(super) into: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeliveryInfo {
    pub(super) summary: String,
    #[serde(default)]
    pub(super) checks: Vec<DeliveryCheck>,
    #[serde(default)]
    pub(super) rule: Option<String>,
    #[serde(default)]
    pub(super) steps: Vec<DeliveryStep>,
    #[serde(default)]
    pub(super) base: Option<String>,
    #[serde(default)]
    pub(super) added: Option<u64>,
    #[serde(default)]
    pub(super) removed: Option<u64>,
    #[serde(default)]
    pub(super) files: Option<u64>,
    #[serde(default)]
    pub(super) held: bool,
    #[serde(default)]
    pub(super) pr_number: Option<u64>,
    #[serde(default)]
    pub(super) outcome_kind: String,
    #[serde(default)]
    pub(super) needs_choice: bool,
    #[serde(default)]
    pub(super) can_hold: bool,
    #[serde(default)]
    pub(super) can_continue: bool,
    #[serde(default)]
    pub(super) stuck_step: Option<String>,
    #[serde(default)]
    pub(super) stuck_failed: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RichBotRequest {
    pub(super) id: String,
    pub(super) bot_id: String,
    pub(super) title: String,
    pub(super) status: String,
    pub(super) source_kind: String,
    #[serde(default)]
    pub(super) project_name: String,
    #[serde(default)]
    pub(super) branch: Option<String>,
    #[serde(default)]
    pub(super) workspace: bool,
    #[serde(default)]
    pub(super) target_host_id: Option<String>,
    #[serde(default)]
    pub(super) target_host_name: String,
    #[serde(default)]
    pub(super) session_id: Option<String>,
    #[serde(default)]
    pub(super) summary: Option<String>,
    #[serde(default)]
    pub(super) waiting_title: Option<String>,
    #[serde(default)]
    pub(super) error_kind: Option<String>,
    #[serde(default)]
    pub(super) archived: bool,
    #[serde(default)]
    pub(super) can_archive: bool,
    #[serde(default)]
    pub(super) can_delete: bool,
    #[serde(default)]
    pub(super) can_retry: bool,
    #[serde(default)]
    pub(super) can_move_to_front: bool,
    #[serde(default)]
    pub(super) can_move_host: bool,
    #[serde(default)]
    pub(super) needs_cleanup_confirm: bool,
    #[serde(default)]
    pub(super) has_undelivered_worktree: bool,
    #[serde(default)]
    pub(super) delivery: Option<DeliveryInfo>,
}

impl RichBotRequest {
    pub(super) fn is_active(&self) -> bool {
        matches!(
            self.status.as_str(),
            "received" | "queued" | "waiting_host" | "running" | "waiting_user"
        )
    }

    pub(super) fn needs_delivery_choice(&self) -> bool {
        self.status == "delivered" && self.delivery.as_ref().is_some_and(|d| d.needs_choice)
    }

    pub(super) fn is_not_done(&self) -> bool {
        matches!(
            self.status.as_str(),
            "failed" | "cancelled" | "expired" | "approval_timeout"
        )
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BotHandoff {
    #[serde(default)]
    pub(super) from_bot_id: Option<String>,
    #[serde(default)]
    pub(super) from_bot_name: Option<String>,
    pub(super) to_bot_name: String,
    pub(super) title: String,
    pub(super) status: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HostTarget {
    #[serde(default)]
    pub(super) host_id: Option<String>,
    pub(super) name: String,
    #[serde(default)]
    pub(super) online: bool,
    #[serde(default, rename = "self")]
    pub(super) self_host: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct OtherBotOption {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) handle: String,
    #[serde(default)]
    pub(super) paused: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TasksSnapshot {
    pub(super) bot_id: String,
    #[serde(default)]
    pub(super) requests: Vec<RichBotRequest>,
    #[serde(default)]
    pub(super) handoffs: Vec<BotHandoff>,
    #[serde(default)]
    pub(super) targets: Vec<HostTarget>,
    #[serde(default)]
    pub(super) other_bots: Vec<OtherBotOption>,
    #[serde(default)]
    pub(super) busy_work: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ImportPreview {
    pub(super) import_id: String,
    pub(super) kind: String,
    pub(super) source_label: String,
    pub(super) proposed_name: String,
    pub(super) proposed_handle: String,
    #[serde(default)]
    pub(super) description: String,
    #[serde(default)]
    pub(super) agent_id: Option<String>,
    #[serde(default)]
    pub(super) role_source: String,
    #[serde(default)]
    pub(super) role_preview: String,
    #[serde(default)]
    pub(super) role_bytes: u64,
    #[serde(default)]
    pub(super) memory_count: usize,
    #[serde(default)]
    pub(super) memory_titles: Vec<String>,
    #[serde(default)]
    pub(super) space_file_count: usize,
    #[serde(default)]
    pub(super) space_file_names: Vec<String>,
    #[serde(default)]
    pub(super) skipped_secrets: Vec<String>,
    #[serde(default)]
    pub(super) traversal_rejected_count: usize,
    #[serde(default)]
    pub(super) skipped_symlinks: usize,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DetectedMigrationSource {
    pub(super) source: String,
    pub(super) label: String,
    #[serde(default)]
    pub(super) detected: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MigrationBotPreview {
    pub(super) bot_id: String,
    pub(super) proposed_name: String,
    pub(super) proposed_handle: String,
    #[serde(default)]
    pub(super) description: String,
    #[serde(default)]
    pub(super) role_source: String,
    #[serde(default)]
    pub(super) role_bytes: u64,
    #[serde(default)]
    pub(super) memory_count: usize,
    #[serde(default)]
    pub(super) routine_count: usize,
    #[serde(default)]
    pub(super) workspace_file_count: usize,
    #[serde(default)]
    pub(super) skipped_secret_count: usize,
    #[allow(dead_code)]
    #[serde(default)]
    pub(super) traversal_rejected_count: usize,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MigrationScanSnapshot {
    pub(super) plan_id: String,
    pub(super) source_label: String,
    #[serde(default)]
    pub(super) bots: Vec<MigrationBotPreview>,
}

#[derive(Clone, Debug)]
pub(super) enum PendingOp {
    SpaceList {
        bot_id: String,
    },
    FolderList {
        bot_id: String,
        path: String,
    },
    SpaceRead {
        bot_id: String,
        path: String,
    },
    SpaceAdd {
        bot_id: String,
    },
    SpaceClean {
        bot_id: String,
        path: Option<String>,
    },
    SpaceReveal {
        bot_id: String,
    },
    MemoryProposals {
        bot_id: String,
    },
    AnswerProposal {
        bot_id: String,
        entry_id: String,
    },
    MemoryList {
        bot_id: String,
    },
    MemoryGet {
        bot_id: String,
        id: String,
    },
    MemorySave {
        bot_id: String,
        created: bool,
    },
    MemoryRemove {
        bot_id: String,
        id: String,
    },
    ListTasks {
        bot_id: String,
    },
    DeliveryAction {
        bot_id: String,
        request_id: String,
    },
    RetryPending {
        bot_id: String,
        request_id: String,
    },
    MoveToFront {
        bot_id: String,
        request_id: String,
    },
    MoveRequest {
        bot_id: String,
        request_id: String,
    },
    ArchiveDone {
        bot_id: String,
    },
    ArchiveRequests {
        bot_id: String,
        ids: Vec<String>,
    },
    UnarchiveRequests {
        bot_id: String,
    },
    CleanupRequests {
        bot_id: String,
    },
    DeleteRequests {
        bot_id: String,
    },
    CopyAsMySession {
        bot_id: String,
    },
    DetachSession {
        bot_id: String,
    },
    Handoff {
        bot_id: String,
    },
    ListTargets {
        bot_id: String,
    },
    InspectImport,
    ApplyImport,
    MigrationDetect,
    MigrationScan,
    MigrationApply,
}

#[derive(Clone, Debug)]
pub(super) struct PendingSlot {
    pub(super) row_id: usize,
    pub(super) op: PendingOp,
}

#[derive(Default)]
pub(crate) struct State {
    pub(super) bot_id: Option<String>,
    pub(super) section: SpaceSection,
    pub(super) task_filter: TaskSubFilter,
    pub(super) space_list: Option<SpaceListSnapshot>,
    pub(super) current_folder: Option<String>,
    pub(super) folder_list: Option<FolderListSnapshot>,
    pub(super) preview_file: Option<FilePreviewSnapshot>,
    pub(super) preview_image: Option<DecodedSpaceImage>,
    pub(super) preview_image_path: Option<String>,
    pub(super) preview_image_decoding: bool,
    pub(super) preview_scroll: ScrollHandle,
    pub(super) pending_preview_path: Option<String>,
    pub(super) proposals: Vec<MemoryProposal>,
    pub(super) memory_list: Option<BotMemoryListSnapshot>,
    pub(super) memory_doc: Option<MemoryDocView>,
    pub(super) memory_doc_loading: bool,
    pub(super) memory_scroll: ScrollHandle,
    pub(super) tasks: Option<TasksSnapshot>,
    pub(super) targets_override: Option<Vec<HostTarget>>,
    pub(super) selected_archived: HashSet<String>,
    pub(super) last_archived: Option<Vec<String>>,
    pub(super) handoff_target_bot_id: Option<String>,
    pub(super) import_preview: Option<ImportPreview>,
    pub(super) migration_sources: Vec<DetectedMigrationSource>,
    pub(super) migration_scan: Option<MigrationScanSnapshot>,
    pub(super) dirty_space: bool,
    pub(super) dirty_tasks: bool,
    pub(super) dirty_proposals: bool,
    pub(super) dirty_memory: bool,
    pub(super) error: Option<String>,
    pub(super) local_busy: bool,
    pub(super) pending: HashMap<u32, PendingSlot>,
    pub(super) file_search_input: Option<Entity<InputState>>,
    pub(super) memory_search_input: Option<Entity<InputState>>,
    pub(super) memory_title_input: Option<Entity<InputState>>,
    pub(super) memory_desc_input: Option<Entity<InputState>>,
    pub(super) memory_body_input: Option<Entity<TextareaState>>,
    pub(super) handoff_input: Option<Entity<InputState>>,
    pub(super) import_name_input: Option<Entity<InputState>>,
    pub(super) import_handle_input: Option<Entity<InputState>>,
    pub(super) subscriptions: Vec<Subscription>,
}

impl State {
    pub(super) fn reset_for_bot(&mut self, bot_id: &str) {
        self.bot_id = Some(bot_id.to_owned());
        self.space_list = None;
        self.current_folder = None;
        self.folder_list = None;
        self.preview_file = None;
        self.preview_image = None;
        self.preview_image_path = None;
        self.preview_image_decoding = false;
        self.pending_preview_path = None;
        self.proposals.clear();
        self.memory_list = None;
        self.memory_doc = None;
        self.memory_doc_loading = false;
        self.tasks = None;
        self.targets_override = None;
        self.selected_archived.clear();
        self.last_archived = None;
        self.handoff_target_bot_id = None;
        self.dirty_space = true;
        self.dirty_tasks = true;
        self.dirty_proposals = true;
        self.dirty_memory = true;
        self.error = None;
    }

    pub(super) fn is_busy(&self) -> bool {
        self.local_busy || !self.pending.is_empty()
    }

    pub(super) fn has_pending_op(&self, pred: impl Fn(&PendingOp) -> bool) -> bool {
        self.pending.values().any(|slot| pred(&slot.op))
    }

    pub(super) fn total_space_files(&self) -> usize {
        self.space_list
            .as_ref()
            .map_or(0, |s| s.notes.len() + s.inbox.len() + s.temp.len())
    }

    pub(super) fn memory_badge_count(&self) -> usize {
        let saved = self
            .memory_list
            .as_ref()
            .map_or(0, |m| m.total.unwrap_or(m.items.len()));
        self.proposals.len().saturating_add(saved)
    }

    pub(super) fn needs_attention_tasks_count(&self) -> usize {
        self.tasks.as_ref().map_or(0, |snap| {
            snap.requests
                .iter()
                .filter(|r| {
                    !r.archived
                        && (r.status == "waiting_user"
                            || r.status == "approval_timeout"
                            || r.needs_delivery_choice())
                })
                .count()
        })
    }

    pub(super) fn needs_you_summary(&self, bot_id: &str) -> BotSpaceNeedsYouSummary {
        if self.bot_id.as_deref() != Some(bot_id) {
            return BotSpaceNeedsYouSummary::default();
        }
        let delivery_choices = self.tasks.as_ref().map_or(0, |snap| {
            snap.requests
                .iter()
                .filter(|r| !r.archived && r.needs_delivery_choice())
                .count()
        });
        let memory_proposals = self.proposals.len();
        BotSpaceNeedsYouSummary {
            delivery_choices,
            memory_proposals,
            total: delivery_choices.saturating_add(memory_proposals),
        }
    }

    pub(super) fn upsert_request(&mut self, updated: RichBotRequest) {
        let Some(tasks) = self.tasks.as_mut() else {
            return;
        };
        if tasks.bot_id != updated.bot_id {
            return;
        }
        if let Some(existing) = tasks.requests.iter_mut().find(|r| r.id == updated.id) {
            *existing = updated;
        } else {
            tasks.requests.insert(0, updated);
        }
        tasks.busy_work = tasks.requests.iter().any(|r| r.is_active());
    }

    pub(super) fn remove_requests(&mut self, ids: &[String]) {
        if let Some(tasks) = self.tasks.as_mut() {
            tasks.requests.retain(|r| !ids.iter().any(|id| id == &r.id));
            tasks.busy_work = tasks.requests.iter().any(|r| r.is_active());
        }
        for id in ids {
            self.selected_archived.remove(id);
        }
    }

    pub(super) fn upsert_memory_entry(&mut self, entry: BotMemoryEntry) {
        let Some(list) = self.memory_list.as_mut() else {
            return;
        };
        if let Some(existing) = list.items.iter_mut().find(|e| e.id == entry.id) {
            *existing = entry;
        } else {
            list.items.insert(0, entry);
            if let Some(total) = list.total.as_mut() {
                *total = total.saturating_add(1);
            }
        }
    }

    pub(super) fn remove_memory_entry(&mut self, id: &str) {
        if let Some(list) = self.memory_list.as_mut() {
            let before = list.items.len();
            list.items.retain(|e| e.id != id);
            if list.items.len() < before
                && let Some(total) = list.total.as_mut()
            {
                *total = total.saturating_sub(1);
            }
        }
    }

    pub(super) fn effective_targets(&self) -> &[HostTarget] {
        if let Some(targets) = self.targets_override.as_deref() {
            return targets;
        }
        self.tasks
            .as_ref()
            .map_or(&[], |snap| snap.targets.as_slice())
    }
}

/// Decodes a verified raster data URL (PNG, JPEG, WebP, or GIF; never SVG) on a background thread.
pub(super) fn decode_space_image_data_url(data_url: &str) -> Option<DecodedSpaceImage> {
    let (header, encoded) = data_url.split_once(',')?;
    let format = match header {
        "data:image/png;base64" => image::ImageFormat::Png,
        "data:image/jpeg;base64" => image::ImageFormat::Jpeg,
        "data:image/webp;base64" => image::ImageFormat::WebP,
        "data:image/gif;base64" => image::ImageFormat::Gif,
        _ => return None,
    };
    let bytes = decode_base64(encoded, MAX_INLINE_IMAGE_BYTES)?;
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
    let scaled =
        if decoded.width() > INLINE_IMAGE_MAX_EDGE || decoded.height() > INLINE_IMAGE_MAX_EDGE {
            decoded.thumbnail(INLINE_IMAGE_MAX_EDGE, INLINE_IMAGE_MAX_EDGE)
        } else {
            decoded
        };
    let width = scaled.width();
    let height = scaled.height();
    let mut png = Cursor::new(Vec::new());
    scaled.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(DecodedSpaceImage {
        image: Arc::new(Image::from_bytes(ImageFormat::Png, png.into_inner())),
        width,
        height,
    })
}

pub(super) fn validate_memory_draft(
    title: &str,
    description: &str,
    body: &str,
) -> Result<(), &'static str> {
    let t = title.trim();
    let d = description.trim();
    let b = body.trim();
    if t.is_empty() || b.is_empty() {
        return Err("empty_text");
    }
    if t.chars().count() > MEMORY_TITLE_CHARS
        || d.chars().count() > MEMORY_DESCRIPTION_CHARS
        || b.chars().count() > MEMORY_BODY_CHARS
    {
        return Err("text_too_long");
    }
    Ok(())
}

pub(super) fn format_memory_markdown(title: &str, description: &str, body: &str) -> String {
    let mut parts = vec![format!("# {}", title.trim())];
    if !description.trim().is_empty() {
        parts.push(description.trim().to_owned());
    }
    if !body.trim().is_empty() {
        parts.push(body.trim().to_owned());
    }
    parts.join("\n\n")
}

/// Maps Space & Memory error codes with full coverage before falling back to `bots_error_label`.
pub(crate) fn space_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "too_large" => t.tr(
            "The file or archive exceeds the desktop transfer size limit.",
            "文件或归档超过桌面传输体积上限。",
        ),
        "unsupported_op" => t.tr(
            "This host does not support that Bot Space operation yet.",
            "当前主机暂不支持该 Bot 空间操作。",
        ),
        "cleanup_failed" => t.tr(
            "Could not clean up this workspace item or worktree.",
            "清理工作区条目或工作树失败，请稍后重试。",
        ),
        "busy" => t.tr(
            "The Bot has active work running. Finish or cancel it first.",
            "此 Bot 仍有进行中的工作，请先等待结束或取消。",
        ),
        "host_offline" => t.tr(
            "Target computer is currently offline.",
            "目标电脑当前已离线。",
        ),
        "rate_limited" => t.tr(
            "Too many requests. Wait a moment and retry.",
            "操作过于频繁，请稍后重试。",
        ),
        "timeout" => t.tr("The request timed out. Please retry.", "请求超时，请重试。"),
        "invalid_archive" => t.tr(
            "Could not read this .zip archive or Bot folder.",
            "无法解析该 .zip 压缩包或 Bot 文件夹。",
        ),
        _ => bots_error_label(code, t),
    }
}

pub(super) fn format_bytes(size: u64) -> String {
    if size < 1024 {
        return format!("{size} B");
    }
    let kb = size as f64 / 1024.0;
    if kb < 1024.0 {
        return format!("{kb:.1} KB");
    }
    let mb = kb / 1024.0;
    format!("{mb:.1} MB")
}

pub(super) fn space_part_label(part: &str, t: Theme) -> &'static str {
    match part {
        "notes" => t.tr("Notes", "笔记"),
        "inbox" => t.tr("Inbox", "你发来的"),
        "temp" | "tmp" => t.tr("Temp", "临时"),
        _ => t.tr("Files", "文件"),
    }
}

pub(super) fn delivery_outcome_label(outcome: &str, pr: Option<u64>, t: Theme) -> String {
    match outcome {
        "merged" => match pr {
            Some(n) if t.zh => format!("PR #{n} 已合并"),
            Some(n) => format!("PR #{n} merged"),
            None => t.tr("Merged", "已合并").to_owned(),
        },
        "waitsMerge" => match pr {
            Some(n) if t.zh => format!("PR #{n} 已开"),
            Some(n) => format!("PR #{n} open"),
            None => t.tr("Waiting to merge", "等你合并").to_owned(),
        },
        "choose" => t.tr("Choose how to deliver", "等你定怎么交付").to_owned(),
        "stuck" => t.tr("Delivery incomplete", "没交付完").to_owned(),
        "discarded" => t.tr("Discarded", "已丢弃").to_owned(),
        "empty" => t.tr("No changes to deliver", "没有改动可交付").to_owned(),
        "handled" => t.tr("Handled in chat", "已在对话中跟进").to_owned(),
        _ => t.tr("Delivering", "交付中").to_owned(),
    }
}

pub(super) fn delivery_step_label(step: &DeliveryStep, t: Theme) -> String {
    match step.kind.as_str() {
        "push" => t.tr("Push", "推送").to_owned(),
        "pr" => match step.pr {
            Some(n) => format!("PR #{n}"),
            None => "PR".to_owned(),
        },
        "ci" => match (step.passed, step.total) {
            (Some(p), Some(tot)) => format!("CI {p}/{tot}"),
            _ => "CI".to_owned(),
        },
        "merge" => match step.into.as_deref() {
            Some(base) if t.zh => format!("合并到 {base}"),
            Some(base) => format!("Merge into {base}"),
            None => t.tr("Merge", "合并").to_owned(),
        },
        "cleanup" => t.tr("Cleanup", "清理工作树").to_owned(),
        other => other.to_owned(),
    }
}

pub(super) fn normalize_space_relative_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.chars().any(char::is_control) {
        return None;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return None;
    }
    let normalized = trimmed.replace('\\', "/");
    let stripped = normalized.trim_matches('/');
    if stripped.is_empty() {
        return None;
    }
    let mut segments = Vec::new();
    for seg in stripped.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        segments.push(seg);
    }
    Some(segments.join("/"))
}

pub(super) fn space_parent_folder(rel_path: &str) -> Option<String> {
    rel_path
        .rsplit_once('/')
        .map(|(parent, _)| parent.to_owned())
        .filter(|p| !p.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base64::encode_base64;

    #[test]
    fn format_bytes_scales_units() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");
    }

    #[test]
    fn normalize_space_relative_path_cleans_and_rejects_traversal() {
        assert_eq!(
            normalize_space_relative_path("/notes\\summary.md"),
            Some("notes/summary.md".into())
        );
        assert_eq!(
            normalize_space_relative_path("report.txt"),
            Some("report.txt".into())
        );
        assert_eq!(normalize_space_relative_path(""), None);
        assert_eq!(normalize_space_relative_path("../secret.txt"), None);
        assert_eq!(normalize_space_relative_path("notes/./a.md"), None);
        assert_eq!(normalize_space_relative_path("C:\\Windows\\win.ini"), None);
        assert_eq!(normalize_space_relative_path("notes/a\0b.md"), None);

        assert_eq!(
            space_parent_folder("notes/2026/summary.md"),
            Some("notes/2026".into())
        );
        assert_eq!(space_parent_folder("summary.md"), None);
    }

    #[test]
    fn validate_memory_draft_enforces_required_and_char_limits() {
        assert_eq!(validate_memory_draft("", "d", "body"), Err("empty_text"));
        assert_eq!(
            validate_memory_draft("title", "d", "   "),
            Err("empty_text")
        );
        assert_eq!(
            validate_memory_draft(&"a".repeat(MEMORY_TITLE_CHARS + 1), "", "body"),
            Err("text_too_long")
        );
        assert!(validate_memory_draft("Release rule", "Always test", "Run tests first.").is_ok());
        assert_eq!(
            format_memory_markdown("Title", "Desc", "Body"),
            "# Title\n\nDesc\n\nBody"
        );
    }

    #[test]
    fn decode_space_image_accepts_png_and_rejects_svg_and_urls() {
        let mut buf = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            32,
            16,
            image::Rgba([40, 120, 220, 255]),
        ))
        .write_to(&mut buf, image::ImageFormat::Png)
        .expect("png");
        let url = format!("data:image/png;base64,{}", encode_base64(&buf.into_inner()));
        let decoded = decode_space_image_data_url(&url).expect("decode png");
        assert_eq!((decoded.width, decoded.height), (32, 16));

        let svg = format!(
            "data:image/svg+xml;base64,{}",
            encode_base64(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>")
        );
        assert!(decode_space_image_data_url(&svg).is_none());
        assert!(decode_space_image_data_url("https://example.com/a.png").is_none());
    }

    #[test]
    fn needs_you_summary_aggregates_deliveries_and_memory_proposals() {
        let mut st = State::default();
        st.reset_for_bot("bot_1");
        st.proposals.push(MemoryProposal {
            session_id: "s1".into(),
            entry_id: "e1".into(),
            title: "Remember".into(),
            description: String::new(),
        });
        st.tasks = Some(TasksSnapshot {
            bot_id: "bot_1".into(),
            requests: vec![RichBotRequest {
                id: "req_1".into(),
                bot_id: "bot_1".into(),
                title: "Build".into(),
                status: "delivered".into(),
                source_kind: "main".into(),
                project_name: "kettu".into(),
                branch: None,
                workspace: false,
                target_host_id: None,
                target_host_name: "This PC".into(),
                session_id: Some("s1".into()),
                summary: None,
                waiting_title: None,
                error_kind: None,
                archived: false,
                can_archive: false,
                can_delete: false,
                can_retry: false,
                can_move_to_front: false,
                can_move_host: false,
                needs_cleanup_confirm: false,
                has_undelivered_worktree: false,
                delivery: Some(DeliveryInfo {
                    summary: "Ready".into(),
                    checks: vec![],
                    rule: None,
                    steps: vec![],
                    base: Some("main".into()),
                    added: None,
                    removed: None,
                    files: None,
                    held: false,
                    pr_number: None,
                    outcome_kind: "choose".into(),
                    needs_choice: true,
                    can_hold: false,
                    can_continue: false,
                    stuck_step: None,
                    stuck_failed: false,
                }),
            }],
            handoffs: vec![],
            targets: vec![],
            other_bots: vec![],
            busy_work: false,
        });
        let summary = st.needs_you_summary("bot_1");
        assert_eq!(summary.delivery_choices, 1);
        assert_eq!(summary.memory_proposals, 1);
        assert_eq!(summary.total, 2);
        assert_eq!(st.needs_you_summary("other_bot").total, 0);
    }
}
