//! Strictly read-only SQLite access for external CLI session databases
//! (Cursor `store.db`, Antigravity `conversation_summaries.db`, ZCode, OpenCode).
//!
//! Prefers SQLite `immutable=1` URI mode whenever no active `-wal` sidecar exists
//! so opening never creates `-wal`/`-shm` sidecars or mutates external databases.
//! Mirrors `src/agent-host/session-import/sqlite-readonly.ts`.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};

const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const SQLITE_HEADER_BYTES: usize = 100;
const SQLITE_MIN_BYTES: u64 = 100;
const SQLITE_WAL_HEADER_BYTES: u64 = 32;
const DEFAULT_BUSY_TIMEOUT_MS: u64 = 250;

const SQLITE_BUSY: i32 = 5;
const SQLITE_LOCKED: i32 = 6;
const SQLITE_READONLY: i32 = 8;
const SQLITE_CANTOPEN: i32 = 14;

pub(super) struct SqliteReadOutcome<T> {
    pub value: Option<T>,
    pub locked: bool,
    pub missing: bool,
}

struct SqliteHeaderProbe {
    ready: bool,
    has_active_wal: bool,
    has_active_journal: bool,
}

fn sqlite_primary_code(err: &rusqlite::Error) -> Option<i32> {
    match err {
        rusqlite::Error::SqliteFailure(ffi_err, _) => Some(ffi_err.extended_code & 0xff),
        _ => None,
    }
}

fn is_sqlite_lock_err(err: &rusqlite::Error) -> bool {
    matches!(sqlite_primary_code(err), Some(SQLITE_BUSY | SQLITE_LOCKED))
}

fn is_sqlite_sidecar_denied_err(err: &rusqlite::Error) -> bool {
    matches!(
        sqlite_primary_code(err),
        Some(SQLITE_READONLY | SQLITE_CANTOPEN)
    )
}

fn encode_sqlite_uri_path(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            ' ' => out.push_str("%20"),
            _ => out.push(ch),
        }
    }
    out
}

pub(super) fn to_immutable_sqlite_uri(path: &Path, is_windows: bool) -> Option<String> {
    let raw = path.to_str()?;
    if is_windows {
        let stripped = if let Some(rest) = raw
            .strip_prefix("\\\\?\\UNC\\")
            .or_else(|| raw.strip_prefix("\\\\?\\unc\\"))
        {
            format!("\\\\{rest}")
        } else if let Some(rest) = raw.strip_prefix("\\\\?\\") {
            rest.to_owned()
        } else {
            raw.to_owned()
        };
        if let Some(unc) = stripped.strip_prefix("\\\\") {
            let encoded = encode_sqlite_uri_path(&unc.replace('\\', "/"));
            return Some(format!("file://{encoded}?immutable=1"));
        }
        let encoded = encode_sqlite_uri_path(&stripped.replace('\\', "/"));
        Some(format!("file:///{encoded}?immutable=1"))
    } else {
        let encoded = encode_sqlite_uri_path(raw);
        Some(format!("file:{encoded}?immutable=1"))
    }
}

fn probe_sqlite_file(db_path: &Path) -> Option<SqliteHeaderProbe> {
    let meta = fs::metadata(db_path).ok()?;
    if !meta.is_file() {
        return None;
    }
    if meta.len() < SQLITE_MIN_BYTES {
        return Some(SqliteHeaderProbe {
            ready: false,
            has_active_wal: false,
            has_active_journal: false,
        });
    }

    let raw_str = db_path.to_string_lossy();
    let journal_path = format!("{raw_str}-journal");
    let has_active_journal = fs::metadata(&journal_path).is_ok_and(|m| m.is_file() && m.len() > 0);
    let wal_path = format!("{raw_str}-wal");
    let has_active_wal =
        fs::metadata(&wal_path).is_ok_and(|m| m.is_file() && m.len() > SQLITE_WAL_HEADER_BYTES);

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    let Ok(mut file) = opts.open(db_path) else {
        return Some(SqliteHeaderProbe {
            ready: false,
            has_active_wal,
            has_active_journal,
        });
    };
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Some(SqliteHeaderProbe {
            ready: false,
            has_active_wal,
            has_active_journal,
        });
    }
    let mut header = [0u8; SQLITE_HEADER_BYTES];
    if file.read_exact(&mut header).is_err() || &header[..16] != SQLITE_MAGIC {
        return Some(SqliteHeaderProbe {
            ready: false,
            has_active_wal,
            has_active_journal,
        });
    }

    Some(SqliteHeaderProbe {
        ready: true,
        has_active_wal,
        has_active_journal,
    })
}

