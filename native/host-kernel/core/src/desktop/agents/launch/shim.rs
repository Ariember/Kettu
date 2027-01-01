//! Trusted Windows npm package-local CLI shim resolution without shell execution
//! or arbitrary batch-script parsing.
//!
//! Resolves verified npm `<bin>.cmd` shims (or direct package-local JS entries)
//! into `(node.exe, script_path)` by checking exact installed package names,
//! verified `package.json` `bin` mappings, canonical containment inside the
//! package directory, and a real `node.exe` binary.

use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::super::detect::{
    DetectEnv, is_executable_file, is_strict_windows_absolute_path, is_windows_device_path,
    is_windows_native_program,
};

const MAX_SHIM_BYTES: u64 = 64 * 1024;
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
const MAX_PATH_CHARS: usize = 32_767;
const MAX_DIRECT_SCRIPT_ASCENT: usize = 4;
const DEFAULT_PATHEXT: &[&str] = &[".COM", ".EXE", ".BAT", ".CMD"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct NpmCliShimSpec {
    pub(super) harness_id: &'static str,
    pub(super) bin_name: &'static str,
    pub(super) packages: &'static [&'static str],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ResolvedNpmCliShim {
    pub(super) node_exe: PathBuf,
    pub(super) script_path: PathBuf,
    pub(super) version: Option<String>,
}

/// Verified npm-distributed JSON-RPC and ACP CLI launchers matching `src/agent-host/agents/*.ts`
/// and `agents/catalog.rs`. Excludes Codex (native vendor `.exe` resolution in `detect.rs`),
/// native-only binaries, SDK harnesses, and `uvx` launchers.
const NPM_CLI_SHIM_SPECS: &[NpmCliShimSpec] = &[
    NpmCliShimSpec {
        harness_id: "pi",
        bin_name: "pi",
        packages: &["@earendil-works/pi-coding-agent"],
    },
    NpmCliShimSpec {
        harness_id: "auggie",
        bin_name: "auggie",
        packages: &["@augmentcode/auggie"],
    },
    NpmCliShimSpec {
        harness_id: "autohand",
        bin_name: "autohand",
        packages: &["autohand-cli"],
    },
    NpmCliShimSpec {
        harness_id: "bob",
        bin_name: "bob",
        packages: &["@ibm/bob"],
    },
    NpmCliShimSpec {
        harness_id: "cline",
        bin_name: "cline",
        packages: &["cline"],
    },
    NpmCliShimSpec {
        harness_id: "codebuddy",
        bin_name: "codebuddy",
        packages: &["@tencent-ai/codebuddy-code"],
    },
    NpmCliShimSpec {
        harness_id: "codewhale",
        bin_name: "codewhale",
        packages: &["codewhale"],
    },
    NpmCliShimSpec {
        harness_id: "copilot",
        bin_name: "copilot",
        packages: &["@github/copilot"],
    },
    NpmCliShimSpec {
        harness_id: "deveco",
        bin_name: "deveco",
        packages: &["@deveco/deveco-code"],
    },
    NpmCliShimSpec {
        harness_id: "dimcode",
        bin_name: "dimcode",
        packages: &["dimcode"],
    },
    NpmCliShimSpec {
        harness_id: "dirac",
        bin_name: "dirac",
        packages: &["dirac-cli"],
    },
    NpmCliShimSpec {
        harness_id: "doubao",
        bin_name: "doubao",
        packages: &["@bytedance/doubao-cli"],
    },
    NpmCliShimSpec {
        harness_id: "droid",
        bin_name: "droid",
        packages: &["droid"],
    },
    NpmCliShimSpec {
        harness_id: "gemini",
        bin_name: "gemini",
        packages: &["@google/gemini-cli"],
    },
    NpmCliShimSpec {
        harness_id: "grok",
        bin_name: "grok",
        packages: &["@xai-official/grok"],
    },
    NpmCliShimSpec {
        harness_id: "kilo",
        bin_name: "kilo",
        packages: &["@kilocode/cli"],
    },
    NpmCliShimSpec {
        harness_id: "kimi",
        bin_name: "kimi",
        packages: &["@moonshot-ai/kimi-code"],
    },
    NpmCliShimSpec {
        harness_id: "minimax",
        bin_name: "mcode",
        packages: &["@minimax-ai/code", "@minimax-ai/code-acp"],
    },
    NpmCliShimSpec {
        harness_id: "nova",
        bin_name: "nova",
        packages: &["@compass-ai/nova"],
    },
    NpmCliShimSpec {
        harness_id: "qoder",
        bin_name: "qodercli",
        packages: &["@qoder-ai/qodercli"],
    },
    NpmCliShimSpec {
        harness_id: "qoder-cn",
        bin_name: "qoderclicn",
        packages: &["@qodercn-ai/qoderclicn"],
    },
    NpmCliShimSpec {
        harness_id: "qwen",
        bin_name: "qwen",
        packages: &["@qwen-code/qwen-code"],
    },
];

pub(super) fn npm_cli_shim_spec(harness_id: &str) -> Option<&'static NpmCliShimSpec> {
    NPM_CLI_SHIM_SPECS
        .iter()
        .find(|spec| spec.harness_id == harness_id)
}

