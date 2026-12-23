//! Integration capabilities checklist for Settings > Agents > [Agent],
//! driven directly by the host's `@shared/harness-capabilities` projection.
use super::*;
use crate::settings_live::{LiveAgentPanel, LiveHarnessCapability, LiveHarnessCapabilitySummary};

fn item_key(id: &str) -> Option<&'static str> {
    match id {
        "steering" => Some("agents.capabilities.items.steering"),
        "rewind" => Some("agents.capabilities.items.rewind"),
        "fileRewind" => Some("agents.capabilities.items.fileRewind"),
        "fork" => Some("agents.capabilities.items.fork"),
        "imageInput" => Some("agents.capabilities.items.imageInput"),
        "mcp" => Some("agents.capabilities.items.mcp"),
        "additionalDirectories" => Some("agents.capabilities.items.additionalDirectories"),
        "contextBreakdown" => Some("agents.capabilities.items.contextBreakdown"),
        "usageHistory" => Some("agents.capabilities.items.usageHistory"),
        "planLimits" => Some("agents.capabilities.items.planLimits"),
        "sideChat" => Some("agents.capabilities.items.sideChat"),
        "workflowsAndRoutines" => Some("agents.capabilities.items.workflowsAndRoutines"),
        _ => None,
    }
}

fn status_key(status: &str) -> &'static str {
    match status {
        "supported" => "agents.capabilities.status.supported",
        "partial" => "agents.capabilities.status.partial",
        _ => "agents.capabilities.status.unavailable",
    }
}

fn reason_key(reason: &str) -> Option<&'static str> {
    match reason {
        "upstream" => Some("agents.capabilities.reason.upstream"),
        "kettu" => Some("agents.capabilities.reason.kettu"),
        _ => None,
    }
}

fn note_key(note: &str) -> Option<&'static str> {
    match note {
        "acpNoForkAtMessage" => Some("agents.capabilities.notes.acpNoForkAtMessage"),
        "acpNoRewind" => Some("agents.capabilities.notes.acpNoRewind"),
        "acpStdioAlwaysHttpDepends" => Some("agents.capabilities.notes.acpStdioAlwaysHttpDepends"),
        "acpStdioOnlyNoHttp" => Some("agents.capabilities.notes.acpStdioOnlyNoHttp"),
        "agyForkHistoryFallback" => Some("agents.capabilities.notes.agyForkHistoryFallback"),
        "agyForkMinVersion" => Some("agents.capabilities.notes.agyForkMinVersion"),
        "agyRewindMinVersion" => Some("agents.capabilities.notes.agyRewindMinVersion"),
        "agyRewindViaFork" => Some("agents.capabilities.notes.agyRewindViaFork"),
        "clineModelRequestsOnly" => Some("agents.capabilities.notes.clineModelRequestsOnly"),
        "clineSdkOnly" => Some("agents.capabilities.notes.clineSdkOnly"),
        "codexEstimatesOnly" => Some("agents.capabilities.notes.codexEstimatesOnly"),
        "codexPaginatedThreadsOnly" => Some("agents.capabilities.notes.codexPaginatedThreadsOnly"),
        "deepseekBalanceOnly" => Some("agents.capabilities.notes.deepseekBalanceOnly"),
        "dependsOnAcpAdapter" => Some("agents.capabilities.notes.dependsOnAcpAdapter"),
        "limitsAdministratorManaged" => {
            Some("agents.capabilities.notes.limitsAdministratorManaged")
        }
        "limitsHarnessDoesNotOffer" => Some("agents.capabilities.notes.limitsHarnessDoesNotOffer"),
        "limitsModelProviderManaged" => {
            Some("agents.capabilities.notes.limitsModelProviderManaged")
        }
        "limitsNotYetSupported" => Some("agents.capabilities.notes.limitsNotYetSupported"),
        "limitsVendorDisallows" => Some("agents.capabilities.notes.limitsVendorDisallows"),
        "noSilentSessionDelete" => Some("agents.capabilities.notes.noSilentSessionDelete"),
        "piExtensionRequired" => Some("agents.capabilities.notes.piExtensionRequired"),
        "sideChatHiddenCopyOnly" => Some("agents.capabilities.notes.sideChatHiddenCopyOnly"),
        "zcodeMcpMinVersion" => Some("agents.capabilities.notes.zcodeMcpMinVersion"),
        _ => None,
    }
}

