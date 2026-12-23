use crate::ui::Theme;

use std::ops::Range;

use super::shortcuts_page::SHORTCUT_DEFS;

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub(crate) enum SectionId {
    #[default]
    General,
    Appearance,
    Conversation,
    Notifications,
    Shortcuts,
    Account,
    Browser,
    Remote,
    Agents,
    Roles,
    Harnesses,
    Providers,
    Memory,
    Workflows,
    Bots,
    Devtools,
    Permissions,
    Artifacts,
    Usage,
    Migration,
    Storage,
    Advanced,
    Updates,
    About,
}

pub(crate) const CLIENT_SECTIONS: &[SectionId] = &[
    SectionId::General,
    SectionId::Appearance,
    SectionId::Conversation,
    SectionId::Notifications,
    SectionId::Shortcuts,
    SectionId::Account,
    SectionId::Browser,
];

pub(crate) const HOST_SECTIONS: &[SectionId] = &[
    SectionId::Remote,
    SectionId::Agents,
    SectionId::Roles,
    SectionId::Harnesses,
    SectionId::Providers,
    SectionId::Memory,
    SectionId::Workflows,
    SectionId::Bots,
    SectionId::Devtools,
    SectionId::Permissions,
    SectionId::Artifacts,
    SectionId::Usage,
    SectionId::Migration,
    SectionId::Storage,
    SectionId::Advanced,
];

pub(crate) const APP_SECTIONS: &[SectionId] = &[SectionId::Updates, SectionId::About];

pub(crate) const ALL_SECTIONS: &[SectionId] = &[
    SectionId::General,
    SectionId::Appearance,
    SectionId::Conversation,
    SectionId::Notifications,
    SectionId::Shortcuts,
    SectionId::Account,
    SectionId::Browser,
    SectionId::Remote,
    SectionId::Agents,
    SectionId::Roles,
    SectionId::Harnesses,
    SectionId::Providers,
    SectionId::Memory,
    SectionId::Workflows,
    SectionId::Bots,
    SectionId::Devtools,
    SectionId::Permissions,
    SectionId::Artifacts,
    SectionId::Usage,
    SectionId::Migration,
    SectionId::Storage,
    SectionId::Advanced,
    SectionId::Updates,
    SectionId::About,
];

impl SectionId {
    pub(crate) fn available_in_live(self) -> bool {
        let _ = self;
        true
    }

    pub(crate) const fn index(self) -> usize {
        match self {
            Self::General => 0,
            Self::Appearance => 1,
            Self::Conversation => 2,
            Self::Notifications => 3,
            Self::Shortcuts => 4,
            Self::Account => 5,
            Self::Browser => 6,
            Self::Remote => 7,
            Self::Agents => 8,
            Self::Roles => 9,
            Self::Harnesses => 10,
            Self::Providers => 11,
            Self::Memory => 12,
            Self::Workflows => 13,
            Self::Bots => 14,
            Self::Devtools => 15,
            Self::Permissions => 16,
            Self::Artifacts => 17,
            Self::Usage => 18,
            Self::Migration => 19,
            Self::Storage => 20,
            Self::Advanced => 21,
            Self::Updates => 22,
            Self::About => 23,
        }
    }