/// Resolves a Windows npm package-local `<bin>.cmd` shim or verified package-local JS bin
/// into a direct `(node.exe, script_path)` launch without parsing batch scripts or using `cmd.exe`.
///
/// Returns `Err("node_unavailable")` when the package shim is verified but no trusted `node.exe`
/// can be resolved, and `Err("unsupported_shim")` for any unverified or disallowed shim/script.
pub(super) fn resolve_windows_npm_cli_shim(
    harness_id: &str,
    raw_program: &str,
    env: &DetectEnv,
) -> Result<ResolvedNpmCliShim, &'static str> {
    if !env.is_windows || !is_safe_windows_path(raw_program) {
        return Err("unsupported_shim");
    }
    let spec = npm_cli_shim_spec(harness_id).ok_or("unsupported_shim")?;
    let path = Path::new(raw_program);
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("unsupported_shim")?;

    let expected_cmd = format!("{}.cmd", spec.bin_name);
    if file_name.eq_ignore_ascii_case(&expected_cmd) {
        return resolve_from_cmd_shim(spec, path, env);
    }
    if is_node_script_ext(raw_program) {
        return resolve_from_package_script(spec, path, env);
    }
    Err("unsupported_shim")
}

/// Resolves a verified profile-installed managed package entry into `(program, optional_script_arg)`.
///
/// Enforces canonical containment inside one of `env.harnesses_dirs/<harness_id>/` and launches
/// Node.js entries via a verified `node` binary without executing batch or shell shims.
pub(super) fn resolve_managed_package_entry(
    harness_id: &str,
    entry_path: &str,
    env: &DetectEnv,
) -> Result<(PathBuf, Option<String>), &'static str> {
    if !is_safe_platform_path(entry_path, env.is_windows) {
        return Err("invalid_request");
    }
    let path = Path::new(entry_path);
    let meta = std::fs::metadata(path).map_err(|_| "agent_unavailable")?;
    if !meta.is_file() {
        return Err("agent_unavailable");
    }

    let contained = env
        .harnesses_dirs
        .iter()
        .any(|root| is_contained_in(path, &root.join(harness_id)));
    if !contained {
        return Err("unsupported_shim");
    }

    if is_node_script_ext(entry_path) || (!env.is_windows && has_node_shebang(path)) {
        let node = find_node_program(env).ok_or("node_unavailable")?;
        let script = path.to_str().ok_or("invalid_request")?.to_string();
        return Ok((node, Some(script)));
    }

    if env.is_windows {
        if is_windows_native_program(entry_path) && is_executable_file(path) {
            return Ok((path.to_path_buf(), None));
        }
        return Err("unsupported_shim");
    }

    if is_executable_file(path) {
        Ok((path.to_path_buf(), None))
    } else {
        Err("unsupported_shim")
    }
}

/// Locates a verified `node` executable (`node.exe` on Windows, executable `node` on POSIX).
pub(super) fn find_node_program(env: &DetectEnv) -> Option<PathBuf> {
    if env.is_windows {
        return find_node_exe(&[], env);
    }
    for dir_str in &env.path_dirs {
        if !is_safe_platform_path(dir_str, false) {
            continue;
        }
        let candidate = Path::new(dir_str).join("node");
        if let Some(raw) = candidate.to_str()
            && is_safe_platform_path(raw, false)
            && is_executable_file(&candidate)
        {
            return Some(candidate);
        }
    }
    None
}

