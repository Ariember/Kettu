//! Command-line parsing, shell/env/runner unwrapping, JVM and runtime+script
//! expansion matching, context-conflict rejection, and tiered background command
//! root lookup inside an agent's process tree.

use std::collections::{HashMap, HashSet};

use super::tree::{COMMAND_DISAMBIGUATE_WINDOW_MS, canon_num_bits, tree_of_indices};
use super::{NativeProcessRowInput, NativeTreeRootInput};

const COMMAND_START_EARLIER_SLACK_MS: f64 = 15_000.0;
const MAX_SHELL_UNWRAP_DEPTH: usize = 3;

const WINDOWS_EXEC_EXTS: &[&str] = &[".exe", ".cmd", ".bat", ".com"];
const SCRIPT_EXTS: &[&str] = &[
    ".cjs", ".mjs", ".js", ".ts", ".py", ".sh", ".rb", ".pl", ".php", ".cmd", ".bat", ".ps1",
];

const POSIX_SHELL_NAMES: &[&str] = &["sh", "bash", "zsh", "dash", "ash", "ksh", "fish"];
const KNOWN_SCRIPT_RUNTIMES: &[&str] = &[
    "node", "nodejs", "python", "bun", "deno", "ruby", "perl", "php", "sh", "bash", "zsh", "dash",
    "ash",
];
const PREP_STEP_COMMANDS: &[&str] = &[
    "cd", "pushd", "export", "set", "unset", "umask", "source", ".", "true", ":",
];

fn jvm_launcher_classes(target_norm: &str) -> Option<&'static [&'static str]> {
    match target_norm {
        "mvn" | "mvnw" | "mvndebug" => Some(&[
            "org.codehaus.plexus.classworlds.launcher.Launcher",
            "org.apache.maven.wrapper.MavenWrapperMain",
        ]),
        "gradle" | "gradlew" => Some(&[
            "org.gradle.launcher.GradleMain",
            "org.gradle.wrapper.GradleWrapperMain",
        ]),
        _ => None,
    }
}

#[inline]
fn is_js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{feff}'
}

