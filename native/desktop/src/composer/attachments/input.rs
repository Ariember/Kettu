use super::{
    preview::ImagePreview,
    selection::{COPY_BYTES, MAX_BYTES, Problem, Selection, check, selected},
};
use crate::{Theme, composer::ATTACHMENT_LIMIT};
use gpui::{Image, ImageFormat};
use std::path::PathBuf;

pub(in crate::composer) struct Prepared {
    pub(super) selection: Selection,
    pub(super) preview: Option<ImagePreview>,
}

pub(in crate::composer) enum Input {
    Paths(Vec<PathBuf>),
    Clipboard(Vec<Image>),
}

impl Problem {
    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Limit => t.tr("Attach up to 20 items per message.", "每条消息最多可添加 20 个附件。"),
            Self::Size => t.tr(
                "Attachments must total at most 20 MiB.",
                "附件总大小不能超过 20 MiB。",
            ),
            Self::CopySize => t.tr(
                "Use images up to 3.75 MiB. Pasted images and external files share a 3.75 MiB limit.",
                "单张图片不能超过 3.75 MiB，粘贴图片与项目外文件合计不能超过 3.75 MiB。",
            ),
            Self::Retained => t.tr(
                "Too many copies in memory. Remove files from drafts or choose a project file.",
                "内存中保留的副本过多。请移除草稿中的文件或选择项目内的文件。",
            ),
            Self::Unavailable => t.tr(
                "Could not read the selection. Check access and select it again.",
                "无法读取所选附件，请检查访问权限后重新选择。",
            ),
            Self::Restricted => t.tr(
                "Choose regular local files or project folders. Sensitive paths and links are blocked.",
                "请选择本机普通文件或项目内的文件夹，不允许敏感路径和链接。",
            ),
            Self::Unsupported => t.tr(
                "Remove unsupported attachments before sending. Your draft was kept.",
                "请移除不支持的附件后发送，已保留草稿。",
            ),
            Self::Folder => t.tr(
                "Choose a folder inside the current project.",
                "请选择当前项目内的文件夹。",
            ),
            Self::Project => t.tr(
                "The project changed. Remove the previous project's attachments or switch back.",
                "项目已更改，请移除原项目的附件或切换回原项目。",
            ),
            Self::Image => t.tr(
                "Choose a valid PNG, JPEG, GIF or WebP image.",
                "请选择有效的 PNG、JPEG、GIF 或 WebP 图片。",
            ),
            Self::Loading => t.tr("Preparing attachments…", "正在准备附件…"),
        }
    }
}

fn clipboard_image(image: Image, remaining: u64) -> Result<(Vec<u8>, &'static str), Problem> {
    match image.format {
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::Webp => {
            if image.bytes.len() as u64 > remaining {
                return Err(Problem::CopySize);
            }
            Ok((image.bytes, image.format.extension()))
        }
        #[cfg(windows)]
        ImageFormat::Bmp => {
            // Windows frequently supplies a DIB even when copying a screenshot.
            let mut reader = image::ImageReader::with_format(
                std::io::Cursor::new(image.bytes),
                image::ImageFormat::Bmp,
            );
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(8192);
            limits.max_image_height = Some(8192);
            limits.max_alloc = Some(64 * 1024 * 1024);
            reader.limits(limits);
            let decoded = reader.decode().map_err(|_| Problem::Image)?;
            // A fixed output slice also bounds the encoder when a small,
            // compressed bitmap expands into a large PNG.
            let mut bytes = vec![0; remaining as usize];
            let mut png = std::io::Cursor::new(bytes.as_mut_slice());
            if decoded.write_to(&mut png, image::ImageFormat::Png).is_err() {
                return Err(if png.position() == remaining {
                    Problem::CopySize
                } else {
                    Problem::Image
                });
            }
            let size = png.position() as usize;
            bytes.truncate(size);
            Ok((bytes, "png"))
        }
        _ => Err(Problem::Image),
    }
}

pub(in crate::composer) fn decode_clipboard_image(image: Image) -> Option<(Vec<u8>, &'static str)> {
    clipboard_image(image, COPY_BYTES).ok()
}

