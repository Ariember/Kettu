use super::*;
use crate::settings_live::{AgentModelRow, AgentModelRows};
use std::collections::{HashMap, HashSet};

pub(super) const PAGE_SIZE: usize = 50;

impl From<&AgentModelRow> for FavoriteModelOption {
    fn from(row: &AgentModelRow) -> Self {
        let description = |source: &str| {
            let parts: Vec<_> = [source, row.upstream.as_str(), row.context.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect();
            (!parts.is_empty()).then(|| parts.join(" · "))
        };
        Self {
            id: row.id.clone(),
            name: row.name.clone(),
            sub: description(&row.source),
            heading_sub: description(""),
            source_id: row.source_id.clone(),
            source: row.source.clone(),
            compact_key: row.compact_key.clone(),
        }
    }
}

pub(super) struct Rows<'a> {
    pub(super) pins: Vec<String>,
    pub(super) pinned: Vec<&'a FavoriteModelOption>,
    pub(super) others: Vec<&'a FavoriteModelOption>,
    pub(super) grouped: bool,
}

pub(super) fn rows<'a>(
    options: &'a [FavoriteModelOption],
    stored: &[String],
    data: Option<&AgentModelRows>,
    max: usize,
) -> Rows<'a> {
    let lookup: HashMap<_, _> = options.iter().map(|m| (m.id.as_str(), m)).collect();
    let mut active = HashSet::new();
    let pinned: Vec<_> = stored
        .iter()
        .filter_map(|id| {
            let value = data.map_or(id.as_str(), |d| d.shown(id));
            let item = *lookup.get(value)?;
            active.insert(item.id.as_str()).then_some(item)
        })
        .take(max)
        .collect();
    let pins = pinned.iter().map(|item| item.id.clone()).collect();
    let grouped = options
        .first()
        .is_some_and(|first| options.iter().any(|item| item.source_id != first.source_id));
    let mut groups = Vec::<Vec<&FavoriteModelOption>>::new();
    let mut by_source = HashMap::new();
    for item in options.iter().filter(|m| !active.contains(m.id.as_str())) {
        let index = *by_source.entry(item.source_id.as_str()).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[index].push(item);
    }
    Rows {
        pins,
        pinned,
        others: groups.into_iter().flatten().collect(),
        grouped,
    }
}

pub(super) fn column_titles(t: Theme, pins: bool, compact: bool) -> Div {
    row()
        .gap(px(16.))
        .px(px(16.))
        .py(px(9.))
        .text_size(px(t.ui - 1.))
        .text_color(t.c("shell-muted"))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(t.setting("agents.models.columns.model")),
        )
        .when(pins, |el| {
            el.child(div().child(t.setting("agents.models.columns.menuHome")))
        })
        .when(compact, |el| {
            el.child(div().child(t.setting("agents.models.columns.autoCompact")))
        })
}

pub(super) fn status(this: &Workbench, agent: &AgentViewItem, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let page = &this.live_settings.agents_extra.controls.page;
    let data = page.models_for(&agent.id);
    let loading = page.reading_models(&agent.id);
    let mut body = col()
        .text_size(px(t.ui - 1.))
        .text_color(t.c("shell-muted"));
    let title = if loading {
        t.setting("providers.models.updating")
    } else {
        t.setting("providers.models.update")
    };
    let read = data
        .and_then(|d| d.observed_at)
        .filter(|&at| at > 0)
        .map(|at| format_observed_ago(at, t));
    let error = page
        .model_error
        .as_deref()
        .or_else(|| match data?.refresh.as_deref()? {
            "later" => Some(t.tr(
                "The agent can read its models again later.",
                "智能体稍后可重新读取模型。",
            )),
            "unread" => Some(t.setting("agents.models.readFailed")),
            _ => None,
        });
    let id = agent.id.clone();
    if !agent.disabled && !data.is_some_and(|d| d.official_disabled) {
        body = body.child(
            row()
                .px(px(12.))
                .py(px(6.))
                .gap(px(8.))
                .justify_end()
                .when_some(read, |el, read| {
                    el.child(div().min_w_0().truncate().child(read))
                })
                .when(loading, |el| {
                    el.child(status_pill(t, PillTone::Neutral, title))
                })
                .when(!loading, |el| {
                    el.child(secondary_btn(
                        t,
                        "btn-read-models",
                        title,
                        Some("RefreshIcon"),
                        cx,
                        move |this, _, cx| this.read_agent_models(&id, "refreshModels", cx),
                    ))
                }),
        );
    }
    if let Some(error) = error {
        body = body.child(
            div()
                .px(px(16.))
                .py(px(8.))
                .text_color(t.c("danger"))
                .child(error.to_owned()),
        );
    }
    if let Some(data) = data {
        if data.withheld && !data.official_disabled {
            body = body.child(
                row()
                    .gap(px(8.))
                    .px(px(16.))
                    .py(px(6.))
                    .child(div().flex_1().child(t.tr(
                        "Some Cursor models may be unavailable on this network.",
                        "当前网络可能无法使用部分 Cursor 模型。",
                    )))
                    .when(!this.is_remote_workspace(), |el| {
                        el.child(ghost_btn(
                            t,
                            "models-open-proxy",
                            t.tr("Proxy settings", "代理设置"),
                            cx,
                            |this, _, cx| this.flash_setting("agent-detail-proxy", cx),
                        ))
                    }),
            );
        }
        for (idx, provider) in data.cleared.iter().enumerate() {
            let id = provider.id.clone();
            body = body.child(
                row()
                    .gap(px(8.))
                    .px(px(16.))
                    .py(px(6.))
                    .child(row_label(
                        t,
                        &provider.name,
                        Some(t.setting("agents.modelProviders.noneTicked")),
                    ))
                    .child(ghost_btn(
                        t,
                        ("models-open-provider", idx),
                        t.setting("agents.modelProviders.configure"),
                        cx,
                        move |this, _, cx| {
                            this.live_providers.selected_provider_id = Some(id.clone());
                            this.live_providers.browsing = false;
                            this.settings.open_section(SectionId::Providers);
                            cx.notify();
                        },
                    )),
            );
        }
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alias_and_visible_value_share_one_pin_and_sources_stay_in_first_seen_order() {
        let data: AgentModelRows = serde_json::from_value(json!({
            "rows": [], "cleared": [], "officialDisabled": false,
            "aliases": { "alias": "a" }, "quotas": {}, "writes": false, "withheld": false
        }))
        .unwrap();
        let options: Vec<_> = [("a", ""), ("b", "relay"), ("c", ""), ("d", "relay")]
            .map(|(id, src)| FavoriteModelOption {
                id: id.into(),
                source_id: src.into(),
                ..Default::default()
            })
            .into();
        let result = rows(
            &options,
            &["missing".into(), "alias".into(), "a".into()],
            Some(&data),
            8,
        );
        assert_eq!(result.pins, ["a"]);
        assert!(result.grouped);
        assert_eq!(
            result
                .others
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["b", "d", "c"]
        );
    }
}
