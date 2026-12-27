//! Lightweight image preview metadata and header dimension parsing.
//! Runs off the UI thread when preparing pasted or selected image attachments.
use super::super::format_bytes;
use gpui::{Image, ImageFormat};
use std::{fs::File, io::Read, path::Path, sync::Arc};

#[derive(Clone)]
pub(crate) struct ImagePreview {
    image: Arc<Image>,
    bytes: Arc<[u8]>,
    format: ImageFormat,
    dimensions: Option<(u32, u32)>,
    size: u64,
}

impl std::fmt::Debug for ImagePreview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImagePreview")
            .field("format", &self.format)
            .field("dimensions", &self.dimensions)
            .field("size", &self.size)
            .finish()
    }
}

impl PartialEq for ImagePreview {
    fn eq(&self, other: &Self) -> bool {
        self.format == other.format
            && self.dimensions == other.dimensions
            && self.size == other.size
            && self.bytes.as_ref() == other.bytes.as_ref()
    }
}

impl Eq for ImagePreview {}

impl ImagePreview {
    pub(crate) fn from_bytes(bytes: Arc<[u8]>) -> Option<Self> {
        let format = detect_image_format(&bytes)?;
        let dimensions = parse_image_dimensions(&bytes);
        Some(Self::from_raster(bytes, format, dimensions))
    }

    pub(crate) fn from_raster(
        bytes: Arc<[u8]>,
        format: ImageFormat,
        dimensions: Option<(u32, u32)>,
    ) -> Self {
        let size = bytes.len() as u64;
        let image = Arc::new(Image::from_bytes(format, bytes.to_vec()));
        Self {
            image,
            bytes,
            format,
            dimensions,
            size,
        }
    }

    pub(crate) fn from_path(path: &Path, max_bytes: u64) -> Option<Self> {
        let file = File::open(path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > max_bytes {
            return None;
        }
        let mut data = Vec::with_capacity(meta.len() as usize);
        file.take(max_bytes + 1).read_to_end(&mut data).ok()?;
        if data.len() as u64 > max_bytes {
            return None;
        }
        Self::from_bytes(Arc::from(data))
    }

    pub(crate) fn image(&self) -> Arc<Image> {
        self.image.clone()
    }

    pub(crate) fn gpui_image(&self) -> Image {
        Image::from_bytes(self.format, self.bytes.to_vec())
    }

    pub(crate) fn bytes(&self) -> &Arc<[u8]> {
        &self.bytes
    }

    pub(crate) fn dimensions(&self) -> Option<(u32, u32)> {
        self.dimensions
    }

    pub(crate) fn extension(&self) -> &'static str {
        self.format.extension()
    }

    pub(crate) fn meta_label(&self) -> String {
        match self.dimensions {
            Some((w, h)) => format!("{w} × {h} · {}", format_bytes(self.size)),
            None => format_bytes(self.size),
        }
    }
}

pub(crate) fn display_image_title(name: &str) -> &str {
    if let Some((stem, ext)) = name.rsplit_once('.')
        && !stem.is_empty()
        && ["png", "jpg", "jpeg", "gif", "webp", "bmp"]
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    {
        return stem;
    }
    name
}

pub(crate) fn detect_image_format(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImageFormat::Png)
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some(ImageFormat::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(ImageFormat::Gif)
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some(ImageFormat::Webp)
    } else {
        None
    }
}

pub(crate) fn parse_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    match detect_image_format(bytes)? {
        ImageFormat::Png => parse_png_dimensions(bytes),
        ImageFormat::Gif => parse_gif_dimensions(bytes),
        ImageFormat::Jpeg => parse_jpeg_dimensions(bytes),
        ImageFormat::Webp => parse_webp_dimensions(bytes),
        _ => None,
    }
}

fn parse_png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    (w > 0 && h > 0).then_some((w, h))
}

fn parse_gif_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 10 {
        return None;
    }
    let w = u32::from(u16::from_le_bytes(bytes[6..8].try_into().ok()?));
    let h = u32::from(u16::from_le_bytes(bytes[8..10].try_into().ok()?));
    (w > 0 && h > 0).then_some((w, h))
}

