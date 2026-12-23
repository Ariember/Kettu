//! Only bounded, host-validated raster bytes can become an account picture.
//! Decode in the background, then display a small, static, square preview.
use crate::{Workbench, base64::decode_base64};
use gpui::{Context, Image, ImageFormat};
use std::{io::Cursor, sync::Arc};

use super::Account;

const MAX_AVATAR_BYTES: usize = 512 * 1024;
const EDGE: u32 = 96;

#[derive(Default)]
pub(super) struct Avatar {
    source: Option<Arc<str>>,
    pub(super) image: Option<Arc<Image>>,
}

impl Avatar {
    fn begin(&mut self, raw: Option<&str>) -> Option<Arc<str>> {
        if raw == self.source.as_deref() {
            return None;
        }
        self.image = None;
        self.source = raw.map(Arc::from);
        self.source.clone()
    }

    fn finish(&mut self, source: &Arc<str>, image: Option<Arc<Image>>) -> bool {
        if self
            .source
            .as_ref()
            .is_none_or(|current| !Arc::ptr_eq(source, current))
        {
            return false;
        }
        self.image = image;
        true
    }
}

fn decode_avatar(data: &str) -> Option<Arc<Image>> {
    let (header, encoded) = data.split_once(',')?;
    let format = match header {
        "data:image/png;base64" => image::ImageFormat::Png,
        "data:image/jpeg;base64" => image::ImageFormat::Jpeg,
        "data:image/gif;base64" => image::ImageFormat::Gif,
        "data:image/webp;base64" => image::ImageFormat::WebP,
        _ => return None,
    };
    let bytes = decode_base64(encoded, MAX_AVATAR_BYTES)?;
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let source = reader.decode().ok()?;
    let side = source.width().min(source.height());
    if side == 0 {
        return None;
    }
    let square = source.crop_imm(
        (source.width() - side) / 2,
        (source.height() - side) / 2,
        side,
        side,
    );
    let thumbnail = square.thumbnail(EDGE, EDGE);
    let mut png = Cursor::new(Vec::new());
    thumbnail.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(Arc::new(Image::from_bytes(
        ImageFormat::Png,
        png.into_inner(),
    )))
}

impl Workbench {
    pub(super) fn update_account_avatar(&mut self, cx: &mut Context<Self>) {
        let raw =
            self.live_account
                .snapshot
                .as_ref()
                .and_then(|snapshot| match &snapshot.account {
                    Account::SignedIn(profile) if snapshot.cloud && !snapshot.hide_account => {
                        profile.avatar.as_deref()
                    }
                    _ => None,
                });
        let Some(source) = self.live_account.avatar.begin(raw) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let input = source.clone();
            let image = cx
                .background_executor()
                .spawn(async move { decode_avatar(&input) })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.live_account.avatar.finish(&source, image) {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PICTURE: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    #[test]
    fn only_bounded_static_raster_previews_reach_the_avatar() {
        assert!(decode_avatar(PICTURE).is_some());
        assert!(decode_avatar("https://example.invalid/avatar.png").is_none());
        assert!(decode_avatar(&PICTURE.replace("image/png", "image/svg+xml")).is_none());
        assert!(decode_avatar(&PICTURE.replace("image/png", "image/jpeg")).is_none());
        assert!(
            decode_avatar(&format!(
                "data:image/png;base64,{}",
                "A".repeat(MAX_AVATAR_BYTES * 2)
            ))
            .is_none()
        );
    }

    #[test]
    fn signing_out_discards_an_old_avatar_even_after_signing_in_again() {
        let mut avatar = Avatar::default();
        let old = avatar.begin(Some(PICTURE)).unwrap();
        assert!(avatar.begin(None).is_none());
        let new = avatar.begin(Some(PICTURE)).unwrap();
        assert!(!avatar.finish(&old, decode_avatar(PICTURE)));
        assert!(avatar.image.is_none());
        assert!(avatar.finish(&new, decode_avatar(PICTURE)));
        assert!(avatar.image.is_some());
        assert!(avatar.begin(Some(PICTURE)).is_none());
        assert!(avatar.image.is_some());
        assert!(avatar.begin(None).is_none());
        assert!(avatar.image.is_none());
    }
}
