//! The picker owns the bytes. A file upload can redeem a one-use ticket only
//! for the exact workspace, row and destination for which the user chose it.
use super::*;
use std::{
    path::Path,
    sync::{LazyLock, Mutex, Weak},
};

pub const MAX_BYTES: u64 = 20 * 1024 * 1024;
static PENDING: LazyLock<Mutex<HashMap<String, (Weak<Selection>, bool)>>> =
    LazyLock::new(Default::default);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Destination {
    pub host: String,
    pub workspace: String,
    pub generation: u64,
    pub row: usize,
    pub project: String,
    pub folder: String,
}

struct Selection {
    target: Destination,
    name: String,
    id: String,
    bytes: Vec<u8>,
    selected: Instant,
}

#[derive(Clone)]
pub struct Upload(Arc<Selection>);

impl std::fmt::Debug for Upload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Upload")
            .field("size", &self.0.bytes.len())
            .finish_non_exhaustive()
    }
}
impl PartialEq for Upload {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for Upload {}

impl Upload {
    /// Called on the file picker worker. Never deserialize a local path from a request.
    pub fn select(target: Destination, path: &Path) -> Result<Self, &'static str> {
        if !path.is_absolute() || target.workspace.is_empty() || target.generation == 0 {
            return Err(INVALID_PATH);
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(INVALID_PATH)?
            .to_owned();
        let bytes = crate::desktop::ssh::vault::read_checked_file(path, MAX_BYTES)
            .map_err(|_| OPERATION_RESTRICTED)?
            .ok_or(NOT_FOUND)?;
        Ok(Self(Arc::new(Selection {
            target,
            name,
            id: generate_uuid_v4()?,
            bytes,
            selected: Instant::now(),
        })))
    }

    pub fn issue(&self, replace: bool) -> String {
        let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|_, (s, _)| s.strong_count() != 0 && !s.ptr_eq(&Arc::downgrade(&self.0)));
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let ticket = format!(
            "{}-{}",
            self.0.id,
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        pending.insert(ticket.clone(), (Arc::downgrade(&self.0), replace));
        ticket
    }
}

pub(super) fn redeem(
    ticket: &str,
    target: Destination,
    name: &str,
    replace: bool,
) -> Result<Vec<u8>, &'static str> {
    let (selection, allow_replace) = PENDING
        .lock()
        .map_err(|_| REQUEST_FAILED)?
        .remove(ticket)
        .ok_or(OPERATION_RESTRICTED)?;
    let selection = selection.upgrade().ok_or(OPERATION_RESTRICTED)?;
    if selection.target != target
        || selection.name != name
        || replace != allow_replace
        || selection.selected.elapsed() > Duration::from_secs(600)
    {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(selection.bytes.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_bytes_cannot_follow_replacements_replays_or_reconnects() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("selected.txt");
        std::fs::write(&path, b"chosen").unwrap();
        let target = Destination {
            host: "host".into(),
            workspace: "workspace".into(),
            generation: 7,
            row: 2,
            project: "/project".into(),
            folder: "docs".into(),
        };
        let selection = Upload::select(target.clone(), &path).unwrap();
        std::fs::write(&path, b"replacement").unwrap();
        let ticket = selection.issue(false);
        assert_eq!(
            redeem(&ticket, target.clone(), "selected.txt", false).unwrap(),
            b"chosen"
        );
        assert_eq!(
            redeem(&ticket, target.clone(), "selected.txt", false),
            Err(OPERATION_RESTRICTED)
        );
        for wrong in [
            Destination {
                generation: 8,
                ..target.clone()
            },
            Destination {
                workspace: "other".into(),
                ..target.clone()
            },
            Destination {
                row: 3,
                ..target.clone()
            },
            Destination {
                folder: "elsewhere".into(),
                ..target.clone()
            },
            Destination {
                host: "other".into(),
                ..target.clone()
            },
            Destination {
                project: "/other".into(),
                ..target.clone()
            },
        ] {
            assert_eq!(
                redeem(&selection.issue(false), wrong, "selected.txt", false),
                Err(OPERATION_RESTRICTED)
            );
        }
        assert_eq!(
            redeem(
                &selection.issue(false),
                target.clone(),
                "selected.txt",
                true
            ),
            Err(OPERATION_RESTRICTED)
        );
        let ticket = selection.issue(true);
        drop(selection);
        assert_eq!(
            redeem(&ticket, target, "selected.txt", true),
            Err(OPERATION_RESTRICTED)
        );
    }
}
