//! BrowserCdp clips in document CSS pixels and expects a JPEG. Servo supplies
//! the current viewport as a PNG in device pixels, including on hidden tabs.
use super::{Command, Event, Failure, Result, Session, cdp::METRICS};
use crate::base64::encode_base64;
use image::{ImageFormat, ImageReader, RgbImage, codecs::jpeg::JpegEncoder, imageops};
use serde_json::{Value, json};
use std::{io::Cursor, time::Instant};

const MAX_SIDE: u32 = 2000;

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

fn number(data: &Value, name: &str) -> Result<f64> {
    data[name]
        .as_f64()
        .filter(|n| n.is_finite())
        .ok_or(Failure::Invalid)
}

impl Rect {
    fn view(metrics: &Value) -> Result<Self> {
        let v = &metrics["cssVisualViewport"];
        let rect = Self {
            x: number(v, "pageX")?,
            y: number(v, "pageY")?,
            width: number(v, "clientWidth")?,
            height: number(v, "clientHeight")?,
        };
        if rect.width < 1. || rect.height < 1. {
            return Err(Failure::Unavailable);
        }
        Ok(rect)
    }

    fn requested(self, params: &Value, metrics: &Value) -> Result<(Self, f64)> {
        let Some(clip) = params.get("clip") else {
            return Ok((self, 1.));
        };
        let scale = number(clip, "scale")?;
        if !(0. < scale && scale <= 1.) {
            return Err(Failure::Invalid);
        }
        let beyond = params["captureBeyondViewport"] == true;
        let (x0, y0, max_x, max_y) = if beyond {
            let size = &metrics["cssContentSize"];
            (0., 0., number(size, "width")?, number(size, "height")?)
        } else {
            (self.x, self.y, self.x + self.width, self.y + self.height)
        };
        let left = x0 + number(clip, "x")?;
        let top = y0 + number(clip, "y")?;
        let x = left.max(x0);
        let y = top.max(y0);
        let width = (left + number(clip, "width")?).min(max_x) - x;
        let height = (top + number(clip, "height")?).min(max_y) - y;
        if width <= 0. || height <= 0. {
            return Err(Failure::Invalid);
        }
        Ok((
            Self {
                x,
                y,
                width,
                height,
            },
            scale,
        ))
    }

    fn contains(self, other: Self) -> bool {
        // The platform rounds scroll positions to device pixels.
        other.x + 1. >= self.x
            && other.y + 1. >= self.y
            && other.x + other.width <= self.x + self.width + 1.
            && other.y + other.height <= self.y + self.height + 1.
    }
}

fn pixels(n: f64, extent: f64, side: u32) -> u32 {
    ((n / extent * f64::from(side)).round() as u32).min(side)
}

fn place(out: &mut RgbImage, clip: Rect, part: Rect, view: Rect, shot: &RgbImage) -> Result<()> {
    if !view.contains(part) {
        return Err(Failure::Unavailable);
    }
    let x = pixels(part.x - clip.x, clip.width, out.width());
    let y = pixels(part.y - clip.y, clip.height, out.height());
    let width = pixels(part.x + part.width - clip.x, clip.width, out.width()) - x;
    let height = pixels(part.y + part.height - clip.y, clip.height, out.height()) - y;
    if width == 0 || height == 0 {
        return Ok(());
    }
    let left = pixels(part.x - view.x, view.width, shot.width()).min(shot.width() - 1);
    let top = pixels(part.y - view.y, view.height, shot.height()).min(shot.height() - 1);
    let right = pixels(part.x + part.width - view.x, view.width, shot.width()).max(left + 1);
    let bottom = pixels(part.y + part.height - view.y, view.height, shot.height()).max(top + 1);
    let source = imageops::crop_imm(shot, left, top, right - left, bottom - top);
    if (width, height) == (right - left, bottom - top) {
        imageops::replace(out, &*source, x.into(), y.into());
    } else {
        let scaled = imageops::resize(&*source, width, height, imageops::FilterType::Triangle);
        imageops::replace(out, &scaled, x.into(), y.into());
    }
    Ok(())
}

fn encode(image: &RgbImage, params: &Value) -> Result<Value> {
    let mut bytes = Vec::new();
    match params["format"].as_str() {
        Some("jpeg") => {
            let quality = params["quality"].as_u64().unwrap_or(85).min(100) as u8;
            JpegEncoder::new_with_quality(&mut bytes, quality)
                .encode_image(image)
                .map_err(|_| Failure::Invalid)?;
        }
        None | Some("png") => {
            image
                .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
                .map_err(|_| Failure::Invalid)?;
        }
        _ => return Err(Failure::Invalid),
    }
    Ok(json!({"data":encode_base64(&bytes)}))
}

