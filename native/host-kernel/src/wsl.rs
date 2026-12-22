//! WSL output decoding, distribution discovery parsing, and managed WSL
//! subprocess lifecycle (one-shot script execution, stdin file transfer,
//! loopback bridge forwarding, and keepalive supervision with circuit breaking)
//! for Kettu's native host kernel.

mod common;
mod forward;
mod keepalive;
mod run;

use std::collections::HashSet;

use napi::bindgen_prelude::{Error, Result, Uint8Array};
use napi_derive::napi;

pub use forward::{NativeWslForward, WslForwardExitStatus, WslForwardRequest, spawn_wsl_forward};
pub use keepalive::{
    NativeWslKeepalive, WslKeepaliveConfig, WslKeepaliveExit, WslKeepaliveSpawn,
    create_wsl_keepalive,
};
pub use run::{
    NativeWslRunCancel, WslPipeFileRequest, WslRunResult, WslRunScriptRequest,
    create_wsl_run_cancel,
};

use common::{
    build_wsl_exec_args_inner, classify_wsl_discovery_output_inner, classify_wsl_problem_inner,
    decode_wsl_output_bytes, is_internal_wsl_distro_inner, is_wsl_unsupported_install_output_inner,
    parse_wsl_distro_name, parse_wsl_systemd_flag_inner,
};

#[napi]
pub fn decode_wsl_output(data: Uint8Array) -> String {
    decode_wsl_output_bytes(data.as_ref())
}

#[napi]
pub fn is_internal_wsl_distro(name: String) -> bool {
    is_internal_wsl_distro_inner(&name)
}

#[napi]
pub fn classify_wsl_problem(output: String) -> Option<String> {
    classify_wsl_problem_inner(&output).map(str::to_string)
}

#[napi]
pub fn is_wsl_unsupported_install_output(output: String) -> bool {
    is_wsl_unsupported_install_output_inner(&output)
}

#[napi]
pub fn classify_wsl_discovery_output(output: String) -> Option<String> {
    classify_wsl_discovery_output_inner(&output).map(str::to_string)
}

#[napi]
pub fn parse_wsl_systemd_flag(stdout: String) -> Option<bool> {
    parse_wsl_systemd_flag_inner(&stdout)
}

#[napi]
pub fn build_wsl_exec_args(
    program_args: Vec<String>,
    distro: String,
    command: Vec<String>,
) -> Result<Vec<String>> {
    build_wsl_exec_args_inner(&program_args, &distro, &command).map_err(Error::from_reason)
}

