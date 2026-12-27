use super::{
    host_sync,
    preview::{ImagePreview, detect_image_format, parse_image_dimensions},
    selection::{COPY_BYTES, MAX_BYTES, Problem, Selection, check, selected},
};
use crate::{Theme, composer::ATTACHMENT_LIMIT};
use gpui::{Image, ImageFormat};
use std::path::PathBuf;

pub(in crate::composer) struct Prepared {
    pub(super) selection: Selection,
    pub(super) preview: Option<ImagePreview>,
    pub(super) scaled_dimensions: Option<(u32, u32)>,
}

pub(in crate::composer) struct MemoryImage {
    pub(super) name: Option<String>,
    pub(super) image: Image,
}

pub(in crate::composer) enum Input {
    Paths(Vec<PathBuf>),
    MemoryImages(Vec<MemoryImage>),
}

impl Problem {
    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Limit => t.tr("Attach up to 20 items per message.", "每条消息最多可添加 20 个附件。"),
            Self::Size => t.tr(
                "Images and copied files must total at most 20 MiB.",
                "图片和文件副本合计不能超过 20 MiB。",
            ),
            Self::CopySize => t.tr(
                "Each image must fit in 3.75 MiB. Pasted or resized images and files copied to a remote session share a 3.75 MiB limit.",
                "单张图片不能超过 3.75 MiB，粘贴或缩放后的图片与复制到远端会话的文件合计不能超过 3.75 MiB。",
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
                "Choose regular files or folders. Sensitive paths and links are blocked.",
                "请选择普通文件或文件夹，不允许敏感路径和链接。",
            ),
            Self::Unsupported => t.tr(
                "Remove unsupported attachments before sending. Your draft was kept.",
                "请移除不支持的附件后发送，已保留草稿。",
            ),
            Self::Folder => t.tr(
                "Local folders cannot be attached to remote sessions.",
                "远端会话不支持添加本机文件夹。",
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

struct PreparedImageCopy {
    bytes: Vec<u8>,
    extension: &'static str,
    thumb_data_url: Option<String>,
    scaled_dimensions: Option<(u32, u32)>,
}

fn clipboard_image(image: Image, remaining: u64) -> Result<PreparedImageCopy, Problem> {
    match image.format {
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::Webp => {
            let needs_scale = image.bytes.len() as u64 > remaining
                || parse_image_dimensions(&image.bytes)
                    .is_some_and(|(w, h)| w > host_sync::IMAGE_SIDE || h > host_sync::IMAGE_SIDE);
            if needs_scale {
                if let Some(scaled) =
                    host_sync::scale_image_for_attachment(&image.bytes, remaining as usize)
                {
                    return Ok(PreparedImageCopy {
                        bytes: scaled.bytes,
                        extension: scaled.extension,
                        thumb_data_url: scaled.thumb_data_url,
                        scaled_dimensions: scaled.scaled_dimensions,
                    });
                }
                if image.bytes.len() as u64 > remaining {
                    return Err(Problem::CopySize);
                }
            }
            let thumb_data_url = host_sync::build_image_thumb_data_url(&image.bytes);
            Ok(PreparedImageCopy {
                bytes: image.bytes,
                extension: image.format.extension(),
                thumb_data_url,
                scaled_dimensions: None,
            })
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
            let needs_resize =
                decoded.width() > host_sync::IMAGE_SIDE || decoded.height() > host_sync::IMAGE_SIDE;
            if !needs_resize {
                // Fast bounded PNG path for small screenshots.
                let mut bytes = vec![0; remaining as usize];
                let mut png = std::io::Cursor::new(bytes.as_mut_slice());
                if decoded.write_to(&mut png, image::ImageFormat::Png).is_ok() {
                    let size = png.position() as usize;
                    bytes.truncate(size);
                    let thumb_data_url = host_sync::build_image_thumb_data_url(&bytes);
                    return Ok(PreparedImageCopy {
                        bytes,
                        extension: "png",
                        thumb_data_url,
                        scaled_dimensions: None,
                    });
                }
            }
            // Fall back to bounded downscaling/re-encoding so 4K Windows screenshots fit cleanly.
            let scaled = host_sync::scale_dynamic_image_for_attachment(decoded, remaining as usize)
                .ok_or(Problem::CopySize)?;
            Ok(PreparedImageCopy {
                bytes: scaled.bytes,
                extension: scaled.extension,
                thumb_data_url: scaled.thumb_data_url,
                scaled_dimensions: scaled.scaled_dimensions,
            })
        }
        _ => Err(Problem::Image),
    }
}

pub(in crate::composer) fn decode_clipboard_image(image: Image) -> Option<(Vec<u8>, &'static str)> {
    clipboard_image(image, COPY_BYTES)
        .ok()
        .map(|prepared| (prepared.bytes, prepared.extension))
}

pub(super) fn detect_memory_image(bytes: Vec<u8>) -> Result<Image, Problem> {
    if bytes.is_empty() {
        return Err(Problem::Image);
    }
    if let Some(format) = detect_image_format(&bytes) {
        return Ok(Image::from_bytes(format, bytes));
    }
    #[cfg(windows)]
    if bytes.starts_with(b"BM") {
        return Ok(Image::from_bytes(ImageFormat::Bmp, bytes));
    }
    Err(Problem::Image)
}

fn sanitize_memory_image_name(raw: &str, ext: &str, taken: &[String]) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("screenshot")
        .chars()
        .map(|c| {
            if c.is_control()
                || matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*')
                || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                '-'
            } else {
                c
            }
        })
        .collect::<String>();
    let trimmed = base.trim().trim_matches('.');
    let stem = trimmed
        .rsplit_once('.')
        .filter(|(head, tail)| !head.is_empty() && !tail.is_empty() && tail.len() <= 5)
        .map_or(trimmed, |(head, _)| head);
    let stem = if stem.is_empty() { "screenshot" } else { stem };
    let mut candidate = format!("{stem}.{ext}");
    let mut n = 2usize;
    while taken.iter().any(|existing| existing == &candidate) {
        candidate = format!("{stem}-{n}.{ext}");
        n += 1;
    }
    candidate
}