fn summarize_capabilities(
    items: &[LiveHarnessCapability],
    provided: Option<&LiveHarnessCapabilitySummary>,
) -> LiveHarnessCapabilitySummary {
    if let Some(summary) = provided {
        return summary.clone();
    }
    let mut supported = 0;
    let mut partial = 0;
    let mut unavailable = 0;
    for item in items {
        match item.status.as_str() {
            "supported" => supported += 1,
            "partial" => partial += 1,
            _ => unavailable += 1,
        }
    }
    LiveHarnessCapabilitySummary {
        supported,
        partial,
        unavailable,
        total: items.len(),
    }
}

fn summary_text(summary: &LiveHarnessCapabilitySummary, t: Theme) -> String {
    if summary.partial > 0 {
        t.setting("agents.capabilities.summary")
            .replace("{{supported}}", &summary.supported.to_string())
            .replace("{{partial}}", &summary.partial.to_string())
            .replace("{{unavailable}}", &summary.unavailable.to_string())
    } else {
        t.setting("agents.capabilities.summarySimple")
            .replace("{{supported}}", &summary.supported.to_string())
            .replace("{{unavailable}}", &summary.unavailable.to_string())
    }
}

fn capability_detail(item: &LiveHarnessCapability, t: Theme) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    if let Some(note) = item.note.as_deref().and_then(note_key) {
        parts.push(t.setting(note));
    }
    if item.status != "supported"
        && let Some(reason) = item.gap_reason.as_deref().and_then(reason_key)
    {
        parts.push(t.setting(reason));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn render_cell(item: &LiveHarnessCapability, t: Theme) -> Div {
    let supported = item.status == "supported";
    let title = item_key(&item.id)
        .map(|k| t.setting(k).to_owned())
        .unwrap_or_else(|| item.id.clone());
    let detail = capability_detail(item, t);
    let badge_tone = match item.status.as_str() {
        "partial" => PillTone::Warning,
        _ => PillTone::Neutral,
    };

    col()
        .flex_1()
        .min_w_0()
        .gap(px(3.))
        .px(px(12.))
        .py(px(9.))
        .child(
            row()
                .justify_between()
                .gap(px(8.))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(7.))
                        .child(if supported {
                            icon("Tick02Icon", 13., t.c("success"))
                        } else {
                            icon("MinusSignIcon", 12., t.c("shell-faint"))
                        })
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui - 0.5))
                                .text_color(if supported {
                                    t.c("shell-ink")
                                } else {
                                    t.c("shell-muted")
                                })
                                .child(SharedString::from(title)),
                        ),
                )
                .when(!supported, |el| {
                    el.child(status_pill(
                        t,
                        badge_tone,
                        t.setting(status_key(&item.status)),
                    ))
                }),
        )
        .when_some(detail, |el, text| {
            el.child(
                div()
                    .pl(px(20.))
                    .text_size(px(t.ui - 1.5))
                    .line_height(px(16.))
                    .text_color(t.c("shell-faint"))
                    .child(SharedString::from(text)),
            )
        })
}

