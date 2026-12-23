//! The Update page displays the same local extension snapshot as Marketplace.
//! Reading a snapshot never triggers a registry check or an installation.
use crate::{
    Page, Workbench,
    catalog::{InstalledFilter, MarketSpace, MarketSubView},
    market_live::market_error_label,
    settings::controls::{card, secondary_btn},
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, FontWeight, Stateful, Window, div, prelude::*, px};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;

const MAX_UPDATE_ITEMS: usize = 200;

#[derive(Debug, Default, Deserialize)]
struct KindCounts {
    updates: usize,
    attention: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct ExtensionUpdateItem {
    key: String,
    kind: String,
    id: String,
    title: String,
    #[serde(default)]
    current_version: Option<String>,
    #[serde(default)]
    next_version: Option<String>,
    #[serde(default)]
    needs_review: bool,
    #[serde(default)]
    deferred: bool,
    #[serde(default)]
    batch_eligible: bool,
}

impl ExtensionUpdateItem {
    fn valid(&self) -> bool {
        !self.key.is_empty()
            && self.key.len() <= 240
            && !self.key.contains(char::is_control)
            && matches!(
                self.kind.as_str(),
                "plugin" | "native" | "skill" | "mcp" | "workflow" | "theme"
            )
            && !self.id.is_empty()
            && self.id.len() <= 220
            && !self.id.contains(char::is_control)
            && !self.title.is_empty()
            && self.title.chars().count() <= 140
            && !self.title.contains(char::is_control)
            && self
                .current_version
                .as_deref()
                .is_none_or(|v| v.len() <= 120 && !v.contains(char::is_control))
            && self
                .next_version
                .as_deref()
                .is_none_or(|v| v.len() <= 120 && !v.contains(char::is_control))
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Summary {
    available: usize,
    review: usize,
    deferred: usize,
    failed: bool,
    names: String,
    by_kind: HashMap<String, KindCounts>,
    #[serde(default)]
    inventory: super::installed::Inventory,
    #[serde(default)]
    updates: Vec<ExtensionUpdateItem>,
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct BatchUpdateCounts {
    #[serde(default)]
    updated: usize,
    #[serde(default)]
    deferred: usize,
    #[serde(default)]
    needs_review: usize,
    #[serde(default)]
    failed: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BatchUpdateReply {
    #[serde(default)]
    counts: BatchUpdateCounts,
    #[serde(default)]
    failed_names: Vec<String>,
    #[serde(default)]
    summary: Option<Value>,
}

fn format_batch_update_notice(
    counts: &BatchUpdateCounts,
    failed_names: &[String],
    t: Theme,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if counts.updated > 0 {
        parts.push(if t.zh {
            format!("已更新 {} 项扩展", counts.updated)
        } else if counts.updated == 1 {
            "Updated 1 extension".to_owned()
        } else {
            format!("Updated {} extensions", counts.updated)
        });
    }
    if counts.deferred > 0 {
        parts.push(if t.zh {
            format!("{} 项将在断开连接后自动更新", counts.deferred)
        } else if counts.deferred == 1 {
            "1 queued after disconnect".to_owned()
        } else {
            format!("{} queued after disconnect", counts.deferred)
        });
    }
    if counts.needs_review > 0 {
        parts.push(if t.zh {
            format!("{} 项需手动审核", counts.needs_review)
        } else if counts.needs_review == 1 {
            "1 needs review".to_owned()
        } else {
            format!("{} need review", counts.needs_review)
        });
    }
    if counts.failed > 0 {
        let names = failed_names
            .iter()
            .filter(|n| !n.is_empty() && !n.contains(char::is_control))
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(if !names.is_empty() {
            if t.zh {
                format!("{} 项失败（{names}）", counts.failed)
            } else {
                format!("{} failed ({names})", counts.failed)
            }
        } else if t.zh {
            format!("{} 项更新失败", counts.failed)
        } else {
            format!("{} failed", counts.failed)
        });
    }
    if parts.is_empty() {
        t.tr(
            "All extensions are already up to date.",
            "所有扩展均已是最新版本。",
        )
        .to_owned()
    } else {
        parts.join(" · ")
    }
}

#[derive(PartialEq, Eq, Debug)]
enum Signal {
    Review,
    Available,
    Current,
}

impl Signal {
    fn render(&self, t: Theme) -> Div {
        match self {
            Self::Current => row().child(icon("Tick02Icon", 14., t.c("success"))),
            Self::Review | Self::Available => {
                div()
                    .size(px(6.))
                    .rounded_full()
                    .bg(t.c(if *self == Self::Review {
                        "warning"
                    } else {
                        "info"
                    }))
            }
        }
    }
}

impl Summary {
    fn from_reply(result: &Result<Value, String>) -> Self {
        result
            .as_ref()
            .ok()
            .and_then(|v| serde_json::from_value::<Self>(v.clone()).ok())
            .filter(|s| {
                s.names.chars().count() <= 370
                    && !s.names.contains(char::is_control)
                    && s.inventory.valid()
                    && s.updates.len() <= MAX_UPDATE_ITEMS
                    && s.updates.iter().all(ExtensionUpdateItem::valid)
            })
            .unwrap_or_else(|| Self {
                failed: true,
                ..Default::default()
            })
    }

    fn signal(&self) -> Option<Signal> {
        if self.review > 0 || self.failed {
            Some(Signal::Review)
        } else if self.available > 0 {
            Some(Signal::Available)
        } else if self.deferred > 0 {
            None
        } else {
            Some(Signal::Current)
        }
    }

    fn title(&self, t: Theme) -> String {
        let mut text = match (self.review, self.available, t.zh) {
            (0, 0, _) if self.failed => String::new(),
            (0, 0, true) if self.deferred > 0 => {
                format!("{} 项更新将在断开连接后自动安装", self.deferred)
            }
            (0, 0, false) if self.deferred == 1 => "1 update queued after disconnect".to_owned(),
            (0, 0, false) if self.deferred > 1 => {
                format!("{} updates queued after disconnect", self.deferred)
            }
            (0, 0, _) => t
                .tr("All extensions up to date", "所有扩展均为最新版本")
                .to_owned(),
            (0, n, true) => format!("有 {n} 项更新可用"),
            (n, 0, true) => format!("有 {n} 项需要审核处理"),
            (n, m, true) => format!("{n} 项待审核 · {m} 项可更新"),
            (0, n, false) => format!("{n} update{} available", if n == 1 { "" } else { "s" }),
            (1, 0, false) => "1 extension needs review".to_owned(),
            (n, 0, false) => format!("{n} extensions need review"),
            (n, m, false) => format!(
                "{n} need{} review · {m} update{} available",
                if n == 1 { "s" } else { "" },
                if m == 1 { "" } else { "s" }
            ),
        };
        if self.failed {
            if !text.is_empty() {
                text.push_str(" · ");
            }
            text.push_str(t.setting("about.updates.failed"));
        }
        text
    }
}

#[derive(Default)]
pub(crate) struct State {
    summary: Option<Summary>,
    pending: Option<u32>,
    batch_pending: Option<u32>,
    epoch: Option<usize>,
    checking: bool,
    updating_all: bool,
}

impl State {
    pub(super) fn inventory(&self) -> Option<&super::installed::Inventory> {
        self.summary.as_ref().map(|s| &s.inventory)
    }

    pub(crate) fn checking(&self) -> bool {
        self.checking
    }

    pub(crate) fn updating_all(&self) -> bool {
        self.updating_all
    }

    pub(crate) fn has_native_update_item(&self) -> bool {
        self.summary
            .as_ref()
            .is_some_and(|summary| summary.updates.iter().any(|item| item.kind == "native"))
    }

    pub(crate) fn validated_updates_value(&self) -> Value {
        self.summary
            .as_ref()
            .and_then(|summary| serde_json::to_value(&summary.updates).ok())
            .unwrap_or_else(|| Value::Array(Vec::new()))
    }

    pub(crate) fn ready_updates_count(&self) -> usize {
        self.summary
            .as_ref()
            .map_or(0, |summary| summary.available + summary.review)
    }

    pub(crate) fn has_any_updates_or_review(&self) -> bool {
        self.summary.as_ref().is_some_and(|summary| {
            summary.available > 0
                || summary.review > 0
                || summary.deferred > 0
                || !summary.updates.is_empty()
        })
    }

    pub(crate) fn summary_failed(&self) -> bool {
        self.summary.as_ref().is_some_and(|summary| summary.failed)
    }

    pub(crate) fn invalidate(&mut self) {
        self.epoch = None;
    }

    pub(crate) fn indicator(&self, filter: InstalledFilter, t: Theme) -> Option<Div> {
        let summary = self.summary.as_ref()?;
        let key = match filter {
            InstalledFilter::All => return None,
            InstalledFilter::Plugins => "plugins",
            InstalledFilter::Skills => "skills",
            InstalledFilter::Mcp => "mcp",
            InstalledFilter::Workflows => "workflows",
            InstalledFilter::Themes => "themes",
        };
        let count = summary.by_kind.get(key)?;
        if count.attention > 0 {
            Some(
                div()
                    .text_size(px(11.))
                    .text_color(t.c("warning"))
                    .child(count.attention.to_string()),
            )
        } else if count.updates > 0 {
            Some(Signal::Available.render(t))
        } else {
            None
        }
    }
}

impl Workbench {
    pub(crate) fn ensure_extension_status(&mut self, cx: &mut Context<Self>) {
        let state = &self.live_settings.system.extensions;
        if state.epoch != Some(self.settings.scroll_epoch) && state.pending.is_none() {
            self.request_extension_summary(false, cx);
        }
    }

    fn request_extension_summary(&mut self, check: bool, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.is_remote_workspace()
            || self.live_settings.system.extensions.checking()
        {
            return;
        }
        let action = if check {
            "checkExtensionUpdates"
        } else {
            "extensionStatus"
        };
        let token = self.send_service("settings", self.active, json!({"action":action}), cx);
        let state = &mut self.live_settings.system.extensions;
        state.epoch = Some(self.settings.scroll_epoch);
        state.pending = token;
        state.checking = check && token.is_some();
        if token.is_none() {
            state.summary = Some(Summary {
                failed: true,
                ..Default::default()
            });
        }
        cx.notify();
    }

    pub(crate) fn request_update_all_extensions(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.is_remote_workspace()
            || self.live_settings.system.extensions.checking()
            || self.live_settings.system.extensions.updating_all()
        {
            return;
        }
        let token = self.send_service(
            "settings",
            self.active,
            json!({"action": "updateAllExtensions"}),
            cx,
        );
        let state = &mut self.live_settings.system.extensions;
        state.batch_pending = token;
        state.updating_all = token.is_some();
        if token.is_none() {
            self.notice(market_error_label("request_failed", self.theme), cx);
        }
        cx.notify();
    }

    pub(crate) fn refresh_market_updates(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.is_remote_workspace() {
            self.request_live_market_overview(cx);
            cx.notify();
            return;
        }
        self.check_installed_updates(cx);
        self.request_live_market_overview(cx);
        self.refresh_market_nativeext(false, cx);
        cx.notify();
    }

    pub(super) fn receive_extension_summary(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let state = &mut self.live_settings.system.extensions;
        if state.batch_pending == Some(token) {
            state.batch_pending = None;
            state.updating_all = false;
            match result {
                Ok(val) => match serde_json::from_value::<BatchUpdateReply>(val.clone()) {
                    Ok(reply) => {
                        if let Some(summary_val) = reply.summary {
                            state.summary = Some(Summary::from_reply(&Ok(summary_val)));
                        } else {
                            state.invalidate();
                        }
                        let msg = format_batch_update_notice(
                            &reply.counts,
                            &reply.failed_names,
                            self.theme,
                        );
                        self.notice(msg, cx);
                        if !self.is_remote_workspace() {
                            self.request_live_market_overview(cx);
                            self.refresh_market_nativeext(false, cx);
                            self.refresh_native_themes(cx);
                        }
                    }
                    Err(_) => {
                        self.notice(market_error_label("request_failed", self.theme), cx);
                    }
                },
                Err(code) => {
                    self.notice(market_error_label(code, self.theme), cx);
                }
            }
            cx.notify();
            return true;
        }
        if state.pending != Some(token) {
            return false;
        }
        let check = std::mem::take(&mut state.checking);
        state.pending = None;
        state.summary = Some(Summary::from_reply(result));
        if check && self.page == Page::Marketplace && !self.is_remote_workspace() {
            self.request_live_market_overview(cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn has_fleet_updates_page(&self) -> bool {
        self.live.is_some()
            && !self.is_remote_workspace()
            && self
                .live_hosts
                .snapshot
                .as_ref()
                .is_some_and(|s| s.hosts.iter().any(|h| !h.is_removed()))
    }

    pub(crate) fn check_installed_updates(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || self.is_remote_workspace() || !self.services_ready() {
            return;
        }
        if !self.live_settings.system.desktop_update.checking() {
            self.check_desktop_update(cx);
        }
        if self.has_fleet_updates_page() && !self.live_settings.system.fleet.checking() {
            self.check_fleet_updates(cx);
        }
        if self.live_settings.agents_action_token.is_none() {
            self.run_live_agent_action("checkUpdates", json!({"action":"agentCheckUpdates"}), cx);
        }
        if !self.live_settings.system.extensions.checking() {
            self.request_extension_summary(true, cx);
        }
        self.check_browser_update(cx);
    }

    fn show_installed_extensions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings(window, cx);
        self.catalog.market_view = MarketSubView::Directory;
        self.catalog.market_space = MarketSpace::Installed;
        self.catalog.installed_filter = InstalledFilter::All;
        if let Some(query) = &self.catalog.inputs.market_search {
            query.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.navigate(Page::Marketplace, window, cx);
        if self.live.is_some() && self.page == Page::Marketplace {
            self.ensure_live_market_loaded(cx);
            self.live_market.active_detail = None;
            self.live_market.expanded_section = None;
            self.live_market.space = Some(MarketSpace::Installed);
            self.live_market.installed_filter = Some(InstalledFilter::All);
        }
        cx.notify();
    }

    pub(crate) fn render_extension_summary(&self, settings: bool, cx: &mut Context<Self>) -> Div {
        let state = &self.live_settings.system.extensions;
        let t = self.theme;
        let summary = if self.is_remote_workspace() {
            None
        } else {
            state.summary.as_ref()
        };
        let busy = (state.checking() || state.updating_all()) && !self.is_remote_workspace();
        let title = if state.updating_all() && !self.is_remote_workspace() {
            t.tr("Updating extensions…", "正在更新扩展…").to_owned()
        } else if busy {
            t.setting("about.updates.checking").to_owned()
        } else {
            summary
                .map(|s| s.title(t))
                .unwrap_or_else(|| t.setting("about.updates.notChecked").to_owned())
        };
        let signal = summary.filter(|_| !busy).and_then(Summary::signal);
        let body = summary
            .filter(|s| !s.names.is_empty() && !busy)
            .map(|s| s.names.clone())
            .unwrap_or_else(|| {
                t.tr(
                    "Plugins, skills, servers, workflows, and themes are managed in Marketplace.",
                    "插件、技能、服务、工作流与主题统一在市场中管理。",
                )
                .to_owned()
            });
        let narrow = settings && self.settings.row_state().narrow;
        let label = col()
            .min_w_0()
            .when(narrow, |e| e.w_full())
            .when(!narrow, |e| e.flex_1())
            .child(
                row()
                    .gap(px(6.))
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .line_height(px(20.))
                    .text_color(t.c("shell-strong"))
                    .when_some(signal, |e, signal| e.child(signal.render(t)))
                    .child(title.clone()),
            )
            .child(
                div()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(16.))
                    .text_color(t.c("shell-muted"))
                    .child(body),
            );
        let button: Stateful<Div> = if settings {
            secondary_btn(
                t,
                "updates-open-marketplace",
                t.tr("View in Marketplace", "在市场中查看"),
                None,
                cx,
                Self::show_installed_extensions,
            )
            .child(icon("ArrowRight01Icon", 13., t.c("shell-muted")))
        } else {
            secondary_btn(
                t,
                "market-check-extensions",
                if busy {
                    t.tr("Checking…", "正在检查…")
                } else {
                    t.tr("Check for updates", "检查更新")
                },
                None,
                cx,
                |this, _, cx| this.request_extension_summary(true, cx),
            )
            .when(busy, |e| e.opacity(0.6).cursor_default())
        };
        let id = if settings {
            "updates-marketplace"
        } else {
            "market-installed-updates"
        };
        let line = if narrow {
            col().py(px(12.)).px(px(14.)).gap(px(10.))
        } else {
            row()
                .min_h(px(60.))
                .py(px(10.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(24.))
                .justify_between()
        };
        let line = line
            .id(id)
            .child(label)
            .child(row().flex_shrink_0().child(button.h(px(26.)).px(px(8.))));
        card(t, false).child(if settings {
            self.settings.row_state().apply(line, id, t, true, &title)
        } else {
            line
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn marketplace_failures_are_not_rendered_as_current() {
        for result in [
            Err("request_failed".to_owned()),
            Ok(json!({})),
            Ok(
                json!({"available":0,"review":0,"deferred":0,"names":"bad\nlabel","failed":false,"byKind":{}}),
            ),
            Ok(json!({
                "available": 1,
                "review": 0,
                "deferred": 0,
                "names": "Bad",
                "failed": false,
                "byKind": {},
                "updates": [{
                    "key": "skill:bad\nid",
                    "kind": "skill",
                    "id": "bad",
                    "title": "Bad",
                    "batchEligible": true
                }]
            })),
        ] {
            let summary = Summary::from_reply(&result);
            assert!(summary.failed);
            assert_eq!(summary.signal(), Some(Signal::Review));
            assert_eq!(
                summary.title(theme(false)),
                theme(false).setting("about.updates.failed")
            );
        }
    }

    #[test]
    fn marketplace_summary_distinguishes_pending_review_and_deferred_work() {
        let mut summary = Summary::default();
        assert_eq!(summary.signal(), Some(Signal::Current));
        summary.deferred = 1;
        assert_eq!(summary.signal(), None);
        assert_eq!(
            summary.title(theme(false)),
            "1 update queued after disconnect"
        );
        summary.available = 2;
        assert_eq!(summary.signal(), Some(Signal::Available));
        summary.review = 1;
        assert_eq!(summary.signal(), Some(Signal::Review));
        assert_eq!(
            summary.title(theme(false)),
            "1 needs review · 2 updates available"
        );
        assert_eq!(summary.title(theme(true)), "1 项待审核 · 2 项可更新");
    }

    #[test]
    fn summary_parses_multi_kind_update_items_and_formats_batch_notice() {
        let reply = json!({
            "available": 3,
            "review": 1,
            "deferred": 1,
            "names": "Remote Desktop, Alpha Skill",
            "failed": false,
            "byKind": {
                "plugins": { "updates": 1, "attention": 0 },
                "skills": { "updates": 1, "attention": 0 },
                "workflows": { "updates": 0, "attention": 1 },
                "themes": { "updates": 1, "attention": 0 }
            },
            "updates": [
                {
                    "key": "native:sh.kettu.remote-desktop",
                    "kind": "native",
                    "id": "sh.kettu.remote-desktop",
                    "title": "Remote Desktop",
                    "currentVersion": "1.0.0",
                    "nextVersion": "1.1.0",
                    "needsReview": false,
                    "deferred": true,
                    "batchEligible": false
                },
                {
                    "key": "skill:kettu:abc",
                    "kind": "skill",
                    "id": "kettu:abc",
                    "title": "Alpha Skill",
                    "currentVersion": "1.0.0",
                    "nextVersion": "1.2.0",
                    "needsReview": false,
                    "deferred": false,
                    "batchEligible": true
                },
                {
                    "key": "workflow:wf-1",
                    "kind": "workflow",
                    "id": "wf-1",
                    "title": "Deploy",
                    "currentVersion": "1.0.0",
                    "nextVersion": "2.0.0",
                    "needsReview": true,
                    "deferred": false,
                    "batchEligible": false
                }
            ]
        });
        let summary = Summary::from_reply(&Ok(reply));
        assert!(!summary.failed);
        assert_eq!(summary.updates.len(), 3);
        assert_eq!(summary.updates[0].kind, "native");
        assert!(summary.updates[0].deferred);
        assert!(summary.updates[1].batch_eligible);
        assert!(summary.updates[2].needs_review);

        let counts = BatchUpdateCounts {
            updated: 2,
            deferred: 1,
            needs_review: 1,
            failed: 0,
        };
        assert_eq!(
            format_batch_update_notice(&counts, &[], theme(false)),
            "Updated 2 extensions · 1 queued after disconnect · 1 needs review"
        );
        assert_eq!(
            format_batch_update_notice(&counts, &[], theme(true)),
            "已更新 2 项扩展 · 1 项将在断开连接后自动更新 · 1 项需手动审核"
        );
    }
}