fn trim_js_ws(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

/// Normalizes runs of whitespace to single ASCII spaces and trims ends.
fn normalize_command_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_ws = true;
    for ch in text.chars() {
        if is_js_whitespace(ch) {
            if !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            out.push(ch);
            in_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn is_windows_drive_path(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\'
}

/// Matches JS `/^([A-Za-z_][A-Za-z0-9_]*)=(.*)$/`.
fn parse_env_assignment(s: &str) -> Option<(&str, &str)> {
    let (key, val) = s.split_once('=')?;
    let kb = key.as_bytes();
    if kb.is_empty() || !(kb[0].is_ascii_alphabetic() || kb[0] == b'_') {
        return None;
    }
    if !kb[1..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    if val
        .chars()
        .any(|c| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
    {
        return None;
    }
    Some((key, val))
}

fn strip_leading_digits(s: &str) -> &str {
    let idx = s
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(s.len());
    &s[idx..]
}

/// Matches JS `/^(?:\d*>&\d+|\d*<&-|\d*>&-)$/`.
fn is_redirect_only_token(s: &str) -> bool {
    let rest = strip_leading_digits(s);
    if rest == "<&-" || rest == ">&-" {
        return true;
    }
    rest.strip_prefix(">&")
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Matches JS `/^(?:\d*>>?|\d*<<?|&>>?)$/`.
fn is_redirect_with_target_op(s: &str) -> bool {
    if s == "&>" || s == "&>>" {
        return true;
    }
    let rest = strip_leading_digits(s);
    matches!(rest, ">" | ">>" | "<" | "<<")
}

/// Matches JS `/^(?:\d*>>?|\d*<|&>>?)\S+$/`.
fn is_redirect_attached_token(s: &str) -> bool {
    let is_non_empty_non_ws = |tail: &str| !tail.is_empty() && !tail.chars().any(is_js_whitespace);

    if let Some(after) = s.strip_prefix("&>>")
        && is_non_empty_non_ws(after)
    {
        return true;
    }
    if let Some(after) = s.strip_prefix("&>")
        && is_non_empty_non_ws(after)
    {
        return true;
    }

    let rest = strip_leading_digits(s);
    if let Some(after) = rest.strip_prefix(">>")
        && is_non_empty_non_ws(after)
    {
        return true;
    }
    if let Some(after) = rest.strip_prefix('>')
        && is_non_empty_non_ws(after)
    {
        return true;
    }
    if let Some(after) = rest.strip_prefix('<')
        && is_non_empty_non_ws(after)
    {
        return true;
    }
    false
}

/// Matches JS `/^-[A-Za-z]+$/`.
fn is_short_posix_flags(tok: &str) -> bool {
    tok.strip_prefix('-')
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphabetic()))
}

/// Matches JS `/\s-/`.
fn has_whitespace_then_dash(s: &str) -> bool {
    let mut prev_ws = false;
    for ch in s.chars() {
        if prev_ws && ch == '-' {
            return true;
        }
        prev_ws = is_js_whitespace(ch);
    }
    false
}

/// Matches JS `/^python(?:(\d+)(?:\.\d+)*)?w?$/`.
fn parse_python_exec_name(norm: &str) -> Option<Option<String>> {
    let rest = norm.strip_prefix("python")?;
    let rest = rest.strip_suffix('w').unwrap_or(rest);
    if rest.is_empty() {
        return Some(None);
    }
    let mut parts = rest.split('.');
    let major = parts.next()?;
    if major.is_empty() || !major.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    for part in parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    Some(Some(major.to_string()))
}

/// Matches JS `/^<prefix>(?:\d+(?:\.\d+)*)?$/`.
fn matches_versioned_runtime(norm: &str, prefix: &str) -> bool {
    let Some(rest) = norm.strip_prefix(prefix) else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    rest.split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

#[derive(Debug, Clone)]
struct ShellToken {
    text: String,
    quoted: bool,
}

#[derive(Debug, Clone)]
struct ParsedInvocation {
    bin: String,
    args: Vec<String>,
    flat_args: String,
    normalized_line: String,
}

#[derive(Debug, Clone)]
struct CommandView {
    raw_full: String,
    unwrapped_full: String,
    primary: Option<ParsedInvocation>,
    unwrapped_runner: Option<ParsedInvocation>,
    cd_target: Option<String>,
    env_vars: HashMap<String, String>,
}

/// Strips one balanced outer pair of single or double quotes when it wraps the
/// entire trimmed string.
fn strip_outer_quote_pair(text: &str, windows_style: bool) -> String {
    let trimmed = trim_js_ws(text);
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() < 2 {
        return trimmed.to_string();
    }
    let quote = chars[0];
    if quote != '\'' && quote != '"' {
        return trimmed.to_string();
    }
    if chars[chars.len() - 1] != quote {
        return trimmed.to_string();
    }
    let mut i = 1;
    while i < chars.len() - 1 {
        let ch = chars[i];
        if quote == '"' && ch == '\\' && i + 1 < chars.len() - 1 {
            let next = chars[i + 1];
            if next == '"' || (!windows_style && next == '\\') {
                i += 2;
                continue;
            }
        }
        if ch == quote {
            return trimmed.to_string();
        }
        i += 1;
    }
    chars[1..chars.len() - 1].iter().collect()
}

/// Splits a command line into tokens preserving quote flags, without corrupting
/// Windows drive backslashes.
fn tokenize_command(text: &str, windows_style: bool) -> Vec<ShellToken> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens: Vec<ShellToken> = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut quoted = false;
    let mut quote: Option<char> = None;

    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else if q == '"' && ch == '\\' && i + 1 < chars.len() {
                let next = chars[i + 1];
                if next == '"' || (!windows_style && matches!(next, '\\' | '$' | '`')) {
                    current.push(next);
                    i += 2;
                    continue;
                }
                current.push(ch);
            } else {
                current.push(ch);
            }
            i += 1;
            continue;
        }

        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            has_token = true;
            quoted = true;
            i += 1;
            continue;
        }

        if is_js_whitespace(ch) {
            if has_token {
                tokens.push(ShellToken {
                    text: std::mem::take(&mut current),
                    quoted,
                });
                has_token = false;
                quoted = false;
            }
            i += 1;
            continue;
        }

        if ch == '\\' && !windows_style && !is_windows_drive_path(&current) && i + 1 < chars.len() {
            current.push(chars[i + 1]);
            has_token = true;
            i += 2;
            continue;
        }

        current.push(ch);
        has_token = true;
        i += 1;
    }

    if has_token {
        tokens.push(ShellToken {
            text: current,
            quoted,
        });
    }

    tokens
}

fn normalize_executable_name(raw: &str) -> String {
    let replaced = raw.replace('\\', "/");
    let trimmed = replaced.trim_end_matches('/');
    let mut base = trimmed.rsplit('/').next().unwrap_or(trimmed);
    if base.starts_with('-') && base.len() > 1 {
        base = &base[1..];
    }
    let lower = base.to_lowercase();
    for ext in WINDOWS_EXEC_EXTS {
        if let Some(stripped) = lower.strip_suffix(ext) {
            return stripped.to_string();
        }
    }
    lower
}

fn normalize_script_base_name(raw: &str) -> String {
    let replaced = raw.replace('\\', "/");
    let trimmed = replaced.trim_end_matches('/');
    let base = trimmed.rsplit('/').next().unwrap_or(trimmed).to_lowercase();
    for ext in SCRIPT_EXTS {
        if let Some(stripped) = base.strip_suffix(ext) {
            return stripped.to_string();
        }
    }
    base
}

fn normalize_path_segments(raw: &str) -> Vec<String> {
    let replaced = raw.replace('\\', "/");
    let trimmed = replaced.trim_end_matches('/');
    trimmed
        .split('/')
        .filter(|&seg| !seg.is_empty() && seg != ".")
        .map(str::to_lowercase)
        .collect()
}

fn normalize_cd_target(raw: &str) -> String {
    let cleaned = trim_js_ws(raw).replace('\\', "/");
    let trimmed = cleaned.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

struct ExecutableIdentity {
    family: String,
    major: Option<String>,
}

fn executable_identity(norm_name: &str) -> ExecutableIdentity {
    if let Some(major) = parse_python_exec_name(norm_name) {
        return ExecutableIdentity {
            family: "python".to_string(),
            major,
        };
    }
    if norm_name == "node" || norm_name == "nodejs" {
        return ExecutableIdentity {
            family: "node".to_string(),
            major: None,
        };
    }
    if norm_name == "powershell" || norm_name == "pwsh" {
        return ExecutableIdentity {
            family: "pwsh".to_string(),
            major: None,
        };
    }
    if matches!(norm_name, "sh" | "dash" | "ash") {
        return ExecutableIdentity {
            family: "posix-sh".to_string(),
            major: None,
        };
    }
    for family in ["ruby", "perl", "php"] {
        if matches_versioned_runtime(norm_name, family) {
            return ExecutableIdentity {
                family: family.to_string(),
                major: None,
            };
        }
    }
    ExecutableIdentity {
        family: norm_name.to_string(),
        major: None,
    }
}

fn executable_matches(expected_bin: &str, actual_bin: &str, allow_alias: bool) -> bool {
    let exp = normalize_executable_name(expected_bin);
    let act = normalize_executable_name(actual_bin);
    if exp.is_empty() || act.is_empty() {
        return false;
    }
    if exp == act {
        return true;
    }
    if !allow_alias {
        return false;
    }
    let exp_id = executable_identity(&exp);
    let act_id = executable_identity(&act);
    if exp_id.family != act_id.family {
        return false;
    }
    if let (Some(em), Some(am)) = (&exp_id.major, &act_id.major)
        && em != am
    {
        return false;
    }
    true
}

fn script_matches_command(expected_cmd: &str, actual_script: &str) -> bool {
    let exp_base = normalize_script_base_name(expected_cmd);
    let act_base = normalize_script_base_name(actual_script);
    if exp_base.is_empty() || act_base.is_empty() || exp_base != act_base {
        return false;
    }
    let exp_segs = normalize_path_segments(expected_cmd);
    if exp_segs.len() <= 1 {
        return true;
    }
    let act_segs = normalize_path_segments(actual_script);
    if act_segs.len() < exp_segs.len() {
        return false;
    }
    let offset = act_segs.len() - exp_segs.len();
    for i in 0..exp_segs.len() - 1 {
        if act_segs[offset + i] != exp_segs[i] {
            return false;
        }
    }
    true
}

fn is_known_script_runtime(raw_bin: &str) -> bool {
    let norm = normalize_executable_name(raw_bin);
    if norm.is_empty() {
        return false;
    }
    if KNOWN_SCRIPT_RUNTIMES.contains(&norm.as_str()) {
        return true;
    }
    let id = executable_identity(&norm);
    KNOWN_SCRIPT_RUNTIMES.contains(&id.family.as_str())
}

/// Slices the raw command string immediately after token `token_index`,
/// preserving inner structure and quoting.
fn slice_after_token_index(text: &str, token_index: usize, windows_style: bool) -> String {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut count: isize = -1;
    let mut in_token = false;
    let mut quote: Option<char> = None;

    let mut i = 0;
    while i < chars.len() {
        let (byte_pos, ch) = chars[i];
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else if q == '"' && ch == '\\' && i + 1 < chars.len() {
                let next = chars[i + 1].1;
                if next == '"' || (!windows_style && matches!(next, '\\' | '$' | '`')) {
                    i += 2;
                    continue;
                }
            }
            i += 1;
            continue;
        }

        if ch == '\'' || ch == '"' {
            if !in_token {
                in_token = true;
                count += 1;
            }
            quote = Some(ch);
            i += 1;
            continue;
        }

        if is_js_whitespace(ch) {
            if in_token {
                in_token = false;
                if count >= 0 && count as usize == token_index {
                    return trim_js_ws(&text[byte_pos..]).to_string();
                }
            }
            i += 1;
            continue;
        }

        if !in_token {
            in_token = true;
            count += 1;
        }
        if ch == '\\' && !windows_style && i + 1 < chars.len() {
            i += 2;
            continue;
        }
        i += 1;
    }

    String::new()
}

/// Unwraps one layer of POSIX shell `-c`, Windows `cmd /c`, or PowerShell `-Command`.
fn unwrap_shell_wrapper(text: &str, windows_style: bool) -> Option<String> {
    let trimmed = trim_js_ws(text);
    if trimmed.is_empty() {
        return None;
    }
    let tokens = tokenize_command(trimmed, windows_style);
    if tokens.len() < 3 {
        return None;
    }

    let bin_norm = normalize_executable_name(&tokens[0].text);

    if POSIX_SHELL_NAMES.contains(&bin_norm.as_str()) {
        let mut idx = 1;
        while idx < tokens.len() {
            let tok = tokens[idx].text.as_str();
            if tok == "--" {
                return None;
            }
            if tok == "-o" || tok == "+o" {
                idx += 2;
                continue;
            }
            if is_short_posix_flags(tok) {
                if tok.contains('c') {
                    let rest = slice_after_token_index(trimmed, idx, windows_style);
                    return (!rest.is_empty())
                        .then(|| strip_outer_quote_pair(&rest, windows_style));
                }
                idx += 1;
                continue;
            }
            if tok.starts_with("--") {
                idx += 1;
                continue;
            }
            return None;
        }
        return None;
    }

    if bin_norm == "cmd" {
        let mut idx = 1;
        while idx < tokens.len() {
            let lower = tokens[idx].text.to_lowercase();
            if lower == "/c" || lower == "/k" {
                let rest = slice_after_token_index(trimmed, idx, true);
                return (!rest.is_empty()).then(|| strip_outer_quote_pair(&rest, true));
            }
            if lower.starts_with('/') {
                idx += 1;
                continue;
            }
            return None;
        }
        return None;
    }

    if bin_norm == "powershell" || bin_norm == "pwsh" {
        let mut idx = 1;
        while idx < tokens.len() {
            let lower = tokens[idx].text.to_lowercase();
            if lower == "-command" || lower == "-c" {
                let rest = slice_after_token_index(trimmed, idx, true);
                return (!rest.is_empty()).then(|| strip_outer_quote_pair(&rest, true));
            }
            if lower == "-executionpolicy" || lower == "-ep" {
                idx += 2;
                continue;
            }
            if lower.starts_with('-') {
                idx += 1;
                continue;
            }
            return None;
        }
        return None;
    }

    None
}

/// Splits a shell script on top-level `&&`, `;`, and newlines outside quotes and
/// subshells, keeping pipes (`|`) and logical-OR (`||`) intact.
fn split_shell_steps(script: &str, windows_style: bool) -> Vec<String> {
    let chars: Vec<(usize, char)> = script.char_indices().collect();
    let mut steps: Vec<String> = Vec::new();
    let mut start: usize = 0;
    let mut quote: Option<char> = None;
    let mut paren_depth: usize = 0;

    let push_segment = |steps: &mut Vec<String>, from: usize, to: usize| {
        let segment = trim_js_ws(&script[from..to]);
        if !segment.is_empty() && !segment.starts_with('#') {
            steps.push(segment.to_string());
        }
    };

    let mut i = 0;
    while i < chars.len() {
        let (byte_pos, ch) = chars[i];
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else if q == '"' && ch == '\\' && i + 1 < chars.len() {
                let next = chars[i + 1].1;
                if next == '"' || (!windows_style && matches!(next, '\\' | '$' | '`')) {
                    i += 2;
                    continue;
                }
            }
            i += 1;
            continue;
        }

        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            i += 1;
            continue;
        }
        if ch == '\\' && !windows_style && i + 1 < chars.len() {
            i += 2;
            continue;
        }
        if ch == '(' {
            paren_depth += 1;
            i += 1;
            continue;
        }
        if ch == ')' && paren_depth > 0 {
            paren_depth -= 1;
            i += 1;
            continue;
        }
        if paren_depth > 0 {
            i += 1;
            continue;
        }

        if ch == '|' {
            let tail = trim_js_ws(&script[start..]);
            if !tail.is_empty() && !tail.starts_with('#') {
                steps.push(tail.to_string());
            }
            return steps;
        }

        if matches!(ch, '\n' | '\r' | ';') {
            push_segment(&mut steps, start, byte_pos);
            start = byte_pos + ch.len_utf8();
            i += 1;
            continue;
        }

        if ch == '&' && i + 1 < chars.len() && chars[i + 1].1 == '&' {
            push_segment(&mut steps, start, byte_pos);
            start = chars[i + 1].0 + 1;
            i += 2;
            continue;
        }

        i += 1;
    }

    push_segment(&mut steps, start, script.len());
    steps
}

