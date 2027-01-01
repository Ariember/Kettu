//! Native desktop broker implementation of the `roles` service.
//!
//! Mirrors `native/desktop/preview/live-roles.ts` and `src/agent-host/roles/*`:
//! - Persists user-authored roles as Markdown files with YAML front matter under
//!   `<profile>/marketplace/roles/<slug>.md`.
//! - Supports `list`, `show`, `save` (create, edit, rename, case-only rename), and `delete`.
//! - Enforces strict wire key allowlists, field validation, 32 KiB size limits, symlink/reparse
//!   guards, case-insensitive collision protection (including unreadable files), inherited `needs`
//!   on partial edits, explicit delete confirmation, and path-free wire responses.
use super::*;
use std::fs;

mod format;
mod store;
mod wire;

#[cfg(test)]
mod tests;

impl Local {
    pub(super) fn roles_service(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        id: usize,
        data: &Value,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let _ = (resume, responses);
        handle_roles_request(path, data, |real_profile, rel, _is_dir| {
            let project = real_profile.to_str().ok_or("operation_restricted")?;
            let req = json!({
                "action": "reveal",
                "project": project,
                "path": rel,
            });
            workspace
                .files
                .handle_scoped_with_session(path, real_profile, real_profile, id, None, &req)
                .map(|_| ())
                .map_err(|code| match code {
                    "operation_restricted" => "operation_restricted",
                    "not_found" => "not_found",
                    _ => "request_failed",
                })
        })
    }
}

fn handle_roles_request<R>(path: &Path, data: &Value, reveal: R) -> ResultOf<Value>
where
    R: FnMut(&Path, &str, bool) -> ResultOf<()>,
{
    match wire::parse_request(data)? {
        wire::Request::List => {
            let roles = store::list_roles(path)?;
            Ok(json!({
                "roles": roles.iter().map(wire::WireRole::to_json).collect::<Vec<_>>(),
            }))
        }
        wire::Request::Show { slug } => show_with_revealer(path, slug.as_deref(), reveal),
        wire::Request::Save(req) => {
            let saved = store::save_role(path, &req)?;
            Ok(build_save_response(&saved, store::list_roles(path)))
        }
        wire::Request::Delete { slug } => {
            store::delete_role(path, &slug)?;
            Ok(build_delete_response(&slug, store::list_roles(path)))
        }
    }
}

fn build_save_response(saved: &wire::WireRole, read_back: ResultOf<Vec<wire::WireRole>>) -> Value {
    match read_back {
        Ok(roles) => json!({
            "role": saved.to_json(),
            "roles": roles.iter().map(wire::WireRole::to_json).collect::<Vec<_>>(),
            "refreshed": true,
        }),
        Err(code) => json!({
            "role": saved.to_json(),
            "refreshed": false,
            "refreshError": code,
        }),
    }
}

fn build_delete_response(deleted_slug: &str, read_back: ResultOf<Vec<wire::WireRole>>) -> Value {
    match read_back {
        Ok(roles) => json!({
            "deletedSlug": deleted_slug,
            "roles": roles.iter().map(wire::WireRole::to_json).collect::<Vec<_>>(),
            "refreshed": true,
        }),
        Err(code) => json!({
            "deletedSlug": deleted_slug,
            "refreshed": false,
            "refreshError": code,
        }),
    }
}

fn show_with_revealer<R>(profile: &Path, slug: Option<&str>, mut reveal: R) -> ResultOf<Value>
where
    R: FnMut(&Path, &str, bool) -> ResultOf<()>,
{
    let real_profile = store::validate_profile_root(profile)?;
    if let Some(slug) = slug {
        let roles = store::list_roles(&real_profile)?;
        if !roles.iter().any(|role| role.slug == slug) {
            return Err("not_found");
        }
    }

    let roles_dir = if slug.is_none() {
        store::ensure_roles_dir(&real_profile)?
    } else {
        store::probe_roles_dir(&real_profile)?.ok_or("not_found")?
    };

    let (rel, is_dir) = match slug {
        None => ("marketplace/roles".to_owned(), true),
        Some(slug) => {
            let target = roles_dir.join(format!("{slug}.md"));
            let meta = fs::symlink_metadata(&target).map_err(|err| {
                if err.kind() == io::ErrorKind::NotFound {
                    "not_found"
                } else {
                    "operation_restricted"
                }
            })?;
            if !meta.is_file() || store::is_symlink_or_reparse(&meta) {
                return Err("operation_restricted");
            }
            (format!("marketplace/roles/{slug}.md"), false)
        }
    };

    reveal(&real_profile, &rel, is_dir)?;
    Ok(json!({ "shown": true }))
}
