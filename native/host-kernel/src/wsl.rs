//! WSL output decoding and distribution discovery parsing for Kettu's native host kernel.
//!
//! Decodes raw `wsl.exe` buffers (UTF-16LE with or without BOM and UTF-8) and parses
//! localized `wsl.exe --list --verbose` and `--list --running --quiet` outputs while
//! filtering internal container runtime distributions. Subprocess execution for WSL
//! discovery reuses `exec::create_exec_cancel`.

use std::collections::HashSet;

use crate::js_text::utf16_len;
use napi::bindgen_prelude::Uint8Array;
use napi_derive::napi;

const MAX_WSL_DISTRO_UTF16: usize = 255;

const INTERNAL_DISTROS: &[&str] = &[
    "docker-desktop",
    "docker-desktop-data",
    "rancher-desktop",
    "rancher-desktop-data",
];

fn normalize_wsl_text(raw: &str) -> String {
    let stripped = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    let mut out = String::with_capacity(stripped.len());
    let mut chars = stripped.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\0' => {}
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                out.push('\n');
            }
            other => out.push(other),
        }
    }
    out
}

fn decode_wsl_output_bytes(data: &[u8]) -> String {
    if data.is_empty() {
        return String::new();
    }
    let has_utf16_le_bom = data.len() >= 2 && data[0] == 0xff && data[1] == 0xfe;
    let has_nul = data.contains(&0);
    if has_utf16_le_bom || has_nul {
        let mut units = Vec::with_capacity(data.len() / 2);
        for pair in data.as_chunks::<2>().0 {
            units.push(u16::from_le_bytes(*pair));
        }
        let decoded = String::from_utf16_lossy(&units);
        normalize_wsl_text(&decoded)
    } else {
        let decoded = String::from_utf8_lossy(data);
        normalize_wsl_text(&decoded)
    }
}

#[napi]
pub fn decode_wsl_output(data: Uint8Array) -> String {
    decode_wsl_output_bytes(data.as_ref())
}

fn is_internal_wsl_distro(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    INTERNAL_DISTROS.contains(&lower.as_str())
}

fn parse_wsl_distro_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    if name.is_empty() || utf16_len(name) > MAX_WSL_DISTRO_UTF16 || name.starts_with('-') {
        return None;
    }
    if name
        .chars()
        .any(|ch| matches!(ch as u32, 0x00..=0x1f | 0x7f))
    {
        return None;
    }
    Some(name.to_string())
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
        if is_internal_wsl_distro(&name) {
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
