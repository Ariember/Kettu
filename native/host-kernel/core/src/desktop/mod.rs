//! Local desktop services. All disk and database work runs on a host thread.

pub mod account;
pub mod admin;
pub mod agents;
pub mod artifacts;
pub mod attachments;
pub mod background;
pub mod board;
pub mod bots;
pub mod bridge_install;
pub mod catalog;
pub mod commands;
pub mod drafts;
mod entries;
pub mod files;
pub mod git;
pub mod history;
pub mod hosting;
pub mod insights;
pub mod jobs;
pub mod linkpreview;
pub mod market;
pub mod memory;
pub mod migration;
pub mod move_recovery;
pub use catalog::management;
pub mod profile;
pub mod providers;
pub mod publishing;
pub mod recovery;
pub mod runtime;
pub mod schedules;
pub mod search;
pub mod settings;
mod shell;
pub mod sideagents;
pub mod sidechat;
pub mod ssh;
pub mod terminal;
mod terminal_metadata;
mod terminal_view;
pub mod thread_media;
mod threads;
pub mod usage;
pub mod workflows;
pub mod worktrees;

use rusqlite::{Connection, OpenFlags};
use std::path::Path;

fn strip_prefix_ignore_ascii_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let (head, tail) = text.split_at_checked(prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then_some(tail)
}

// The bridge and remote desktop installers share a single plugin registry.
static PLUGIN_REGISTRY: std::sync::Mutex<()> = std::sync::Mutex::new(());

// Even SQLITE_OPEN_READ_ONLY creates WAL and SHM files on a checkpointed
// database. Only use immutable mode when there is no journal to replay.
fn read_database(path: &Path) -> Result<Connection, &'static str> {
    let mut wal = false;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match std::fs::symlink_metadata(&name) {
            Ok(meta) => {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if meta.file_attributes() & 0x400 != 0 {
                        return Err("operation_restricted");
                    }
                }
                if !meta.is_file() {
                    return Err("operation_restricted");
                }
                if suffix == "-journal" && meta.len() > 0 {
                    return Err("recovery_required");
                }
                if suffix == "-wal" && meta.len() > 0 {
                    wal = true;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err("storage_unavailable"),
        }
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = if wal {
        Connection::open_with_flags(path, flags)
    } else {
        let escaped = path
            .to_str()
            .ok_or("invalid_path")?
            .replace('%', "%25")
            .replace('?', "%3f")
            .replace('#', "%23");
        #[cfg(windows)]
        let escaped = escaped.replace('\\', "/");
        let uri = format!("file:{escaped}?immutable=1");
        Connection::open_with_flags(uri, flags | OpenFlags::SQLITE_OPEN_URI)
    }
    .map_err(|_| "storage_unavailable")?;
    conn.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| "storage_unavailable")?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a disposable profile written by the real desktop service"]
    fn reopen_after_live_shutdown() {
        let parent =
            std::env::var_os("KETTU_TEST_PROFILE_PARENT").expect("isolated profile required");
        let path = Path::new(&parent).join("Oinas");
        assert!(path.starts_with(std::env::temp_dir()));
        let _broker = profile::BrokerLock::acquire(&path).unwrap();
        let _lock = profile::ProfileLock::acquire(&path).unwrap();
        let (raw, _) = settings::load_settings(&path, false, None).expect("desktop settings");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        assert_eq!(background::background(&path, &raw, now), Ok(None));
        let catalog = catalog::catalog(&path).expect("desktop catalog");
        assert_eq!(catalog["op"], "catalog");
        usage::today(&path, &raw).expect("today's totals");
    }
}
