//! Related recommendations ("Related servers / skills / workflows / listings")
//! for Marketplace detail pages, aligned with upstream `model.ts#relatedServers`,
//! `skills.tsx#L546`, and `workflow-listing.tsx#L175`.
use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{AnyElement, Div, SharedString, div, px};

use crate::Workbench;
use crate::catalog::data::TileBrand;
use crate::catalog::market::live::{community_kind_label, tile_for_brand};
use crate::catalog::widgets::{
    PillTone, card_surface, item_tile, status_pill, text_medium, verified_badge,
};
use crate::market_live::{
    LiveBuiltinSkill, LiveCatalogSection, LiveCatalogServer, LiveCatalogSkill, LiveCommunityItem,
    LiveDetailTarget, MarketOverview, MarketSearchResponse,
};
use crate::ui::{Theme, col, row};

const RELATED_LIMIT: usize = 3;

#[derive(Clone, Debug)]
pub(super) struct RelatedServers {
    pub(super) by_publisher: bool,
    pub(super) publisher: String,
    pub(super) items: Vec<LiveCatalogServer>,
}

#[derive(Clone, Debug)]
pub(super) struct RelatedCatalogSkills {
    pub(super) by_publisher: bool,
    pub(super) publisher: String,
    pub(super) items: Vec<LiveCatalogSkill>,
}

fn dedupe_servers(items: impl IntoIterator<Item = LiveCatalogServer>) -> Vec<LiveCatalogServer> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if seen.insert(item.id.clone()) {
            out.push(item);
        }
    }
    out
}

/// Upstream `model.ts#relatedServers`: prefers >=2 items from the same publisher,
/// else peers in the server's non-featured category sections, else any catalog peers.
pub(super) fn select_related_servers(
    current_id: &str,
    sections: &[LiveCatalogSection],
    limit: usize,
) -> RelatedServers {
    let all_unique = dedupe_servers(sections.iter().flat_map(|s| s.items.iter().cloned()));
    let self_item = all_unique.iter().find(|item| item.id == current_id);
    let others: Vec<LiveCatalogServer> = all_unique
        .iter()
        .filter(|item| item.id != current_id)
        .cloned()
        .collect();

    if let Some(current) = self_item
        && !current.publisher.is_empty()
    {
        let same: Vec<LiveCatalogServer> = others
            .iter()
            .filter(|item| item.publisher == current.publisher)
            .cloned()
            .collect();
        if same.len() >= 2 {
            return RelatedServers {
                by_publisher: true,
                publisher: current.publisher.clone(),
                items: same.into_iter().take(limit).collect(),
            };
        }
    }

    let matching_sections: Vec<&LiveCatalogSection> = sections
        .iter()
        .filter(|s| s.items.iter().any(|item| item.id == current_id))
        .collect();
    let category_sections: Vec<&LiveCatalogSection> = matching_sections
        .iter()
        .copied()
        .filter(|s| s.id != "featured")
        .collect();
    let preferred = if !category_sections.is_empty() {
        category_sections
    } else {
        matching_sections
    };
    let near = dedupe_servers(
        preferred
            .into_iter()
            .flat_map(|s| s.items.iter().cloned())
            .filter(|item| item.id != current_id),
    );
    let items = if !near.is_empty() { near } else { others };
    RelatedServers {
        by_publisher: false,
        publisher: self_item
            .map(|item| item.publisher.clone())
            .unwrap_or_default(),
        items: items.into_iter().take(limit).collect(),
    }
}

/// Upstream `skills.tsx#L546`: prefers same publisher first, then fills with same-category
/// catalog skills (excluding the current skill).
pub(super) fn select_related_catalog_skills(
    current: &LiveCatalogSkill,
    catalog: &[LiveCatalogSkill],
    limit: usize,
) -> RelatedCatalogSkills {
    let mut seen = HashSet::new();
    seen.insert(current.id.clone());

    let mut same_pub = Vec::new();
    let mut same_cat = Vec::new();
    for skill in catalog {
        if !seen.insert(skill.id.clone()) {
            continue;
        }
        if !current.publisher.is_empty() && skill.publisher == current.publisher {
            same_pub.push(skill.clone());
        } else if current
            .category
            .as_deref()
            .is_some_and(|c| !c.is_empty() && skill.category.as_deref() == Some(c))
        {
            same_cat.push(skill.clone());
        }
    }

    if !same_pub.is_empty() && same_pub.len() >= limit {
        return RelatedCatalogSkills {
            by_publisher: true,
            publisher: current.publisher.clone(),
            items: same_pub.into_iter().take(limit).collect(),
        };
    }

    let mut items = Vec::new();
    let pub_count = same_pub.len();
    items.extend(same_pub);
    items.extend(same_cat);
    let by_publisher = pub_count > 0 && items.len() == pub_count;
    items.truncate(limit);
    RelatedCatalogSkills {
        by_publisher,
        publisher: current.publisher.clone(),
        items,
    }
}

