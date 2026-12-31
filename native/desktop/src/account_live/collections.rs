//! Only reviewed, account-scoped choices and opaque references cross the UI wire.
//! Credentials, editable record IDs, and item contents are excluded.
use crate::ui::Theme;
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeMap};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Collection {
    Themes,
    Skills,
    Mcp,
    Workflows,
    CommandsRoles,
    Memory,
    Secrets,
    HostsNetwork,
    TasksBoard,
    BotPersonas,
    BotPersonasBackupOnly,
    Routines,
    SshBookmarks,
    ModelProviders,
}

impl Collection {
    pub(super) const ALL: [Self; 14] = [
        Self::Themes,
        Self::Skills,
        Self::Mcp,
        Self::Workflows,
        Self::CommandsRoles,
        Self::Memory,
        Self::Secrets,
        Self::HostsNetwork,
        Self::TasksBoard,
        Self::BotPersonas,
        Self::BotPersonasBackupOnly,
        Self::Routines,
        Self::SshBookmarks,
        Self::ModelProviders,
    ];
    pub(super) const fn optional(self) -> bool {
        matches!(
            self,
            Self::BotPersonas
                | Self::BotPersonasBackupOnly
                | Self::Routines
                | Self::SshBookmarks
                | Self::ModelProviders
        )
    }
    pub(super) const fn row(self) -> &'static str {
        match self {
            Self::Themes => "domain-themes",
            Self::Skills => "domain-skills",
            Self::Mcp => "domain-mcp",
            Self::Workflows => "domain-workflows",
            Self::CommandsRoles => "domain-commands-roles",
            Self::Memory => "domain-memory",
            Self::Secrets => "domain-secrets",
            Self::HostsNetwork => "domain-hosts-network",
            Self::TasksBoard => "domain-tasks-board",
            Self::BotPersonas => "opt-bot-personas",
            Self::BotPersonasBackupOnly => "bot-personas-backup-only",
            Self::Routines => "opt-routines",
            Self::SshBookmarks => "opt-ssh-bookmarks",
            Self::ModelProviders => "opt-model-providers",
        }
    }
    pub(super) fn name(self, t: Theme) -> &'static str {
        match self {
            Self::Themes => t.setting("sync.core.themes.name"),
            Self::Skills => t.setting("sync.core.skills.name"),
            Self::Mcp => t.setting("sync.core.mcp.name"),
            Self::Workflows => t.setting("sync.core.workflows.name"),
            Self::CommandsRoles => t.setting("sync.core.commandsRoles.name"),
            Self::Memory => t.setting("sync.core.memory.name"),
            Self::Secrets => t.setting("sync.core.secrets.name"),
            Self::HostsNetwork => t.setting("sync.core.hostsNetwork.name"),
            Self::TasksBoard => t.setting("sync.core.tasksBoard.name"),
            Self::BotPersonas => t.setting("sync.optional.botPersonas.name"),
            Self::BotPersonasBackupOnly => t.setting("sync.optional.botPersonasBackupOnly.name"),
            Self::Routines => t.setting("sync.optional.routines.name"),
            Self::SshBookmarks => t.setting("sync.optional.sshBookmarks.name"),
            Self::ModelProviders => t.setting("sync.optional.modelProviders.name"),
        }
    }
    pub(super) fn description(self, t: Theme) -> &'static str {
        match self {
            Self::Themes => t.setting("sync.core.themes.description"),
            Self::Skills => t.setting("sync.core.skills.description"),
            Self::Mcp => t.setting("sync.core.mcp.description"),
            Self::Workflows => t.setting("sync.core.workflows.description"),
            Self::CommandsRoles => t.setting("sync.core.commandsRoles.description"),
            Self::Memory => t.setting("sync.core.memory.description"),
            Self::Secrets => t.setting("sync.core.secrets.description"),
            Self::HostsNetwork => t.setting("sync.core.hostsNetwork.description"),
            Self::TasksBoard => t.setting("sync.core.tasksBoard.description"),
            Self::BotPersonas => t.setting("sync.optional.botPersonas.description"),
            Self::BotPersonasBackupOnly => {
                t.setting("sync.optional.botPersonasBackupOnly.description")
            }
            Self::Routines => t.setting("sync.optional.routines.description"),
            Self::SshBookmarks => t.setting("sync.optional.sshBookmarks.description"),
            Self::ModelProviders => t.setting("sync.optional.modelProviders.description"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Choices(u16);

impl Choices {
    pub(super) fn empty(&self) -> bool {
        self.0 == 0
    }
    pub(super) fn has(self, key: Collection) -> bool {
        self.0 & (1 << key as u16) != 0
    }
    pub(super) fn toggle(&mut self, key: Collection) {
        self.0 ^= 1 << key as u16;
        if !self.has(Collection::BotPersonas) {
            self.0 &= !(1 << Collection::BotPersonasBackupOnly as u16);
        }
    }
    pub(super) fn allows(self, next: Self, summary: Option<&Summary>) -> bool {
        Collection::ALL
            .into_iter()
            .all(|key| !next.has(key) || self.has(key) || summary.is_some_and(|s| s.supports(key)))
    }
}

impl Serialize for Choices {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.count_ones() as usize))?;
        for key in Collection::ALL {
            if self.has(key) {
                map.serialize_entry(&key, &true)?;
            }
        }
        map.end()
    }
}
impl<'de> Deserialize<'de> for Choices {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let values = BTreeMap::<String, bool>::deserialize(deserializer)?;
        let mut choices = Self::default();
        let mut parsed = Vec::with_capacity(values.len());
        for (raw, on) in values {
            if raw == "plugins" {
                continue;
            }
            let key: Collection = serde_json::from_value(serde_json::Value::String(raw))
                .map_err(|_| serde::de::Error::custom("Invalid sync selection"))?;
            if !on {
                return Err(serde::de::Error::custom("Invalid sync selection"));
            }
            parsed.push(key);
        }
        parsed.sort();
        for key in parsed {
            if key == Collection::BotPersonasBackupOnly && !choices.has(Collection::BotPersonas) {
                return Err(serde::de::Error::custom("Invalid sync selection"));
            }
            choices.toggle(key);
        }
        Ok(choices)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Operation {
    Receive,
    RemoveLocal,
    Send,
    RemoveRemote,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Risk {
    Relay,
    Credential,
    Webhook,
    Forward,
    Inbox,
    Ssh,
    Alias,
    Executable,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    pub(super) collection: Collection,
    pub(super) operation: Operation,
    pub(super) count: u64,
    pub(super) risks: Vec<Risk>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Documents {
    pub(super) local_bytes: u64,
    pub(super) remote_bytes: u64,
    pub(super) local_lines: u64,
    pub(super) remote_lines: u64,
    pub(super) local_at: i64,
    pub(super) remote_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Item {
    pub(super) documents: Option<Documents>,
    pub(super) collection: Collection,
    pub(super) reference: String,
    pub(super) risks: Vec<Risk>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Decision {
    Apply,
    Cancel,
    Approve,
    Reject,
    Local,
    Remote,
    Both,
    Takeover,
}

impl Decision {
    pub(super) fn valid(self, index: usize) -> bool {
        if matches!(self, Self::Apply | Self::Cancel) {
            index == 0
        } else {
            index < 32
        }
    }
}

fn deserialize_supported_collections<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<Collection>, D::Error> {
    let raw = Vec::<String>::deserialize(deserializer)?;
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        if item == "plugins" {
            continue;
        }
        let col: Collection = serde_json::from_value(serde_json::Value::String(item))
            .map_err(|_| serde::de::Error::custom("Invalid supported collection"))?;
        out.push(col);
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Summary {
    #[serde(deserialize_with = "deserialize_supported_collections")]
    supported: Vec<Collection>,
    #[serde(default)]
    pub(super) changes: Vec<Change>,
    #[serde(default)]
    pub(super) restoring: bool,
    #[serde(default)]
    pub(super) approvals: Vec<Item>,
    #[serde(default)]
    pub(super) conflicts: Vec<Item>,
    pub(super) compare_ticket: Option<String>,
    #[serde(default)]
    pub(super) remote_bots: u64,
    #[serde(default)]
    pub(super) bot_handles: Vec<String>,
    #[serde(default)]
    pub(super) deferred: u64,
}

impl Summary {
    pub(super) fn supports(&self, key: Collection) -> bool {
        self.supported
            .contains(&if key == Collection::BotPersonasBackupOnly {
                Collection::BotPersonas
            } else {
                key
            })
    }
    pub(super) fn valid(&self) -> bool {
        self.supported.len() < Collection::ALL.len()
            && self.supported.iter().enumerate().all(|(i, k)| {
                *k != Collection::BotPersonasBackupOnly && !self.supported[..i].contains(k)
            })
            && self.changes.len() <= self.supported.len() * 4
            && self.bot_handles.len() <= 32
            && self.bot_handles.len() as u64 <= self.remote_bots
            && (self.bot_handles.is_empty() || self.supports(Collection::BotPersonas))
            && self.bot_handles.iter().all(|handle| {
                !handle.is_empty()
                    && handle.len() <= 32
                    && handle.bytes().enumerate().all(|(i, b)| {
                        b.is_ascii_lowercase()
                            || b.is_ascii_digit()
                            || (i > 0 && matches!(b, b'_' | b'-'))
                    })
            })
            && self.approvals.len() <= 32
            && self.approvals.iter().all(|a| a.documents.is_none())
            && self.conflicts.iter().all(|c| {
                c.documents.is_none_or(|d| {
                    matches!(
                        c.collection,
                        Collection::Workflows | Collection::CommandsRoles
                    ) && d.local_at >= 0
                        && d.remote_at >= 0
                        && d.local_lines <= d.local_bytes
                        && d.remote_lines <= d.remote_bytes
                })
            })
            && self.conflicts.len() <= 32
            && self.compare_ticket.as_ref().is_none_or(|ticket| {
                ticket.len() == 32
                    && ticket
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                    && self.conflicts.iter().any(|i| i.documents.is_some())
            })
            && (!self.restoring || !self.changes.is_empty())
            && (self.changes.is_empty() || (self.approvals.is_empty() && self.conflicts.is_empty()))
            && self.changes.iter().all(|c| {
                self.supported.contains(&c.collection) && c.count > 0 && c.risks.len() <= 8
            })
            && self.approvals.iter().chain(&self.conflicts).all(|item| {
                self.supported.contains(&item.collection)
                    && item.risks.len() <= 8
                    && item.reference.len() == 8
                    && item
                        .reference
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            })
    }
    pub(super) fn can_decide(&self, choice: Decision, index: usize) -> bool {
        choice.valid(index)
            && match choice {
                Decision::Apply | Decision::Cancel => !self.changes.is_empty(),
                Decision::Approve | Decision::Reject => index < self.approvals.len(),
                Decision::Local | Decision::Remote => index < self.conflicts.len(),
                Decision::Both => self
                    .conflicts
                    .get(index)
                    .is_some_and(|c| c.documents.is_some()),
                Decision::Takeover => index < self.bot_handles.len(),
            }
    }
    pub(super) fn pending(&self) -> bool {
        !self.changes.is_empty() || !self.approvals.is_empty() || !self.conflicts.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn choices_are_sparse_and_backup_mode_requires_bots() {
        let mut choices = Choices::default();
        choices.toggle(Collection::TasksBoard);
        choices.toggle(Collection::BotPersonas);
        choices.toggle(Collection::BotPersonasBackupOnly);
        let payload = serde_json::to_value(choices).unwrap();
        assert_eq!(
            payload,
            json!({"tasksBoard":true,"botPersonas":true,"botPersonasBackupOnly":true})
        );
        assert_eq!(serde_json::from_value::<Choices>(payload).unwrap(), choices);
        choices.toggle(Collection::BotPersonas);
        assert_eq!(
            serde_json::to_value(choices).unwrap(),
            json!({"tasksBoard":true})
        );
        for invalid in [
            json!({"deviceKeys":true}),
            json!({"botPersonasBackupOnly":true}),
            json!({"mcp":false}),
        ] {
            assert!(serde_json::from_value::<Choices>(invalid).is_err());
        }
    }
}
