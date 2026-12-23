//! Memory settings share one layout across the local host and isolated preview.
mod entry;
mod import;
mod list;
mod providers;

use gpui::{
    AnyElement, Context, Div, FontWeight, MouseButton, SharedString, Window, div, prelude::*, px,
};
use gpui_component::input::{Input, Textarea};

use crate::{
    Workbench,
    memory_live::{
        ForgottenNotice, MemoryBackendStatus, MemoryEntry, MemoryLayerState, MemoryLayerStatus,
        MemoryOverview, MemoryScope, MemoryView, error_label, format_memory_timestamp,
    },
    ui::{Theme, col, icon, row},
};

use super::controls::{
    PillTone, card, danger_btn, empty_state_card, ghost_btn, group_head, inline_select_menu,
    page_header, primary_btn, secondary_btn, select_trigger, setting_row, status_pill, switch_btn,
};

struct DetailViewArgs {
    scope: MemoryScope,
    entry_id: String,
    entry: Option<std::sync::Arc<MemoryEntry>>,
    loading: bool,
    error: Option<String>,
}

fn writer_label(this: &Workbench, entry: &MemoryEntry, t: Theme) -> String {
    let Some(agent_id) = entry.source_agent_id.as_deref() else {
        if entry.is_plugin_source() {
            return t.tr("Plugin", "插件").to_owned();
        }
        return t.setting("memory.you").to_owned();
    };
    this.live
        .as_ref()
        .and_then(|live| live.agents().iter().find(|a| a.id == agent_id))
        .map_or_else(|| agent_id.to_owned(), |a| a.name.clone())
}

fn error_banner(t: Theme, message: &str, retry: Option<AnyElement>) -> Div {
    row()
        .mt(px(10.))
        .px(px(12.))
        .py(px(10.))
        .gap(px(10.))
        .rounded(px(9.))
        .bg(t.c("danger-tint"))
        .border_1()
        .border_color(t.c("danger-border"))
        .justify_between()
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(8.))
                .child(icon("Alert02Icon", 15., t.c("danger")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 0.5))
                        .line_height(px(18.))
                        .text_color(t.c("danger"))
                        .child(SharedString::from(message.to_owned())),
                ),
        )
        .when_some(retry, |el, btn| el.child(div().flex_shrink_0().child(btn)))
}

impl Workbench {
    pub(crate) fn render_live_memory_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.ensure_live_memory_inputs(window, cx);
        self.ensure_live_memory_loaded(cx);

        let t = self.theme;
        if self.live.is_some() && !self.services_ready() {
            let retry = secondary_btn(
                t,
                "live-memory-reconnect",
                t.tr("Retry", "重试"),
                Some("RefreshIcon"),
                cx,
                |this, window, cx| {
                    if this.services_ready() {
                        this.refresh_live_memory(cx);
                    } else {
                        this.retry_live(this.active, window, cx);
                    }
                },
            )
            .into_any_element();
            return col()
                .child(page_header(
                    t,
                    t.setting("sections.memory"),
                    t.setting("pages.memory"),
                ))
                .child(empty_state_card(
                    t,
                    "Notebook01Icon",
                    t.tr("Connecting to local host", "正在连接本机主机"),
                    t.tr(
                        "Memory requires a live connection to the local host.",
                        "记忆管理需要连接到本机主机后才能读取真实数据。",
                    ),
                    Some(retry),
                ));
        }

        let Some(overview) = self.live_memory.overview.clone() else {
            return self.render_live_memory_bootstrap(cx);
        };

        match self.live_memory.view.clone() {
            MemoryView::List => self.render_live_memory_list(&overview, cx),
            MemoryView::Detail {
                scope,
                entry_id,
                entry,
                loading,
                error,
            } => self.render_live_memory_detail(
                &overview,
                DetailViewArgs {
                    scope,
                    entry_id,
                    entry,
                    loading,
                    error,
                },
                cx,
            ),
            MemoryView::Editor {
                scope, entry_id, ..
            } => self.render_live_memory_editor(&overview, scope, entry_id, cx),
        }
    }
}