fn resolve_from_cmd_shim(
    spec: &NpmCliShimSpec,
    shim_path: &Path,
    env: &DetectEnv,
) -> Result<ResolvedNpmCliShim, &'static str> {
    let shim_meta = std::fs::metadata(shim_path).map_err(|_| "unsupported_shim")?;
    if !shim_meta.is_file() || shim_meta.len() > MAX_SHIM_BYTES {
        return Err("unsupported_shim");
    }
    let shim_dir = shim_path.parent().ok_or("unsupported_shim")?;

    let mut node_modules_roots = Vec::with_capacity(2);
    node_modules_roots.push(shim_dir.join("node_modules"));
    if let Some(local_root) = local_bin_node_modules_root(shim_dir) {
        node_modules_roots.push(local_root);
    }

    for node_modules in &node_modules_roots {
        for &package_name in spec.packages {
            let Some(pkg_dir) = join_package_dir(node_modules, package_name) else {
                continue;
            };
            let Some((script_path, version)) =
                verify_package_bin(&pkg_dir, package_name, spec.bin_name)
            else {
                continue;
            };
            let node_exe = find_node_exe(&[shim_dir], env).ok_or("node_unavailable")?;
            return Ok(ResolvedNpmCliShim {
                node_exe,
                script_path,
                version,
            });
        }
    }
    Err("unsupported_shim")
}

fn resolve_from_package_script(
    spec: &NpmCliShimSpec,
    script_path: &Path,
    env: &DetectEnv,
) -> Result<ResolvedNpmCliShim, &'static str> {
    let meta = std::fs::metadata(script_path).map_err(|_| "unsupported_shim")?;
    if !meta.is_file() {
        return Err("unsupported_shim");
    }
    let canon_script = std::fs::canonicalize(script_path).map_err(|_| "unsupported_shim")?;
    let mut current = script_path.parent().ok_or("unsupported_shim")?;

    for _ in 0..MAX_DIRECT_SCRIPT_ASCENT {
        let manifest_path = current.join("package.json");
        if manifest_path.is_file() {
            for &package_name in spec.packages {
                let Some(npm_prefix) = matching_node_modules_prefix(current, package_name) else {
                    continue;
                };
                let (verified_script, version) =
                    verify_package_bin(current, package_name, spec.bin_name)
                        .ok_or("unsupported_shim")?;
                let canon_verified =
                    std::fs::canonicalize(&verified_script).map_err(|_| "unsupported_shim")?;
                if canon_verified != canon_script {
                    return Err("unsupported_shim");
                }
                let mut preferred_dirs = Vec::with_capacity(2);
                preferred_dirs.push(npm_prefix);
                if let Some(script_dir) = script_path.parent() {
                    preferred_dirs.push(script_dir);
                }
                let node_exe = find_node_exe(&preferred_dirs, env).ok_or("node_unavailable")?;
                return Ok(ResolvedNpmCliShim {
                    node_exe,
                    script_path: verified_script,
                    version,
                });
            }
            return Err("unsupported_shim");
        }
        current = current.parent().ok_or("unsupported_shim")?;
    }
    Err("unsupported_shim")
}

fn local_bin_node_modules_root(shim_dir: &Path) -> Option<PathBuf> {
    let leaf = shim_dir.file_name()?.to_str()?;
    if !leaf.eq_ignore_ascii_case(".bin") {
        return None;
    }
    let parent = shim_dir.parent()?;
    let parent_name = parent.file_name()?.to_str()?;
    if !parent_name.eq_ignore_ascii_case("node_modules") {
        return None;
    }
    Some(parent.to_path_buf())
}

fn matching_node_modules_prefix<'a>(pkg_dir: &'a Path, package_name: &str) -> Option<&'a Path> {
    let segments: Vec<&str> = package_name.split('/').collect();
    let node_modules = match segments.as_slice() {
        [name] => {
            if !pkg_dir
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
            {
                return None;
            }
            pkg_dir.parent()?
        }
        [scope, name] => {
            if !pkg_dir
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
            {
                return None;
            }
            let scope_dir = pkg_dir.parent()?;
            if !scope_dir
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(scope))
            {
                return None;
            }
            scope_dir.parent()?
        }
        _ => return None,
    };
    if !node_modules
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("node_modules"))
    {
        return None;
    }
    node_modules.parent()
}

