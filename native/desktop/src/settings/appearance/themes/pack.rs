//! Match @shared/theme-icons, including compound extensions, exact basenames,
//! and each supported folder alias. All paths remain local to the client.
use super::*;
use gpui::RenderImage;
use std::collections::HashMap;

type Icon = Arc<RenderImage>;
type Map = HashMap<String, Icon>;

#[derive(Default)]
pub(super) struct Pack {
    pub ui: Map,
    files: Map,
    folders: Map,
}

impl Pack {
    pub(super) fn new(package: &Package, dark: bool) -> Self {
        let variant = package.variant(dark);
        let map = |records: &BTreeMap<String, u32>| {
            records
                .iter()
                .filter_map(|(name, id)| {
                    package
                        .art
                        .icons
                        .get(id)
                        .map(|icon| (name.clone(), icon.clone()))
                })
                .collect()
        };
        Self {
            ui: map(&variant.ui),
            files: map(&variant.files),
            folders: map(&variant.folders),
        }
    }

    pub(super) fn resolve(&self, path: &str, folder: bool, open: bool) -> Option<Icon> {
        if self.files.is_empty() && (!folder || self.folders.is_empty()) {
            return None;
        }
        let name = path
            .trim_end_matches(['\\', '/'])
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or("")
            .to_lowercase();
        if folder {
            self.folder(&name, open)
        } else {
            self.file(&name)
        }
    }

    fn file(&self, name: &str) -> Option<Icon> {
        let map = &self.files;
        if !name.is_empty() {
            if let Some(icon) = map.get(&format!("file:{name}")).or_else(|| map.get(name)) {
                return Some(icon.clone());
            }
            for (i, _) in name.match_indices('.') {
                let ext = &name[i + 1..];
                if !ext.is_empty()
                    && let Some(icon) = map
                        .get(ext)
                        .or_else(|| map.get(&name[i..]))
                        .or_else(|| map.get(&format!("ext:{ext}")))
                {
                    return Some(icon.clone());
                }
            }
        }
        find(map, &["file", "default", "default-file"])
    }

    fn folder(&self, name: &str, open: bool) -> Option<Icon> {
        let folders = &self.folders;
        if !folders.is_empty() {
            if !name.is_empty() {
                if open
                    && let Some(hit) = find(
                        folders,
                        &[
                            &format!("{name}:open"),
                            &format!("{name}-open"),
                            &format!("{name}_open"),
                            &format!("folder-{name}-open"),
                        ],
                    )
                {
                    return Some(hit);
                }
                if let Some(hit) = find(
                    folders,
                    &[name, &format!("folder-{name}"), &format!("folder_{name}")],
                ) {
                    return Some(hit);
                }
            }
            if open
                && let Some(hit) = find(
                    folders,
                    &["open", "default-open", "folder-open", "folder:open"],
                )
            {
                return Some(hit);
            }
            if let Some(hit) = find(folders, &["default", "folder", "closed"]) {
                return Some(hit);
            }
        }
        let files = &self.files;
        if files.is_empty() {
            return None;
        }
        if !name.is_empty() {
            if open
                && let Some(hit) = find(
                    files,
                    &[
                        &format!("folder:{name}:open"),
                        &format!("{name}:open"),
                        &format!("folder-{name}-open"),
                        &format!("folder_{name}_open"),
                    ],
                )
            {
                return Some(hit);
            }
            if let Some(hit) = find(
                files,
                &[
                    &format!("folder:{name}"),
                    &format!("folder-{name}"),
                    &format!("folder_{name}"),
                    name,
                ],
            ) {
                return Some(hit);
            }
        }
        if open && let Some(hit) = find(files, &["folder:open", "folder-open", "folder_open"]) {
            return Some(hit);
        }
        find(files, &["folder", "default-folder"])
    }
}

fn find(map: &Map, keys: &[&str]) -> Option<Icon> {
    keys.iter().find_map(|key| map.get(*key).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_folder_names_and_compound_file_extensions_win() {
        let icon = || {
            Arc::new(RenderImage::new([image::Frame::new(
                image::RgbaImage::new(8, 8),
            )]))
        };
        let a = icon();
        let b = icon();
        let c = icon();
        let mut pack = Pack::default();
        pack.folders.extend([
            ("open".into(), a.clone()),
            ("src".into(), b.clone()),
            ("src:open".into(), c.clone()),
        ]);
        pack.files.extend([
            ("file".into(), a.clone()),
            ("ts".into(), a.clone()),
            ("d.ts".into(), b.clone()),
            ("file:test.d.ts".into(), c.clone()),
        ]);
        assert_eq!(pack.resolve(r"C:\src\", true, true), Some(c.clone()));
        assert_eq!(
            pack.resolve("/Users/me/ScRiPtS/", true, true),
            Some(a.clone())
        );
        assert_eq!(pack.resolve("/work/src/", true, false), Some(b.clone()));
        assert_eq!(pack.resolve("/work/test.d.ts", false, false), Some(c));
        assert_eq!(pack.resolve(r"C:\src\INDEX.D.TS", false, false), Some(b));
        assert_eq!(pack.resolve("notes", false, false), Some(a));
        assert!(pack.resolve("notes", true, false).is_none());
    }
}