fn strip_command_prefixes(
    tokens: &[ShellToken],
    env_vars: &mut HashMap<String, String>,
) -> Vec<ShellToken> {
    let mut idx = 0;
    while idx < tokens.len() {
        let current = &tokens[idx];
        if !current.quoted
            && let Some((key, val)) = parse_env_assignment(&current.text)
        {
            env_vars.insert(key.to_string(), val.to_string());
            idx += 1;
            continue;
        }

        let norm = normalize_executable_name(&current.text);
        if norm == "env" {
            idx += 1;
            while idx < tokens.len() {
                let tok = &tokens[idx];
                if tok.text == "--" {
                    idx += 1;
                    break;
                }
                if !tok.quoted
                    && let Some((key, val)) = parse_env_assignment(&tok.text)
                {
                    env_vars.insert(key.to_string(), val.to_string());
                    idx += 1;
                    continue;
                }
                if matches!(tok.text.as_str(), "-u" | "-C" | "-P") {
                    idx += 2;
                    continue;
                }
                if tok.text.starts_with('-') {
                    idx += 1;
                    continue;
                }
                break;
            }
            continue;
        }

        if norm == "exec" {
            idx += 1;
            while idx < tokens.len() {
                let tok = tokens[idx].text.as_str();
                if tok == "--" {
                    idx += 1;
                    break;
                }
                if tok == "-a" {
                    idx += 2;
                    continue;
                }
                if tok == "-c" || tok == "-l" {
                    idx += 1;
                    continue;
                }
                break;
            }
            continue;
        }

        if norm == "nohup" {
            idx += 1;
            continue;
        }

        if norm == "command" {
            idx += 1;
            while idx < tokens.len() {
                let tok = tokens[idx].text.as_str();
                if tok == "--" {
                    idx += 1;
                    break;
                }
                if matches!(tok, "-p" | "-v" | "-V") {
                    idx += 1;
                    continue;
                }
                break;
            }
            continue;
        }

        if norm == "time" {
            idx += 1;
            while idx < tokens.len() && matches!(tokens[idx].text.as_str(), "-p" | "--") {
                let stop = tokens[idx].text == "--";
                idx += 1;
                if stop {
                    break;
                }
            }
            continue;
        }

        break;
    }

    tokens[idx.min(tokens.len())..].to_vec()
}