fn classify_wsl_state(
    raw: &str,
    running_names: Option<&HashSet<String>>,
    name: &str,
) -> &'static str {
    if let Some(running) = running_names
        && running.contains(&name.to_lowercase())
    {
        return "running";
    }
    let normalized = raw.trim().to_lowercase();
    match normalized.as_str() {
        "running" | "正在运行" | "実行中" | "실행 중" | "wird ausgeführt" | "en cours" => {
            "running"
        }
        "stopped" | "已停止" | "停止" | "중지됨" | "beendet" | "arrêté" => "stopped",
        "installing" | "正在安装" | "インストール中" | "설치 중" => "installing",
        _ => {
            if running_names.is_some() {
                "stopped"
            } else {
                "other"
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[napi(object, object_from_js = false)]
pub struct NativeWslDistro {
    pub name: String,
    pub state: String,
    pub version: u32,
    pub is_default: bool,
}

fn parse_wsl_quiet_list_inner(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for raw_line in text.split('\n') {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(parsed) = parse_wsl_distro_name(trimmed) {
            names.push(parsed);
        }
    }
    names
}

/// Finds the first run of two or more consecutive whitespace characters inside
/// `body` that separates non-empty left and right slices.
fn split_first_double_whitespace(body: &str) -> Option<(&str, &str)> {
    let mut run_start: Option<usize> = None;
    let mut run_chars = 0usize;
    for (idx, ch) in body.char_indices() {
        if ch.is_whitespace() {
            if run_start.is_none() {
                run_start = Some(idx);
                run_chars = 1;
            } else {
                run_chars += 1;
            }
        } else {
            if let Some(start) = run_start
                && run_chars >= 2
            {
                let left = body[..start].trim();
                let right = body[idx..].trim();
                if !left.is_empty() && !right.is_empty() {
                    return Some((left, right));
                }
            }
            run_start = None;
            run_chars = 0;
        }
    }
    None
}

fn parse_verbose_row(line: &str) -> Option<(bool, &str, &str, u32)> {
    let trimmed_end = line.trim_end();
    if trimmed_end.trim().is_empty() {
        return None;
    }

    // Only rows ending with `<state> <version 1|2>` represent distributions.
    let version = match trimmed_end.chars().next_back()? {
        '1' => 1u32,
        '2' => 2u32,
        _ => return None,
    };
    let without_version = &trimmed_end[..trimmed_end.len() - 1];
    if !without_version
        .chars()
        .next_back()
        .is_some_and(char::is_whitespace)
    {
        return None;
    }
    let before_version = without_version.trim_end();

    let after_leading = before_version.trim_start();
    let leading_ws_count = before_version[..before_version.len() - after_leading.len()]
        .chars()
        .count();

    let (is_default, after_star, ws_after_star) =
        if let Some(rest) = after_leading.strip_prefix('*') {
            let body = rest.trim_start();
            let ws = rest[..rest.len() - body.len()].chars().count();
            (true, body, ws)
        } else {
            (false, after_leading, leading_ws_count)
        };

    if after_star.is_empty() {
        return None;
    }

    // Primary match: `^\s*(\*?)\s+(.+?)\s{2,}(.+?)\s+([12])\s*$`
    if ws_after_star >= 1
        && let Some((raw_name, raw_state)) = split_first_double_whitespace(after_star)
    {
        return Some((is_default, raw_name, raw_state, version));
    }

    // Fallback match: `^\s*(\*?)\s*(\S+)\s+(\S+)\s+([12])\s*$`
    let mut parts = after_star.split_whitespace();
    let raw_name = parts.next()?;
    let raw_state = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    Some((is_default, raw_name, raw_state, version))
}

fn parse_wsl_verbose_output_inner(
    text: &str,
    running_names: Option<&[String]>,
) -> Vec<NativeWslDistro> {
    let running_set: Option<HashSet<String>> = running_names.map(|list| {
        list.iter()
            .map(|name| name.to_lowercase())
            .collect::<HashSet<_>>()
    });

    let mut distros = Vec::new();
    let mut seen = HashSet::new();
    for line in text.split('\n') {
        let Some((is_default, raw_name, raw_state, version)) = parse_verbose_row(line) else {
            continue;
        };
        let Some(name) = parse_wsl_distro_name(raw_name) else {
            continue;
        };
        if is_internal_wsl_distro_inner(&name) {
            continue;
        }
        let key = name.to_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let state = classify_wsl_state(raw_state, running_set.as_ref(), &name);
        distros.push(NativeWslDistro {
            name,
            state: state.to_string(),
            version,
            is_default,
        });
    }
    distros
}

#[napi]
pub fn parse_wsl_quiet_list(text: String) -> Vec<String> {
    parse_wsl_quiet_list_inner(&text)
}

#[napi]
pub fn parse_wsl_verbose_output(
    text: String,
    running_names: Option<Vec<String>>,
) -> Vec<NativeWslDistro> {
    parse_wsl_verbose_output_inner(&text, running_names.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16le_bytes(text: &str, bom: bool) -> Vec<u8> {
        let mut out = Vec::new();
        if bom {
            out.extend_from_slice(&[0xff, 0xfe]);
        }
        for unit in text.encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out
    }

    #[test]
    fn decodes_utf16le_with_and_without_bom_and_utf8() {
        let sample =
            "  NAME            STATE           VERSION\r\n* Ubuntu-24.04    Running         2\r\n";
        let expected = sample.replace("\r\n", "\n");
        assert_eq!(
            decode_wsl_output_bytes(&utf16le_bytes(sample, true)),
            expected
        );
        assert_eq!(
            decode_wsl_output_bytes(&utf16le_bytes(sample, false)),
            expected
        );
        assert_eq!(decode_wsl_output_bytes(sample.as_bytes()), expected);
        assert_eq!(decode_wsl_output_bytes(&[]), "");
    }

    #[test]
    fn parses_localized_verbose_and_quiet_lists_and_filters_internal_distros() {
        let output = [
            "  名称                    状态           版本",
            "* Ubuntu 24.04 LTS        正在运行       2",
            "  kali-linux              已停止         2",
            "  Debian-Old              已停止         1",
            "  ubuntu 24.04 lts        已停止         2",
            "  docker-desktop          正在运行       2",
            "  docker-desktop-data     已停止         2",
            "  rancher-desktop         已停止         2",
            "  rancher-desktop-data    已停止         2",
        ]
        .join("\n");

        let parsed = parse_wsl_verbose_output_inner(&output, None);
        assert_eq!(
            parsed,
            vec![
                NativeWslDistro {
                    name: "Ubuntu 24.04 LTS".to_string(),
                    state: "running".to_string(),
                    version: 2,
                    is_default: true,
                },
                NativeWslDistro {
                    name: "kali-linux".to_string(),
                    state: "stopped".to_string(),
                    version: 2,
                    is_default: false,
                },
                NativeWslDistro {
                    name: "Debian-Old".to_string(),
                    state: "stopped".to_string(),
                    version: 1,
                    is_default: false,
                },
            ]
        );

        let localized_states = [
            "  NAME        STATE              VERSION",
            "* German      wird ausgeführt    2",
            "  French      en cours           2",
            "  Korean      실행 중             2",
            "  Installing  正在安装            2",
        ]
        .join("\n");
        let parsed_states = parse_wsl_verbose_output_inner(&localized_states, None);
        assert_eq!(
            parsed_states
                .iter()
                .map(|d| (d.name.as_str(), d.state.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("German", "running"),
                ("French", "running"),
                ("Korean", "running"),
                ("Installing", "installing"),
            ]
        );

        let dutch = "  NAAM        STATUS         VERSIE\n* Ubuntu      Actief         2\n  Kali        Gestopt        2\n";
        let unknown = parse_wsl_verbose_output_inner(dutch, None);
        assert_eq!(unknown[0].state, "other");
        assert_eq!(unknown[1].state, "other");

        let reconciled = parse_wsl_verbose_output_inner(dutch, Some(&["ubuntu".to_string()]));
        assert_eq!(reconciled[0].state, "running");
        assert_eq!(reconciled[1].state, "stopped");

        assert_eq!(
            parse_wsl_quiet_list_inner("Ubuntu\n\n-bad\n  Kali  \n"),
            vec!["Ubuntu".to_string(), "Kali".to_string()]
        );
    }

    #[test]
    fn types_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<NativeWslDistro>();
    }
}
