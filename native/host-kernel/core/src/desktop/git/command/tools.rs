//! Provider CLIs share the Git runner's process limits and executable search.
//! Never use the repository as the process working directory or an executable source.

use super::*;

fn tool_command(
    root: &Path,
    tool: &str,
    keep_transport_env: bool,
) -> Result<Command, &'static str> {
    let windows = cfg!(windows);
    let root = validate_and_normalize_root(root, windows).map_err(|_| "operation_restricted")?;
    let dirs = resolve_repo_dirs(&root).map_err(|_| "operation_restricted")?;
    let excluded = collect_excluded_keys(&root, dirs.as_ref(), windows);
    let path = std::env::var("PATH").map_err(|_| "tool_missing")?;
    let ext = std::env::var("PATHEXT").ok();
    let exe = resolve_executable(tool, &path, ext.as_deref(), &excluded, windows)
        .ok_or("tool_missing")?;
    let mut cmd = Command::new(&exe);
    cmd.current_dir(exe.parent().ok_or("tool_missing")?)
        .env("PATH", sanitize_path_env(&path, &excluded, windows))
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GLAB_CHECK_UPDATE", "false")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("NO_COLOR", "1")
        .env("LC_ALL", "C")
        .env_remove("GH_REPO")
        .env_remove("GH_DEBUG")
        .env_remove("GLAB_DEBUG")
        .stdin(Stdio::null())
        .stderr(Stdio::piped());
    for name in REMOVED_CHILD_ENV {
        cmd.env_remove(name);
    }
    if !keep_transport_env {
        for name in NON_NETWORK_REMOVED_ENV {
            cmd.env_remove(name);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.env("NoDefaultCurrentDirectoryInExePath", "1")
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    Ok(cmd)
}

pub(in super::super) fn forge(
    root: &Path,
    tool: &str,
    args: &[&str],
    input: Option<&[u8]>,
) -> Result<String, &'static str> {
    if !matches!(tool, "gh" | "glab")
        || args.iter().any(|v| v.contains('\0'))
        || !matches!(
            args,
            [
                "api" | "pr" | "mr" | "repo" | "issue" | "search" | "--version" | "version",
                ..
            ] | ["auth", "status", ..]
        )
    {
        return Err("invalid_request");
    }
    // `gh repo create --push` invokes `git push` internally, so preserve SSH/askpass overrides.
    let keep_transport_env =
        tool == "gh" && args.starts_with(&["repo", "create"]) && args.contains(&"--push");
    let mut cmd = tool_command(root, tool, keep_transport_env)?;
    if tool == "gh" {
        cmd.env("GH_HOST", "github.com");
    }
    cmd.args(args);
    let output = capture(
        &mut cmd,
        input.map(<[u8]>::to_vec),
        Duration::from_secs(60),
        MAX_STDOUT_BYTES,
    )
    .map_err(|_| "request_failed")?;
    if !output.status.success() {
        let diagnostic = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
        return Err(
            if args.starts_with(&["auth", "status"])
                || output.status.code() == Some(4)
                || diagnostic.contains("http 401")
                || diagnostic.contains("auth login")
            {
                "auth_required"
            } else {
                "request_failed"
            },
        );
    }
    String::from_utf8(output.stdout).map_err(|_| "request_failed")
}

// curl on Windows ships with the OS. Disable config, URL expansion, ambient
// credentials and automatic redirects. Legacy GitHub logins have a CDN form.
pub(in super::super) fn avatar(root: &Path, url: &str) -> Result<Vec<u8>, &'static str> {
    let direct;
    let url = if let Some(login) = url
        .strip_prefix("https://github.com/")
        .and_then(|p| p.strip_suffix(".png?size=64"))
    {
        if login.is_empty()
            || !login
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err("invalid_request");
        }
        direct = format!("https://avatars.githubusercontent.com/{login}?s=64");
        direct.as_str()
    } else {
        url
    };
    if !(url.starts_with("https://avatars.githubusercontent.com/")
        || url.starts_with("https://www.gravatar.com/avatar/")
        || url.starts_with("https://secure.gravatar.com/avatar/")
        || url.starts_with("https://gravatar.com/avatar/"))
        || url.len() > 1024
        || url.contains(['\\', '@', '#'])
        || url.contains(char::is_control)
    {
        return Err("invalid_request");
    }
    let mut cmd = tool_command(root, "curl", false)?;
    cmd.args([
        "-q",
        "--globoff",
        "--silent",
        "--fail",
        "--proto",
        "=https",
        "--max-time",
        "8",
        "--max-filesize",
        "524288",
        "--url",
        url,
    ]);
    let output = capture(&mut cmd, None, COMMAND_TIMEOUT, 524288).map_err(|_| "request_failed")?;
    output
        .status
        .success()
        .then_some(output.stdout)
        .ok_or("request_failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_command_preserves_transport_env_only_when_requested() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            repo.join(".git/config"),
            "[core]\n\trepositoryformatversion = 0\n",
        )
        .unwrap();

        let Ok(stripped) = tool_command(&repo, "git", false) else {
            return;
        };
        let stripped_envs: Vec<_> = stripped.get_envs().collect();
        for key in NON_NETWORK_REMOVED_ENV {
            assert!(
                stripped_envs
                    .iter()
                    .any(|(k, v)| k.to_str() == Some(*key) && v.is_none()),
                "read tool command must strip {key}"
            );
        }

        let kept = tool_command(&repo, "git", true).unwrap();
        let kept_envs: Vec<_> = kept.get_envs().collect();
        for key in NON_NETWORK_REMOVED_ENV {
            assert!(
                !kept_envs
                    .iter()
                    .any(|(k, v)| k.to_str() == Some(*key) && v.is_none()),
                "push-capable tool command must preserve {key}"
            );
        }
    }
}