fn join_package_dir(node_modules: &Path, package_name: &str) -> Option<PathBuf> {
    let mut dir = node_modules.to_path_buf();
    let mut parts = 0usize;
    for segment in package_name.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return None;
        }
        dir.push(segment);
        parts += 1;
    }
    if parts == 0 { None } else { Some(dir) }
}

fn verify_package_bin(
    pkg_dir: &Path,
    expected_package: &str,
    bin_name: &str,
) -> Option<(PathBuf, Option<String>)> {
    let pkg_meta = std::fs::metadata(pkg_dir).ok()?;
    if !pkg_meta.is_dir() {
        return None;
    }
    let manifest_path = pkg_dir.join("package.json");
    if !is_contained_in(&manifest_path, pkg_dir) {
        return None;
    }
    let manifest = read_bounded_json(&manifest_path)?;
    let obj = manifest.as_object()?;
    if obj.get("name").and_then(Value::as_str) != Some(expected_package) {
        return None;
    }
    let rel_bin = extract_bin_entry(&manifest, expected_package, bin_name)?;
    let script_path = resolve_contained_node_script(pkg_dir, rel_bin)?;
    let version = parse_manifest_version(&manifest);
    Some((script_path, version))
}

pub(super) fn extract_bin_entry<'a>(
    manifest: &'a Value,
    package_name: &str,
    bin_name: &str,
) -> Option<&'a str> {
    match manifest.get("bin")? {
        Value::String(path) => {
            let unscoped = package_name
                .rsplit_once('/')
                .map(|(_, tail)| tail)
                .unwrap_or(package_name);
            if unscoped == bin_name {
                Some(path.as_str())
            } else {
                None
            }
        }
        Value::Object(map) => map.get(bin_name).and_then(Value::as_str),
        _ => None,
    }
}

pub(super) fn parse_manifest_version(manifest: &Value) -> Option<String> {
    manifest
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| {
            !v.is_empty()
                && v.len() <= 48
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
        })
        .map(ToString::to_string)
}

fn resolve_contained_node_script(pkg_dir: &Path, relative: &str) -> Option<PathBuf> {
    if relative.is_empty()
        || relative.len() > MAX_PATH_CHARS
        || relative.chars().any(char::is_control)
        || relative.starts_with('/')
        || relative.starts_with('\\')
    {
        return None;
    }
    let bytes = relative.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return None;
    }
    let mut joined = pkg_dir.to_path_buf();
    let mut depth: usize = 0;
    for seg in relative.split(['/', '\\']) {
        match seg {
            "" | "." => {}
            ".." => {
                if depth == 0 {
                    return None;
                }
                joined.pop();
                depth -= 1;
            }
            part => {
                joined.push(part);
                depth += 1;
            }
        }
    }
    if depth == 0 {
        return None;
    }
    let joined_str = joined.to_str()?;
    if !is_node_script_ext(joined_str) || !is_safe_windows_path(joined_str) {
        return None;
    }
    let meta = std::fs::metadata(&joined).ok()?;
    if !meta.is_file() || !is_contained_in(&joined, pkg_dir) {
        return None;
    }
    Some(joined)
}

fn find_node_exe(preferred_dirs: &[&Path], env: &DetectEnv) -> Option<PathBuf> {
    for dir in preferred_dirs {
        let candidate = dir.join("node.exe");
        if let Some(valid) = validate_node_exe(&candidate) {
            return Some(valid);
        }
    }

    let exts: Vec<&str> = if env.path_exts.is_empty() {
        DEFAULT_PATHEXT.to_vec()
    } else {
        env.path_exts.iter().map(String::as_str).collect()
    };

    for dir_str in &env.path_dirs {
        if !is_safe_windows_path(dir_str) {
            continue;
        }
        let dir = Path::new(dir_str);
        for ext in &exts {
            let candidate = dir.join(format!("node{}", ext.to_ascii_lowercase()));
            if is_executable_file(&candidate) {
                if ext.eq_ignore_ascii_case(".exe") {
                    return validate_node_exe(&candidate);
                }
                // A non-.exe node shim (such as node.cmd) shadows PATH; fail closed.
                return None;
            }
        }
    }
    None
}

