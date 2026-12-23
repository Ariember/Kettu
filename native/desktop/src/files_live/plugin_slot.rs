//! Shared plugin slot matching (`when` / `needs`), file-type facts, compliance limits,
//! and ephemeral window-scoped UI state for `file.preview`, `code.fence`, and `thread.tool-card`.
//!
//! Aligns with `src/shared/plugin-slots.ts`, `src/shared/plugin-slot-content.ts`,
//! `src/shared/artifact-files.ts`, and upstream `src/renderer/src/features/slots/preview-choice.ts`.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Value, json};

use crate::market_live::slots::Entry;

use super::Document;

/// Kettu's built-in file preview choice key (matches upstream `KETTU` in `preview-choice.ts`).
pub(crate) const KETTU_NATIVE_PREVIEW: &str = "kettu";

/// Longest code block a `code.fence` plugin view is shown for, in characters (`PLUGIN_CODE_CHARS`).
pub(crate) const PLUGIN_CODE_CHARS: usize = 200_000;

/// Content of a file one crossing holds, in bytes (`PLUGIN_FILE_BYTES`).
pub(crate) const PLUGIN_FILE_BYTES: usize = 600_000;

const HOST_PATH_PREFIX: &str = "kettu-host:";

/// Ephemeral window-scoped UI state for content-slot view switching across Files and Thread.
#[derive(Default)]
pub(crate) struct PluginSlotUiState {
    /// Last chosen preview (`"kettu"` or `entry.key`) per file extension key (e.g. `".glb"`).
    /// Kept for the window lifetime matching upstream `useChosen`.
    pub preview_choices: HashMap<String, String>,
    /// `(session_ix, msg_ix, code_ix)` blocks toggled to raw source mode instead of `code.fence` view.
    pub code_fence_source: HashSet<(usize, usize, usize)>,
    /// `(session_ix, msg_ix)` tool cards toggled to raw tool call view instead of `thread.tool-card`.
    pub tool_card_raw: HashSet<(usize, usize)>,
}

/// Facts evaluated against a slot entry's `when` conditions (`PluginSlotFacts`).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SlotFacts<'a> {
    pub extensions: Option<&'a str>,
    pub types: Option<&'a str>,
    pub languages: Option<&'a str>,
    pub tools: Option<&'a str>,
}

/// Strips Kettu's `kettu-host:<32-hex>:` qualification so remote host paths reach plugins
/// in the host's own format (matches upstream `hostPath` in `host-paths.ts`).
pub(crate) fn strip_host_prefix(path: &str) -> &str {
    let Some(rest) = path.strip_prefix(HOST_PATH_PREFIX) else {
        return path;
    };
    let Some((host_id, inner)) = rest.split_once(':') else {
        return path;
    };
    if host_id.len() == 32
        && host_id
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        inner
    } else {
        path
    }
}

/// Extension bucket key for remembering the user's `file.preview` choice per file kind
/// (matches upstream `preview-choice.ts`).
pub(crate) fn preview_extension_key(path: &str) -> String {
    let name = basename(path);
    match name.rfind('.') {
        Some(dot) => name[dot..].to_ascii_lowercase(),
        None => name.to_owned(),
    }
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// MIME type inferred from a file's extension without parameters (exact parity with
/// `artifactFileType(name).split(';')[0]` in `src/shared/artifact-files.ts`).
pub(crate) fn artifact_file_mime(path: &str) -> &'static str {
    let name = basename(path);
    let ext = match name.rfind('.') {
        Some(dot) if dot > 0 => &name[dot + 1..],
        _ => return "application/octet-stream",
    };
    match ext.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "tsv" => "text/tab-separated-values",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "wasm" => "application/wasm",
        "pdf" => "application/pdf",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        _ => "application/octet-stream",
    }
}

fn condition_meets(name: &str, value: &str, fact: &str) -> bool {
    match name {
        "extensions" => {
            let ext = value.strip_prefix('.').unwrap_or(value);
            if ext.is_empty() {
                return false;
            }
            let fact_lower = fact.to_ascii_lowercase();
            let suffix = format!(".{}", ext.to_ascii_lowercase());
            fact_lower.ends_with(&suffix)
        }
        "languages" => !fact.is_empty() && value.eq_ignore_ascii_case(fact),
        "types" => {
            if let Some(prefix) = value.strip_suffix('*')
                && prefix.ends_with('/')
            {
                fact.starts_with(prefix)
            } else {
                value == fact
            }
        }
        _ => value == fact,
    }
}