    pub(crate) const fn icon(self) -> &'static str {
        match self {
            Self::General => "Settings02Icon",
            Self::Appearance => "PaintBoardIcon",
            Self::Conversation => "BubbleChatIcon",
            Self::Notifications => "Notification01Icon",
            Self::Shortcuts => "KeyboardIcon",
            Self::Account => "UserCircleIcon",
            Self::Browser => "Globe02Icon",
            Self::Remote => "ComputerPhoneSyncIcon",
            Self::Agents => "AiBrain01Icon",
            Self::Roles => "UserStar01Icon",
            Self::Harnesses => "PackageIcon",
            Self::Providers => "PlugSocketIcon",
            Self::Memory => "Notebook01Icon",
            Self::Workflows => "WorkflowSquare03Icon",
            Self::Bots => "BotIcon",
            Self::Devtools => "ComputerTerminal01Icon",
            Self::Permissions => "SquareLock02Icon",
            Self::Artifacts => "StackStarIcon",
            Self::Usage => "PieChartIcon",
            Self::Migration => "ArrowDataTransferHorizontalIcon",
            Self::Storage => "HardDriveIcon",
            Self::Advanced => "Setting07Icon",
            Self::Updates => "RefreshIcon",
            Self::About => "InformationCircleIcon",
        }
    }

    pub(crate) fn title(self, t: Theme) -> &'static str {
        match self {
            Self::General => t.tr("General", "通用"),
            Self::Appearance => t.tr("Appearance", "外观"),
            Self::Conversation => t.tr("Conversation", "对话"),
            Self::Notifications => t.tr("Notifications", "通知"),
            Self::Shortcuts => t.tr("Shortcuts", "快捷键"),
            Self::Account => t.tr("Account", "账号"),
            Self::Browser => t.tr("Browser", "浏览器"),
            Self::Remote => t.tr("Remote control", "远程控制"),
            Self::Agents => t.tr("Agents", "智能体"),
            Self::Roles => t.tr("Roles", "角色"),
            Self::Harnesses => t.tr("Harnesses", "Harness"),
            Self::Providers => t.tr("Model providers", "模型 API"),
            Self::Memory => t.tr("Memory", "记忆"),
            Self::Workflows => t.tr("Workflows", "工作流"),
            Self::Bots => "Bots",
            Self::Devtools => t.tr("Developer tools", "开发工具"),
            Self::Permissions => t.tr("Permissions", "权限"),
            Self::Artifacts => t.tr("Artifacts", "产物"),
            Self::Usage => t.tr("Usage", "用量"),
            Self::Migration => t.tr("Import & Migration", "导入与迁移"),
            Self::Storage => t.tr("Storage", "存储"),
            Self::Advanced => t.tr("Advanced", "高级"),
            Self::Updates => t.tr("Updates", "更新"),
            Self::About => t.tr("About", "关于"),
        }
    }

    pub(crate) const fn max_width(self) -> f32 {
        match self {
            Self::Harnesses => 800.,
            _ => 640.,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum SubPage {
    CloudSync,
    HostDetail(String),
    DeviceDetail(String),
    AgentDetail(String),
    HarnessDetail(String),
    ArchivedSessions,
    SshServers,
    SshCredentials,
    SshAudit,
    ProblemReport,
}

struct SearchEntry {
    key: &'static str,
    section: SectionId,
    live: Option<&'static str>,
    scene: Option<&'static str>,
    part: &'static str,
    title: [&'static str; 2],
    description: [&'static str; 2],
    words: &'static str,
    item_words: &'static str,
    host: Option<&'static HostText>,
}

static CATALOG: &[SearchEntry] = include!(concat!(env!("OUT_DIR"), "/settings_catalog.rs"));

struct HostText {
    title: [&'static str; 2],
    description: [&'static str; 2],
    group: [&'static str; 2],
}

pub(super) struct HostField {
    pub id: &'static str,
    pub title: String,
    pub description: String,
    pub group: String,
}

impl SearchEntry {
    fn host_field(&self, t: Theme, name: &str) -> Option<HostField> {
        let host = self.host?;
        let i = usize::from(t.zh);
        Some(HostField {
            id: self.live?,
            title: host.title[i].replace("{{host}}", name),
            description: host.description[i].replace("{{host}}", name),
            group: host.group[i].replace("{{host}}", name),
        })
    }
}

pub(super) fn host_field(section: SectionId, key: &str, t: Theme, name: &str) -> Option<HostField> {
    CATALOG
        .iter()
        .find(|entry| entry.section == section && entry.key == key)?
        .host_field(t, name)
}

#[derive(Clone)]
pub(super) struct SearchHit {
    pub key: &'static str,
    pub item: Option<std::sync::Arc<SearchItem>>,
    pub row_id: &'static str,
    pub section: SectionId,
    pub part: &'static str,
    pub title: [&'static str; 2],
    pub description: [&'static str; 2],
}

pub(super) struct SearchItem {
    pub id: String,
    pub name: String,
    pub detail: String,
    pub project: Option<String>,
}

/// Dynamic results use the visible label and description. The identifier is
/// an opaque navigation target and must never become searchable text.
pub(super) struct Candidate<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub detail: &'a str,
    pub keywords: &'a str,
    pub project: Option<&'a str>,
}
impl<'a> Candidate<'a> {
    pub fn new(id: &'a str, name: &'a str, detail: &'a str) -> Self {
        Self {
            id,
            name,
            detail,
            keywords: "",
            project: None,
        }
    }
    pub fn keywords(mut self, text: &'a str) -> Self {
        self.keywords = text;
        self
    }
}

impl SearchHit {
    pub fn subpage(&self) -> Option<SubPage> {
        if let Some(item) = &self.item {
            return match self.key {
                "agents.agents" => Some(SubPage::AgentDetail(item.id.clone())),
                "harnesses.installed" => Some(SubPage::HarnessDetail(item.id.clone())),
                "hosts.hosts" => Some(SubPage::HostDetail(item.id.clone())),
                "remote.devices" => Some(SubPage::DeviceDetail(item.id.clone())),
                _ => None,
            };
        }
        match self.row_id {
            "devtools-ssh-servers" => return Some(SubPage::SshServers),
            "devtools-ssh-credentials" => return Some(SubPage::SshCredentials),
            "devtools-ssh-audit" => return Some(SubPage::SshAudit),
            _ => {}
        }
        match self.part {
            "sync" => Some(SubPage::CloudSync),
            "archived" => Some(SubPage::ArchivedSessions),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct SearchResults {
    pub per_section: [usize; ALL_SECTIONS.len()],
    pub hits: Vec<SearchHit>,
}

impl SearchResults {
    /// Keep client controls on this computer. The middle navigation group
    /// follows the selected computer, including its translated descriptions.
    pub(super) fn scope_to_host(&mut self, terms: &[&str], t: Theme, name: &str) {
        self.retain(|hit| !HOST_SECTIONS.contains(&hit.section));
        for entry in CATALOG.iter().filter(|entry| entry.host.is_some()) {
            let Some(field) = entry.host_field(t, name) else {
                continue;
            };
            let text = format!("{} {}", field.title, field.description).to_lowercase();
            if terms
                .iter()
                .all(|term| matches(&text, term) || matches(entry.item_words, term))
            {
                self.push(SearchHit {
                    key: entry.key,
                    row_id: field.id,
                    section: entry.section,
                    part: entry.part,
                    title: entry.title,
                    description: entry.description,
                    item: Some(std::sync::Arc::new(SearchItem {
                        id: String::new(),
                        name: field.title,
                        detail: field.description,
                        project: None,
                    })),
                });
            }
        }
    }

    pub(super) fn retain(&mut self, visible: impl Fn(&SearchHit) -> bool) {
        self.hits.retain(|hit| {
            let keep = visible(hit);
            if !keep {
                self.per_section[hit.section.index()] -= 1;
            }
            keep
        });
    }

    pub(super) fn add_item(&mut self, terms: &[&str], key: &str, candidate: Candidate<'_>) {
        let Candidate {
            id,
            name,
            detail,
            keywords,
            project,
        } = candidate;
        if terms.is_empty() || id.is_empty() || name.is_empty() {
            return;
        }
        let Some(entry) = CATALOG.iter().find(|e| e.key == key) else {
            return;
        };
        let Some(row_id) = entry.live.or(entry.scene) else {
            return;
        };
        let text = format!("{name} {detail} {keywords}").to_lowercase();
        if terms
            .iter()
            .all(|term| matches(&text, term) || matches(entry.item_words, term))
        {
            self.push(SearchHit {
                key: entry.key,
                row_id,
                section: entry.section,
                part: entry.part,
                title: entry.title,
                description: entry.description,
                item: Some(std::sync::Arc::new(SearchItem {
                    id: id.into(),
                    name: name.into(),
                    detail: detail.into(),
                    project: project.map(String::from),
                })),
            });
        }
    }

    fn push(&mut self, hit: SearchHit) {
        self.per_section[hit.section.index()] += 1;
        self.hits.push(hit);
    }
}

// Mirrors shared/word-match: a prefix must start a word except in unspaced scripts.
fn unspaced(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' |
        '\u{f900}'..='\u{faff}' | '\u{ff66}'..='\u{ff9d}' | '\u{20000}'..='\u{323af}')
}

fn starts_word(text: &str, i: usize) -> bool {
    text[..i]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_alphanumeric() || unspaced(c))
        || text[i..].chars().next().is_some_and(unspaced)
}

fn matches(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| starts_word(text, i))
}

pub(super) fn search_catalog(raw_query: &str, live: bool) -> SearchResults {
    let mut result = SearchResults::default();
    let query = raw_query.to_lowercase();
    let terms: Vec<_> = query.split_whitespace().collect();
    if terms.is_empty() {
        return result;
    }
    for entry in CATALOG {
        let Some(row_id) = (if live { entry.live } else { entry.scene }) else {
            continue;
        };
        if terms.iter().all(|term| matches(entry.words, term)) {
            result.push(SearchHit {
                key: entry.key,
                item: None,
                row_id,
                section: entry.section,
                part: entry.part,
                title: entry.title,
                description: entry.description,
            });
        }
    }
    for def in &SHORTCUT_DEFS {
        let words = [
            def.en_title,
            def.zh_title,
            def.en_desc,
            def.zh_desc,
            def.row_id,
            def.default_combo,
        ]
        .join(" ")
        .to_lowercase();
        if terms.iter().all(|term| matches(&words, term)) {
            result.push(SearchHit {
                key: def.row_id,
                item: None,
                row_id: def.row_id,
                section: SectionId::Shortcuts,
                part: "shortcuts",
                title: [def.en_title, def.zh_title],
                description: [def.en_desc, def.zh_desc],
            });
        }
    }
    result
}

// GPUI text ranges use UTF-8 offsets. Keep them in the source text even for
// characters whose lower-case expansion has a different length.
pub(super) fn highlights(text: &str, words: &[&str]) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (i, _) in text.char_indices().filter(|(i, _)| starts_word(text, *i)) {
        let mut end = i;
        for word in words {
            let mut wanted = word.chars();
            let mut next = wanted.next();
            for (offset, source) in text[i..].char_indices() {
                let mut different = false;
                for c in source.to_lowercase() {
                    if Some(c) != next {
                        different = true;
                        break;
                    }
                    next = wanted.next();
                    if next.is_none() {
                        end = end.max(i + offset + source.len_utf8());
                        break;
                    }
                }
                if different || next.is_none() {
                    break;
                }
            }
        }
        if end > i {
            if let Some(last) = ranges.last_mut().filter(|r| r.end >= i) {
                last.end = last.end.max(end);
            } else {
                ranges.push(i..end);
            }
        }
    }
    ranges
}

pub(super) fn excerpt<'a>(text: &'a str, words: &[&str]) -> std::borrow::Cow<'a, str> {
    if let Some(first) = highlights(text, words).first() {
        let prefix = &text[..first.start];
        if prefix.chars().count() > 72 {
            let start = prefix.char_indices().rev().nth(47).map_or(0, |(i, _)| i);
            let at = prefix[start..].find(' ').map_or(start, |i| start + i + 1);
            return format!("…{}", &text[at..]).into();
        }
    }
    text.into()
}

#[cfg(test)]
mod tests {
    use super::{SectionId, SubPage, excerpt, highlights, matches, search_catalog};

    #[test]
    fn prefixes_respect_word_boundaries_and_unspaced_scripts() {
        assert!(!matches("finished", "sh"));
        assert!(matches("terminal shell", "sh"));
        assert!(matches("正在工作的步骤", "工作"));
        assert!(matches("终端shell", "sh"));
        let text = "设置 Shell 工具";
        let ranges = highlights(text, &["sh", "hel", "工具"]);
        assert_eq!(
            ranges.iter().map(|r| &text[r.clone()]).collect::<Vec<_>>(),
            ["Sh", "工具"]
        );
        let text = format!("{} try another keyword", "设置".repeat(50));
        assert_eq!(excerpt(&text, &["keyword"]), "…try another keyword");
        let text = "İzmir 中文";
        assert_eq!(&text[highlights(text, &["i"])[0].clone()], "İ");
    }

    #[test]
    fn named_items_keep_their_identity_when_labels_are_equal() {
        let mut results = search_catalog("", true);
        let words = ["test", "示例"];
        for id in ["first", "second"] {
            results.add_item(
                &words,
                "agents.agents",
                super::Candidate::new(id, "测试示例", "Test Agent"),
            );
        }
        results.add_item(
            &words,
            "agents.agents",
            super::Candidate::new("not-a-match", "示例", "Other"),
        );
        assert_eq!(results.per_section[SectionId::Agents.index()], 2);
        assert_eq!(
            results.hits[1].subpage(),
            Some(SubPage::AgentDetail("second".into()))
        );
    }

    #[test]
    fn item_search_uses_visible_metadata_but_keeps_internal_targets_out_of_the_query() {
        let mut results = super::SearchResults::default();
        for (key, name, target) in [
            (
                "hosts.hosts",
                "Studio Mac",
                SubPage::HostDetail("opaque-host".into()),
            ),
            (
                "remote.devices",
                "Studio Phone",
                SubPage::DeviceDetail("opaque-host".into()),
            ),
        ] {
            let item = || super::Candidate::new("opaque-host", name, "Orbit");
            results.add_item(&["opaque"], key, item());
            results.add_item(&["studio", "orbit"], key, item());
            assert_eq!(results.hits.last().unwrap().subpage(), Some(target));
        }
        assert_eq!(results.hits.len(), 2);
        assert_eq!(results.per_section[SectionId::Remote.index()], 2);
        let mut memory = super::Candidate::new("memory", "Conventions", "Orbit");
        memory.project = Some("/unlisted-folder");
        results.add_item(&["unlisted"], "memory.entries", memory);
        assert_eq!(results.hits.len(), 2);
    }

    #[test]
    fn results_jump_to_individual_rows_and_nested_pages() {
        for (query, section, row, item) in [
            (
                "code block wrap",
                SectionId::Conversation,
                "conv-wrap-code",
                None,
            ),
            (
                "auto resume",
                SectionId::General,
                "general-auto-resume",
                None,
            ),
            (
                "Recovery key",
                SectionId::Account,
                "live-sync-key-state",
                Some(SubPage::CloudSync),
            ),
            ("Bot 交接", SectionId::Bots, "bots-handoff", None),
        ] {
            let results = search_catalog(query, true);
            assert_eq!(
                results.per_section.iter().sum::<usize>(),
                results.hits.len()
            );
            assert!(
                results.hits.iter().any(|hit| hit.section == section
                    && hit.row_id == row
                    && hit.subpage() == item),
                "{query}"
            );
        }
    }

    #[test]
    fn mobile_pairing_and_relay_searches_point_to_matching_controls() {
        for (query, row) in [
            ("扫码", "remote-add-device"),
            ("short code", "remote-add-device"),
            ("中继测速", "remote-discoverable"),
            ("Prevent idle sleep", "remote-prevent-sleep"),
            ("直连端口", "remote-direct-port"),
        ] {
            for live in [false, true] {
                let mut results = search_catalog(query, live);
                assert!(
                    results
                        .hits
                        .iter()
                        .any(|hit| hit.section == SectionId::Remote && hit.row_id == row),
                    "missing {query} live={live}"
                );
                results.retain(|hit| hit.section != SectionId::Remote);
                assert_eq!(results.per_section[SectionId::Remote.index()], 0);
                assert_eq!(
                    results.per_section.iter().sum::<usize>(),
                    results.hits.len()
                );
            }
        }
    }
}