impl Session {
    fn shot(&mut self, deadline: Instant) -> Result<RgbImage> {
        let id = self.id();
        self.send(Command::Screenshot { id })?;
        let Event::Screenshot { png, .. } = self.wait(id, deadline)? else {
            return Err(Failure::Closed);
        };
        let mut reader = ImageReader::with_format(Cursor::new(png), ImageFormat::Png);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(96 * 1024 * 1024);
        reader.limits(limits);
        reader
            .decode()
            .map(|image| image.into_rgb8())
            .map_err(|_| Failure::Invalid)
    }

    fn scroll_to(&mut self, x: f64, y: f64, deadline: Instant) -> Result<Rect> {
        let script = format!(
            "(() => {{ window.scrollTo({{left:{x},top:{y},behavior:'instant'}}); return {METRICS} }})()"
        );
        Rect::view(&self.evaluate(script, deadline)?)
    }

    pub(super) fn capture(&mut self, params: &Value, deadline: Instant) -> Result<Value> {
        let metrics = self.evaluate(METRICS.into(), deadline)?;
        let initial = Rect::view(&metrics)?;
        let (clip, scale) = initial.requested(params, &metrics)?;
        let document = self.document;
        let mut view = initial;
        let mut moved = false;
        // Tile directly into the bounded output, never allocate a full document raster.
        let capture = (|| {
            let mut output = None;
            let mut y = clip.y;
            while y < clip.y + clip.height {
                let height = initial.height.min(clip.y + clip.height - y);
                let mut x = clip.x;
                while x < clip.x + clip.width {
                    let width = initial.width.min(clip.x + clip.width - x);
                    let part = Rect {
                        x,
                        y,
                        width,
                        height,
                    };
                    if !view.contains(part) {
                        moved = true;
                        view = self.scroll_to(x, y, deadline)?;
                    }
                    let shot = self.shot(deadline)?;
                    let out = output.get_or_insert_with(|| {
                        let ratio = f64::from(shot.width()) / view.width;
                        let factor =
                            (ratio * scale).min(f64::from(MAX_SIDE) / clip.width.max(clip.height));
                        RgbImage::new(
                            ((clip.width * factor).round() as u32).clamp(1, MAX_SIDE),
                            ((clip.height * factor).round() as u32).clamp(1, MAX_SIDE),
                        )
                    });
                    place(out, clip, part, view, &shot)?;
                    x += width;
                }
                y += height;
            }
            output.ok_or(Failure::Invalid)
        })();
        if moved && self.agent && self.watching && self.document == document {
            self.scroll_to(initial.x, initial.y, deadline)?;
        }
        encode(&capture?, params)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base64::decode_base64;
    use image::Rgb;

    #[test]
    fn viewport_clips_follow_scroll_but_element_clips_are_absolute() {
        let view = Rect {
            x: 0.,
            y: 300.,
            width: 800.,
            height: 500.,
        };
        let metrics = json!({"cssContentSize":{"width":800,"height":1000}});
        let mut p = json!({"clip":{"x":0,"y":0,"width":800,"height":500,"scale":0.5}});
        assert_eq!(view.requested(&p, &metrics).unwrap().0.y, 300.);
        p["captureBeyondViewport"] = json!(true);
        assert_eq!(view.requested(&p, &metrics).unwrap().0.y, 0.);
        p["clip"]["height"] = json!(0);
        assert_eq!(view.requested(&p, &metrics).unwrap_err(), Failure::Invalid);
    }

    #[test]
    fn composites_at_device_scale_and_does_not_reuse_a_clamped_last_tile() {
        let mut output = RgbImage::new(4, 6);
        let clip = Rect {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 3.,
        };
        let first = Rect { height: 2., ..clip };
        let view = Rect { y: 1., ..first };
        let last = Rect {
            y: 2.,
            height: 1.,
            ..first
        };
        let red = Rgb([255, 0, 0]);
        let blue = Rgb([0, 0, 255]);
        let mut shot = RgbImage::from_pixel(4, 4, red);
        place(&mut output, clip, first, first, &shot).unwrap();
        for (_, y, pixel) in shot.enumerate_pixels_mut() {
            if y >= 2 {
                *pixel = blue
            }
        }
        place(&mut output, clip, last, view, &shot).unwrap();
        assert_eq!(*output.get_pixel(1, 3), red);
        assert_eq!(*output.get_pixel(1, 4), blue);
        let encoded = encode(&output, &json!({"format":"jpeg","quality":85})).unwrap();
        let jpeg = decode_base64(encoded["data"].as_str().unwrap(), 8192).unwrap();
        assert_eq!(&jpeg[..2], &[0xff, 0xd8]);
        let image = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((image.width(), image.height()), (4, 6));
    }
}