impl Input {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Paths(paths) => paths.len(),
            Self::MemoryImages(images) => images.len(),
        }
    }

    pub(super) fn prepare(
        self,
        local_project: Option<&str>,
        first: usize,
        existing_names: &[String],
        zh: bool,
    ) -> Result<Vec<Prepared>, Problem> {
        let mut items = Vec::new();
        let mut remaining = COPY_BYTES;
        let mut taken: Vec<String> = existing_names.to_vec();
        match self {
            Self::Paths(paths) => {
                for path in paths {
                    let (selection, preview) = selected(&path, local_project, remaining)?;
                    if selection.copy().is_some() {
                        remaining -= selection.size();
                    }
                    let scaled_dimensions = if selection.copy().is_some() && selection.image() {
                        preview.as_ref().and_then(ImagePreview::dimensions)
                    } else {
                        None
                    };
                    taken.push(selection.name().to_owned());
                    items.push(Prepared {
                        selection,
                        preview,
                        scaled_dimensions,
                    });
                }
            }
            Self::MemoryImages(images) => {
                let mut unnamed_idx = 0usize;
                for MemoryImage { name, image } in images {
                    let prepared = clipboard_image(image, remaining)?;
                    remaining -= prepared.bytes.len() as u64;
                    let resolved_name = match name {
                        Some(raw) => sanitize_memory_image_name(&raw, prepared.extension, &taken),
                        None => {
                            let number = first + unnamed_idx;
                            unnamed_idx += 1;
                            if zh {
                                format!("图片 {number}.{}", prepared.extension)
                            } else {
                                format!("Image {number}.{}", prepared.extension)
                            }
                        }
                    };
                    taken.push(resolved_name.clone());
                    let selection = Selection::from_image_bytes(
                        resolved_name,
                        prepared.bytes,
                        prepared.thumb_data_url,
                    )?;
                    let preview = selection
                        .copy()
                        .and_then(|copy| ImagePreview::from_bytes(copy.clone()));
                    items.push(Prepared {
                        selection,
                        preview,
                        scaled_dimensions: prepared.scaled_dimensions,
                    });
                }
            }
        }
        check(
            local_project.unwrap_or_default(),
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
    Ok(Input::MemoryImages(
        images
            .iter()
            .copied()
            .cloned()
            .map(|image| MemoryImage { name: None, image })
            .collect(),
    ))
}

pub(super) fn memory_image(name: Option<String>, bytes: Vec<u8>) -> Result<Input, Problem> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Problem::Size);
    }
    let image = detect_memory_image(bytes)?;
    Ok(Input::MemoryImages(vec![MemoryImage { name, image }]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composer::normalize_canonical_path;
    use std::fs;

    #[test]
    fn selected_project_entries_stay_relative_and_external_files_use_local_grants() {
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
            .prepare(Some(project), 1, &[], false)
            .unwrap();
        let selections: Vec<_> = items.into_iter().map(|item| item.selection).collect();
        assert!(selections[0].needs_project());
        assert!(selections[1].needs_project());
        assert!(!selections[2].needs_project());
        assert_eq!(selections[2].location(), "other.txt");
        assert!(!format!("{:?}", selections[2]).contains(root.to_str().unwrap()));
        let wire = serde_json::to_value(selections).unwrap();
        assert_eq!(wire[0]["path"], "sample.txt");
        assert_eq!(wire[0]["size"], 5);
        assert!(wire[0]["modified"].is_u64());
        assert_eq!(wire[1], serde_json::json!({"kind":"folder","path":"docs"}));
        assert_eq!(wire[2]["kind"], "local");
        assert_eq!(wire[2]["localPath"], outside.to_str().unwrap());
        assert_eq!(wire[2]["size"], 8);
        assert!(wire[2]["modified"].is_u64());
        assert!(wire[2].get("data").is_none());

        let (copy, _) = selected(&outside, None, COPY_BYTES).unwrap();
        assert_eq!(
            serde_json::to_value(copy).unwrap(),
            serde_json::json!({"kind":"copy","name":"other.txt","data":"ZXh0ZXJuYWw="})
        );
        assert_eq!(selected(&root, None, COPY_BYTES), Err(Problem::Folder));
        assert_eq!(selected(&outside, None, 2), Err(Problem::CopySize));
        let alias = root.join("alias.txt");
        fs::hard_link(outside, &alias).unwrap();
        for target in [None, Some(project), Some("")] {
            assert_eq!(
                selected(&alias, target, COPY_BYTES),
                Err(Problem::Restricted)
            );
        }
    }

    #[test]
    fn projectless_local_batch_grants_large_files_folders_and_unscaled_images() {
        let temp = tempfile::tempdir().unwrap();
        let root = normalize_canonical_path(temp.path().canonicalize().unwrap());
        let clip = root.join("clip.mp4");
        let large = root.join("large.bin");
        let folder = root.join("docs");
        let picture = root.join("photo.png");
        fs::File::create(&clip).unwrap().set_len(5_100_000).unwrap();
        fs::File::create(&large)
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        fs::create_dir(&folder).unwrap();
        image::DynamicImage::new_rgb8(2, 2).save(&picture).unwrap();
        let paths = vec![clip, large, folder, picture];
        let items = Input::Paths(paths.clone())
            .prepare(Some(""), 1, &[], false)
            .unwrap();
        assert_eq!(items.len(), paths.len());
        for (item, path) in items.iter().zip(&paths) {
            let selection = &item.selection;
            assert!(!selection.needs_project());
            assert!(selection.copy().is_none());
            assert_eq!(
                selection.name(),
                path.file_name().unwrap().to_str().unwrap()
            );
            let wire = serde_json::to_value(selection).unwrap();
            assert_eq!(
                wire["kind"],
                if path == &paths[3] {
                    "localImage"
                } else {
                    "local"
                }
            );
            assert_eq!(wire["localPath"], path.to_str().unwrap());
            assert!(wire.get("data").is_none());
            let meta = fs::metadata(path).unwrap();
            let modified = meta
                .modified()
                .unwrap()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64;
            assert_eq!(wire["modified"], modified);
            assert_eq!(
                wire["size"],
                serde_json::json!(meta.is_file().then_some(meta.len()))
            );
        }
        assert!(items[2].selection.folder());
        assert!(items[3].selection.image());
        assert_eq!(
            items[3].preview.as_ref().and_then(ImagePreview::dimensions),
            Some((2, 2))
        );
        assert!(
            serde_json::to_value(&items[3].selection).unwrap()["thumb"]
                .as_str()
                .is_some_and(host_sync::is_valid_thumb_data_url)
        );
        assert_eq!(
            selected(&paths[0], None, COPY_BYTES),
            Err(Problem::CopySize)
        );
        let (in_project, _) = selected(&paths[1], root.to_str(), 0).unwrap();
        assert!(in_project.needs_project());
        assert_eq!(in_project.size(), MAX_BYTES + 1);
        assert_eq!(in_project.location(), "large.bin");
        assert!(in_project.copy().is_none());
        let (remote_image, _) = selected(&paths[3], None, COPY_BYTES).unwrap();
        assert!(remote_image.copy().is_some());
        let (local_image, _) = selected(&paths[3], Some(""), 0).unwrap();
        assert_eq!(local_image, items[3].selection);
        assert_eq!(
            serde_json::to_value(remote_image).unwrap()["kind"],
            "picture"
        );
        assert!(matches!(
            Input::Paths(vec![paths[0].clone(), root.join(".env")]).prepare(
                Some(""),
                1,
                &[],
                false
            ),
            Err(Problem::Restricted)
        ));
    }

    #[test]
    fn mixed_paths_keep_local_media_on_disk_and_never_send_local_paths_to_remote_hosts() {
        let temp = tempfile::tempdir().unwrap();
        let root = normalize_canonical_path(temp.path().canonicalize().unwrap());
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        let external = root.join("movie #1.MP4");
        let internal = project.join("recording.webm");
        let unknown = project.join("payload");
        for file in [&internal, &external, &unknown] {
            fs::File::create(file)
                .unwrap()
                .set_len(MAX_BYTES + 1)
                .unwrap();
        }
        let project = project.to_str().unwrap();
        let items = Input::Paths(vec![external.clone(), internal, unknown])
            .prepare(Some(project), 1, &[], false)
            .unwrap();
        assert_eq!(items.len(), 3);
        assert!(
            items
                .iter()
                .all(|item| item.preview.is_none() && item.selection.copy().is_none())
        );
        let local = &items[0].selection;
        assert_eq!(local.name(), "movie #1.MP4");
        assert!(!local.needs_project());
        assert_eq!(local.size(), MAX_BYTES + 1);
        let wire = serde_json::to_value(local).unwrap();
        assert_eq!(wire["kind"], "local");
        assert_eq!(wire["localPath"], external.to_str().unwrap());
        assert!(wire["modified"].is_u64());
        assert!(wire.get("data").is_none());
        assert_eq!(items[1].selection.location(), "recording.webm");
        assert_eq!(items[2].selection.location(), "payload");
        assert!(items[1].selection.needs_project());
        assert_eq!(
            selected(&external, None, COPY_BYTES),
            Err(Problem::CopySize)
        );

        let small = root.join("document.pdf");
        fs::write(&small, b"%PDF").unwrap();
        let (copy, _) = selected(&small, None, COPY_BYTES).unwrap();
        assert_eq!(
            serde_json::to_value(copy).unwrap(),
            serde_json::json!({
                "kind": "copy", "name": "document.pdf", "data": "JVBERg=="
            })
        );
        let alias = root.join("alias.mp4");
        fs::hard_link(&external, &alias).unwrap();
        assert_eq!(
            selected(&alias, Some(project), COPY_BYTES),
            Err(Problem::Restricted)
        );
    }

    #[test]
    fn invalid_clipboard_images_cannot_become_placeholder_prompts() {
        let image = Image::from_bytes(ImageFormat::Png, b"text".to_vec());
        assert!(matches!(
            clipboard_image(image.clone(), 1),
            Err(Problem::CopySize)
        ));
        let batch = pasted(&[&image]).unwrap();
        assert!(matches!(
            batch.prepare(Some(""), 1, &[], true),
            Err(Problem::Image)
        ));
        assert!(matches!(
            pasted(&[&image; ATTACHMENT_LIMIT + 1]),
            Err(Problem::Limit)
        ));
        assert!(matches!(
            memory_image(Some("screenshot.png".into()), b"not-an-image".to_vec()),
            Err(Problem::Image)
        ));
    }

    #[test]
    fn memory_screenshot_reuses_paste_recognition_scaling_and_deduplicates_names() {
        let img = image::DynamicImage::new_rgb8(2400, 1200);
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let input = memory_image(Some("screenshot.png".into()), png.clone()).unwrap();
        let items = input.prepare(Some(""), 1, &[], false).unwrap();
        assert_eq!(items.len(), 1);
        assert!(items[0].selection.image());
        assert_eq!(items[0].scaled_dimensions, Some((2000, 1000)));
        let first_name = items[0].selection.name().to_owned();
        assert!(first_name == "screenshot.jpg" || first_name == "screenshot.png");
        let wire = serde_json::to_value(&items[0].selection).unwrap();
        assert_eq!(wire["kind"], "picture");
        assert!(
            wire["thumb"]
                .as_str()
                .is_some_and(host_sync::is_valid_thumb_data_url)
        );

        let second = memory_image(Some("screenshot.png".into()), png)
            .unwrap()
            .prepare(Some(""), 2, std::slice::from_ref(&first_name), false)
            .unwrap();
        assert_ne!(second[0].selection.name(), first_name);
        assert!(second[0].selection.name().starts_with("screenshot-2."));
    }

    #[test]
    fn oversized_external_and_project_images_are_downscaled_with_thumbs() {
        let temp = tempfile::tempdir().unwrap();
        let root = normalize_canonical_path(temp.path().canonicalize().unwrap());
        let project = root.join("project");
        fs::create_dir_all(&project).unwrap();
        let img = image::DynamicImage::new_rgb8(2400, 1200);
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let external = root.join("retina.png");
        let internal = project.join("diagram.png");
        fs::write(&external, &png).unwrap();
        fs::write(&internal, &png).unwrap();

        let project_str = project.to_str().unwrap();
        assert_eq!(
            selected(&external, Some(project_str), 0),
            Err(Problem::CopySize)
        );
        let items = Input::Paths(vec![external, internal])
            .prepare(Some(project_str), 1, &[], false)
            .unwrap();
        assert_eq!(items.len(), 2);
        for item in &items {
            assert!(item.selection.image());
            assert!(item.selection.copy().is_some());
            let dims = item.preview.as_ref().and_then(ImagePreview::dimensions);
            assert_eq!(dims, Some((2000, 1000)));
            let wire = serde_json::to_value(&item.selection).unwrap();
            assert_eq!(wire["kind"], "picture");
            assert!(
                wire["thumb"]
                    .as_str()
                    .is_some_and(host_sync::is_valid_thumb_data_url)
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_bitmap_paste_produces_a_png_copy_and_scales_oversized_bmp() {
        let mut data = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(1, 1)
            .write_to(&mut data, image::ImageFormat::Bmp)
            .unwrap();
        let image = Image::from_bytes(ImageFormat::Bmp, data.into_inner());
        assert!(matches!(
            clipboard_image(image.clone(), 1),
            Err(Problem::CopySize)
        ));
        let batch = pasted(&[&image]).unwrap();
        let items = batch.prepare(Some(""), 2, &[], true).unwrap();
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

        let mut big_bmp = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2400, 1200)
            .write_to(&mut big_bmp, image::ImageFormat::Bmp)
            .unwrap();
        let big = Image::from_bytes(ImageFormat::Bmp, big_bmp.into_inner());
        let scaled = pasted(&[&big])
            .unwrap()
            .prepare(Some(""), 1, &[], false)
            .unwrap();
        assert_eq!(scaled[0].scaled_dimensions, Some((2000, 1000)));
        assert_eq!(
            scaled[0]
                .preview
                .as_ref()
                .and_then(ImagePreview::dimensions),
            Some((2000, 1000))
        );
    }
}
