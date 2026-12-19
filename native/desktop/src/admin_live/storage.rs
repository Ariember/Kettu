//! Storage scans, confirmed cleanup and online search index maintenance
//! for `SectionId::Storage` in live mode.
use gpui::{
    AnyElement, BoxShadow, Context, Div, FontWeight, Role, SharedString, div, prelude::*, px,
};
use serde::Deserialize;
use serde_json::Value;

use super::{
    safe_error_message,
    view::{
        PillTone, banner, card, danger_btn, ghost_btn, group_head, secondary_btn, setting_row,
        state_card, status_pill,
    },
};
use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum StorageCategoryId {
    Caches,
    RotatedLogs,
    StaleUpdates,
    SearchIndex,
    Threads,
}

impl StorageCategoryId {
    pub(super) const fn wire_id(self) -> &'static str {
        match self {
            Self::Caches => "caches",
            Self::RotatedLogs => "rotatedLogs",
            Self::StaleUpdates => "staleUpdates",
            Self::SearchIndex => "searchIndex",
            Self::Threads => "threads",
        }
    }

    fn name(self, t: Theme) -> &'static str {
        t.setting(&format!(
            "advanced.storage.categories.{}.name",
            self.wire_id()
        ))
    }

    fn description(self, t: Theme) -> &'static str {
        t.setting(&format!(
            "advanced.storage.categories.{}.description",
            self.wire_id()
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StorageDisabledReason {
    NoProcessLogDir,
    Recording,
    NoUpdaterOwner,
    NoOnlineIndexRebuild,
    ProtectedHistory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StorageCleanErrorCode {
    PermissionDenied,
    Busy,
    CleanupFailed,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageCategory {
    id: StorageCategoryId,
    bytes: u64,
    file_count: usize,
    protected: bool,
    cleanable: bool,
    #[serde(default)]
    obsolete_file_count: usize,
    #[serde(default)]
    disabled_reason: Option<StorageDisabledReason>,
}

impl StorageCategory {
    fn is_selectable(&self) -> bool {
        self.cleanable
            && !self.protected
            && self.disabled_reason.is_none()
            && (self.bytes > 0 || self.file_count > 0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StorageScan {
    scanned_at: u64,
    total_bytes: u64,
    cleanable_bytes: u64,
    protected_bytes: u64,
    #[serde(default)]
    #[serde(rename = "unavailableBytes")]
    _unavailable_bytes: u64,
    categories: Vec<StorageCategory>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageCleanItem {
    id: StorageCategoryId,
    after_bytes: u64,
    ok: bool,
    #[serde(default)]
    partial: bool,
    #[serde(default)]
    error_code: Option<StorageCleanErrorCode>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageCleanResult {
    freed_bytes: u64,
    #[serde(rename = "removedFiles")]
    _removed_files: usize,
    partial_failure: bool,
    items: Vec<StorageCleanItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ConfirmStorageCleanTarget {
    pub(super) row: usize,
    pub(super) categories: Vec<StorageCategoryId>,
    pub(super) revision: u64,
    pub(super) scanned_at: u64,
    pub(super) expected_bytes: u64,
    pub(super) expected_files: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StoragePendingKind {
    Scan,
    Clean,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StoragePending {
    id: usize,
    token: u32,
    kind: StoragePendingKind,
}

#[derive(Deserialize)]
struct StorageScanReply {
    action: String,
    revision: u64,
    scan: StorageScan,
}

#[derive(Deserialize)]
struct StorageCleanReply {
    action: String,
    revision: u64,
    result: StorageCleanResult,
    scan: StorageScan,
}

#[derive(Default)]
pub(super) struct StorageCleanupBranch {
    pub(super) scan: Option<StorageScan>,
    pub(super) revision: u64,
    selected: Vec<StorageCategoryId>,
    pending: Option<StoragePending>,
    pub(super) scan_error: Option<String>,
    pub(super) clean_error: Option<String>,
    last_clean: Option<StorageCleanResult>,
    pub(super) confirm: Option<ConfirmStorageCleanTarget>,
}

impl StorageCleanupBranch {
    pub(super) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    fn is_scanning(&self) -> bool {
        matches!(self.pending.map(|p| p.kind), Some(StoragePendingKind::Scan))
    }

    fn is_cleaning(&self) -> bool {
        matches!(
            self.pending.map(|p| p.kind),
            Some(StoragePendingKind::Clean)
        )
    }

    pub(super) fn cleaning_request(&self, id: usize, token: u32) -> bool {
        self.pending
            .is_some_and(|p| p.id == id && p.token == token && p.kind == StoragePendingKind::Clean)
    }

    pub(super) fn cleanup_notice(&self, t: Theme) -> Option<String> {
        if self.clean_error.is_some() {
            return None;
        }
        let result = self.last_clean.as_ref()?;
        if result.freed_bytes > 0 {
            Some(
                t.setting("advanced.storage.cleanedToast")
                    .replace("{{size}}", &format_storage_bytes(result.freed_bytes)),
            )
        } else if !result.partial_failure {
            Some(t.setting("advanced.storage.cleanedNoBytesToast").to_owned())
        } else {
            None
        }
    }

    pub(super) fn begin_scan(&mut self, id: usize, token: u32) {
        self.confirm = None;
        self.scan_error = None;
        self.pending = Some(StoragePending {
            id,
            token,
            kind: StoragePendingKind::Scan,
        });
    }

    pub(super) fn begin_clean(&mut self, id: usize, token: u32) {
        self.confirm = None;
        self.clean_error = None;
        self.scan_error = None;
        self.pending = Some(StoragePending {
            id,
            token,
            kind: StoragePendingKind::Clean,
        });
    }

    fn selectable_ids(&self) -> Vec<StorageCategoryId> {
        let Some(scan) = self.scan.as_ref() else {
            return Vec::new();
        };
        scan.categories
            .iter()
            .filter(|cat| cat.is_selectable())
            .map(|cat| cat.id)
            .collect()
    }

    fn selected_cleanable_ids(&self) -> Vec<StorageCategoryId> {
        let selectable = self.selectable_ids();
        selectable
            .into_iter()
            .filter(|id| self.selected.contains(id))
            .collect()
    }

    fn selected_totals(&self) -> (u64, usize) {
        let Some(scan) = self.scan.as_ref() else {
            return (0, 0);
        };
        let mut bytes = 0u64;
        let mut files = 0usize;
        for cat in &scan.categories {
            if cat.is_selectable() && self.selected.contains(&cat.id) {
                bytes = bytes.saturating_add(cat.bytes);
                files = files.saturating_add(cat.file_count);
            }
        }
        (bytes, files)
    }

    pub(super) fn toggle_category(&mut self, id: StorageCategoryId) -> bool {
        if self.is_busy() || !self.selectable_ids().contains(&id) {
            return false;
        }
        if let Some(pos) = self.selected.iter().position(|existing| *existing == id) {
            self.selected.remove(pos);
        } else {
            self.selected.push(id);
        }
        self.confirm = None;
        self.clean_error = None;
        true
    }

    pub(super) fn toggle_all(&mut self) -> bool {
        if self.is_busy() {
            return false;
        }
        let selectable = self.selectable_ids();
        if selectable.is_empty() {
            return false;
        }
        let selected_count = self.selected_cleanable_ids().len();
        if selected_count == selectable.len() {
            self.selected.clear();
        } else {
            self.selected = selectable;
        }
        self.confirm = None;
        self.clean_error = None;
        true
    }

    pub(super) fn build_confirm_target(&self, row: usize) -> Option<ConfirmStorageCleanTarget> {
        if self.is_busy() || self.revision == 0 {
            return None;
        }
        let scan = self.scan.as_ref()?;
        let categories = self.selected_cleanable_ids();
        if categories.is_empty() {
            return None;
        }
        let (expected_bytes, expected_files) = self.selected_totals();
        Some(ConfirmStorageCleanTarget {
            row,
            categories,
            revision: self.revision,
            scanned_at: scan.scanned_at,
            expected_bytes,
            expected_files,
        })
    }

    pub(super) fn verify_confirm(&self, row: usize, target: &ConfirmStorageCleanTarget) -> bool {
        if self.revision == 0
            || target.row != row
            || target.revision != self.revision
            || target.categories.is_empty()
        {
            return false;
        }
        let Some(scan) = self.scan.as_ref() else {
            return false;
        };
        if scan.scanned_at != target.scanned_at {
            return false;
        }
        let current_selected = self.selected_cleanable_ids();
        if current_selected != target.categories {
            return false;
        }
        let (bytes, files) = self.selected_totals();
        bytes == target.expected_bytes && files == target.expected_files
    }

    pub(super) fn receive_reply(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
    ) -> bool {
        let Some(pending) = self.pending.take_if(|p| p.id == id && p.token == token) else {
            return false;
        };

        match pending.kind {
            StoragePendingKind::Scan => {
                match result.and_then(|v| {
                    serde_json::from_value::<StorageScanReply>(v)
                        .map_err(|_| "request_failed".to_owned())
                        .and_then(|r| {
                            if r.action == "storageScan" && r.revision >= 1 {
                                Ok((r.revision, r.scan))
                            } else {
                                Err("request_failed".to_owned())
                            }
                        })
                }) {
                    Ok((revision, scan)) => {
                        self.revision = revision;
                        self.selected = default_selection_for(&scan);
                        self.scan = Some(scan);
                        self.scan_error = None;
                        self.clean_error = None;
                        self.last_clean = None;
                        self.confirm = None;
                    }
                    Err(code) => {
                        self.confirm = None;
                        self.scan_error = Some(code);
                    }
                }
            }
            StoragePendingKind::Clean => {
                match result.and_then(|v| {
                    serde_json::from_value::<StorageCleanReply>(v)
                        .map_err(|_| "cleanup_failed".to_owned())
                        .and_then(|r| {
                            if r.action == "storageClean" && r.revision >= 1 {
                                Ok((r.revision, r.result, r.scan))
                            } else {
                                Err("cleanup_failed".to_owned())
                            }
                        })
                }) {
                    Ok((revision, clean_result, scan)) => {
                        let prev_selected = self.selected.clone();
                        let mut next_selected = Vec::new();
                        for cat in &scan.categories {
                            if !cat.is_selectable() || !prev_selected.contains(&cat.id) {
                                continue;
                            }
                            let item = clean_result.items.iter().find(|it| it.id == cat.id);
                            let keep = match item {
                                Some(it) => !it.ok || it.partial,
                                None => true,
                            };
                            if keep {
                                next_selected.push(cat.id);
                            }
                        }
                        self.revision = revision;
                        self.selected = next_selected;
                        self.scan = Some(scan);
                        self.last_clean = Some(clean_result);
                        self.scan_error = None;
                        self.clean_error = None;
                        self.confirm = None;
                    }
                    Err(code) => {
                        self.confirm = None;
                        self.clean_error = Some(code);
                    }
                }
            }
        }
        true
    }
}

fn default_selection_for(scan: &StorageScan) -> Vec<StorageCategoryId> {
    scan.categories
        .iter()
        .filter(|cat| cat.is_selectable() && cat.bytes > 0)
        .map(|cat| cat.id)
        .collect()
}

pub(super) fn format_storage_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let val = bytes as f64;
    if val < MB {
        let kb = val / KB;
        if kb >= 100.0 {
            format!("{kb:.0} KB")
        } else {
            format!("{kb:.1} KB")
        }
    } else if val < GB {
        let mb = val / MB;
        if mb >= 100.0 {
            format!("{mb:.0} MB")
        } else {
            format!("{mb:.1} MB")
        }
    } else {
        format!("{:.2} GB", val / GB)
    }
}

fn storage_error_message(code: &str, t: Theme) -> &'static str {
    match code {
        "conflict" => t.tr(
            "Storage usage changed before confirmation. Rescan and review before cleaning again.",
            "确认前磁盘占用已发生变化，请重新扫描核对后再清理。",
        ),
        "not_found" => t.tr(
            "The selected files are no longer present. Rescan to view current usage.",
            "所选文件已不存在，请重新扫描查看当前占用。",
        ),
        "operation_restricted" => t.tr(
            "Check that the local service is available and no diagnostic recording is in progress.",
            "请检查本机服务是否可用，以及是否正在录制诊断记录。",
        ),
        "cleanup_failed" => t.tr(
            "Cleanup did not complete. Rescan to inspect the remaining files.",
            "安全清理未能完成，请重新扫描查看剩余占用。",
        ),
        _ => safe_error_message(code, t),
    }
}

fn disabled_reason_text(reason: StorageDisabledReason, t: Theme) -> &'static str {
    match reason {
        StorageDisabledReason::NoProcessLogDir => t.tr(
            "The local diagnostics service is unavailable.",
            "本机诊断服务不可用。",
        ),
        StorageDisabledReason::Recording => t.tr(
            "Finish recording diagnostic steps before cleaning rotated logs.",
            "请先结束复现步骤录制，再清理历史轮转日志。",
        ),
        StorageDisabledReason::NoUpdaterOwner => t.tr(
            "This installation does not manage downloaded updates.",
            "当前安装方式不管理已下载的更新包。",
        ),
        StorageDisabledReason::NoOnlineIndexRebuild => t.tr(
            "Online search index rebuild is unavailable in this session.",
            "当前会话无法在线重建搜索索引。",
        ),
        StorageDisabledReason::ProtectedHistory => t.tr(
            "Conversation history and tool outputs are read-only.",
            "会话历史与工具输出仅供只读统计。",
        ),
    }
}

fn clean_item_error_text(code: StorageCleanErrorCode, t: Theme) -> &'static str {
    match code {
        StorageCleanErrorCode::PermissionDenied => t.tr("permission denied", "权限不足"),
        StorageCleanErrorCode::Busy => t.tr("files in use", "文件被占用"),
        StorageCleanErrorCode::CleanupFailed => t.tr("cleanup failed", "清理失败"),
    }
}

fn format_file_count(count: usize, obsolete: usize, t: Theme) -> String {
    if obsolete > 0 {
        if t.zh {
            format!("{count} 个文件（含 {obsolete} 个旧版残留）")
        } else {
            format!("{count} files ({obsolete} legacy)")
        }
    } else if t.zh {
        format!("{count} 个文件")
    } else if count == 1 {
        "1 file".to_owned()
    } else {
        format!("{count} files")
    }
}

pub(super) fn render_checkbox(
    t: Theme,
    id: impl Into<gpui::ElementId>,
    checked: bool,
    disabled: bool,
    aria_label: &str,
    cx: &mut Context<Workbench>,
    on_toggle: impl Fn(&mut Workbench, &mut gpui::Window, &mut Context<Workbench>) + 'static,
) -> gpui::Stateful<Div> {
    row()
        .id(id)
        .role(Role::CheckBox)
        .aria_label(SharedString::from(aria_label.to_owned()))
        .aria_toggled(checked.into())
        .size(px(18.))
        .flex_shrink_0()
        .justify_center()
        .rounded(px(5.))
        .border_1()
        .border_color(if checked && !disabled {
            t.c("control-on")
        } else {
            t.c("border-default")
        })
        .bg(if checked && !disabled {
            t.c("control-on")
        } else {
            t.c("bg-surface")
        })
        .when(disabled, |el| el.opacity(0.45))
        .when(!disabled, |el| {
            el.focusable()
                .tab_stop(true)
                .focus_visible(|s| {
                    s.shadow(vec![
                        BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                            .spread_radius(px(1.5))
                            .inset(),
                    ])
                })
                .cursor_pointer()
                .hover(|s| {
                    s.border_color(if checked {
                        t.c("control-on")
                    } else {
                        t.c("border-strong")
                    })
                })
                .on_click(cx.listener(move |this, _, window, cx| on_toggle(this, window, cx)))
        })
        .when(checked, |el| {
            el.child(icon("Tick02Icon", 12., t.c("on-fill")))
        })
}

fn render_clean_result_banner(
    t: Theme,
    narrow: bool,
    busy: bool,
    result: &StorageCleanResult,
    cx: &mut Context<Workbench>,
) -> Div {
    debug_assert!(result.partial_failure);
    let mut details = Vec::new();
    for item in &result.items {
        let cat_name = item.id.name(t);
        if !item.ok {
            let reason = clean_item_error_text(
                item.error_code
                    .unwrap_or(StorageCleanErrorCode::CleanupFailed),
                t,
            );
            if t.zh {
                details.push(format!("{cat_name}：{reason}"));
            } else {
                details.push(format!("{cat_name}: {reason}"));
            }
        } else if item.partial {
            let remain = format_storage_bytes(item.after_bytes);
            if t.zh {
                details.push(format!("{cat_name} 仍剩余 {remain}（可能被占用或已跳过）"));
            } else {
                details.push(format!("{cat_name}: {remain} remained (locked or skipped)"));
            }
        }
    }
    let freed = format_storage_bytes(result.freed_bytes);
    let title = if result.freed_bytes > 0 {
        if t.zh {
            format!("部分完成：已释放 {freed}，仍有未清理项")
        } else {
            format!("Partially cleaned: freed {freed}, some items remained")
        }
    } else {
        t.tr(
            "Some selected items could not be cleaned",
            "部分所选项目未能完成清理",
        )
        .to_owned()
    };
    let detail_text = if details.is_empty() {
        t.tr(
            "Rescan to inspect the remaining files.",
            "请重新扫描查看剩余文件。",
        )
        .to_owned()
    } else {
        details.join(" · ")
    };
    banner(
        t,
        narrow,
        true,
        &title,
        Some(&detail_text),
        row()
            .gap(px(6.))
            .child(ghost_btn(
                t,
                "live-admin-storage-dismiss-result",
                t.tr("Dismiss", "关闭"),
                cx,
                |this, _, cx| {
                    this.live_admin.storage_cleanup.last_clean = None;
                    cx.notify();
                },
            ))
            .child(secondary_btn(
                t,
                "live-admin-storage-rescan-partial",
                t.tr("Rescan", "重新扫描"),
                Some("RefreshIcon"),
                busy,
                cx,
                |this, _, cx| this.scan_admin_storage(cx),
            )),
    )
}

fn render_confirm_panel(
    t: Theme,
    narrow: bool,
    busy: bool,
    target: &ConfirmStorageCleanTarget,
    cx: &mut Context<Workbench>,
) -> Div {
    let names = target
        .categories
        .iter()
        .map(|id| id.name(t))
        .collect::<Vec<_>>()
        .join(if t.zh { "、" } else { ", " });
    let size_text = format_storage_bytes(target.expected_bytes);
    let files_text = format_file_count(target.expected_files, 0, t);
    let target_summary = if t.zh {
        format!("将清理：{names}（{files_text}，约 {size_text}）")
    } else {
        format!("Target: {names} ({files_text}, ~{size_text})")
    };
    let impact_detail = t.tr(
        "Only selected caches and rotated logs will be removed. If selected, the search index will be rebuilt online. Conversations, documents, sign-ins and the active log are preserved.",
        "仅清理选中的缓存和历史轮转日志。选中检索索引时将在线重建。会话、文档、登录状态和当前日志均会保留。",
    );

    let confirm_target = target.clone();
    let actions = row()
        .flex_wrap()
        .gap(px(6.))
        .child(ghost_btn(
            t,
            "live-admin-storage-confirm-cancel",
            t.tr("Cancel", "取消"),
            cx,
            |this, _, cx| this.cancel_confirm_admin_storage_clean(cx),
        ))
        .child(danger_btn(
            t,
            "live-admin-storage-confirm-run",
            if busy {
                t.tr("Cleaning…", "正在清理…")
            } else {
                t.tr("Confirm cleanup", "确认清理")
            },
            true,
            busy,
            cx,
            move |this, _, cx| this.confirm_admin_storage_clean(confirm_target.clone(), cx),
        ));

    let body = col()
        .flex_1()
        .min_w_0()
        .gap(px(4.))
        .child(
            row()
                .gap(px(6.))
                .child(icon("AlertCircleIcon", 15., t.c("settings-warn-ink")))
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("settings-warn-ink"))
                        .child(SharedString::from(
                            t.tr("Confirm cleanup", "确认安全清理所选项目").to_owned(),
                        )),
                ),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(SharedString::from(target_summary)),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.5))
                .line_height(px(17.))
                .text_color(t.c("shell-ink"))
                .child(SharedString::from(impact_detail.to_owned())),
        );

    let inner = if narrow {
        col().gap(px(10.)).child(body).child(actions)
    } else {
        row()
            .gap(px(12.))
            .items_start()
            .justify_between()
            .child(body)
            .child(actions.flex_shrink_0())
    };

    inner
        .mt(px(10.))
        .px(px(14.))
        .py(px(12.))
        .rounded(px(10.))
        .bg(t.c("settings-warn-bg"))
        .border_1()
        .border_color(t.c("danger-border"))
}

fn scan_placeholder(t: Theme) -> Div {
    let bar = |width| {
        div()
            .w(px(width))
            .max_w_full()
            .h(px(12.))
            .rounded(px(4.))
            .bg(t.c("shell-hover"))
    };
    let mut content = card(t, false);
    for i in 0..5 {
        let title = if i == 0 {
            div()
                .text_size(px(t.ui))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-ink"))
                .child(t.setting("advanced.storage.name"))
        } else {
            bar(150.)
        };
        content = content.child(
            row()
                .min_h(px(66.))
                .gap(px(10.))
                .px(px(16.))
                .when(i > 0, |el| {
                    el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                })
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(6.))
                        .child(title)
                        .child(bar(if i == 0 { 240. } else { 220. })),
                )
                .child(bar(if i == 0 { 96. } else { 64. })),
        );
    }
    content
}

fn scan_error_card(
    this: &Workbench,
    message: &str,
    disabled: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let retry = secondary_btn(
        t,
        "live-admin-storage-retry-scan",
        t.tr("Retry", "重试"),
        Some("RefreshIcon"),
        disabled,
        cx,
        |this, _, cx| this.scan_admin_storage(cx),
    )
    .h(px(28.))
    .px(px(10.))
    .text_size(px(t.ui))
    .mt(px(-2.))
    .flex_none();
    let text = col()
        .min_w_0()
        .flex_1()
        .gap(px(2.))
        .line_height(px(18.))
        .child(
            div()
                .text_size(px(t.ui))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-ink"))
                .child(t.setting("advanced.storage.scanFailed")),
        )
        .child(
            div()
                .text_size(px(t.ui - 0.5))
                .font_family(this.settings.code_family())
                .text_color(t.c("shell-ink"))
                .child(message.to_owned()),
        );
    card(t, false).p(px(12.)).child(
        row()
            .items_start()
            .gap(px(10.))
            .px(px(14.))
            .py(px(12.))
            .rounded(px(8.))
            .bg(t.c("danger-tint"))
            .child(icon("AlertCircleIcon", 16., t.c("danger")))
            .child(text)
            .child(retry),
    )
}

pub(super) fn render_storage_cleanup_section(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let narrow = this.settings.narrow_page;
    let branch = &this.live_admin.storage_cleanup;
    let busy = branch.is_busy();
    let scanning = branch.is_scanning();
    let cleaning = branch.is_cleaning();

    let available = this.live.is_some() && this.services_ready() && !this.is_remote_workspace();
    let can_rescan = !busy && available;
    let action = row()
        .id("live-admin-storage-scan")
        .role(Role::Button)
        .aria_label(SharedString::from(t.setting("advanced.storage.rescan")))
        .gap(px(4.))
        .h(px(24.))
        .px(px(8.))
        .rounded(px(6.))
        .text_color(t.c("shell-muted"))
        .text_size(px(t.ui - 1.))
        .font_weight(FontWeight::MEDIUM)
        .when(!can_rescan, |el| el.opacity(0.5))
        .when(can_rescan, |el| {
            el.cursor_pointer()
                .focusable()
                .tab_stop(true)
                .hover(|s| s.bg(t.c("shell-hover")))
                .on_click(cx.listener(|this, _, _, cx| this.scan_admin_storage(cx)))
        })
        .child(icon("RefreshIcon", 14., t.c("shell-muted")))
        .child(t.setting("advanced.storage.rescan"));
    let mut section = col().child(group_head(
        t,
        false,
        t.setting("storage.groups.space"),
        None,
        Some(action.into_any_element()),
    ));
    if !available {
        return section.child(scan_error_card(
            this,
            t.tr(
                "Connect the local service to scan storage.",
                "连接本机服务后可扫描存储空间。",
            ),
            true,
            cx,
        ));
    }

    if let Some(result) = branch
        .last_clean
        .as_ref()
        .filter(|result| result.partial_failure)
    {
        section = section.child(render_clean_result_banner(t, narrow, busy, result, cx));
    }

    if let Some(code) = branch.clean_error.as_deref() {
        section = section.child(banner(
            t,
            narrow,
            true,
            t.tr("Could not clean selected items", "未能清理所选项目"),
            Some(storage_error_message(code, t)),
            row()
                .gap(px(6.))
                .child(ghost_btn(
                    t,
                    "live-admin-storage-dismiss-clean-err",
                    t.tr("Dismiss", "关闭"),
                    cx,
                    |this, _, cx| {
                        this.live_admin.storage_cleanup.clean_error = None;
                        cx.notify();
                    },
                ))
                .child(secondary_btn(
                    t,
                    "live-admin-storage-rescan-clean-err",
                    t.tr("Rescan", "重新扫描"),
                    Some("RefreshIcon"),
                    busy,
                    cx,
                    |this, _, cx| this.scan_admin_storage(cx),
                )),
        ));
    }

    if branch.scan.is_some()
        && let Some(code) = branch.scan_error.as_deref()
    {
        section = section.child(banner(
            t,
            narrow,
            true,
            t.tr("Rescan failed", "重新扫描失败"),
            Some(storage_error_message(code, t)),
            row()
                .gap(px(6.))
                .child(ghost_btn(
                    t,
                    "live-admin-storage-dismiss-scan-err",
                    t.tr("Dismiss", "关闭"),
                    cx,
                    |this, _, cx| {
                        this.live_admin.storage_cleanup.scan_error = None;
                        cx.notify();
                    },
                ))
                .child(secondary_btn(
                    t,
                    "live-admin-storage-retry-scan-banner",
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    busy,
                    cx,
                    |this, _, cx| this.scan_admin_storage(cx),
                )),
        ));
    }

    if let Some(confirm) = branch.confirm.as_ref() {
        section = section.child(render_confirm_panel(t, narrow, busy, confirm, cx));
    }

    let body: AnyElement = match (&branch.scan, scanning, &branch.scan_error) {
        (None, true, _) => scan_placeholder(t).into_any_element(),
        (None, false, Some(code)) => scan_error_card(this,storage_error_message(code,t),busy,cx).into_any_element(),
        (None, false, None) => state_card(
            t,
            "HardDriveIcon",
            t.tr("Scan storage on demand", "按需扫描存储占用"),
            t.tr(
                "Scan local storage usage. Review the selected categories before confirming cleanup.",
                "扫描本机存储占用，选定并确认清理类别后再执行。",
            ),
            Some(
                secondary_btn(
                    t,
                    "live-admin-storage-start-scan",
                    t.tr("Scan storage", "开始扫描"),
                    Some("RefreshIcon"),
                    busy,
                    cx,
                    |this, _, cx| this.scan_admin_storage(cx),
                )
                .into_any_element(),
            ),
        )
        .into_any_element(),
        (Some(scan), _, _) => {
            let selectable_ids = branch.selectable_ids();
            let selected_ids = branch.selected_cleanable_ids();
            let (selected_bytes, _selected_files) = branch.selected_totals();
            let all_selected =
                !selectable_ids.is_empty() && selected_ids.len() == selectable_ids.len();

            let total_text = format_storage_bytes(scan.total_bytes);
            let cleanable_text = format_storage_bytes(scan.cleanable_bytes);
            let protected_text = format_storage_bytes(scan.protected_bytes);
            let summary = if let Some(last) = &branch.last_clean {
                if last.freed_bytes>0 {
                    t.setting("advanced.storage.lastCleaned").replace("{{freed}}",&format_storage_bytes(last.freed_bytes))
                } else {
                    t.setting("advanced.storage.lastCleanedZero").to_owned()
                }
            } else {
                t.setting("advanced.storage.summary").replace("{{cleanable}}",&cleanable_text).replace("{{protected}}",&protected_text)
            }.replace("{{total}}",&total_text);
            let clean_label = if cleaning {
                t.setting("advanced.storage.cleaning").to_owned()
            } else if !selected_ids.is_empty() {
                t.setting("advanced.storage.cleanSelected")
                    .replace("{{size}}",&format_storage_bytes(selected_bytes))
            } else {
                t.setting("advanced.storage.cleanButton").to_owned()
            };

            let mut header_controls = row().flex_wrap().gap(px(6.));
            if selectable_ids.len() > 1 {
                header_controls = header_controls.child(ghost_btn(
                    t,
                    "live-admin-storage-toggle-all",
                    if all_selected {
                        t.setting("advanced.storage.clearSelection")
                    } else {
                        t.setting("advanced.storage.selectAll")
                    },
                    cx,
                    |this, _, cx| this.toggle_admin_storage_all(cx),
                ));
            }
            header_controls = header_controls.child(danger_btn(
                t,
                "live-admin-storage-request-clean",
                &clean_label,
                false,
                busy || selected_ids.is_empty() || branch.confirm.is_some(),
                cx,
                |this, _, cx| this.request_confirm_admin_storage_clean(cx),
            ));

            let mut storage_card = card(t, false).child(setting_row(
                t,
                narrow,
                true,
                t.setting("advanced.storage.name"),
                Some(&summary),
                header_controls,
            ));

            for (idx, cat) in scan.categories.iter().enumerate() {
                storage_card = storage_card.child(render_category_row(
                    t,
                    narrow,
                    busy,
                    idx,
                    cat,
                    cat.is_selectable() && branch.selected.contains(&cat.id),
                    cx,
                ));
            }

            storage_card.into_any_element()
        }
    };

    section.child(body)
}

fn render_category_row(
    t: Theme,
    narrow: bool,
    busy: bool,
    idx: usize,
    cat: &StorageCategory,
    checked: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let selectable = cat.is_selectable();
    let cat_id = cat.id;
    let name = cat_id.name(t);
    let desc = cat_id.description(t);
    let reason = cat.disabled_reason.map(|r| disabled_reason_text(r, t));

    let leading: AnyElement = if cat.cleanable && !cat.protected && cat.disabled_reason.is_none() {
        render_checkbox(
            t,
            ("live-admin-storage-check", idx),
            checked,
            busy || !selectable,
            name,
            cx,
            move |this, _, cx| this.toggle_admin_storage_category(cat_id, cx),
        )
        .into_any_element()
    } else if cat.protected {
        div()
            .pt(px(2.))
            .child(icon("Shield01Icon", 16., t.c("control-on")))
            .into_any_element()
    } else {
        div()
            .pt(px(2.))
            .child(icon("InformationCircleIcon", 16., t.c("shell-faint")))
            .into_any_element()
    };

    let info = row()
        .flex_1()
        .min_w_0()
        .items_start()
        .gap(px(10.))
        .child(leading)
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .line_height(px(19.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if cat.cleanable || cat.protected {
                            t.c("shell-strong")
                        } else {
                            t.c("shell-ink")
                        })
                        .child(SharedString::from(name.to_owned())),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .line_height(px(17.))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(desc.to_owned())),
                )
                .when_some(reason, |el, note| {
                    el.child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .line_height(px(17.))
                            .text_color(t.c("shell-faint"))
                            .child(SharedString::from(note.to_owned())),
                    )
                }),
        );

    let is_unbound = matches!(
        cat.disabled_reason,
        Some(StorageDisabledReason::NoProcessLogDir | StorageDisabledReason::NoUpdaterOwner)
    );

    let mut right = row().flex_wrap().gap(px(8.));
    if cat.protected {
        right = right.child(status_pill(
            t,
            PillTone::Accent,
            t.tr("Protected · Not cleaned", "受保护 · 不清理"),
        ));
    } else if let Some(reason_code) = cat.disabled_reason {
        let (tone, badge) = match reason_code {
            StorageDisabledReason::Recording | StorageDisabledReason::NoOnlineIndexRebuild => {
                (PillTone::Warning, t.tr("Read-only", "只读"))
            }
            StorageDisabledReason::ProtectedHistory => (
                PillTone::Accent,
                t.tr("Protected · Not cleaned", "受保护 · 不清理"),
            ),
            StorageDisabledReason::NoProcessLogDir | StorageDisabledReason::NoUpdaterOwner => {
                (PillTone::Neutral, t.tr("Disabled", "已禁用"))
            }
        };
        right = right.child(status_pill(t, tone, badge));
    } else if !selectable {
        right = right.child(status_pill(
            t,
            PillTone::Neutral,
            t.tr("Nothing to clean", "无需清理"),
        ));
    }

    if cat.id == StorageCategoryId::SearchIndex && cat.cleanable {
        right = right.child(status_pill(
            t,
            PillTone::Accent,
            t.setting("advanced.storage.rebuildsBadge"),
        ));
    }

    if !is_unbound {
        if cat.bytes > 0 || cat.file_count > 0 {
            right = right.child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-faint"))
                    .child(SharedString::from(format_file_count(
                        cat.file_count,
                        cat.obsolete_file_count,
                        t,
                    ))),
            );
        }
        right = right.child(
            div()
                .text_size(px(t.ui - 0.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("shell-strong"))
                .child(SharedString::from(format_storage_bytes(cat.bytes))),
        );
    }

    let line = if narrow {
        col()
            .px(px(14.))
            .py(px(12.))
            .gap(px(8.))
            .child(info.w_full())
            .child(right)
    } else {
        row()
            .min_h(px(58.))
            .pl(px(16.))
            .pr(px(12.))
            .py(px(10.))
            .gap(px(12.))
            .justify_between()
            .child(info)
            .child(right.flex_shrink_0())
    };

    line.border_t_1().border_color(t.c("border-subtle"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn sample_scan_reply(revision: u64, cache_bytes: u64, cache_files: usize) -> Value {
        json!({
            "action": "storageScan",
            "revision": revision,
            "scan": {
                "scannedAt": 1_700_000_000_000u64,
                "totalBytes": cache_bytes + 4_096 + 8_192,
                "cleanableBytes": cache_bytes,
                "protectedBytes": 8_192,
                "unavailableBytes": 4_096,
                "categories": [
                    {
                        "id": "caches",
                        "bytes": cache_bytes,
                        "fileCount": cache_files,
                        "protected": false,
                        "cleanable": true,
                        "obsoleteFileCount": 0,
                        "disabledReason": null
                    },
                    {
                        "id": "rotatedLogs",
                        "bytes": 0,
                        "fileCount": 0,
                        "protected": false,
                        "cleanable": false,
                        "obsoleteFileCount": 0,
                        "disabledReason": "no_process_log_dir"
                    },
                    {
                        "id": "staleUpdates",
                        "bytes": 0,
                        "fileCount": 0,
                        "protected": false,
                        "cleanable": false,
                        "obsoleteFileCount": 0,
                        "disabledReason": "no_updater_owner"
                    },
                    {
                        "id": "searchIndex",
                        "bytes": 4_096,
                        "fileCount": 2,
                        "protected": false,
                        "cleanable": false,
                        "obsoleteFileCount": 1,
                        "disabledReason": "no_online_index_rebuild"
                    },
                    {
                        "id": "threads",
                        "bytes": 8_192,
                        "fileCount": 2,
                        "protected": true,
                        "cleanable": false,
                        "obsoleteFileCount": 0,
                        "disabledReason": "protected_history"
                    }
                ]
            }
        })
    }

    #[test]
    fn empty_files_require_manual_selection_even_if_cleanable() {
        let mut branch = StorageCleanupBranch::default();
        branch.begin_scan(0, 11);
        assert!(branch.receive_reply(0, 11, Ok(sample_scan_reply(1, 0, 3))));
        assert!(branch.selected_cleanable_ids().is_empty());
        assert!(branch.build_confirm_target(0).is_none());
        assert!(branch.toggle_category(StorageCategoryId::Caches));
        assert_eq!(branch.selected_totals(), (0, 3));
        assert!(branch.build_confirm_target(0).is_some());
        branch.begin_clean(0, 12);
        assert!(branch.cleaning_request(0, 12));
        assert!(!branch.cleaning_request(0, 11));
    }

    #[test]
    fn user_triggered_scan_selects_only_cleanable_caches_and_blocks_disabled_toggles() {
        let mut branch = StorageCleanupBranch::default();
        assert!(branch.scan.is_none());
        assert!(!branch.is_busy());

        branch.begin_scan(0, 7);
        assert!(branch.is_scanning());
        assert!(branch.receive_reply(0, 7, Ok(sample_scan_reply(1, 2_048, 4))));
        assert!(!branch.is_busy());
        assert_eq!(branch.revision, 1);
        assert_eq!(
            branch.selected_cleanable_ids(),
            vec![StorageCategoryId::Caches]
        );
        assert_eq!(branch.selected_totals(), (2_048, 4));

        // Disabled and protected categories can never be toggled into selection.
        for disallowed in [
            StorageCategoryId::RotatedLogs,
            StorageCategoryId::StaleUpdates,
            StorageCategoryId::SearchIndex,
            StorageCategoryId::Threads,
        ] {
            assert!(!branch.toggle_category(disallowed));
        }
        assert_eq!(
            branch.selected_cleanable_ids(),
            vec![StorageCategoryId::Caches]
        );

        // Unchecking caches clears confirmation target; mismatched row or revision fails verification.
        let target = branch.build_confirm_target(0).expect("confirm target");
        assert!(branch.verify_confirm(0, &target));
        assert!(!branch.verify_confirm(1, &target));
        branch.confirm = Some(target.clone());
        assert!(branch.toggle_category(StorageCategoryId::Caches));
        assert!(branch.confirm.is_none());
        assert!(!branch.verify_confirm(0, &target));
        assert!(branch.build_confirm_target(0).is_none());
    }

    #[test]
    fn journal_and_online_rebuild_require_live_scan_and_confirmation() {
        let mut branch = StorageCleanupBranch::default();
        branch.begin_scan(0, 7);
        let mut owned = sample_scan_reply(2, 2048, 4);
        let scan = &mut owned["scan"];
        scan["cleanableBytes"] = json!(6400);
        scan["unavailableBytes"] = json!(0);
        scan["totalBytes"] = json!(14592);
        let categories = &mut scan["categories"];
        for index in [1usize, 3] {
            categories[index]["cleanable"] = json!(true);
            categories[index]["disabledReason"] = Value::Null;
        }
        categories[1]["bytes"] = json!(256);
        categories[1]["fileCount"] = json!(1);
        assert!(branch.receive_reply(0, 7, Ok(owned)));
        let selected = branch.build_confirm_target(0).unwrap();
        assert_eq!(
            selected.categories,
            vec![
                StorageCategoryId::Caches,
                StorageCategoryId::RotatedLogs,
                StorageCategoryId::SearchIndex
            ]
        );
        assert_eq!(
            (selected.expected_bytes, selected.expected_files),
            (6400, 7)
        );
        assert!(branch.verify_confirm(0, &selected));
        assert!(branch.toggle_category(StorageCategoryId::SearchIndex));
        assert!(!branch.verify_confirm(0, &selected));
        assert_eq!(branch.selected_totals(), (2304, 5));
        assert!(!branch.toggle_category(StorageCategoryId::Threads));
        assert!(!branch.toggle_category(StorageCategoryId::StaleUpdates));
        branch.begin_scan(0, 8);
        assert!(branch.receive_reply(0, 8, Ok(sample_scan_reply(3, 2048, 4))));
        assert_eq!(
            branch.selected_cleanable_ids(),
            vec![StorageCategoryId::Caches]
        );
    }

    #[test]
    fn clean_reply_handles_full_success_partial_failure_and_preserves_scan_on_error() {
        let mut branch = StorageCleanupBranch::default();
        branch.begin_scan(0, 1);
        assert!(branch.receive_reply(0, 1, Ok(sample_scan_reply(1, 2_048, 4))));

        // Partial failure keeps category selected when remaining bytes exist.
        branch.begin_clean(0, 2);
        assert!(branch.is_cleaning());
        assert!(branch.receive_reply(
            0,
            2,
            Ok(json!({
                "action": "storageClean",
                "revision": 2,
                "result": {
                    "freedBytes": 1_024,
                    "removedFiles": 2,
                    "partialFailure": true,
                    "items": [{
                        "id": "caches",
                        "afterBytes": 1_024,
                        "ok": false,
                        "partial": false,
                        "errorCode": "permission_denied"
                    }]
                },
                "scan": sample_scan_reply(2, 1_024, 2)["scan"].clone()
            })),
        ));
        assert_eq!(branch.revision, 2);
        assert!(
            branch
                .last_clean
                .as_ref()
                .is_some_and(|r| r.partial_failure)
        );
        assert_eq!(
            branch.selected_cleanable_ids(),
            vec![StorageCategoryId::Caches]
        );

        // Conflict error clears pending confirm and preserves loaded scan.
        let target = branch.build_confirm_target(0).expect("target");
        branch.confirm = Some(target);
        branch.begin_clean(0, 3);
        assert!(branch.receive_reply(0, 3, Err("conflict".to_owned())));
        assert!(branch.confirm.is_none());
        assert_eq!(branch.clean_error.as_deref(), Some("conflict"));
        assert!(branch.scan.is_some());

        // Full cleanup clears selection and records zero remaining cleanable bytes.
        branch.begin_clean(0, 4);
        assert!(branch.receive_reply(
            0,
            4,
            Ok(json!({
                "action": "storageClean",
                "revision": 3,
                "result": {
                    "freedBytes": 1_024,
                    "removedFiles": 2,
                    "partialFailure": false,
                    "items": [{
                        "id": "caches",
                        "afterBytes": 0,
                        "ok": true,
                        "partial": false,
                        "errorCode": null
                    }]
                },
                "scan": sample_scan_reply(3, 0, 0)["scan"].clone()
            })),
        ));
        assert_eq!(branch.revision, 3);
        assert!(branch.selected_cleanable_ids().is_empty());
        assert!(
            branch
                .last_clean
                .as_ref()
                .is_some_and(|r| !r.partial_failure)
        );
        assert!(branch.clean_error.is_none());

        // Rescan failure keeps previously loaded scan visible.
        branch.begin_scan(0, 5);
        assert!(branch.receive_reply(0, 5, Err("request_failed".to_owned())));
        assert!(branch.scan.is_some());
        assert_eq!(branch.scan_error.as_deref(), Some("request_failed"));
    }

    #[test]
    fn formats_storage_bytes_compactly() {
        assert_eq!(format_storage_bytes(0), "0 B");
        assert_eq!(format_storage_bytes(512), "512 B");
        assert_eq!(format_storage_bytes(1_536), "1.5 KB");
        assert_eq!(format_storage_bytes(120 * 1024), "120 KB");
        assert_eq!(format_storage_bytes(5 * 1024 * 1024 / 2), "2.5 MB");
        assert_eq!(format_storage_bytes(1_073_741_824), "1.00 GB");
    }
}