fn validate_node_exe(path: &Path) -> Option<PathBuf> {
    let raw = path.to_str()?;
    if !is_safe_windows_path(raw) {
        return None;
    }
    let file_name = path.file_name()?.to_str()?;
    if !file_name.eq_ignore_ascii_case("node.exe") {
        return None;
    }
    if !is_executable_file(path) {
        return None;
    }
    let canon = std::fs::canonicalize(path).ok()?;
    let canon_name = canon.file_name()?.to_str()?;
    let canon_lower = canon_name.to_ascii_lowercase();
    if !canon_lower.ends_with(".exe")
        || matches!(
            canon_lower.as_str(),
            "cmd.exe" | "powershell.exe" | "pwsh.exe" | "wscript.exe" | "cscript.exe" | "mshta.exe"
        )
    {
        return None;
    }
    Some(path.to_path_buf())
}

fn read_bounded_json(path: &Path) -> Option<Value> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn is_contained_in(file: &Path, dir: &Path) -> bool {
    let (Ok(canon_file), Ok(canon_dir)) = (std::fs::canonicalize(file), std::fs::canonicalize(dir))
    else {
        return false;
    };
    canon_file.starts_with(&canon_dir)
}

fn is_safe_windows_path(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= MAX_PATH_CHARS
        && !raw.chars().any(char::is_control)
        && is_strict_windows_absolute_path(raw)
        && !is_windows_device_path(raw)
        && !raw.split(['/', '\\']).any(|seg| seg == "..")
}

fn is_safe_platform_path(raw: &str, is_windows: bool) -> bool {
    if is_windows {
        is_safe_windows_path(raw)
    } else {
        !raw.is_empty()
            && raw.len() <= MAX_PATH_CHARS
            && !raw.chars().any(char::is_control)
            && raw.starts_with('/')
            && !raw.split('/').any(|seg| seg == "..")
    }
}

fn has_node_shebang(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut buf = Vec::with_capacity(128);
    if file.take(128).read_to_end(&mut buf).is_err() {
        return false;
    }
    let Ok(head) = std::str::from_utf8(&buf) else {
        return false;
    };
    let Some(first_line) = head.lines().next() else {
        return false;
    };
    let Some(rest) = first_line.strip_prefix("#!") else {
        return false;
    };
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    match tokens.as_slice() {
        [interp, ..] if interp.rsplit('/').next() == Some("node") => true,
        [env_bin, target, ..] if env_bin.rsplit('/').next() == Some("env") => {
            *target == "node" || (*target == "-S" && tokens.get(2).copied() == Some("node"))
        }
        _ => false,
    }
}

