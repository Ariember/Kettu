//! Local pictures named by reply blocks. The host authorizes the original
//! spelling, so normalization is only for comparing references in one reply.
use std::collections::HashSet;

use crate::{
    links::local::{
        LinkIntent, RejectReason, classify_link, decode_file_uri_path, parse_outside_target,
    },
    thread::images::Picture,
};

#[derive(Clone)]
struct Reference {
    written: String,
    key: String,
    embedded: bool,
}

#[derive(Clone)]
pub(super) struct Gallery {
    pub start: usize,
    references: Vec<Reference>,
    pub pictures: Vec<Picture>,
}

#[derive(Default)]
pub(super) struct Collector {
    pub gallery: Option<usize>,
    folder: Option<String>,
}

impl Collector {
    pub fn code(&mut self, text: &str, offset: usize, galleries: &mut Vec<Gallery>) {
        let text = text.trim();
        if text.len() > 4096
            || (text.contains(char::is_whitespace)
                && !text.starts_with(['/', '\\'])
                && !["./", "../", "~/", ".\\", "..\\", "~\\"]
                    .iter()
                    .any(|prefix| text.starts_with(prefix))
                && !drive_path(text)
                && !file_uri(text))
        {
            return;
        }
        if text.ends_with(['/', '\\']) && text.len() >= 2 && !file_uri(text) {
            if local_path(text).is_some() {
                self.folder = Some(text.to_owned());
            }
        } else if let Some(folder) = &self.folder
            && !text.contains(['/', '\\', ':'])
        {
            self.link(&format!("{folder}{text}"), false, offset, galleries);
        } else {
            self.link(text, false, offset, galleries);
        }
    }

    pub fn link(
        &mut self,
        raw: &str,
        embedded: bool,
        offset: usize,
        galleries: &mut Vec<Gallery>,
    ) -> bool {
        let Some((written, local)) = local_image_written(raw) else {
            return false;
        };
        let index = *self.gallery.get_or_insert_with(|| {
            galleries.push(Gallery {
                start: offset,
                references: Vec::new(),
                pictures: Vec::new(),
            });
            galleries.len() - 1
        });
        galleries[index].references.push(Reference {
            written,
            key: file_key(&local),
            embedded,
        });
        true
    }
}

pub(super) fn local_image_written(raw: &str) -> Option<(String, String)> {
    let path = raw.trim().split(['?', '#']).next().unwrap_or_default();
    if path.len() > 4096
        || !matches!(
            path.rsplit_once('.')
                .map(|(_, ext)| ext.to_ascii_lowercase())
                .as_deref(),
            Some("png" | "jpeg" | "jpg" | "gif" | "webp" | "bmp" | "ico")
        )
    {
        return None;
    }
    let written = path
        .strip_prefix('/')
        .filter(|rest| drive_path(rest))
        .unwrap_or(path);
    let local = local_path(written)?;
    Some((written.to_owned(), local))
}

fn drive_path(path: &str) -> bool {
    matches!(path.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic())
}

fn file_uri(path: &str) -> bool {
    path.get(..5)
        .is_some_and(|s| s.eq_ignore_ascii_case("file:"))
}

fn local_path(path: &str) -> Option<String> {
    let local = match classify_link(path) {
        LinkIntent::Local(target) => target.path,
        LinkIntent::Rejected(RejectReason::OutsideWorkspace) if path.starts_with('~') => {
            parse_outside_target(path)?.path
        }
        _ => return None,
    };
    if local.starts_with("//") {
        return None;
    }
    if !file_uri(path) && local.contains('%') {
        return decode_file_uri_path(&local).ok();
    }
    Some(local)
}

fn file_key(path: &str) -> String {
    let (root, rest) = if drive_path(path) {
        path.split_at(3)
    } else if path.starts_with("~/") {
        path.split_at(2)
    } else if path.starts_with('/') {
        path.split_at(1)
    } else {
        ("", path)
    };
    let mut parts = Vec::new();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            ".." if !root.is_empty() => {}
            _ => parts.push(part),
        }
    }
    let key = format!("{root}{}", parts.join("/"));
    if drive_path(path) {
        key.to_lowercase()
    } else {
        key
    }
}

/// Prefer an explicit image anywhere in the message to a link or code span.
/// Report changes to earlier galleries so their cached heights can be measured again.
pub(super) fn resolve(galleries: &mut [Gallery], retained: usize) -> bool {
    let embedded: HashSet<_> = galleries
        .iter()
        .flat_map(|gallery| &gallery.references)
        .filter(|r| r.embedded)
        .map(|r| r.key.clone())
        .collect();
    let mut seen = HashSet::new();
    let mut resized = false;
    for (index, gallery) in galleries.iter_mut().enumerate() {
        let previous = gallery.pictures.len();
        gallery.pictures.clear();
        for reference in &gallery.references {
            if (reference.embedded || !embedded.contains(&reference.key))
                && seen.insert(reference.key.clone())
            {
                gallery
                    .pictures
                    .push(Picture::file(reference.written.clone()));
            }
        }
        resized |= index < retained && previous != gallery.pictures.len();
    }
    resized
}

