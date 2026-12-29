//! File and folder artwork for the side panel. GPUI decodes only visible icons.

type Entry = (&'static str, &'static str, &'static str);
include!(concat!(env!("OUT_DIR"), "/file-icons.rs"));

pub(super) fn bytes(path: &str) -> Option<&'static [u8]> {
    static DATA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/file-icons.bin"));
    let index = IMAGES.binary_search_by_key(&path, |row| row.0).ok()?;
    let (_, start, end) = IMAGES[index];
    Some(&DATA[start..end])
}

pub(super) fn resolve(path: &str, folder: bool, open: bool, dark: bool) -> &'static str {
    let find = |table: &[Entry], key: &str| {
        let index = table.binary_search_by_key(&key, |row| row.0).ok()?;
        let (_, night, day) = table[index];
        Some(if dark { night } else { day })
    };
    let table = match (folder, open) {
        (false, _) => NAMES,
        (true, true) => EXPANDED,
        (true, false) => FOLDERS,
    };
    let mut parts = path.rsplit(['/', '\\']).filter(|part| !part.is_empty());
    let name = parts.next().unwrap_or_default().to_ascii_lowercase();
    if let Some(parent) = parts.next()
        && let Some(found) = find(table, &format!("{}/{name}", parent.to_ascii_lowercase()))
    {
        return found;
    }
    if let Some(found) = find(table, &name) {
        return found;
    }
    if !folder {
        for (dot, _) in name.match_indices('.') {
            if let Some(found) = find(EXTENSIONS, &name[dot + 1..]) {
                return found;
            }
        }
    }
    table[0].1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_artwork_matches_names_before_suffixes_and_tracks_expansion_and_mode() {
        let file = |name| resolve(name, false, false, false);
        assert_eq!(file(r"docs\CONTRIBUTING.md"), "material/contributing.svg");
        assert_eq!(file("hvigorfile.ts"), "material/typescript.svg");
        assert_eq!(file("oh-package.json5"), "material/json.svg");
        assert_ne!(file("app.d.ts"), file("app.ts"));
        assert_ne!(
            file("Cargo.toml"),
            resolve("Cargo.toml", false, false, true)
        );
        assert_eq!(file("LICENSE-EXCEPTION"), "material/file.svg");
        assert_ne!(
            resolve("assets", true, false, false),
            resolve("assets", true, true, false)
        );
        for table in [NAMES, EXTENSIONS, FOLDERS, EXPANDED] {
            assert!(table.windows(2).all(|pair| pair[0].0 < pair[1].0));
            for &(_, night, day) in table {
                for path in [night, day] {
                    assert!(bytes(path).unwrap().starts_with(b"<svg"));
                }
            }
        }
    }
}