fn strip_unquoted_redirections(tokens: &[ShellToken]) -> Vec<ShellToken> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        let tok = &tokens[i];
        if !tok.quoted {
            if tok.text == "&" && i == tokens.len() - 1 {
                i += 1;
                continue;
            }
            if is_redirect_only_token(&tok.text) {
                i += 1;
                continue;
            }
            if is_redirect_with_target_op(&tok.text) {
                i += if i + 1 < tokens.len() { 2 } else { 1 };
                continue;
            }
            if is_redirect_attached_token(&tok.text) {
                i += 1;
                continue;
            }
        }
        out.push(tok.clone());
        i += 1;
    }
    out
}

fn is_transparent_version_manager_wrapper(invocation: &ParsedInvocation) -> bool {
    let bin_norm = normalize_executable_name(&invocation.bin);
    let first = invocation.args.first().map(String::as_str);
    if bin_norm == "volta" && first == Some("run") {
        return true;
    }
    if matches!(bin_norm.as_str(), "asdf" | "fnm") && first == Some("exec") {
        return true;
    }
    if bin_norm == "mise" && matches!(first, Some("exec" | "x")) {
        return true;
    }
    false
}

fn unwrap_runner_invocation(invocation: &ParsedInvocation) -> Option<ParsedInvocation> {
    let bin_norm = normalize_executable_name(&invocation.bin);
    let args = &invocation.args;
    let first = args.first().map(String::as_str);
    let mut inner_start: Option<usize> = None;

    if bin_norm == "npx" {
        let mut i = 0;
        while i < args.len() {
            let arg = args[i].as_str();
            if arg == "--" {
                i += 1;
                break;
            }
            if matches!(arg, "-p" | "--package" | "-c" | "--call") {
                i += 2;
                continue;
            }
            if arg.starts_with('-') {
                i += 1;
                continue;
            }
            break;
        }
        inner_start = Some(i);
    } else if bin_norm == "volta" && first == Some("run") {
        let mut i = 1;
        while i < args.len() {
            let arg = args[i].as_str();
            if arg == "--" {
                i += 1;
                break;
            }
            if matches!(arg, "--node" | "--npm" | "--pnpm" | "--yarn" | "--env") {
                i += 2;
                continue;
            }
            if arg.starts_with('-') {
                i += 1;
                continue;
            }
            break;
        }
        inner_start = Some(i);
    } else if bin_norm == "fnm" && first == Some("exec") {
        let mut i = 1;
        while i < args.len() {
            let arg = args[i].as_str();
            if arg == "--" {
                i += 1;
                break;
            }
            if arg == "--using" {
                i += 2;
                continue;
            }
            if arg.starts_with('-') {
                i += 1;
                continue;
            }
            break;
        }
        inner_start = Some(i);
    } else if bin_norm == "mise" && matches!(first, Some("exec" | "x")) {
        if let Some(rel) = args[1..].iter().position(|a| a == "--") {
            inner_start = Some(1 + rel + 1);
        }
    } else if bin_norm == "asdf" && first == Some("exec") {
        let mut i = 1;
        if args.get(i).map(String::as_str) == Some("--") {
            i += 1;
        }
        inner_start = Some(i);
    } else if matches!(bin_norm.as_str(), "uv" | "poetry" | "pipenv") && first == Some("run") {
        let mut i = 1;
        while i < args.len() {
            let arg = args[i].as_str();
            if arg == "--" {
                i += 1;
                break;
            }
            if bin_norm == "uv"
                && matches!(
                    arg,
                    "--python" | "-p" | "--with" | "--directory" | "--project" | "--env-file"
                )
            {
                i += 2;
                continue;
            }
            if arg.starts_with('-') {
                i += 1;
                continue;
            }
            break;
        }
        inner_start = Some(i);
    } else if matches!(bin_norm.as_str(), "pnpm" | "yarn" | "bundle") && first == Some("exec") {
        let mut i = 1;
        if args.get(i).map(String::as_str) == Some("--") {
            i += 1;
        }
        inner_start = Some(i);
    }

    let start = inner_start?;
    if start >= args.len() {
        return None;
    }
    let inner_bin = args[start].clone();
    let inner_args = args[start + 1..].to_vec();
    let flat_args = normalize_command_line(&inner_args.join(" "));
    let normalized_line = if flat_args.is_empty() {
        inner_bin.clone()
    } else {
        format!("{inner_bin} {flat_args}")
    };
    Some(ParsedInvocation {
        bin: inner_bin,
        args: inner_args,
        flat_args,
        normalized_line,
    })
}