fn open_and_run_immutable<T, F>(
    db_path: &Path,
    is_windows: bool,
    run: &mut F,
) -> Result<T, rusqlite::Error>
where
    F: FnMut(&Connection) -> rusqlite::Result<T>,
{
    let uri = to_immutable_sqlite_uri(db_path, is_windows)
        .ok_or(rusqlite::Error::InvalidPath(db_path.to_path_buf()))?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW
        | OpenFlags::SQLITE_OPEN_URI;
    let conn = Connection::open_with_flags(uri, flags)?;
    let _ = conn.busy_timeout(Duration::from_millis(DEFAULT_BUSY_TIMEOUT_MS));
    let _ = conn.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;");
    run(&conn)
}

fn open_and_run_standard<T, F>(db_path: &Path, run: &mut F) -> Result<T, rusqlite::Error>
where
    F: FnMut(&Connection) -> rusqlite::Result<T>,
{
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(db_path, flags)?;
    let _ = conn.busy_timeout(Duration::from_millis(DEFAULT_BUSY_TIMEOUT_MS));
    let _ = conn.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;");
    run(&conn)
}

/// Opens an external SQLite database strictly read-only without creating `-wal`/`-shm` sidecars.
pub(super) fn with_readonly_sqlite<T, F>(
    db_path: &Path,
    is_windows: bool,
    mut run: F,
) -> SqliteReadOutcome<T>
where
    F: FnMut(&Connection) -> rusqlite::Result<T>,
{
    let Some(probe) = probe_sqlite_file(db_path) else {
        return SqliteReadOutcome {
            value: None,
            locked: false,
            missing: true,
        };
    };
    if !probe.ready {
        return SqliteReadOutcome {
            value: None,
            locked: false,
            missing: false,
        };
    }
    if probe.has_active_journal {
        return SqliteReadOutcome {
            value: None,
            locked: true,
            missing: false,
        };
    }

    if !probe.has_active_wal {
        match open_and_run_immutable(db_path, is_windows, &mut run) {
            Ok(value) => SqliteReadOutcome {
                value: Some(value),
                locked: false,
                missing: false,
            },
            Err(err) if is_sqlite_lock_err(&err) => SqliteReadOutcome {
                value: None,
                locked: true,
                missing: false,
            },
            Err(_) => match open_and_run_standard(db_path, &mut run) {
                Ok(value) => SqliteReadOutcome {
                    value: Some(value),
                    locked: false,
                    missing: false,
                },
                Err(fallback_err) => SqliteReadOutcome {
                    value: None,
                    locked: is_sqlite_lock_err(&fallback_err),
                    missing: false,
                },
            },
        }
    } else {
        match open_and_run_standard(db_path, &mut run) {
            Ok(value) => SqliteReadOutcome {
                value: Some(value),
                locked: false,
                missing: false,
            },
            Err(err) if is_sqlite_lock_err(&err) || is_sqlite_sidecar_denied_err(&err) => {
                match open_and_run_immutable(db_path, is_windows, &mut run) {
                    Ok(value) => SqliteReadOutcome {
                        value: Some(value),
                        locked: false,
                        missing: false,
                    },
                    Err(imm_err) => SqliteReadOutcome {
                        value: None,
                        locked: is_sqlite_lock_err(&imm_err) || is_sqlite_lock_err(&err),
                        missing: false,
                    },
                }
            }
            Err(_) => SqliteReadOutcome {
                value: None,
                locked: false,
                missing: false,
            },
        }
    }
}

/// Lists lowercase table and view names in a read-only SQLite database.
pub(super) fn sqlite_tables(conn: &Connection) -> HashSet<String> {
    let mut out = HashSet::new();
    let Ok(mut stmt) =
        conn.prepare("SELECT name FROM sqlite_master WHERE type IN ('table', 'view')")
    else {
        return out;
    };
    let Ok(mut rows) = stmt.query([]) else {
        return out;
    };
    while let Ok(Some(row)) = rows.next() {
        if let Ok(name) = row.get::<_, String>(0)
            && !name.is_empty()
        {
            out.insert(name.to_ascii_lowercase());
        }
    }
    out
}

pub(super) fn value_ref_raw_text(val: ValueRef<'_>) -> Option<String> {
    match val {
        ValueRef::Text(bytes) => String::from_utf8(bytes.to_vec()).ok(),
        _ => None,
    }
}

pub(super) fn value_ref_text(val: ValueRef<'_>) -> Option<String> {
    value_ref_raw_text(val).and_then(|s| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    })
}