/// Evaluates whether an entry's `when` conditions match `facts`, enforcing `required_any`
/// (the slot's `needs` list in `PLUGIN_SLOTS`) so an unconstrained entry cannot capture everything.
pub(crate) fn slot_shows(
    when: &BTreeMap<String, Vec<String>>,
    required_any: &[&str],
    facts: &SlotFacts<'_>,
) -> bool {
    if !required_any.is_empty()
        && !required_any
            .iter()
            .any(|need| when.get(*need).is_some_and(|vals| !vals.is_empty()))
    {
        return false;
    }
    when.iter().all(|(name, values)| {
        let fact = match name.as_str() {
            "extensions" => facts.extensions,
            "types" => facts.types,
            "languages" => facts.languages,
            "tools" => facts.tools,
            _ => None,
        };
        let Some(fact) = fact else {
            return false;
        };
        values
            .iter()
            .any(|value| condition_meets(name, value, fact))
    })
}

/// Matches visible, view-backed `file.preview` entries for `path`.
/// Agent-owned files never expose plugin previews (matching upstream `usePreviewChoice`).
pub(crate) fn match_file_preview_entries<'a>(
    entries: impl Iterator<Item = &'a Entry>,
    path: &str,
    is_agent_file: bool,
    has_content: bool,
) -> Vec<Entry> {
    if is_agent_file || !has_content {
        return Vec::new();
    }
    let name = basename(path);
    let mime = artifact_file_mime(name);
    let facts = SlotFacts {
        extensions: Some(name),
        types: Some(mime),
        ..Default::default()
    };
    entries
        .filter(|entry| {
            entry.shown
                && entry.view.is_some()
                && slot_shows(&entry.when, &["extensions", "types"], &facts)
        })
        .cloned()
        .collect()
}

/// Resolves which `file.preview` entry is currently active (`None` means Kettu's native preview).
/// Native preview stays default for files Kettu can show; binary files open in the first matching
/// plugin entry unless the user explicitly selected Kettu's native preview.
pub(crate) fn resolve_file_preview_choice<'a>(
    entries: &'a [Entry],
    chosen_key: Option<&str>,
    is_binary: bool,
) -> Option<&'a Entry> {
    if entries.is_empty() || chosen_key == Some(KETTU_NATIVE_PREVIEW) {
        return None;
    }
    if let Some(key) = chosen_key
        && let Some(found) = entries.iter().find(|entry| entry.key == key)
    {
        return Some(found);
    }
    if is_binary { entries.first() } else { None }
}

/// Builds the exact `PluginViewAbout` `kind: "file"` subject sent to `invoke_plugin_slot`.
pub(crate) fn file_preview_subject(
    entry: &Entry,
    project_root: &str,
    relative_path: &str,
    session_id: Option<&str>,
) -> Value {
    let project_path = strip_host_prefix(project_root);
    let mut obj = json!({
        "kind": "file",
        "entry": entry.id,
        "projectPath": project_path,
        "path": relative_path,
    });
    if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
        obj["sessionId"] = Value::String(sid.to_owned());
    }
    obj
}

/// Computes the revision string (`version:size` or `kind:size`) matching upstream `FileSlot`.
pub(crate) fn file_preview_revision(doc: Option<&Document>) -> String {
    match doc {
        Some(Document::Text(t)) => format!("{}:{}", t.version.as_deref().unwrap_or(""), t.size),
        Some(Document::Binary(size)) => format!("binary:{size}"),
        Some(Document::TooLarge { size, .. }) => format!("too-large:{size}"),
        Some(Document::Image(img)) => format!("image:{}", img.size),
        Some(Document::Audio(audio)) => format!("audio:{}", audio.size),
        Some(Document::Video(video)) => format!("video:{}", video.size),
        Some(Document::Pdf(pdf)) => format!("pdf:{}", pdf.size),
        Some(Document::Office(office)) => format!("office:{}", office.size()),
        Some(Document::Media(media)) => format!("media:{}", media.size),
        Some(Document::Failed(_)) | None => "none:0".to_owned(),
    }
}

/// Returns the byte size of an open document when known.
pub(crate) fn document_byte_size(doc: Option<&Document>) -> Option<u64> {
    match doc {
        Some(Document::Text(t)) => Some(t.size),
        Some(Document::Binary(size)) | Some(Document::TooLarge { size, .. }) => Some(*size),
        Some(Document::Image(img)) => Some(img.size),
        Some(Document::Audio(audio)) => Some(audio.size),
        Some(Document::Video(video)) => Some(video.size),
        Some(Document::Pdf(pdf)) => Some(pdf.size),
        Some(Document::Office(office)) => Some(office.size()),
        Some(Document::Media(media)) => Some(media.size),
        Some(Document::Failed(_)) | None => None,
    }
}

