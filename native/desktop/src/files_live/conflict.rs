use super::Failure;
use serde::Deserialize;
use serde_json::Value;

/// Disk state observed by a controlled read-only probe for a dirty document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DiskStatus {
    /// Asynchronous probe is in flight.
    Probing,
    /// Disk holds a different editable text version; confirmed strong-version overwrite is allowed.
    Changed { disk_version: String, size: u64 },
    /// Disk file became read-only or contains redacted secrets; overwrite is forbidden.
    ReadOnly { redacted: bool },
    /// Disk file became binary or too large; overwrite is forbidden.
    NonText,
    /// Disk file no longer exists; overwrite is forbidden.
    Missing,
    /// Probe request failed; user may explicitly retry probing.
    ProbeFailed(Failure),
}

impl DiskStatus {
    pub(crate) fn overwrite_version(&self) -> Option<&str> {
        match self {
            Self::Changed { disk_version, .. } => Some(disk_version.as_str()),
            _ => None,
        }
    }
}

pub(crate) fn short_version(version: &str) -> &str {
    version.get(..8).unwrap_or(version)
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum ProbeResponse {
    Text {
        size: u64,
        version: Option<String>,
        redacted: bool,
    },
    Binary {
        #[serde(default)]
        version: Option<String>,
    },
    TooLarge {
        #[serde(default)]
        version: Option<String>,
    },
    Directory {},
}

/// Evaluates a controlled probe response against the editor's baseline version.
/// Returns `None` when disk reverted to the exact baseline version (no conflict).
pub(crate) fn evaluate_probe(
    baseline_version: Option<&str>,
    result: Result<Value, Failure>,
) -> Option<DiskStatus> {
    let data = match result {
        Ok(data) => data,
        Err(Failure::Missing) => return Some(DiskStatus::Missing),
        Err(error) => return Some(DiskStatus::ProbeFailed(error)),
    };
    match serde_json::from_value::<ProbeResponse>(data) {
        Ok(ProbeResponse::Text {
            size,
            version,
            redacted,
        }) => match version {
            None => Some(DiskStatus::ReadOnly { redacted }),
            Some(_) if redacted => Some(DiskStatus::ReadOnly { redacted: true }),
            Some(disk_version) => {
                if baseline_version == Some(disk_version.as_str()) {
                    None
                } else {
                    Some(DiskStatus::Changed { disk_version, size })
                }
            }
        },
        Ok(
            ProbeResponse::Binary { .. }
            | ProbeResponse::TooLarge { .. }
            | ProbeResponse::Directory {},
        ) => Some(DiskStatus::NonText),
        Err(_) => Some(DiskStatus::ProbeFailed(Failure::Failed)),
    }
}

/// Upstream-aligned conflict classification covering directory replacement, versioned binary/too-large
/// files, direct single-step "Keep mine" (no duplicate overwrite prompt), and "Save as copy".
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiskKind {
    Text,
    Binary,
    TooLarge,
    Directory,
    Missing,
    ReadOnly,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ConflictState {
    pub changed_on_disk: bool,
    pub disk_version: Option<String>,
    pub disk_kind: Option<DiskKind>,
    pub kept_version: Option<String>,
    pub saving_copy: bool,
    pub error: Option<Failure>,
}

#[allow(dead_code)]
impl ConflictState {
    pub(crate) fn can_keep_mine(&self) -> bool {
        self.changed_on_disk && self.disk_version.is_some()
    }

    pub(crate) fn can_auto_save(&self) -> bool {
        !self.changed_on_disk
    }

    /// Directly authorizes overwriting the verified disk version without a second modal prompt.
    pub(crate) fn keep_mine(&mut self) -> Option<String> {
        if !self.changed_on_disk {
            return None;
        }
        let version = self.disk_version.take()?;
        self.changed_on_disk = false;
        self.disk_kind = None;
        self.kept_version = Some(version.clone());
        self.error = None;
        Some(version)
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn apply_probe(
        &mut self,
        baseline_version: Option<&str>,
        result: Result<Value, Failure>,
    ) {
        let data = match result {
            Ok(data) => data,
            Err(Failure::Missing) => {
                self.changed_on_disk = true;
                self.disk_version = None;
                self.disk_kind = Some(DiskKind::Missing);
                self.kept_version = None;
                self.error = None;
                return;
            }
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        match serde_json::from_value::<ProbeResponse>(data) {
            Ok(ProbeResponse::Text {
                version, redacted, ..
            }) => {
                let verifiable = version.filter(|_| !redacted);
                if verifiable.is_some() && verifiable.as_deref() == baseline_version {
                    self.clear();
                    return;
                }
                if verifiable.is_some() && verifiable == self.kept_version {
                    self.changed_on_disk = false;
                    self.disk_version = None;
                    self.disk_kind = None;
                    self.error = None;
                    return;
                }
                self.changed_on_disk = true;
                self.disk_kind = Some(if verifiable.is_some() {
                    DiskKind::Text
                } else {
                    DiskKind::ReadOnly
                });
                self.disk_version = verifiable;
                self.kept_version = None;
                self.error = None;
            }
            Ok(ProbeResponse::Binary { version }) => {
                self.changed_on_disk = true;
                self.disk_kind = Some(DiskKind::Binary);
                self.disk_version = version;
                self.kept_version = None;
                self.error = None;
            }
            Ok(ProbeResponse::TooLarge { version }) => {
                self.changed_on_disk = true;
                self.disk_kind = Some(DiskKind::TooLarge);
                self.disk_version = version;
                self.kept_version = None;
                self.error = None;
            }
            Ok(ProbeResponse::Directory {}) => {
                self.changed_on_disk = true;
                self.disk_kind = Some(DiskKind::Directory);
                self.disk_version = None;
                self.kept_version = None;
                self.error = None;
            }
            Err(_) => {
                self.error = Some(Failure::Failed);
            }
        }
    }
}

#[allow(dead_code)]
const MAX_COPY_COMPONENT_LEN: usize = 255;

/// Formats the `n`th sibling copy filename (`a copy.ts`, `a copy 2.ts`), clamped cleanly
/// on UTF-8/char boundaries within 255 bytes/units so Save as Copy matches upstream naming.
#[allow(dead_code)]
pub(crate) fn copy_file_name(name: &str, n: usize, folder: bool) -> Option<String> {
    let dot = if folder { None } else { name.rfind('.') };
    let (stem, ext) = match dot {
        Some(pos) if pos > 0 => (&name[..pos], &name[pos..]),
        _ => (name, ""),
    };
    let suffix = if n > 1 {
        format!(" copy {n}")
    } else {
        " copy".to_owned()
    };
    let candidate = format!("{stem}{suffix}{ext}");
    if candidate.len() <= MAX_COPY_COMPONENT_LEN {
        return Some(candidate);
    }
    let budget = MAX_COPY_COMPONENT_LEN
        .saturating_sub(suffix.len())
        .saturating_sub(ext.len());
    if budget == 0 {
        return None;
    }
    let mut trimmed = String::new();
    for ch in stem.chars() {
        if trimmed.len() + ch.len_utf8() > budget {
            break;
        }
        trimmed.push(ch);
    }
    if trimmed.is_empty() {
        return None;
    }
    Some(format!("{trimmed}{suffix}{ext}"))
}

#[allow(dead_code)]
pub(crate) fn next_copy_path(path: &str, n: usize) -> Option<String> {
    let (folder, base) = match path.rsplit_once('/') {
        Some((f, b)) => (Some(f), b),
        None => (None, path),
    };
    let copied = copy_file_name(base, n, false)?;
    Some(match folder {
        Some(f) => format!("{f}/{copied}"),
        None => copied,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn probe_distinguishes_revert_changed_readonly_nontext_and_missing() {
        let v1 = "a".repeat(64);
        let v2 = "b".repeat(64);

        // Disk matching baseline clears conflict.
        assert_eq!(
            evaluate_probe(
                Some(&v1),
                Ok(json!({"kind": "text", "size": 10, "version": v1, "redacted": false}))
            ),
            None
        );

        // Different editable text version exposes strong overwrite version.
        let changed = evaluate_probe(
            Some(&v1),
            Ok(json!({"kind": "text", "size": 24, "version": v2, "redacted": false})),
        );
        assert_eq!(
            changed,
            Some(DiskStatus::Changed {
                disk_version: v2.clone(),
                size: 24,
            })
        );
        assert_eq!(
            changed.as_ref().and_then(DiskStatus::overwrite_version),
            Some(v2.as_str())
        );

        // Redacted or read-only files forbid overwrite.
        let redacted = evaluate_probe(
            Some(&v1),
            Ok(json!({"kind": "text", "size": 24, "version": v2, "redacted": true})),
        );
        assert_eq!(redacted, Some(DiskStatus::ReadOnly { redacted: true }));
        assert!(
            redacted
                .as_ref()
                .and_then(DiskStatus::overwrite_version)
                .is_none()
        );

        let readonly = evaluate_probe(
            Some(&v1),
            Ok(json!({"kind": "text", "size": 24, "version": null, "redacted": false})),
        );
        assert_eq!(readonly, Some(DiskStatus::ReadOnly { redacted: false }));
        assert!(
            readonly
                .as_ref()
                .and_then(DiskStatus::overwrite_version)
                .is_none()
        );

        // Binary, too-large, missing, and transport errors never expose an overwrite version.
        assert_eq!(
            evaluate_probe(Some(&v1), Ok(json!({"kind": "binary", "size": 12}))),
            Some(DiskStatus::NonText)
        );
        assert_eq!(
            evaluate_probe(Some(&v1), Ok(json!({"kind": "too-large", "size": 9999999}))),
            Some(DiskStatus::NonText)
        );
        assert_eq!(
            evaluate_probe(Some(&v1), Err(Failure::Missing)),
            Some(DiskStatus::Missing)
        );
        assert_eq!(
            evaluate_probe(Some(&v1), Err(Failure::Disconnected)),
            Some(DiskStatus::ProbeFailed(Failure::Disconnected))
        );
        assert_eq!(short_version(&v2), "bbbbbbbb");
        assert_eq!(short_version("abc"), "abc");
    }

    #[test]
    fn conflict_state_supports_direct_keep_mine_directory_replacement_and_copy_names() {
        let v1 = "a".repeat(64);
        let v2 = "b".repeat(64);
        let mut state = ConflictState::default();
        assert!(state.can_auto_save());

        state.apply_probe(
            Some(&v1),
            Ok(json!({"kind": "text", "size": 12, "version": v2, "redacted": false})),
        );
        assert!(state.changed_on_disk);
        assert!(!state.can_auto_save());
        assert!(state.can_keep_mine());
        assert_eq!(state.keep_mine().as_deref(), Some(v2.as_str()));
        assert!(!state.changed_on_disk);
        assert_eq!(state.kept_version.as_deref(), Some(v2.as_str()));

        // Directory replacement blocks keep_mine so Save as Copy is offered instead.
        state.apply_probe(Some(&v1), Ok(json!({"kind": "directory"})));
        assert_eq!(state.disk_kind, Some(DiskKind::Directory));
        assert!(!state.can_keep_mine());
        assert!(state.keep_mine().is_none());

        // Versioned binary/too-large changes allow single-step keep_mine; unversioned ones block it.
        let v3 = "c".repeat(64);
        state.apply_probe(Some(&v1), Ok(json!({"kind": "binary", "version": v3})));
        assert_eq!(state.disk_kind, Some(DiskKind::Binary));
        assert!(state.can_keep_mine());
        assert_eq!(state.keep_mine().as_deref(), Some(v3.as_str()));
        assert_eq!(state.kept_version.as_deref(), Some(v3.as_str()));
        // A newer disk edit invalidates kept_version and re-enables the conflict bar.
        let v4 = "d".repeat(64);
        state.apply_probe(Some(&v1), Ok(json!({"kind": "too-large", "version": v4})));
        assert!(state.changed_on_disk);
        assert_eq!(state.disk_kind, Some(DiskKind::TooLarge));
        assert!(state.kept_version.is_none());
        assert!(state.can_keep_mine());
        state.apply_probe(Some(&v1), Ok(json!({"kind": "binary"})));
        assert!(!state.can_keep_mine());
        assert!(state.keep_mine().is_none());

        assert_eq!(
            next_copy_path("src/app.ts", 1).as_deref(),
            Some("src/app copy.ts")
        );
        assert_eq!(
            next_copy_path("src/app.ts", 3).as_deref(),
            Some("src/app copy 3.ts")
        );
        assert_eq!(
            next_copy_path(".gitignore", 1).as_deref(),
            Some(".gitignore copy")
        );
    }
}
