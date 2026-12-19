//! Reuse only currently displayed artwork. Asset indexes are local to a
//! generation and may be reassigned to completely different files.
use super::*;
use sha2::{Digest, Sha256};

#[derive(Clone, PartialEq)]
pub(super) struct Source {
    digest: [u8; 32],
    mime: Arc<str>,
    tile: bool,
}

impl Artwork {
    fn backdrops(&self) -> impl Iterator<Item = &Layer> {
        self.layers.iter().flat_map(|items| items.values())
    }

    pub(in super::super) fn reusable(&self) -> Vec<Layer> {
        // Re-evaluate animations that previously exceeded the package budget.
        self.backdrops()
            .filter(|layer| !layer.frozen)
            .cloned()
            .collect()
    }

    pub(super) fn backdrop(
        &self,
        previous: &[Layer],
        bytes: &[u8],
        mime: &str,
        spec: &Picture,
        budget: &mut usize,
    ) -> Option<Layer> {
        let source = Source {
            digest: Sha256::digest(bytes).into(),
            mime: mime.into(),
            tile: spec.fit == "tile",
        };
        let matching = |item: &&Layer| item.source == source;
        let current = self.backdrops().filter(matching);
        // Prefer exact blur, otherwise reuse the base frames. Overlay, crop,
        // position and opacity are composited when drawing, not when decoding.
        let mut found = None;
        for item in current.chain(previous.iter().filter(matching)) {
            if item.spec.blur == spec.blur {
                found = Some(item);
                break;
            }
            if !item.frozen {
                found.get_or_insert(item);
            }
        }
        if let Some(item) = found
            && let Some(reused) = self.reuse(item, spec, budget)
        {
            return Some(reused);
        }
        layer(bytes, mime, source, spec.clone(), budget)
    }

    fn reuse(&self, item: &Layer, spec: &Picture, budget: &mut usize) -> Option<Layer> {
        let counted = |image: &Arc<RenderImage>| {
            self.backdrops().any(|layer| {
                Arc::ptr_eq(&layer.image, image)
                    || layer
                        .blurred
                        .as_ref()
                        .is_some_and(|old| Arc::ptr_eq(old, image))
            })
        };
        let mut cost = if counted(&item.image) { 0 } else { item.size };
        let blurred = if spec.blur <= 0. {
            None
        } else if item.spec.blur == spec.blur {
            let bitmap = item.blurred.as_ref()?;
            if !counted(bitmap) {
                cost += item.size;
            }
            Some(bitmap.clone())
        } else {
            cost += item.size;
            if cost > *budget
                || (item.image.frame_count() > 2 && item.size * 2 > MAX_SINGLE as usize)
            {
                return None;
            }
            let mut frames = Vec::with_capacity(item.image.frame_count());
            for i in 0..item.image.frame_count() {
                let dimensions = item.image.size(i);
                let pixels = RgbaImage::from_raw(
                    dimensions.width.0 as u32,
                    dimensions.height.0 as u32,
                    item.image.as_bytes(i)?.to_vec(),
                )?;
                frames.push(Frame::from_parts(
                    blur(pixels, spec.blur),
                    0,
                    0,
                    item.image.delay(i),
                ));
            }
            Some(Arc::new(RenderImage::new(frames)))
        };
        *budget = budget.checked_sub(cost)?;
        Some(Layer {
            spec: spec.clone(),
            blurred,
            ..item.clone()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(value: u8) -> Arc<[u8]> {
        let image = RgbaImage::from_pixel(4, 4, image::Rgba([value, 55, 60, 255]));
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner().into()
    }

    fn fixture(id: u32, value: u8, blur: f32, fit: &str) -> Package {
        let mut package = Package::default();
        let picture = Picture {
            id,
            blur,
            fit: fit.into(),
            overlay: None,
            opacity: 1.,
            overlay_opacity: 0.7,
            position: "center".into(),
        };
        package
            .manifest
            .light
            .backgrounds
            .insert("window".into(), picture.clone());
        package.manifest.dark.backgrounds.insert(
            "window".into(),
            Picture {
                blur: 0.,
                ..picture
            },
        );
        package.bytes.insert(id, png(value));
        package.mime.insert(id, "image/png".into());
        package
    }

    #[test]
    fn identical_sources_share_unblurred_pixels_across_layers_and_reloads() {
        let mut initial = fixture(0, 43, 1., "cover");
        initial.decode_artwork(&[]);
        let active = &initial.art.layers[0]["window"];
        assert!(Arc::ptr_eq(
            &active.image,
            &initial.art.layers[1]["window"].image
        ));
        assert_eq!(initial.art.bytes, 2 * 4 * 4 * 4);
        let mut updated = fixture(3, 43, 1., "contain");
        updated.decode_artwork(&initial.art.reusable());
        let next = &updated.art.layers[0]["window"];
        assert_eq!(next.spec.id, 3);
        assert_eq!(next.spec.fit, "contain");
        assert!(Arc::ptr_eq(&next.image, &active.image));
        assert!(Arc::ptr_eq(
            next.blurred.as_ref().unwrap(),
            active.blurred.as_ref().unwrap()
        ));
        assert_eq!(updated.art.bytes, initial.art.bytes);
        let mut changed = fixture(4, 43, 2., "cover");
        changed.decode_artwork(&updated.art.reusable());
        let different = &changed.art.layers[0]["window"];
        assert!(Arc::ptr_eq(&different.image, &active.image));
        assert!(!Arc::ptr_eq(
            different.blurred.as_ref().unwrap(),
            active.blurred.as_ref().unwrap()
        ));
        assert_eq!(changed.art.bytes, initial.art.bytes);
    }

    #[test]
    fn same_slot_with_new_bytes_or_tile_mode_never_reuses_stale_pixels() {
        let mut initial = fixture(0, 43, 1., "cover");
        initial.decode_artwork(&[]);
        let previous = initial.art.reusable();
        for (value, fit) in [(44, "cover"), (43, "tile")] {
            let mut replacement = fixture(0, value, 1., fit);
            replacement.decode_artwork(&previous);
            let next = &replacement.art.layers[0]["window"];
            assert!(!Arc::ptr_eq(&next.image, &previous[0].image));
            assert_eq!(next.image.as_bytes(0).unwrap()[2], value);
        }
        let mut budget = previous[0].size - 1;
        let fresh = Artwork::default();
        assert!(
            fresh
                .reuse(&previous[0], &previous[0].spec, &mut budget)
                .is_none()
        );
        assert_eq!(budget, previous[0].size - 1);
    }
}