pub(super) fn is_node_script_ext(path: &str) -> bool {
    let Some(file_name) = path.rsplit(['/', '\\']).next() else {
        return false;
    };
    let lower = file_name.to_ascii_lowercase();
    (lower.ends_with(".js") && lower.len() > 3)
        || (lower.ends_with(".mjs") && lower.len() > 4)
        || (lower.ends_with(".cjs") && lower.len() > 4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn spec_table_covers_pi_and_excludes_native_codex_and_sdk_harnesses() {
        let pi = npm_cli_shim_spec("pi").expect("pi spec exists");
        assert_eq!(pi.bin_name, "pi");
        assert_eq!(pi.packages, &["@earendil-works/pi-coding-agent"]);

        let gemini = npm_cli_shim_spec("gemini").expect("gemini spec exists");
        assert_eq!(gemini.bin_name, "gemini");
        assert_eq!(gemini.packages, &["@google/gemini-cli"]);

        let minimax = npm_cli_shim_spec("minimax").expect("minimax spec exists");
        assert_eq!(minimax.bin_name, "mcode");
        assert_eq!(
            minimax.packages,
            &["@minimax-ai/code", "@minimax-ai/code-acp"]
        );

        for excluded in [
            "codex",
            "antigravity",
            "claude-code",
            "deepseek",
            "opencode",
            "zcode",
            "fast-agent",
            "minion",
        ] {
            assert!(
                npm_cli_shim_spec(excluded).is_none(),
                "{excluded} must not use node script shim resolution"
            );
        }
    }

    #[test]
    fn extract_bin_entry_enforces_exact_npm_bin_rules() {
        let pi_obj = json!({
            "name": "@earendil-works/pi-coding-agent",
            "bin": { "pi": "./dist/cli.js" }
        });
        assert_eq!(
            extract_bin_entry(&pi_obj, "@earendil-works/pi-coding-agent", "pi"),
            Some("./dist/cli.js")
        );

        // String bin only exposes the unscoped package name, not an unrelated bin alias.
        let pi_str = json!({
            "name": "@earendil-works/pi-coding-agent",
            "bin": "./dist/cli.js"
        });
        assert_eq!(
            extract_bin_entry(&pi_str, "@earendil-works/pi-coding-agent", "pi"),
            None
        );

        // Unscoped package whose name equals the bin name may use string bin.
        let cline_str = json!({
            "name": "cline",
            "bin": "./bin/cline.js"
        });
        assert_eq!(
            extract_bin_entry(&cline_str, "cline", "cline"),
            Some("./bin/cline.js")
        );

        // Never fall back to main or an unrelated bin key.
        let main_only = json!({
            "name": "@earendil-works/pi-coding-agent",
            "main": "./dist/cli.js"
        });
        assert_eq!(
            extract_bin_entry(&main_only, "@earendil-works/pi-coding-agent", "pi"),
            None
        );
        let wrong_key = json!({
            "name": "@earendil-works/pi-coding-agent",
            "bin": { "other": "./dist/cli.js" }
        });
        assert_eq!(
            extract_bin_entry(&wrong_key, "@earendil-works/pi-coding-agent", "pi"),
            None
        );
    }

    #[test]
    fn node_script_extension_and_manifest_version_validation() {
        assert!(is_node_script_ext(r"C:\npm\dist\cli.js"));
        assert!(is_node_script_ext(r"C:\npm\dist\cli.MJS"));
        assert!(is_node_script_ext(r"C:\npm\dist\cli.cjs"));
        assert!(!is_node_script_ext(r"C:\npm\dist\.js"));
        assert!(!is_node_script_ext(r"C:\npm\dist\cli.js "));
        assert!(!is_node_script_ext(r"C:\npm\dist\cli.cmd"));
        assert!(!is_node_script_ext(r"C:\npm\dist\cli.exe"));
        assert!(!is_node_script_ext(r"C:\npm\dist\cli.ps1"));

        assert_eq!(
            parse_manifest_version(&json!({ "version": "1.9.1" })),
            Some("1.9.1".to_string())
        );
        assert_eq!(
            parse_manifest_version(&json!({ "version": "1.9.1-beta.1+build.4" })),
            Some("1.9.1-beta.1+build.4".to_string())
        );
        assert_eq!(
            parse_manifest_version(&json!({ "version": "1.0.0; evil" })),
            None
        );
        assert_eq!(parse_manifest_version(&json!({})), None);
    }

    #[cfg(windows)]
    mod windows_fs_tests {
        use super::*;
        use std::sync::atomic::{AtomicU64, Ordering};

        static COUNTER: AtomicU64 = AtomicU64::new(0);

        struct TempDir {
            path: PathBuf,
        }

        impl TempDir {
            fn new(label: &str) -> Self {
                let id = COUNTER.fetch_add(1, Ordering::Relaxed);
                let path = std::env::temp_dir().join(format!(
                    "kettu-desktop-shim-test-{}-{}-{}",
                    std::process::id(),
                    label,
                    id
                ));
                let _ = std::fs::remove_dir_all(&path);
                std::fs::create_dir_all(&path).expect("create temp dir");
                Self { path }
            }

            fn path(&self) -> &Path {
                &self.path
            }
        }

        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.path);
            }
        }

        fn write_file(path: &Path, content: &str) {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create parent dirs");
            }
            std::fs::write(path, content).expect("write file");
        }

        fn win_env(root: &Path, path_dirs: Vec<PathBuf>) -> DetectEnv {
            DetectEnv {
                is_windows: true,
                arch: "x86_64".to_string(),
                path_dirs: path_dirs
                    .into_iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .collect(),
                path_exts: vec![
                    ".COM".to_string(),
                    ".EXE".to_string(),
                    ".BAT".to_string(),
                    ".CMD".to_string(),
                ],
                user_profile: Some(root.join("user").to_string_lossy().to_string()),
                local_app_data: Some(root.join("local").to_string_lossy().to_string()),
                home: Some(root.join("user").to_string_lossy().to_string()),
                codex_home: None,
                claude_executable: None,
                codex_path: None,
                zcode_executable: None,
                harnesses_dirs: vec![root.join("harnesses")],
            }
        }

        #[test]
        fn resolves_global_prefix_and_local_dot_bin_pi_shims_and_prefers_beside_node_exe() {
            let tmp = TempDir::new("pi-layouts");
            let npm = tmp.path().join("npm");
            let nodejs = tmp.path().join("nodejs");
            let node_path_exe = nodejs.join("node.exe");
            write_file(&node_path_exe, "MZ");

            let pi_cmd = npm.join("pi.cmd");
            let pi_pkg = npm
                .join("node_modules")
                .join("@earendil-works")
                .join("pi-coding-agent");
            let pi_js = pi_pkg.join("dist").join("cli.js");
            write_file(&pi_cmd, "@echo off\r\n");
            write_file(
                &pi_pkg.join("package.json"),
                r#"{"name":"@earendil-works/pi-coding-agent","version":"1.9.1","bin":{"pi":"./dist/cli.js"}}"#,
            );
            write_file(&pi_js, "// pi cli");

            let env = win_env(tmp.path(), vec![npm.clone(), nodejs.clone()]);
            let resolved = resolve_windows_npm_cli_shim("pi", pi_cmd.to_str().unwrap(), &env)
                .expect("global npm pi.cmd resolves");
            assert_eq!(resolved.node_exe, node_path_exe);
            assert_eq!(resolved.script_path, pi_js);
            assert_eq!(resolved.version.as_deref(), Some("1.9.1"));

            // node.exe beside the shim takes precedence over PATH node.exe.
            let beside_node = npm.join("node.exe");
            write_file(&beside_node, "MZ");
            let resolved_beside =
                resolve_windows_npm_cli_shim("pi", pi_cmd.to_str().unwrap(), &env)
                    .expect("beside node.exe preferred");
            assert_eq!(resolved_beside.node_exe, beside_node);
            assert_eq!(resolved_beside.script_path, pi_js);

            // Local node_modules/.bin/pi.cmd resolves to sibling node_modules/@earendil-works/pi-coding-agent.
            let local_bin = npm.join("node_modules").join(".bin");
            let local_cmd = local_bin.join("pi.cmd");
            write_file(&local_cmd, "@echo off\r\n");
            let local_env = win_env(tmp.path(), vec![nodejs.clone()]);
            let resolved_local =
                resolve_windows_npm_cli_shim("pi", local_cmd.to_str().unwrap(), &local_env)
                    .expect("local .bin pi.cmd resolves");
            assert_eq!(resolved_local.node_exe, node_path_exe);
            assert_eq!(resolved_local.script_path, pi_js);

            // Direct verified package-local cli.js path also resolves without a .cmd shim.
            let resolved_script =
                resolve_windows_npm_cli_shim("pi", pi_js.to_str().unwrap(), &local_env)
                    .expect("verified package-local cli.js resolves");
            assert_eq!(resolved_script.node_exe, beside_node);
            assert_eq!(resolved_script.script_path, pi_js);
        }

        #[test]
        fn rejects_bogus_shims_traversal_shadowed_node_and_unverified_scripts() {
            let tmp = TempDir::new("pi-rejects");
            let npm = tmp.path().join("npm");
            let nodejs = tmp.path().join("nodejs");
            let shadow = tmp.path().join("shadow-node");
            write_file(&nodejs.join("node.exe"), "MZ");

            let pi_cmd = npm.join("pi.cmd");
            let pi_pkg = npm
                .join("node_modules")
                .join("@earendil-works")
                .join("pi-coding-agent");
            let pi_js = pi_pkg.join("dist").join("cli.js");
            let outside_js = npm
                .join("node_modules")
                .join("@earendil-works")
                .join("evil.js");
            write_file(&pi_cmd, "@echo off\r\n");
            write_file(&pi_js, "// pi cli");
            write_file(&outside_js, "// escape");

            let env = win_env(tmp.path(), vec![nodejs.clone()]);

            // 1. Path traversal in package.json bin is rejected.
            write_file(
                &pi_pkg.join("package.json"),
                r#"{"name":"@earendil-works/pi-coding-agent","version":"1.9.1","bin":{"pi":"../evil.js"}}"#,
            );
            assert_eq!(
                resolve_windows_npm_cli_shim("pi", pi_cmd.to_str().unwrap(), &env),
                Err("unsupported_shim")
            );

            // 2. Non-JS bin target (.cmd / .exe) is rejected.
            write_file(&pi_pkg.join("dist").join("cli.cmd"), "@echo off");
            write_file(
                &pi_pkg.join("package.json"),
                r#"{"name":"@earendil-works/pi-coding-agent","version":"1.9.1","bin":{"pi":"./dist/cli.cmd"}}"#,
            );
            assert_eq!(
                resolve_windows_npm_cli_shim("pi", pi_cmd.to_str().unwrap(), &env),
                Err("unsupported_shim")
            );

            // 3. Tampered package name is rejected.
            write_file(
                &pi_pkg.join("package.json"),
                r#"{"name":"@evil/pi-coding-agent","version":"1.9.1","bin":{"pi":"./dist/cli.js"}}"#,
            );
            assert_eq!(
                resolve_windows_npm_cli_shim("pi", pi_cmd.to_str().unwrap(), &env),
                Err("unsupported_shim")
            );

            // Restore valid manifest for subsequent checks.
            write_file(
                &pi_pkg.join("package.json"),
                r#"{"name":"@earendil-works/pi-coding-agent","version":"1.9.1","bin":{"pi":"./dist/cli.js"}}"#,
            );

            // 4. Wrong shim filename (.bat or evil.cmd) is rejected.
            let evil_cmd = npm.join("evil.cmd");
            let pi_bat = npm.join("pi.bat");
            write_file(&evil_cmd, "@echo off");
            write_file(&pi_bat, "@echo off");
            assert_eq!(
                resolve_windows_npm_cli_shim("pi", evil_cmd.to_str().unwrap(), &env),
                Err("unsupported_shim")
            );
            assert_eq!(
                resolve_windows_npm_cli_shim("pi", pi_bat.to_str().unwrap(), &env),
                Err("unsupported_shim")
            );

            // 5. Missing node.exe fails closed with node_unavailable.
            let empty_env = win_env(tmp.path(), vec![]);
            assert_eq!(
                resolve_windows_npm_cli_shim("pi", pi_cmd.to_str().unwrap(), &empty_env),
                Err("node_unavailable")
            );

            // 6. node.cmd earlier on PATH shadows node.exe and fails closed with node_unavailable.
            write_file(&shadow.join("node.cmd"), "@echo off");
            let shadowed_env = win_env(tmp.path(), vec![shadow, nodejs.clone()]);
            assert_eq!(
                resolve_windows_npm_cli_shim("pi", pi_cmd.to_str().unwrap(), &shadowed_env),
                Err("node_unavailable")
            );

            // 7. Arbitrary JS file outside package or non-bin JS file inside package is rejected.
            let helper_js = pi_pkg.join("dist").join("helper.js");
            write_file(&helper_js, "// helper");
            assert_eq!(
                resolve_windows_npm_cli_shim("pi", outside_js.to_str().unwrap(), &env),
                Err("unsupported_shim")
            );
            assert_eq!(
                resolve_windows_npm_cli_shim("pi", helper_js.to_str().unwrap(), &env),
                Err("unsupported_shim")
            );

            // 8. Oversized shim (> 64 KiB) is rejected.
            write_file(&pi_cmd, &"a".repeat((MAX_SHIM_BYTES + 1) as usize));
            assert_eq!(
                resolve_windows_npm_cli_shim("pi", pi_cmd.to_str().unwrap(), &env),
                Err("unsupported_shim")
            );
        }
    }
}
