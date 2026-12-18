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
    Binary {},
    TooLarge {},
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
        Ok(ProbeResponse::Binary {} | ProbeResponse::TooLarge {}) => Some(DiskStatus::NonText),
        Err(_) => Some(DiskStatus::ProbeFailed(Failure::Failed)),
    }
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
}