fn parse_jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    while i + 1 < bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            continue;
        }
        if i + 2 > bytes.len() {
            break;
        }
        let seg_len = usize::from(u16::from_be_bytes(bytes[i..i + 2].try_into().ok()?));
        if seg_len < 2 || i + seg_len > bytes.len() {
            break;
        }
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof && seg_len >= 7 {
            let h = u32::from(u16::from_be_bytes(bytes[i + 3..i + 5].try_into().ok()?));
            let w = u32::from(u16::from_be_bytes(bytes[i + 5..i + 7].try_into().ok()?));
            return (w > 0 && h > 0).then_some((w, h));
        }
        i += seg_len;
    }
    None
}

fn parse_webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 25 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    match &bytes[12..16] {
        b"VP8X" => {
            if bytes.len() < 30 {
                return None;
            }
            let w = 1
                + (u32::from(bytes[24])
                    | (u32::from(bytes[25]) << 8)
                    | (u32::from(bytes[26]) << 16));
            let h = 1
                + (u32::from(bytes[27])
                    | (u32::from(bytes[28]) << 8)
                    | (u32::from(bytes[29]) << 16));
            (w > 0 && h > 0).then_some((w, h))
        }
        b"VP8L" => {
            if bytes.len() < 25 || bytes[20] != 0x2F {
                return None;
            }
            let bits = u32::from_le_bytes(bytes[21..25].try_into().ok()?);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            (w > 0 && h > 0).then_some((w, h))
        }
        b"VP8 " => {
            if bytes.len() < 30 || &bytes[23..26] != b"\x9d\x01\x2a" {
                return None;
            }
            let w = u32::from(u16::from_le_bytes(bytes[26..28].try_into().ok()?) & 0x3FFF);
            let h = u32::from(u16::from_le_bytes(bytes[28..30].try_into().ok()?) & 0x3FFF);
            (w > 0 && h > 0).then_some((w, h))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_png_gif_jpeg_and_webp_dimensions() {
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13_u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&639_u32.to_be_bytes());
        png.extend_from_slice(&214_u32.to_be_bytes());
        assert_eq!(parse_image_dimensions(&png), Some((639, 214)));

        let mut gif = Vec::new();
        gif.extend_from_slice(b"GIF89a");
        gif.extend_from_slice(&320_u16.to_le_bytes());
        gif.extend_from_slice(&180_u16.to_le_bytes());
        assert_eq!(parse_image_dimensions(&gif), Some((320, 180)));

        let jpeg = [
            0xFF, 0xD8, // SOI
            0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, // APP0
            0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x01, 0x2C, 0x02, 0x80, 0x01, 0x01, 0x11, 0x00,
        ];
        assert_eq!(parse_image_dimensions(&jpeg), Some((640, 300)));

        let mut webp_vp8x = vec![0_u8; 30];
        webp_vp8x[0..4].copy_from_slice(b"RIFF");
        webp_vp8x[8..12].copy_from_slice(b"WEBP");
        webp_vp8x[12..16].copy_from_slice(b"VP8X");
        // width = 800 (799 = 0x031F), height = 600 (599 = 0x0257)
        webp_vp8x[24..27].copy_from_slice(&[0x1F, 0x03, 0x00]);
        webp_vp8x[27..30].copy_from_slice(&[0x57, 0x02, 0x00]);
        assert_eq!(parse_image_dimensions(&webp_vp8x), Some((800, 600)));

        let mut webp_vp8l = vec![0_u8; 25];
        webp_vp8l[0..4].copy_from_slice(b"RIFF");
        webp_vp8l[8..12].copy_from_slice(b"WEBP");
        webp_vp8l[12..16].copy_from_slice(b"VP8L");
        webp_vp8l[20] = 0x2F;
        let bits = (128_u32 - 1) | ((96_u32 - 1) << 14);
        webp_vp8l[21..25].copy_from_slice(&bits.to_le_bytes());
        assert_eq!(parse_image_dimensions(&webp_vp8l), Some((128, 96)));
    }

    #[test]
    fn strips_image_extension_for_display_title() {
        assert_eq!(display_image_title("图片 1.png"), "图片 1");
        assert_eq!(display_image_title("截图.gif"), "截图");
        assert_eq!(display_image_title("图片"), "图片");
        assert_eq!(display_image_title("photo.JPEG"), "photo");
        assert_eq!(display_image_title(".png"), ".png");
        assert_eq!(display_image_title("readme.md"), "readme.md");
    }
}