fn extract_cd_argument(step_tokens: &[ShellToken]) -> Option<&str> {
    let mut i = 1;
    while i < step_tokens.len() {
        let tok = step_tokens[i].text.as_str();
        if tok == "--" {
            return step_tokens.get(i + 1).map(|t| t.text.as_str());
        }
        if matches!(tok, "-L" | "-P" | "-e" | "-@") {
            i += 1;
            continue;
        }
        return Some(tok);
    }
    None
}

fn parse_command_view(
    raw: &str,
    platform: &str,
    is_shell_script: bool,
    depth: usize,
) -> CommandView {
    let windows_style = platform == "win32" || is_windows_drive_path(trim_js_ws(raw));
    let raw_full = normalize_command_line(raw);
    let mut env_vars: HashMap<String, String> = HashMap::new();
    let mut cd_target: Option<String> = None;

    let mut current = trim_js_ws(raw).to_string();
    let mut script_mode = is_shell_script;

    for _ in depth..MAX_SHELL_UNWRAP_DEPTH {
        let Some(unwrapped) = unwrap_shell_wrapper(&current, windows_style) else {
            break;
        };
        current = unwrapped;
        script_mode = true;
    }
    let unwrapped_full = normalize_command_line(&current);

    let body_segment = if script_mode {
        let steps = split_shell_steps(&current, windows_style);
        let mut first_body = 0;
        while first_body < steps.len() {
            let step_tokens = tokenize_command(&steps[first_body], windows_style);
            if step_tokens.is_empty() {
                first_body += 1;
                continue;
            }
            let first_norm = normalize_executable_name(&step_tokens[0].text);
            if !PREP_STEP_COMMANDS.contains(&first_norm.as_str()) {
                break;
            }
            if first_norm == "cd" || first_norm == "pushd" {
                if let Some(dir) = extract_cd_argument(&step_tokens) {
                    cd_target = Some(normalize_cd_target(dir));
                }
            } else if first_norm == "export" {
                for tok in &step_tokens[1..] {
                    if let Some((key, val)) = parse_env_assignment(&tok.text) {
                        env_vars.insert(key.to_string(), val.to_string());
                    }
                }
            }
            first_body += 1;
        }
        if first_body >= steps.len() {
            return CommandView {
                raw_full,
                unwrapped_full,
                primary: None,
                unwrapped_runner: None,
                cd_target,
                env_vars,
            };
        }
        steps[steps.len() - 1].clone()
    } else {
        current
    };

    let mut body_tokens = tokenize_command(&body_segment, windows_style);
    body_tokens = strip_command_prefixes(&body_tokens, &mut env_vars);

    if depth < MAX_SHELL_UNWRAP_DEPTH && body_tokens.len() >= 3 {
        let nested_line = body_tokens
            .iter()
            .map(|t| t.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(nested_unwrapped) = unwrap_shell_wrapper(&nested_line, windows_style) {
            let inner_view = parse_command_view(&nested_unwrapped, platform, true, depth + 1);
            if cd_target.is_none() {
                cd_target = inner_view.cd_target;
            }
            for (k, v) in inner_view.env_vars {
                env_vars.entry(k).or_insert(v);
            }
            return CommandView {
                raw_full,
                unwrapped_full,
                primary: inner_view.primary,
                unwrapped_runner: inner_view.unwrapped_runner,
                cd_target,
                env_vars,
            };
        }
    }

    if script_mode {
        body_tokens = strip_unquoted_redirections(&body_tokens);
    }
    if body_tokens.is_empty() {
        return CommandView {
            raw_full,
            unwrapped_full,
            primary: None,
            unwrapped_runner: None,
            cd_target,
            env_vars,
        };
    }

    let bin = body_tokens[0].text.clone();
    let args: Vec<String> = body_tokens[1..].iter().map(|t| t.text.clone()).collect();
    let flat_args = normalize_command_line(&args.join(" "));
    let full_joined = body_tokens
        .iter()
        .map(|t| t.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let primary = ParsedInvocation {
        bin,
        args,
        flat_args,
        normalized_line: normalize_command_line(&full_joined),
    };
    let unwrapped_runner = unwrap_runner_invocation(&primary);
    CommandView {
        raw_full,
        unwrapped_full,
        primary: Some(primary),
        unwrapped_runner,
        cd_target,
        env_vars,
    }
}

fn has_context_conflict(target: &CommandView, candidate: &CommandView) -> bool {
    if let (Some(t_cd), Some(c_cd)) = (&target.cd_target, &candidate.cd_target)
        && t_cd != c_cd
    {
        return true;
    }
    for (key, value) in &target.env_vars {
        if let Some(other) = candidate.env_vars.get(key)
            && other != value
        {
            return true;
        }
    }
    false
}

fn matches_spaced_executable_path(
    target: &ParsedInvocation,
    candidate_line: &str,
    allow_alias: bool,
) -> bool {
    let normalized = normalize_command_line(candidate_line);
    if normalized.is_empty() {
        return false;
    }
    let candidate_bin = if target.flat_args.is_empty() {
        normalized.as_str()
    } else {
        let suffix = format!(" {}", target.flat_args);
        let Some(prefix) = normalized.strip_suffix(&suffix) else {
            return false;
        };
        prefix
    };
    if !candidate_bin.contains(' ') {
        return false;
    }
    let looks_absolute = candidate_bin.starts_with('/') || is_windows_drive_path(candidate_bin);
    if !looks_absolute {
        return false;
    }
    let Some(last_space) = candidate_bin.rfind(' ') else {
        return false;
    };
    let last_sep = candidate_bin
        .rfind('/')
        .into_iter()
        .chain(candidate_bin.rfind('\\'))
        .max();
    if last_sep.is_none_or(|sep| sep <= last_space) {
        return false;
    }
    if has_whitespace_then_dash(candidate_bin) {
        return false;
    }
    executable_matches(&target.bin, candidate_bin, allow_alias)
}

fn is_java_invocation(candidate: &ParsedInvocation, class_idx: usize) -> bool {
    let norm = normalize_executable_name(&candidate.bin);
    if norm == "java" || norm == "javaw" {
        return true;
    }
    let looks_absolute = candidate.bin.starts_with('/') || is_windows_drive_path(&candidate.bin);
    if !looks_absolute {
        return false;
    }
    let mut merged = candidate.bin.clone();
    for tok in candidate.args.iter().take(class_idx) {
        if tok.starts_with('-') {
            break;
        }
        merged.push(' ');
        merged.push_str(tok);
        let merged_norm = normalize_executable_name(&merged);
        if merged_norm == "java" || merged_norm == "javaw" {
            return true;
        }
    }
    false
}

fn matches_jvm_launcher(target: &ParsedInvocation, candidate: &ParsedInvocation) -> bool {
    let target_norm = normalize_executable_name(&target.bin);
    let Some(launcher_classes) = jvm_launcher_classes(&target_norm) else {
        return false;
    };
    let Some(class_idx) = candidate
        .args
        .iter()
        .position(|arg| launcher_classes.contains(&arg.as_str()))
    else {
        return false;
    };
    if !is_java_invocation(candidate, class_idx) {
        return false;
    }
    let forwarded_args = normalize_command_line(&candidate.args[class_idx + 1..].join(" "));
    forwarded_args == target.flat_args
}

fn invocation_matches(
    target: &ParsedInvocation,
    candidate: &ParsedInvocation,
    allow_alias: bool,
) -> bool {
    if target.flat_args == candidate.flat_args
        && executable_matches(&target.bin, &candidate.bin, allow_alias)
    {
        return true;
    }

    if let Some(first_arg) = candidate.args.first()
        && is_known_script_runtime(&candidate.bin)
        && script_matches_command(&target.bin, first_arg)
    {
        let candidate_script_args = normalize_command_line(&candidate.args[1..].join(" "));
        if candidate_script_args == target.flat_args {
            return true;
        }
    }

    if matches_jvm_launcher(target, candidate) {
        return true;
    }

    if matches_spaced_executable_path(target, &candidate.normalized_line, allow_alias) {
        return true;
    }

    false
}

fn prune_matched_descendants(
    candidates: &[u32],
    rows: &[NativeProcessRowInput],
    by_pid: &HashMap<u64, usize>,
) -> Vec<u32> {
    let matched_pids: HashSet<u64> = candidates
        .iter()
        .map(|&idx| canon_num_bits(rows[idx as usize].pid))
        .collect();

    candidates
        .iter()
        .copied()
        .filter(|&idx| {
            let row = &rows[idx as usize];
            let mut cursor = row.ppid;
            let mut seen: HashSet<u64> = HashSet::new();
            seen.insert(canon_num_bits(row.pid));
            while cursor > 1.0 {
                let cursor_bits = canon_num_bits(cursor);
                if !seen.insert(cursor_bits) {
                    break;
                }
                if matched_pids.contains(&cursor_bits) {
                    return false;
                }
                let Some(&parent_idx) = by_pid.get(&cursor_bits) else {
                    break;
                };
                cursor = rows[parent_idx].ppid;
            }
            true
        })
        .collect()
}

pub(super) fn find_command_root_indices(
    rows: &[NativeProcessRowInput],
    root: &NativeTreeRootInput,
    platform: &str,
    command: &str,
    started_at: f64,
    self_pid: f64,
) -> Vec<u32> {
    let target = parse_command_view(command, platform, true, 0);
    if target.raw_full.is_empty() {
        return Vec::new();
    }

    let tree_indices = tree_of_indices(rows, root, platform, false, self_pid);
    let mut by_pid: HashMap<u64, usize> = HashMap::with_capacity(tree_indices.len());
    for &idx in &tree_indices {
        by_pid.insert(canon_num_bits(rows[idx as usize].pid), idx as usize);
    }

    let mut eligible: Vec<u32> = Vec::new();
    for idx in tree_indices {
        let row = &rows[idx as usize];
        if row.pid == root.pid || row.pid == self_pid {
            continue;
        }
        let Some(cmd) = row.command.as_deref() else {
            continue;
        };
        if trim_js_ws(cmd).is_empty() {
            continue;
        }
        if started_at > 0.0
            && row.started_at > 0.0
            && row.started_at < started_at - COMMAND_START_EARLIER_SLACK_MS
        {
            continue;
        }
        eligible.push(idx);
    }

    if eligible.is_empty() {
        return Vec::new();
    }

    let parsed_candidates: Vec<(u32, CommandView)> = eligible
        .into_iter()
        .map(|idx| {
            let cmd = rows[idx as usize].command.as_deref().unwrap_or("");
            (idx, parse_command_view(cmd, platform, false, 0))
        })
        .collect();

    // Tier 1: exact full-command or shell-unwrapped full-text match.
    let mut matched: Vec<u32> = parsed_candidates
        .iter()
        .filter(|(_, view)| {
            view.raw_full == target.raw_full
                || view.unwrapped_full == target.raw_full
                || (target.unwrapped_full != target.raw_full
                    && view.unwrapped_full == target.unwrapped_full)
        })
        .map(|(idx, _)| *idx)
        .collect();

    // Tier 2: structured primary invocation match (paths, aliases, runtime+script,
    // JVM launchers, transparent version-manager wrappers).
    if matched.is_empty()
        && let Some(target_primary) = target.primary.as_ref()
    {
        matched = parsed_candidates
            .iter()
            .filter(|(_, view)| {
                let Some(cand_primary) = view.primary.as_ref() else {
                    return false;
                };
                if has_context_conflict(&target, view) {
                    return false;
                }
                if invocation_matches(target_primary, cand_primary, true) {
                    return true;
                }
                if let Some(cand_inner) = view.unwrapped_runner.as_ref()
                    && is_transparent_version_manager_wrapper(cand_primary)
                    && invocation_matches(target_primary, cand_inner, true)
                {
                    return true;
                }
                false
            })
            .map(|(idx, _)| *idx)
            .collect();
    }

    // Tier 3: runner-unwrapped fallback match (uv run / npx / volta run / etc.).
    if matched.is_empty()
        && let Some(target_inner) = target.unwrapped_runner.as_ref()
    {
        let allow_alias = !target_inner.flat_args.is_empty();
        matched = parsed_candidates
            .iter()
            .filter(|(_, view)| {
                let Some(cand_primary) = view.primary.as_ref() else {
                    return false;
                };
                if has_context_conflict(&target, view) {
                    return false;
                }
                if invocation_matches(target_inner, cand_primary, allow_alias) {
                    return true;
                }
                if let Some(cand_inner) = view.unwrapped_runner.as_ref()
                    && invocation_matches(target_inner, cand_inner, allow_alias)
                {
                    return true;
                }
                false
            })
            .map(|(idx, _)| *idx)
            .collect();
    }

    let top_level = prune_matched_descendants(&matched, rows, &by_pid);
    if top_level.len() <= 1 || !started_at.is_finite() || started_at <= 0.0 {
        return top_level;
    }

    let near_start: Vec<u32> = top_level
        .iter()
        .copied()
        .filter(|&idx| {
            let row_start = rows[idx as usize].started_at;
            row_start > 0.0 && (row_start - started_at).abs() <= COMMAND_DISAMBIGUATE_WINDOW_MS
        })
        .collect();

    if near_start.len() == 1 {
        near_start
    } else {
        top_level
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        pid: u32,
        ppid: u32,
        pgid: u32,
        started_at: f64,
        command: &str,
    ) -> NativeProcessRowInput {
        NativeProcessRowInput {
            pid: f64::from(pid),
            ppid: f64::from(ppid),
            pgid: f64::from(pgid),
            started_at,
            command: Some(command.to_string()),
        }
    }

    fn root(pid: u32, started_at: f64) -> NativeTreeRootInput {
        NativeTreeRootInput {
            pid: f64::from(pid),
            started_at,
            seen_at: None,
            pgid: None,
        }
    }

    fn pids_of(rows: &[NativeProcessRowInput], indices: Vec<u32>) -> Vec<u32> {
        indices
            .into_iter()
            .map(|i| rows[i as usize].pid as u32)
            .collect()
    }

    #[test]
    fn matches_macos_framework_python_shell_env_redirections_and_inline_scripts() {
        let now = 700_000.0;
        let r = root(100, now - 60_000.0);

        let rows = vec![
            row(100, 1, 100, now - 60_000.0, "agy acp"),
            row(
                501,
                100,
                501,
                now - 2_000.0,
                "/Library/Developer/CommandLineTools/Library/Frameworks/Python3.framework/Versions/3.9/Resources/Python.app/Contents/MacOS/Python -m http.server 8765 --bind 127.0.0.1",
            ),
            row(
                502,
                100,
                502,
                now - 2_000.0,
                "/Library/Developer/CommandLineTools/Library/Frameworks/Python3.framework/Versions/3.9/Resources/Python.app/Contents/MacOS/Python -m http.server 8766 --bind 127.0.0.1",
            ),
            row(
                503,
                100,
                503,
                now - 1_000.0,
                "/Library/Developer/CommandLineTools/Library/Frameworks/Python3.framework/Versions/3.9/Resources/Python.app/Contents/MacOS/Python -c import time; time.sleep(60)",
            ),
        ];

        assert_eq!(
            pids_of(
                &rows,
                find_command_root_indices(
                    &rows,
                    &r,
                    "darwin",
                    "cd \"/Users/me/My Site\" && PORT=8765 env -u PYTHONPATH nohup python3 -m http.server 8765 --bind 127.0.0.1 > /tmp/http.log 2>&1 &",
                    now - 2_000.0,
                    9999.0,
                )
            ),
            vec![501]
        );

        assert_eq!(
            pids_of(
                &rows,
                find_command_root_indices(
                    &rows,
                    &r,
                    "darwin",
                    "python3 -c 'import time; time.sleep(60)'",
                    now - 1_000.0,
                    9999.0,
                )
            ),
            vec![503]
        );
    }

    #[test]
    fn matches_runtime_script_runners_jvm_launchers_version_managers_and_windows_spaced_paths() {
        let now = 1_000_000.0;
        let r = root(100, now - 60_000.0);

        let unix_rows = vec![
            row(100, 1, 100, now - 60_000.0, "agy acp"),
            row(
                604,
                100,
                604,
                now - 1_000.0,
                "/opt/homebrew/bin/node /opt/homebrew/lib/node_modules/pnpm/bin/pnpm.cjs dev --port 5173",
            ),
            row(
                606,
                100,
                606,
                now - 1_000.0,
                "/Users/me/.venv/bin/python -m uvicorn app:app --port 8000",
            ),
            row(
                610,
                100,
                610,
                now - 1_000.0,
                "/Library/Java/JavaVirtualMachines/jdk-17.jdk/Contents/Home/bin/java -classpath /opt/maven/plexus.jar org.codehaus.plexus.classworlds.launcher.Launcher spring-boot:run",
            ),
            row(
                620,
                100,
                620,
                now - 1_000.0,
                "/opt/homebrew/Cellar/volta/2.0.2/libexec/bin/volta run npm run dev",
            ),
            row(
                621,
                100,
                621,
                now - 1_000.0,
                "/opt/homebrew/bin/mise exec node@20 -- pnpm dev --port 4000",
            ),
        ];

        assert_eq!(
            pids_of(
                &unix_rows,
                find_command_root_indices(
                    &unix_rows,
                    &r,
                    "darwin",
                    "pnpm dev --port 5173",
                    now - 1_000.0,
                    9999.0,
                )
            ),
            vec![604]
        );
        assert_eq!(
            pids_of(
                &unix_rows,
                find_command_root_indices(
                    &unix_rows,
                    &r,
                    "darwin",
                    "uv run python3 -m uvicorn app:app --port 8000",
                    now - 1_000.0,
                    9999.0,
                )
            ),
            vec![606]
        );
        assert_eq!(
            pids_of(
                &unix_rows,
                find_command_root_indices(
                    &unix_rows,
                    &r,
                    "darwin",
                    "./mvnw spring-boot:run",
                    now - 1_000.0,
                    9999.0,
                )
            ),
            vec![610]
        );
        assert_eq!(
            pids_of(
                &unix_rows,
                find_command_root_indices(
                    &unix_rows,
                    &r,
                    "darwin",
                    "cd /repo && npm run dev",
                    now - 1_000.0,
                    9999.0,
                )
            ),
            vec![620]
        );
        assert_eq!(
            pids_of(
                &unix_rows,
                find_command_root_indices(
                    &unix_rows,
                    &r,
                    "darwin",
                    "pnpm dev --port 4000",
                    now - 1_000.0,
                    9999.0,
                )
            ),
            vec![621]
        );

        let win_rows = vec![
            row(100, 1, 100, now - 60_000.0, "agy.exe acp"),
            row(
                701,
                100,
                701,
                now - 1_000.0,
                "C:\\Program Files\\Python312\\python.exe -m http.server 8765 --bind 127.0.0.1",
            ),
            row(
                702,
                100,
                702,
                now - 1_000.0,
                "C:\\Program Files\\Java\\jdk-17\\bin\\java.exe -cp C:\\repo\\gradle\\wrapper\\gradle-wrapper.jar org.gradle.wrapper.GradleWrapperMain bootRun",
            ),
        ];
        assert_eq!(
            pids_of(
                &win_rows,
                find_command_root_indices(
                    &win_rows,
                    &r,
                    "win32",
                    "python3 -m http.server 8765 --bind 127.0.0.1",
                    now - 1_000.0,
                    9999.0,
                )
            ),
            vec![701]
        );
        assert_eq!(
            pids_of(
                &win_rows,
                find_command_root_indices(
                    &win_rows,
                    &r,
                    "win32",
                    "gradlew.bat bootRun",
                    now - 1_000.0,
                    9999.0,
                )
            ),
            vec![702]
        );
    }

    #[test]
    fn rejects_context_conflicts_python_major_mismatch_and_ambiguous_siblings() {
        let now = 800_000.0;
        let r = root(100, now - 60_000.0);

        let rows = vec![
            row(100, 1, 100, now - 60_000.0, "agy acp"),
            row(
                802,
                100,
                802,
                now - 1_000.0,
                "/bin/zsh -c cd /dirB && python3 -m http.server 8765",
            ),
            row(
                803,
                100,
                803,
                now - 1_000.0,
                "/bin/zsh -c PORT=8766 node server.js",
            ),
            row(
                804,
                100,
                804,
                now - 1_000.0,
                "/usr/bin/python2 -m SimpleHTTPServer 8769",
            ),
            row(
                811,
                100,
                811,
                now - 1_200.0,
                "/Library/.../Python -m http.server 9000",
            ),
            row(
                812,
                100,
                812,
                now - 1_000.0,
                "/Library/.../Python -m http.server 9000",
            ),
        ];

        assert!(
            find_command_root_indices(
                &rows,
                &r,
                "darwin",
                "cd /dirA && python3 -m http.server 8765",
                now - 1_000.0,
                9999.0,
            )
            .is_empty()
        );
        assert!(
            find_command_root_indices(
                &rows,
                &r,
                "darwin",
                "PORT=8765 node server.js",
                now - 1_000.0,
                9999.0,
            )
            .is_empty()
        );
        assert!(
            find_command_root_indices(
                &rows,
                &r,
                "darwin",
                "python3 -m SimpleHTTPServer 8769",
                now - 1_000.0,
                9999.0,
            )
            .is_empty()
        );
        assert_eq!(
            pids_of(
                &rows,
                find_command_root_indices(
                    &rows,
                    &r,
                    "darwin",
                    "python3 -m http.server 9000",
                    now - 1_100.0,
                    9999.0,
                )
            ),
            vec![811, 812]
        );
    }
}