/// Same-group built-in skills excluding the current skill.
pub(super) fn select_related_builtin_skills(
    current_name: &str,
    current_group: Option<&str>,
    builtins: &[LiveBuiltinSkill],
    limit: usize,
) -> Vec<LiveBuiltinSkill> {
    let mut seen = HashSet::new();
    seen.insert(current_name.to_owned());
    builtins
        .iter()
        .filter(|s| {
            if !seen.insert(s.name.clone()) {
                return false;
            }
            match current_group {
                Some(group) if !group.is_empty() => s.group.as_deref() == Some(group),
                _ => true,
            }
        })
        .take(limit)
        .cloned()
        .collect()
}

fn normalized_community_kind(kind: &str) -> &str {
    match kind {
        "agent-plugin" | "plugin" => "plugin",
        other => other,
    }
}

/// Selects related community items of the same kind (workflows, skills, MCP servers,
/// plugins, avatar packs, themes), prioritized by same category, shared tags, same
/// publisher handle, and installs.
pub(super) fn select_related_community_items(
    current: &LiveCommunityItem,
    candidates: &[LiveCommunityItem],
    limit: usize,
) -> Vec<LiveCommunityItem> {
    let target_kind = normalized_community_kind(&current.kind);
    let cur_tags: HashSet<String> = current
        .tags
        .iter()
        .map(|tag| tag.to_ascii_lowercase())
        .collect();

    let mut seen = HashSet::new();
    seen.insert(current.id.clone());

    let mut scored: Vec<(u8, usize, u8, u64, LiveCommunityItem)> = Vec::new();
    for item in candidates {
        if !seen.insert(item.id.clone()) {
            continue;
        }
        if normalized_community_kind(&item.kind) != target_kind {
            continue;
        }
        let same_cat = u8::from(
            current
                .category
                .as_deref()
                .is_some_and(|c| !c.is_empty() && item.category.as_deref() == Some(c)),
        );
        let shared_tags = item
            .tags
            .iter()
            .filter(|tag| cur_tags.contains(&tag.to_ascii_lowercase()))
            .count();
        let same_handle = u8::from(!current.handle.is_empty() && item.handle == current.handle);
        let installs = item.installs.unwrap_or(0);
        scored.push((same_cat, shared_tags, same_handle, installs, item.clone()));
    }

    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| b.3.cmp(&a.3))
            .then_with(|| a.4.name.cmp(&b.4.name))
    });

    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, _, _, item)| item)
        .collect()
}

/// Resolves a catalog skill from already-fetched marketplace data in priority order:
/// 1. `overview.skills.catalog` (exact `id`, then `name`)
/// 2. `search_result.community` (`kind == "skill"`, exact `id`, then `slug`)
/// 3. `overview.community` (`items` / `featured` / `yours`, `kind == "skill"`, exact `id`, then `slug`)
///
/// Returns `(skill, from_community)` so install/detail actions route to the matching backend.
pub(super) fn find_catalog_skill_entry(
    skill_id: &str,
    overview: Option<&MarketOverview>,
    search_result: Option<&MarketSearchResponse>,
) -> Option<(LiveCatalogSkill, bool)> {
    if let Some(ov) = overview {
        if let Some(skill) = ov.skills.catalog.iter().find(|s| s.id == skill_id) {
            return Some((skill.clone(), false));
        }
        if let Some(skill) = ov.skills.catalog.iter().find(|s| s.name == skill_id) {
            return Some((skill.clone(), false));
        }
    }
    if let Some(sr) = search_result {
        if let Some(item) = sr
            .community
            .iter()
            .find(|c| c.kind == "skill" && c.id == skill_id)
        {
            return Some((catalog_skill_from_community(item), true));
        }
        if let Some(item) = sr
            .community
            .iter()
            .find(|c| c.kind == "skill" && c.slug == skill_id)
        {
            return Some((catalog_skill_from_community(item), true));
        }
    }
    if let Some(ov) = overview {
        let mut community_skills = ov
            .community
            .items
            .iter()
            .chain(ov.community.featured.iter())
            .chain(ov.community.yours.iter())
            .filter(|c| c.kind == "skill");
        let mut slug_fallback = None;
        for item in &mut community_skills {
            if item.id == skill_id {
                return Some((catalog_skill_from_community(item), true));
            }
            if slug_fallback.is_none() && item.slug == skill_id {
                slug_fallback = Some(item);
            }
        }
        if let Some(item) = slug_fallback {
            return Some((catalog_skill_from_community(item), true));
        }
    }
    None
}

