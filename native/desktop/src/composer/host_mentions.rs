//! Native input stores the same readable markers used by sent messages. Only a
//! picker selection binds a marker to a host, and every send checks it again.
use super::{Theme, Workbench, mentions};
use crate::hosts_live::{HostConnState, StopReason};
use gpui::{Context, Window};
use serde::Serialize;
use std::collections::BTreeMap;

pub(crate) type Bindings = BTreeMap<String, Option<String>>;
const LIMIT: usize = 8;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Computer {
    pub(super) host_id: Option<String>,
    pub(super) name: String,
    pub(super) platform: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) host_name: Option<String>,
    status: Status,
    #[serde(skip)]
    aliases: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Online,
    Standby,
    Connecting,
    Offline,
}

#[derive(Clone, Serialize)]
pub(super) struct HostMention {
    pub(super) marker: String,
    #[serde(flatten)]
    pub(super) computer: Computer,
}

impl Computer {
    pub(super) fn selectable(&self) -> bool {
        matches!(self.status, Status::Online | Status::Standby)
    }

    pub(super) fn label(&self, t: Theme) -> &'static str {
        match self.status {
            Status::Online if self.host_id.is_none() => t.tr("Current", "当前"),
            Status::Online => t.tr("Online", "在线"),
            Status::Standby => t.tr("Standby", "待机"),
            Status::Connecting => t.tr("Connecting", "连接中"),
            Status::Offline => t.tr("Offline", "离线"),
        }
    }

    fn score(&self, query: &str) -> Option<usize> {
        if query.is_empty() {
            return Some(0);
        }
        let mut fields = vec![
            (self.name.as_str(), 40),
            (self.host_name.as_deref().unwrap_or_default(), 30),
            (self.host_id.as_deref().unwrap_or_default(), 22),
            (self.platform.as_str(), 14),
        ];
        match self.platform.as_str() {
            "win32" => fields.extend([("windows", 16), ("win", 14)]),
            "darwin" => fields.extend([("macos", 16), ("mac", 14)]),
            _ => {}
        }
        if self.host_id.is_none() {
            fields.extend([
                ("local", 18),
                ("本机", 18),
                ("this computer", 16),
                ("current", 14),
                ("当前", 14),
            ]);
        }
        fields.extend(self.aliases.iter().map(|alias| (alias.as_str(), 24)));
        query
            .split_whitespace()
            .map(|term| {
                fields
                    .iter()
                    .filter_map(|(field, weight)| {
                        let field = field.to_lowercase();
                        if field == term {
                            Some(weight + 30)
                        } else if field.starts_with(term) {
                            Some(weight + 16)
                        } else if field.contains(term) {
                            Some(*weight)
                        } else {
                            None
                        }
                    })
                    .max()
            })
            .sum()
    }
}

fn marker_for(computer: &Computer, bindings: &Bindings, text: &str) -> Option<String> {
    let name: String = computer
        .name
        .chars()
        .filter(|c| !matches!(c, '[' | ']') && !c.is_control())
        .take(128)
        .collect::<String>()
        .replace('`', "'");
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    for n in 1..=bindings.len() + LIMIT + 1 {
        let marker = if n == 1 {
            format!("[@{name}]")
        } else {
            format!("[@{name} #{n}]")
        };
        match bindings.get(&marker) {
            Some(id) if *id == computer.host_id => return Some(marker),
            None if !text.contains(&marker) => return Some(marker),
            _ => {}
        }
    }
    None
}

pub(crate) fn referenced<'a>(
    bindings: &'a Bindings,
    text: &'a str,
) -> impl Iterator<Item = (&'a String, &'a Option<String>)> {
    text.match_indices("[@").filter_map(|(start, _)| {
        let tail = &text[start..];
        let end = tail.as_bytes().iter().take(528).position(|b| *b == b']')?;
        bindings.get_key_value(&tail[..=end])
    })
}

impl Workbench {
    fn computers(&self) -> Vec<Computer> {
        // The desktop catalog uses the local host's view of peer ids. A remote
        // window must never interpret those ids as its own peers.
        if self.live.is_none() || self.is_remote_workspace() || self.live_hosts.snapshot.is_none() {
            return Vec::new();
        }
        let name = self.current_computer_label();
        let system = &self.sidebar.host_name;
        let mut rows = vec![Computer {
            host_id: None,
            host_name: (!system.is_empty() && *system != name).then(|| system.clone()),
            name,
            platform: "win32".into(),
            status: Status::Online,
            aliases: Vec::new(),
        }];
        for host in self.session_hosts() {
            if host.stop_reason == Some(StopReason::OtherAccount) {
                continue;
            }
            let status = if host.online && host.state == HostConnState::Online {
                Status::Online
            } else if host.standby && !host.disconnected {
                Status::Standby
            } else if host.state == HostConnState::Connecting {
                Status::Connecting
            } else {
                Status::Offline
            };
            let mut aliases = Vec::new();
            if let Some(target) = &host.ssh_target {
                aliases.extend([target.clone(), "ssh".to_owned()]);
            }
            if let Some(route) = &host.wsl {
                aliases.extend([route.distro.clone(), "wsl".to_owned()]);
            }
            rows.push(Computer {
                host_id: Some(host.id.clone()),
                name: host.name.clone(),
                platform: host.platform.clone(),
                host_name: host.system_name.clone(),
                status,
                aliases,
            });
        }
        rows
    }