#[cfg(test)]
mod tests {
    use super::Picture;
    use crate::thread::markdown::{CachedMarkdown, MdBlockKind};
    use crate::thread::selection::{LinkIcon, SelectionState, TextPoint};

    fn pictures(paths: &[&str]) -> Vec<Picture> {
        paths
            .iter()
            .map(|p| Picture::file((*p).to_owned()))
            .collect()
    }

    #[test]
    fn thread_images_keep_links_and_group_in_source_order_under_their_block() {
        let mut doc = CachedMarkdown::default();
        doc.sync(concat!(
            "[Lake](images/lake.png) · [Road](images/road.jpg) · [Sun](images/sun.webp) · [Hill](hill.gif)\n\n",
            "- `./photos/`: `a.png`, `b.jpg`\n",
            "- [again](./images/lake.png)\n\n",
            "| A | B |\n|---|---|\n| [A](a.png) | ![B](b.jpg) |"
        ));
        let MdBlockKind::Paragraph(links) = &doc.blocks[0].kind else {
            panic!("expected paragraph")
        };
        assert_eq!(links.links.len(), 4);
        assert!(
            links
                .links
                .iter()
                .all(|link| link.icon == LinkIcon::Image && link.icon_range.is_some())
        );
        let mut segments = Vec::new();
        doc.collect_segments(0, &mut segments);
        let selection = SelectionState {
            anchor: Some(TextPoint {
                node: segments[0].node,
                byte_ix: 0,
            }),
            head: Some(TextPoint {
                node: segments[0].node,
                byte_ix: links.raw_text.len(),
            }),
            ..Default::default()
        };
        assert_eq!(
            selection.extract_selected_text(&segments),
            "Lake · Road · Sun · Hill"
        );
        let first = &doc.galleries[links.gallery.unwrap()];
        assert_eq!(
            first.pictures,
            pictures(&[
                "images/lake.png",
                "images/road.jpg",
                "images/sun.webp",
                "hill.gif"
            ])
        );
        assert_eq!(
            doc.galleries[1].pictures,
            pictures(&["./photos/a.png", "./photos/b.jpg"])
        );
        assert!(doc.galleries[2].pictures.is_empty());
        let MdBlockKind::Table(table) = &doc.blocks[2].kind else {
            panic!("expected table")
        };
        assert_eq!(
            doc.galleries[table.gallery.unwrap()].pictures,
            pictures(&["a.png", "b.jpg"])
        );
    }

    #[test]
    fn thread_images_prefer_explicit_images_even_when_streaming_past_a_cached_prefix() {
        let mut doc = CachedMarkdown::default();
        let prefix = "[A](/C:/shots/a%20b.png?scale=2)\n\nFirst\n\nSecond\n\n";
        doc.sync(prefix);
        assert_eq!(doc.galleries[0].pictures, pictures(&["C:/shots/a%20b.png"]));
        let tail = "![A](file:///c:/Shots/A%20B.PNG)\n![](b.png) ![](./b.png)";
        let mut text = prefix.to_owned();
        for ch in tail.chars() {
            text.push(ch);
            doc.sync(&text);
        }
        assert_eq!(doc.galleries.len(), 2);
        assert!(doc.galleries[0].pictures.is_empty());
        assert_eq!(
            doc.galleries[1].pictures,
            pictures(&["file:///c:/Shots/A%20B.PNG", "b.png"])
        );
        doc.sync(prefix);
        assert_eq!(doc.galleries[0].pictures, pictures(&["C:/shots/a%20b.png"]));
        doc.sync("Plain text");
        assert!(!doc.has_images());
    }

    #[test]
    fn thread_images_ignore_remote_urls_commands_fences_and_invalid_paths() {
        let mut doc = CachedMarkdown::default();
        doc.sync(concat!(
            "![X](https://example.org/x.png) [Y](//server/y.jpg) ![Z](file://server/z.png)\n",
            "`convert one.jpg two.png` [bad](x%2Fy.png) [doc](readme.md) ![svg](vector.svg)\n\n",
            "```md\n![](inside.png)\n```\n\n",
            "[A](<images/my file.png>) `C:\\My Pictures\\test.PNG` [B](images/../images/my%20file.png)"
        ));
        assert_eq!(doc.galleries.len(), 1);
        assert_eq!(
            doc.galleries[0].pictures,
            pictures(&["images/my file.png", "C:\\My Pictures\\test.PNG"])
        );
    }
}