/// Converts a community `skill` item into a `LiveCatalogSkill` fallback when a skill
/// detail is opened from community/search results rather than the initial catalog slice.
pub(super) fn catalog_skill_from_community(item: &LiveCommunityItem) -> LiveCatalogSkill {
    LiveCatalogSkill {
        id: item.id.clone(),
        name: item.slug.clone(),
        title: item.name.clone(),
        description: item.description.clone(),
        publisher: format!("@{}", item.handle),
        official: item.official,
        trust: if item.official {
            "official".to_owned()
        } else {
            "community".to_owned()
        },
        category: item.category.clone(),
        version: item.version.clone(),
        license: None,
        allowed_tools_count: 0,
    }
}

fn related_heading(title: String, t: Theme) -> Div {
    div()
        .text_size(px(14.5))
        .font_weight(text_medium(&title))
        .text_color(t.c("shell-ink"))
        .child(title)
}

fn related_grid(two_cols: bool, cards: Vec<AnyElement>) -> Div {
    if two_cols {
        row().w_full().items_stretch().gap(px(10.)).children(
            cards
                .into_iter()
                .map(|card| div().flex_1().min_w_0().child(card)),
        )
    } else {
        col().w_full().gap(px(8.)).children(cards)
    }
}

struct RelatedCardSpec {
    id: SharedString,
    tile: Div,
    title: String,
    subtitle: String,
    description: String,
    official: bool,
    badge: Option<String>,
}

fn related_card_shell(spec: RelatedCardSpec, t: Theme) -> gpui::Stateful<Div> {
    card_surface(t)
        .id(spec.id)
        .role(gpui::Role::Button)
        .w_full()
        .h_full()
        .p(px(12.))
        .gap(px(8.))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .hover(move |s| s.bg(t.c("bg-hover")))
        .child(
            row()
                .w_full()
                .items_start()
                .gap(px(10.))
                .child(spec.tile)
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            row()
                                .w_full()
                                .items_center()
                                .gap(px(5.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(13.))
                                        .font_weight(text_medium(&spec.title))
                                        .text_color(t.c("shell-strong"))
                                        .child(spec.title),
                                )
                                .when(spec.official, |el| el.child(verified_badge(t))),
                        )
                        .child(
                            row()
                                .w_full()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .text_color(t.c("shell-muted"))
                                        .child(spec.subtitle),
                                )
                                .when_some(spec.badge, |el, b| {
                                    el.child(status_pill(t, b, PillTone::Neutral))
                                }),
                        ),
                ),
        )
        .when(!spec.description.is_empty(), |el| {
            el.child(
                div()
                    .line_clamp(2)
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(t.c("shell-text"))
                    .child(spec.description),
            )
        })
}

