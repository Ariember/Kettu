//! Project uiautomator output onto a bounded, password-free device snapshot.
use crate::desktop::files::redact_log_text;
use quick_xml::{Reader, XmlVersion, events::Event};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

fn center(raw: &str) -> Option<(u16, u16)> {
    let parse = |point: &str| {
        let (x, y) = point.split_once(',')?;
        Some((x.parse::<u16>().ok()?, y.parse::<u16>().ok()?))
    };
    let (first, last) = raw.strip_prefix('[')?.strip_suffix(']')?.split_once("][")?;
    let (x, y) = parse(first)?;
    let (right, bottom) = parse(last)?;
    (x < right && y < bottom).then(|| (x + (right - x) / 2, y + (bottom - y) / 2))
}

pub fn android_snapshot(bytes: &[u8], serial: &str) -> Result<Vec<Value>, &'static str> {
    let error = "invalid_snapshot";
    if bytes.len() > 4 * 1024 * 1024 {
        return Err("response_too_large");
    }
    // uiautomator appends a plain text success message after the XML document.
    let data = std::str::from_utf8(bytes).map_err(|_| error)?;
    let end = data.rfind("</hierarchy>").ok_or(error)? + "</hierarchy>".len();
    let mut xml = Reader::from_str(&data[..end]);
    xml.config_mut().expand_empty_elements = true;
    xml.config_mut().trim_text(true);
    let mut rows = Vec::<Value>::new();
    let mut depth = 0;
    let mut seen = false;
    loop {
        match xml.read_event().map_err(|_| error)? {
            Event::Decl(_) if !seen => (),
            Event::Start(node) if depth == 0 && !seen && node.name().as_ref() == b"hierarchy" => {
                depth = 1;
                seen = true;
            }
            Event::Start(node) if depth > 0 && depth < 128 && node.name().as_ref() == b"node" => {
                if rows.len() >= 4096 {
                    return Err("response_too_large");
                }
                let mut attrs = HashMap::new();
                for entry in node.attributes() {
                    let attr = entry.map_err(|_| error)?;
                    if attrs.len() >= 64 {
                        return Err(error);
                    }
                    let key = std::str::from_utf8(attr.key.into_inner()).map_err(|_| error)?;
                    let value = attr
                        .normalized_value(XmlVersion::Implicit1_0)
                        .map_err(|_| error)?;
                    attrs.insert(key, value.into_owned());
                }
                let field = |key: &str| attrs.get(key).map_or("", String::as_str);
                let protected = field("password") != "false";
                let mut row =
                    json!({"depth":depth,"protected":protected,"focused":field("focused")=="true"});
                if !protected {
                    for key in ["class", "text", "content-desc", "resource-id", "package"] {
                        if !field(key).is_empty() {
                            row[key] = json!(
                                redact_log_text(field(key))
                                    .chars()
                                    .take(512)
                                    .collect::<String>()
                            );
                        }
                    }
                    if field("enabled") == "true"
                        && let Some((x, y)) = center(field("bounds"))
                    {
                        row["x"] = json!(x);
                        row["y"] = json!(y);
                    }
                }
                rows.push(row);
                depth += 1;
            }
            Event::End(_) if depth > 0 => depth -= 1,
            Event::Eof if seen && depth == 0 && !rows.is_empty() => break,
            _ => return Err(error),
        }
    }
    // Bind references to the public projection. A password must never enter its fingerprint.
    let digest = format!(
        "{:x}",
        Sha256::new()
            .chain_update(serial)
            .chain_update([0])
            .chain_update(serde_json::to_vec(&rows).map_err(|_| error)?)
            .finalize()
    );
    for (idx, row) in rows.iter_mut().enumerate() {
        if row.get("x").is_some() {
            row["ref"] = json!(format!("@e{}-{}", idx + 1, &digest[..20]));
        }
    }
    Ok(rows)
}

#[test]
fn native_device_snapshot_hides_passwords_and_binds_refs_to_screen_and_serial() {
    let source = r#"<hierarchy rotation="0"><node password="false" enabled="true" text="A&amp;B" bounds="[4,6][10,10]"><node text="hidden" password="true" focused="true" content-desc="hidden"/></node></hierarchy>UI hierarchy dumped to: /dev/tty"#;
    let rows = android_snapshot(source.as_bytes(), "first").unwrap();
    assert_eq!(rows[0]["x"], 7);
    assert_eq!(rows[0]["text"], "A&B");
    assert!(rows[1]["ref"].is_null());
    assert!(!json!(rows).to_string().contains("hidden"));
    assert_ne!(
        rows[0]["ref"],
        android_snapshot(source.as_bytes(), "second").unwrap()[0]["ref"]
    );
    assert_ne!(
        rows[0]["ref"],
        android_snapshot(source.replace("A&amp;B", "New").as_bytes(), "first").unwrap()[0]["ref"]
    );
    assert!(android_snapshot(b"<!DOCTYPE x><hierarchy></hierarchy>", "first").is_err());
}