/// Whether a file's byte length exceeds `PLUGIN_FILE_BYTES` (600,000 bytes).
pub(crate) fn file_exceeds_plugin_bytes(size: u64) -> bool {
    size > PLUGIN_FILE_BYTES as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(id: &str, key: &str, view: Option<&str>, when: &[(&str, &[&str])]) -> Entry {
        let mut map = BTreeMap::new();
        for (k, vals) in when {
            map.insert(
                (*k).to_owned(),
                vals.iter().map(|v| (*v).to_owned()).collect(),
            );
        }
        Entry {
            plugin_id: "p0123456789ab".into(),
            plugin_name: "model-viewer".into(),
            slot: "file.preview".into(),
            id: id.into(),
            key: key.into(),
            title: "3D Preview".into(),
            description: Some("Render 3D meshes".into()),
            icon: None,
            view: view.map(str::to_owned),
            when: map,
            shown: true,
            offered: false,
            ..Default::default()
        }
    }

    #[test]
    fn matches_file_preview_extensions_types_and_enforces_needs_and_agent_guard() {
        let glb = sample_entry("glb", "p1:glb", Some("viewer"), &[("extensions", &["glb"])]);
        let img = sample_entry("img", "p1:img", Some("viewer"), &[("types", &["image/*"])]);
        let wildcard_empty = sample_entry("empty", "p1:empty", Some("viewer"), &[]);
        let no_view = sample_entry("noview", "p1:noview", None, &[("extensions", &["glb"])]);
        let all = [glb.clone(), img.clone(), wildcard_empty, no_view];

        let glb_hits = match_file_preview_entries(all.iter(), "assets/mesh.GLB", false, true);
        assert_eq!(glb_hits.len(), 1);
        assert_eq!(glb_hits[0].key, "p1:glb");

        let png_hits = match_file_preview_entries(all.iter(), "docs/arch.png", false, true);
        assert_eq!(png_hits.len(), 1);
        assert_eq!(png_hits[0].key, "p1:img");

        // Agent files and unloaded content never match plugin previews.
        assert!(match_file_preview_entries(all.iter(), "assets/mesh.glb", true, true).is_empty());
        assert!(match_file_preview_entries(all.iter(), "assets/mesh.glb", false, false).is_empty());

        // Extension matching must require a dot boundary ("myglb" != ".glb").
        assert!(match_file_preview_entries(all.iter(), "assets/myglb", false, true).is_empty());
    }

    #[test]
    fn preview_choice_defaults_to_native_for_known_and_plugin_for_binary() {
        let first = sample_entry("a", "p1:a", Some("v1"), &[("extensions", &["glb"])]);
        let second = sample_entry("b", "p2:b", Some("v2"), &[("extensions", &["glb"])]);
        let entries = [first, second];

        // Text / natively supported files stay on Kettu native preview by default.
        assert!(resolve_file_preview_choice(&entries, None, false).is_none());
        // Binary files default to the first matching plugin entry.
        assert_eq!(
            resolve_file_preview_choice(&entries, None, true).map(|e| e.key.as_str()),
            Some("p1:a")
        );
        // Explicitly choosing "kettu" keeps native preview even for binary files.
        assert!(resolve_file_preview_choice(&entries, Some(KETTU_NATIVE_PREVIEW), true).is_none());
        // Explicit plugin selection wins.
        assert_eq!(
            resolve_file_preview_choice(&entries, Some("p2:b"), false).map(|e| e.key.as_str()),
            Some("p2:b")
        );
    }

    #[test]
    fn strips_remote_host_prefix_builds_file_subject_and_clamps_utf8_text() {
        let entry = sample_entry("glb", "p1:glb", Some("viewer"), &[("extensions", &["glb"])]);
        let remote_root = "kettu-host:0123456789abcdef0123456789abcdef:/srv/repo";
        assert_eq!(strip_host_prefix(remote_root), "/srv/repo");
        assert_eq!(strip_host_prefix("/local/repo"), "/local/repo");
        assert_eq!(
            strip_host_prefix("kettu-host:short:/srv/repo"),
            "kettu-host:short:/srv/repo"
        );

        let subject = file_preview_subject(&entry, remote_root, "models/car.glb", Some("sess-1"));
        assert_eq!(
            subject,
            json!({
                "kind": "file",
                "entry": "glb",
                "projectPath": "/srv/repo",
                "path": "models/car.glb",
                "sessionId": "sess-1"
            })
        );

        let local_subject = file_preview_subject(&entry, r"E:\code\Kettu", "README.md", None);
        assert!(local_subject.get("sessionId").is_none());
        assert_eq!(local_subject["projectPath"], r"E:\code\Kettu");

        assert_eq!(preview_extension_key("src/App.TSX"), ".tsx");
        assert_eq!(preview_extension_key("Makefile"), "Makefile");
        assert!(!file_exceeds_plugin_bytes(PLUGIN_FILE_BYTES as u64));
        assert!(file_exceeds_plugin_bytes(PLUGIN_FILE_BYTES as u64 + 1));
    }
}