impl Input {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Paths(paths) => paths.len(),
            Self::Clipboard(images) => images.len(),
        }
    }

    pub(super) fn prepare(
        self,
        project: &str,
        first: usize,
        zh: bool,
    ) -> Result<Vec<Prepared>, Problem> {
        let mut items = Vec::new();
        let mut remaining = COPY_BYTES;
        match self {
            Self::Paths(paths) => {
                for path in paths {
                    let selection = selected(path.clone(), project, remaining)?;
                    if selection.copy().is_some() {
                        remaining -= selection.size();
                    }
                    let preview = if selection.image() {
                        if let Some(copy) = selection.copy() {
                            ImagePreview::from_bytes(copy.clone())
                        } else {
                            ImagePreview::from_path(&path, COPY_BYTES)
                        }
                    } else {
                        None
                    };
                    items.push(Prepared { selection, preview });
                }
            }
            Self::Clipboard(images) => {
                for (index, image) in images.into_iter().enumerate() {
                    let (bytes, ext) = clipboard_image(image, remaining)?;
                    remaining -= bytes.len() as u64;
                    let number = first + index;
                    let name = if zh {
                        format!("图片 {number}.{ext}")
                    } else {
                        format!("Image {number}.{ext}")
                    };
                    let selection = Selection::from_bytes(name, bytes, true)?;
                    let preview = selection
                        .copy()
                        .and_then(|copy| ImagePreview::from_bytes(copy.clone()));
                    items.push(Prepared { selection, preview });
                }
            }
        }
        check(
            project,
            items.len(),
            items.iter().map(|item| &item.selection),
        )?;
        Ok(items)
    }
}

pub(super) fn pasted(images: &[&Image]) -> Result<Input, Problem> {
    if images.len() > ATTACHMENT_LIMIT {
        return Err(Problem::Limit);
    }
    if images
        .iter()
        .map(|image| image.bytes.len() as u64)
        .sum::<u64>()
        > MAX_BYTES
    {
        return Err(Problem::Size);
    }
    Ok(Input::Clipboard(images.iter().copied().cloned().collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composer::normalize_canonical_path;
    use std::fs;

    #[test]
    fn selected_project_entries_are_links_and_external_files_are_bounded_copies() {
        let temp = tempfile::tempdir().unwrap();
        let root = normalize_canonical_path(temp.path().canonicalize().unwrap());
        let project = root.join("project");
        let folder = project.join("docs");
        fs::create_dir_all(&folder).unwrap();
        let file = project.join("sample.txt");
        let outside = root.join("other.txt");
        fs::write(&file, b"hello").unwrap();
        fs::write(&outside, b"external").unwrap();
        let project = project.to_str().unwrap();
        let items = Input::Paths(vec![file, folder, outside.clone()])
            .prepare(project, 1, false)
            .unwrap();
        let selections: Vec<_> = items.into_iter().map(|item| item.selection).collect();
        let wire = serde_json::to_value(selections).unwrap();
        assert_eq!(wire[0]["path"], "sample.txt");
        assert_eq!(wire[0]["size"], 5);
        assert!(wire[0]["modified"].is_u64());
        assert_eq!(wire[1], serde_json::json!({"kind":"folder","path":"docs"}));
        assert_eq!(
            wire[2],
            serde_json::json!({"kind":"copy","name":"other.txt","data":"ZXh0ZXJuYWw="})
        );
        assert_eq!(
            selected(root.clone(), project, COPY_BYTES),
            Err(Problem::Folder)
        );
        assert_eq!(
            selected(outside.clone(), project, 2),
            Err(Problem::CopySize)
        );
        let alias = root.join("alias.txt");
        fs::hard_link(outside, &alias).unwrap();
        assert_eq!(
            selected(alias, project, COPY_BYTES),
            Err(Problem::Restricted)
        );
    }

    #[test]
    fn invalid_clipboard_images_cannot_become_placeholder_prompts() {
        let image = Image::from_bytes(ImageFormat::Png, b"text".to_vec());
        assert_eq!(clipboard_image(image.clone(), 1), Err(Problem::CopySize));
        let batch = pasted(&[&image]).unwrap();
        assert!(matches!(batch.prepare("", 1, true), Err(Problem::Image)));
        assert!(matches!(
            pasted(&[&image; ATTACHMENT_LIMIT + 1]),
            Err(Problem::Limit)
        ));
    }

    #[cfg(windows)]
    #[test]
    fn windows_bitmap_paste_produces_a_png_copy() {
        let mut data = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(1, 1)
            .write_to(&mut data, image::ImageFormat::Bmp)
            .unwrap();
        let image = Image::from_bytes(ImageFormat::Bmp, data.into_inner());
        assert_eq!(clipboard_image(image.clone(), 1), Err(Problem::CopySize));
        let batch = pasted(&[&image]).unwrap();
        let items = batch.prepare("", 2, true).unwrap();
        assert_eq!(items[0].selection.name(), "图片 2.png");
        assert!(items[0].selection.image());
        assert!(
            items[0]
                .selection
                .copy()
                .unwrap()
                .starts_with(b"\x89PNG\r\n\x1a\n")
        );
        let preview = items[0].preview.as_ref().unwrap();
        assert_eq!(preview.dimensions(), Some((1, 1)));
    }
}