pub(super) fn render(
    this: &Workbench,
    agent: &AgentViewItem,
    panel: &LiveAgentPanel,
    flashed: super::super::controls::RowState<'_>,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if panel.capabilities.is_empty() {
        return None;
    }
    let t = this.theme;
    let open = !this
        .live_settings
        .agents_extra
        .controls
        .capabilities_collapsed
        .contains(&agent.id);
    let summary = summarize_capabilities(&panel.capabilities, panel.capabilities_summary.as_ref());
    let summary_label = summary_text(&summary, t);
    let title = t.setting("agents.capabilities.title");
    let toggle_id = agent.id.clone();

    let header = row()
        .id("agent-capabilities-toggle")
        .role(gpui::Role::Button)
        .aria_label(title)
        .aria_expanded(open)
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .mt(px(28.))
        .py(px(4.))
        .px(px(2.))
        .gap(px(8.))
        .justify_between()
        .flex_wrap()
        .rounded(px(6.))
        .hover(|s| s.bg(t.c("shell-hover")))
        .on_click(cx.listener(move |this, _, _, cx| {
            let collapsed = &mut this
                .live_settings
                .agents_extra
                .controls
                .capabilities_collapsed;
            if !collapsed.remove(&toggle_id) {
                collapsed.insert(toggle_id.clone());
            }
            cx.notify();
        }))
        .child(
            row()
                .gap(px(6.))
                .child(crate::ui::chevron_down_up(
                    "agent-capabilities-chev",
                    open,
                    14.,
                    t.c("shell-muted"),
                    t,
                ))
                .child(
                    div()
                        .text_size(px(t.ui + 1.))
                        .line_height(px(20.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(title),
                ),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(summary_label)),
        );

    let mut section = col().child(header);
    if open {
        let mut grid = card(t, false);
        if flashed.narrow {
            for (idx, item) in panel.capabilities.iter().enumerate() {
                grid = grid.child(
                    div()
                        .when(idx > 0, |el| {
                            el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                        })
                        .child(render_cell(item, t)),
                );
            }
        } else {
            for (row_idx, pair) in panel.capabilities.chunks(2).enumerate() {
                let mut pair_row = row()
                    .items_start()
                    .when(row_idx > 0, |el| {
                        el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                    })
                    .child(render_cell(&pair[0], t));
                if let Some(second) = pair.get(1) {
                    pair_row = pair_row.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .border_l(px(0.5))
                            .border_color(t.c("border-subtle"))
                            .child(render_cell(second, t)),
                    );
                } else {
                    pair_row = pair_row.child(div().flex_1().min_w_0());
                }
                grid = grid.child(pair_row);
            }
        }
        section = section.child(grid);
    }

    Some(section)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_keys_and_summary_cover_all_supported_partial_and_unavailable_states() {
        for id in [
            "steering",
            "rewind",
            "fileRewind",
            "fork",
            "imageInput",
            "mcp",
            "additionalDirectories",
            "contextBreakdown",
            "usageHistory",
            "planLimits",
            "sideChat",
            "workflowsAndRoutines",
        ] {
            assert!(item_key(id).is_some(), "missing item key for {id}");
        }
        assert_eq!(
            reason_key("upstream"),
            Some("agents.capabilities.reason.upstream")
        );
        assert_eq!(
            reason_key("kettu"),
            Some("agents.capabilities.reason.kettu")
        );
        assert_eq!(
            note_key("piExtensionRequired"),
            Some("agents.capabilities.notes.piExtensionRequired")
        );

        let items = vec![
            LiveHarnessCapability {
                id: "steering".into(),
                status: "supported".into(),
                gap_reason: None,
                note: None,
            },
            LiveHarnessCapability {
                id: "mcp".into(),
                status: "partial".into(),
                gap_reason: Some("upstream".into()),
                note: Some("piExtensionRequired".into()),
            },
            LiveHarnessCapability {
                id: "fileRewind".into(),
                status: "unavailable".into(),
                gap_reason: Some("upstream".into()),
                note: None,
            },
        ];
        let summary = summarize_capabilities(&items, None);
        assert_eq!(summary.supported, 1);
        assert_eq!(summary.partial, 1);
        assert_eq!(summary.unavailable, 1);
        assert_eq!(summary.total, 3);
    }
}