impl Workbench {
    pub(super) fn render_related_mcp_servers_section(
        &self,
        current_id: &str,
        two_cols: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let ov = self.live_market.overview.as_ref()?;
        let related = select_related_servers(current_id, &ov.catalog.sections, RELATED_LIMIT);
        if related.items.is_empty() {
            return None;
        }
        let t = self.theme;
        let heading = if related.by_publisher {
            if t.zh {
                format!("来自 {} 的更多服务器", related.publisher)
            } else {
                format!("More from {}", related.publisher)
            }
        } else {
            t.tr("Related servers", "相关服务器").to_owned()
        };

        let installed_ids: HashSet<&str> = ov
            .mcp
            .servers
            .iter()
            .map(|s| s.server_id.as_str())
            .collect();

        let cards: Vec<AnyElement> = related
            .items
            .into_iter()
            .enumerate()
            .map(|(idx, server)| {
                let is_installed = installed_ids.contains(server.id.as_str());
                let target = if is_installed {
                    LiveDetailTarget::InstalledMcp(server.id.clone())
                } else {
                    LiveDetailTarget::CatalogMcp(server.id.clone())
                };
                let tile = item_tile(
                    tile_for_brand(server.brand.as_deref(), &server.id, "mcp"),
                    false,
                    t,
                );
                let badge = is_installed.then(|| t.tr("Installed", "已安装").to_owned());
                related_card_shell(
                    RelatedCardSpec {
                        id: SharedString::from(format!("mkt-related-mcp-{idx}-{}", server.id)),
                        tile,
                        title: server.title,
                        subtitle: server.publisher,
                        description: server.description,
                        official: server.official,
                        badge,
                    },
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_live_market_detail(target.clone(), cx);
                }))
                .into_any_element()
            })
            .collect();

        Some(
            col()
                .w_full()
                .pt(px(8.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .gap(px(10.))
                .child(related_heading(heading, t))
                .child(related_grid(two_cols, cards)),
        )
    }

    pub(super) fn render_related_catalog_skills_section(
        &self,
        current: &LiveCatalogSkill,
        two_cols: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let ov = self.live_market.overview.as_ref()?;
        let related = select_related_catalog_skills(current, &ov.skills.catalog, RELATED_LIMIT);
        if related.items.is_empty() {
            return None;
        }
        let t = self.theme;
        let heading = if related.by_publisher {
            if t.zh {
                format!("来自 {} 的更多技能", related.publisher)
            } else {
                format!("More from {}", related.publisher)
            }
        } else {
            t.tr("Related skills", "相关技能").to_owned()
        };

        let cards: Vec<AnyElement> = related
            .items
            .into_iter()
            .enumerate()
            .map(|(idx, skill)| {
                let target = LiveDetailTarget::CatalogSkill(skill.id.clone());
                let tile = item_tile(TileBrand::ReviewViolet, false, t);
                let official = skill.official || skill.trust == "verified";
                related_card_shell(
                    RelatedCardSpec {
                        id: SharedString::from(format!("mkt-related-skill-{idx}-{}", skill.id)),
                        tile,
                        title: skill.title,
                        subtitle: skill.publisher,
                        description: skill.description,
                        official,
                        badge: skill.category,
                    },
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_live_market_detail(target.clone(), cx);
                }))
                .into_any_element()
            })
            .collect();

        Some(
            col()
                .w_full()
                .pt(px(8.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .gap(px(10.))
                .child(related_heading(heading, t))
                .child(related_grid(two_cols, cards)),
        )
    }

    pub(super) fn render_related_builtin_skills_section(
        &self,
        current_name: &str,
        current_group: Option<&str>,
        two_cols: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let ov = self.live_market.overview.as_ref()?;
        let items = select_related_builtin_skills(
            current_name,
            current_group,
            &ov.skills.builtin,
            RELATED_LIMIT,
        );
        if items.is_empty() {
            return None;
        }
        let t = self.theme;
        let heading = t.tr("Related skills", "相关技能").to_owned();

        let cards: Vec<AnyElement> = items
            .into_iter()
            .enumerate()
            .map(|(idx, skill)| {
                let target = LiveDetailTarget::BuiltinSkill(skill.name.clone());
                let tile = item_tile(TileBrand::ReviewViolet, false, t);
                related_card_shell(
                    RelatedCardSpec {
                        id: SharedString::from(format!("mkt-related-builtin-{idx}-{}", skill.name)),
                        tile,
                        title: skill.title,
                        subtitle: t.tr("Built-in", "内置").to_owned(),
                        description: skill.description,
                        official: true,
                        badge: skill.group,
                    },
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_live_market_detail(target.clone(), cx);
                }))
                .into_any_element()
            })
            .collect();

        Some(
            col()
                .w_full()
                .pt(px(8.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .gap(px(10.))
                .child(related_heading(heading, t))
                .child(related_grid(two_cols, cards)),
        )
    }

    pub(super) fn render_related_community_section(
        &self,
        current: &LiveCommunityItem,
        two_cols: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let mut candidates = Vec::new();
        if let Some(ov) = self.live_market.overview.as_ref() {
            candidates.extend(ov.community.items.iter().cloned());
            candidates.extend(ov.community.featured.iter().cloned());
            candidates.extend(ov.community.yours.iter().cloned());
        }
        if let Some(sr) = self.live_market.search_result.as_ref() {
            candidates.extend(sr.community.iter().cloned());
        }
        let items = select_related_community_items(current, &candidates, RELATED_LIMIT);
        if items.is_empty() {
            return None;
        }
        let t = self.theme;
        let heading = match current.kind.as_str() {
            "workflow" => t.tr("Related workflows", "相关工作流"),
            "skill" => t.tr("Related skills", "相关技能"),
            "mcp-server" => t.tr("Related servers", "相关服务器"),
            "avatar-pack" => t.tr("Related avatar packs", "相关头像包"),
            "theme" => t.tr("Related themes", "相关主题"),
            _ => t.tr("Related plugins", "相关插件"),
        }
        .to_owned();

        let cards: Vec<AnyElement> = items
            .into_iter()
            .enumerate()
            .map(|(idx, item)| {
                let target = LiveDetailTarget::Community(item.id.clone());
                let tile = self.market_tile(
                    Some(&item.id),
                    &item.kind,
                    tile_for_brand(None, &item.slug, &item.kind),
                    false,
                    cx,
                );
                let subtitle =
                    format!("@{} · {}", item.handle, community_kind_label(&item.kind, t));
                related_card_shell(
                    RelatedCardSpec {
                        id: SharedString::from(format!("mkt-related-comm-{idx}-{}", item.id)),
                        tile,
                        title: item.name,
                        subtitle,
                        description: item.description,
                        official: item.official,
                        badge: item.category,
                    },
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_live_market_detail(target.clone(), cx);
                }))
                .into_any_element()
            })
            .collect();

        Some(
            col()
                .w_full()
                .pt(px(8.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .gap(px(10.))
                .child(related_heading(heading, t))
                .child(related_grid(two_cols, cards)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_server(id: &str, publisher: &str) -> LiveCatalogServer {
        LiveCatalogServer {
            id: id.to_owned(),
            title: id.to_owned(),
            publisher: publisher.to_owned(),
            official: false,
            description: String::new(),
            version: "1.0.0".to_owned(),
            updated: None,
            brand: None,
            transport: "http".to_owned(),
            requires_auth: false,
            required_inputs_count: 0,
            has_secret_inputs: false,
        }
    }

    fn mk_skill(id: &str, publisher: &str, category: Option<&str>) -> LiveCatalogSkill {
        LiveCatalogSkill {
            id: id.to_owned(),
            name: id.to_owned(),
            title: id.to_owned(),
            description: String::new(),
            publisher: publisher.to_owned(),
            official: false,
            trust: "community".to_owned(),
            category: category.map(str::to_owned),
            version: None,
            license: None,
            allowed_tools_count: 0,
        }
    }

    fn mk_community(
        id: &str,
        kind: &str,
        handle: &str,
        category: Option<&str>,
        tags: &[&str],
        installs: u64,
    ) -> LiveCommunityItem {
        LiveCommunityItem {
            installed_id: None,
            theme_modes: vec![],
            id: id.to_owned(),
            handle: handle.to_owned(),
            slug: id.to_owned(),
            name: id.to_owned(),
            description: String::new(),
            kind: kind.to_owned(),
            official: false,
            version: Some("1.0.0".to_owned()),
            installs: Some(installs),
            updated_at: String::new(),
            category: category.map(str::to_owned),
            tags: tags.iter().map(|s| (*s).to_owned()).collect(),
            runtime_tier: None,
            steps_count: 0,
        }
    }

    #[test]
    fn related_servers_prefers_same_publisher_when_two_or_more_else_category_section() {
        let sections = vec![
            LiveCatalogSection {
                id: "featured".to_owned(),
                items: vec![mk_server("s1", "Acme"), mk_server("s4", "Other")],
            },
            LiveCatalogSection {
                id: "dev".to_owned(),
                items: vec![
                    mk_server("s1", "Acme"),
                    mk_server("s2", "Acme"),
                    mk_server("s3", "Acme"),
                    mk_server("s5", "DevCo"),
                ],
            },
        ];
        let by_pub = select_related_servers("s1", &sections, 3);
        assert!(by_pub.by_publisher);
        assert_eq!(
            by_pub
                .items
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            vec!["s2", "s3"]
        );

        let by_cat = select_related_servers("s5", &sections, 3);
        assert!(!by_cat.by_publisher);
        assert_eq!(
            by_cat
                .items
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            vec!["s1", "s2", "s3"]
        );
    }

    #[test]
    fn related_catalog_skills_matches_publisher_then_fills_with_same_category() {
        let current = mk_skill("sk1", "Kettu", Some("writing"));
        let catalog = vec![
            current.clone(),
            mk_skill("sk2", "Kettu", Some("coding")),
            mk_skill("sk3", "Community", Some("writing")),
            mk_skill("sk4", "Community", Some("data")),
        ];
        let related = select_related_catalog_skills(&current, &catalog, 3);
        assert!(!related.by_publisher);
        assert_eq!(
            related
                .items
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            vec!["sk2", "sk3"]
        );
    }

    #[test]
    fn related_community_items_filters_by_kind_and_ranks_category_tags_handle_installs() {
        let current = mk_community(
            "w1",
            "workflow",
            "alice",
            Some("review"),
            &["git", "pr"],
            50,
        );
        let candidates = vec![
            current.clone(),
            mk_community("s1", "skill", "alice", Some("review"), &["git", "pr"], 999),
            mk_community("w2", "workflow", "bob", Some("ops"), &[], 200),
            mk_community("w3", "workflow", "carol", Some("review"), &["PR"], 10),
            mk_community("w4", "workflow", "alice", Some("review"), &[], 30),
        ];
        let related = select_related_community_items(&current, &candidates, 3);
        assert_eq!(
            related.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            vec!["w3", "w4", "w2"]
        );
    }

    #[test]
    fn related_builtin_skills_and_community_skill_fallback_behave_consistently() {
        let builtins = vec![
            LiveBuiltinSkill {
                name: "a".to_owned(),
                title: "A".to_owned(),
                description: String::new(),
                enabled: true,
                group: Some("research".to_owned()),
                disabled_by_group: false,
            },
            LiveBuiltinSkill {
                name: "b".to_owned(),
                title: "B".to_owned(),
                description: String::new(),
                enabled: true,
                group: Some("research".to_owned()),
                disabled_by_group: false,
            },
            LiveBuiltinSkill {
                name: "c".to_owned(),
                title: "C".to_owned(),
                description: String::new(),
                enabled: true,
                group: Some("other".to_owned()),
                disabled_by_group: false,
            },
        ];
        let rel = select_related_builtin_skills("a", Some("research"), &builtins, 3);
        assert_eq!(
            rel.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            vec!["b"]
        );

        let comm_skill = mk_community("sk-99", "skill", "alice", Some("writing"), &["docs"], 12);
        let converted = catalog_skill_from_community(&comm_skill);
        assert_eq!(converted.id, "sk-99");
        assert_eq!(converted.publisher, "@alice");
        assert_eq!(converted.trust, "community");
        assert_eq!(converted.category.as_deref(), Some("writing"));

        let mut ov: MarketOverview = serde_json::from_value(serde_json::json!({})).unwrap();
        ov.skills
            .catalog
            .push(mk_skill("cat-1", "Kettu", Some("coding")));
        ov.community.items.push(mk_community(
            "cat-1",
            "skill",
            "other",
            Some("writing"),
            &[],
            5,
        ));
        ov.community.featured.push(mk_community(
            "feat-sk",
            "skill",
            "alice",
            Some("docs"),
            &[],
            10,
        ));
        let mut sr: MarketSearchResponse =
            serde_json::from_value(serde_json::json!({ "query": "sk" })).unwrap();
        sr.community = vec![
            mk_community("sr-wf", "workflow", "bob", None, &[], 2),
            mk_community("sr-sk", "skill", "bob", Some("ops"), &[], 9),
        ];
        // Catalog match takes priority over community item with same id.
        let (found_cat, is_comm) = find_catalog_skill_entry("cat-1", Some(&ov), Some(&sr)).unwrap();
        assert_eq!(found_cat.publisher, "Kettu");
        assert!(!is_comm);
        // Search community skill fallback works and ignores non-skill entries.
        let (found_sr, is_comm) = find_catalog_skill_entry("sr-sk", Some(&ov), Some(&sr)).unwrap();
        assert_eq!(found_sr.publisher, "@bob");
        assert!(is_comm);
        assert!(find_catalog_skill_entry("sr-wf", Some(&ov), Some(&sr)).is_none());
        // Overview featured community skill fallback works too.
        let (found_feat, is_comm) =
            find_catalog_skill_entry("feat-sk", Some(&ov), Some(&sr)).unwrap();
        assert_eq!(found_feat.publisher, "@alice");
        assert!(is_comm);
    }
}
