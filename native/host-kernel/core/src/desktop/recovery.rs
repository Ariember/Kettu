//! Native startup recovery for interrupted sessions and stale process markers.
//!
//! Runs once under the exclusive `ProfileLock` before `Local::load`. Reconciles
//! `<profile>/update-resume.json`, `<profile>/state/running-sessions.json`, and
//! `<profile>/state/agent-processes.json` into persisted profile state without
//! spawning or killing processes or auto-resuming user sessions.

mod fs_safe;
mod process;
mod sessions;

#[cfg(test)]
mod tests;

use std::path::Path;

use fs_safe::{
    ERR_HOST_START_FAILED, ERR_INVALID_REQUEST, MAX_SAFE_INT, read_reserved_user_data_env,
    validate_profile_root,
};
use process::{ProcessProbe, probe_os_process, recover_agent_processes};
use sessions::recover_sessions;

/// Reconciles interrupted user session markers and stale agent process records
/// for `profile` at wall-clock epoch milliseconds `now`.
///
/// Safety guarantees:
/// - Rejects relative, root, symlinked, reparse-point, or reserved profiles.
/// - Never spawns agents, auto-resumes turns, or kills OS processes.
/// - Commits `state/sessions.json` atomically with compare-and-swap checks
///   before clearing `state/running-sessions.json` or `update-resume.json`.
/// - Preserves active or unverifiable process markers and refuses to overwrite
///   corrupted state files.
pub fn recover(profile: &Path, now: i64) -> Result<(), &'static str> {
    let reserved_user_data = read_reserved_user_data_env()?;
    recover_with(
        profile,
        now,
        reserved_user_data.as_deref(),
        std::process::id(),
        &probe_os_process,
    )
}

fn recover_with(
    profile: &Path,
    now: i64,
    reserved_user_data: Option<&Path>,
    current_pid: u32,
    probe: &dyn Fn(u32) -> ProcessProbe,
) -> Result<(), &'static str> {
    if !(0..=MAX_SAFE_INT).contains(&now) {
        return Err(ERR_INVALID_REQUEST);
    }
    let profile_exists = validate_profile_root(profile, reserved_user_data)?;
    if !profile_exists {
        return Ok(());
    }

    // Reject a symlinked or non-directory state entry before touching any files.
    if let Some((_, meta)) = fs_safe::probe_rel_entry(profile, &["state"])?
        && !meta.is_dir()
    {
        return Err(ERR_HOST_START_FAILED);
    }

    recover_sessions(profile, now as u64)?;
    recover_agent_processes(profile, current_pid, probe)?;
    Ok(())
}