    pub(super) fn mentionable_computers(&self, query: &str) -> Vec<Computer> {
        let rows = self.computers();
        if rows.len() < 2 {
            return Vec::new();
        }
        let query = query.trim().to_lowercase();
        let mut ranked: Vec<_> = rows
            .into_iter()
            .filter_map(|row| Some((row.score(&query)?, row)))
            .collect();
        ranked.sort_by(|(a_score, a), (b_score, b)| {
            b.selectable()
                .cmp(&a.selectable())
                .then_with(|| b_score.cmp(a_score))
                .then_with(|| a.status.cmp(&b.status))
                .then_with(|| a.host_id.is_some().cmp(&b.host_id.is_some()))
                .then_with(|| a.name.cmp(&b.name))
        });
        ranked.into_iter().map(|(_, row)| row).collect()
    }

    pub(super) fn insert_computer(
        &mut self,
        computer: &Computer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.composer.value(cx);
        let Some(span) =
            mentions::active_mention_in_selection(&text, self.composer.selected_range(cx))
        else {
            return;
        };
        let bindings = &self.prompt_stash(self.active).computers;
        if referenced(bindings, &text).take(LIMIT).count() >= LIMIT {
            self.notice(
                self.theme.tr(
                    "Mention up to 8 computers per message",
                    "每条消息最多提及 8 台电脑",
                ),
                cx,
            );
            return;
        }
        let Some(marker) = marker_for(computer, bindings, &text) else {
            self.notice(
                self.theme
                    .tr("Could not insert this computer", "无法插入这台电脑"),
                cx,
            );
            return;
        };
        let (updated, caret) = mentions::insert_reference_at(&text, span.start..span.end, &marker);
        self.prompt_stash_mut(self.active)
            .computers
            .insert(marker, computer.host_id.clone());
        self.composer
            .set_value_with_selection(updated, caret..caret, window, cx);
        self.composer.open_menu = None;
        self.composer.clear_mention_browse();
        self.composer.focus(window, cx);
        cx.notify();
    }

    pub(super) fn draft_computer_mentions(
        &self,
        text: &str,
    ) -> Result<Vec<HostMention>, &'static str> {
        let bindings = &self.prompt_stash(self.active).computers;
        if bindings.is_empty() || !text.contains("[@") {
            return Ok(Vec::new());
        }
        let rows = self.computers();
        let mut refs: Vec<HostMention> = Vec::new();
        for (index, (marker, host_id)) in referenced(bindings, text).enumerate() {
            if index >= LIMIT {
                return Err(self.theme.tr(
                    "Mention up to 8 computers per message",
                    "每条消息最多提及 8 台电脑",
                ));
            }
            if refs.iter().any(|item| item.marker == *marker) {
                continue;
            }
            let Some(row) = rows
                .iter()
                .find(|row| row.host_id == *host_id && row.selectable())
            else {
                return Err(self.theme.tr(
                    "A referenced computer is unavailable. Reconnect it or remove the mention.",
                    "提及的电脑不可用，请重新连接或移除该引用。",
                ));
            };
            refs.push(HostMention {
                marker: marker.clone(),
                computer: row.clone(),
            });
        }
        Ok(refs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn peer() -> Computer {
        Computer {
            host_id: Some("server".into()),
            name: "Lab".into(),
            host_name: Some("Box".into()),
            status: Status::Standby,
            platform: "linux".into(),
            aliases: vec!["WSL".into()],
        }
    }

    #[test]
    fn only_selected_markers_resolve_and_duplicate_names_stay_distinct() {
        let mut bindings = Bindings::new();
        let computer = peer();
        assert_eq!(
            marker_for(&computer, &bindings, "[@Lab]").as_deref(),
            Some("[@Lab #2]")
        );
        bindings.insert("[@Lab]".to_owned(), None);
        let second = marker_for(&computer, &bindings, "").unwrap();
        assert_eq!(second, "[@Lab #2]");
        bindings.insert(second.clone(), computer.host_id.clone());
        assert_eq!(marker_for(&computer, &bindings, &second), Some(second));
        let ids: Vec<_> = referenced(&bindings, "请用 [@Lab #2] [@未知] [@Lab]")
            .map(|(_, id)| id.as_deref())
            .collect();
        assert_eq!(ids, vec![Some("server"), None]);
    }

    #[test]
    fn standby_is_selectable_and_search_matches_across_host_fields() {
        let mut computer = peer();
        assert!(computer.selectable());
        assert!(computer.score("box linux wsl").is_some());
        assert!(computer.score("box mac").is_none());
        computer.status = Status::Connecting;
        assert!(!computer.selectable());
        computer.status = Status::Offline;
        assert!(!computer.selectable());
    }
}
