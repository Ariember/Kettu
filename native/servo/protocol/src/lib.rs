//! Private, length-delimited IPC. Never log a packet:
//! documents, input and script results can contain private data.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{self, Read, Write};

pub const MAX_DOCUMENT: usize = 12 * 1024 * 1024;
pub const MAX_MESSAGE: usize = 2 * 1024 * 1024;
const MAX_PACKET: usize = 32 * 1024 * 1024;
const MAX_PNG: usize = 16 * 1024 * 1024;
const JSON: u8 = 1;
const PIXELS: u8 = 2;
const PNG: u8 = 3;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shell {
    Artifact,
    Plugin,
    Card,
    Capture,
}

impl Shell {
    pub const fn url(self) -> &'static str {
        match self {
            Self::Artifact => "https://kettu-artifact.invalid/shell",
            Self::Plugin => "https://kettu-plugin.invalid/shell",
            Self::Card => "https://kettu-card.invalid/shell",
            Self::Capture => "https://kettu-capture.invalid/shell",
        }
    }
}

#[derive(Serialize, Deserialize)]
pub enum Content {
    Browser,
    Offline { shell: Shell, document: String },
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Choice {
    pub id: usize,
    pub label: String,
    pub disabled: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub enum Picker {
    Select {
        id: u64,
        bounds: [f32; 4],
        options: Vec<Choice>,
        selected: Vec<usize>,
        multiple: bool,
    },
    Color {
        id: u64,
        bounds: [f32; 4],
        rgb: [u8; 3],
    },
}

/// Only GPUI keyboard accelerators can supply a one-shot clipboard action.
#[derive(Serialize, Deserialize)]
pub enum Clipboard {
    Copy(u64),
    Paste(String),
}

#[derive(Serialize, Deserialize)]
pub enum Command {
    Open {
        content: Content,
        width: u32,
        height: u32,
    },
    Resize {
        width: u32,
        height: u32,
        scale: f32,
    },
    Visible(bool),
    Theme(bool),
    Focus(bool),
    Zoom(u16),
    Tell(String),
    Navigate {
        seq: u64,
        url: String,
    },
    Back(u64),
    Forward(u64),
    Reload(u64),
    Watch(bool),
    Evaluate {
        id: u64,
        script: String,
    },
    Screenshot {
        id: u64,
    },
    Pointer {
        kind: String,
        x: f32,
        y: f32,
        button: u8,
        buttons: u16,
        modifiers: u8,
    },
    Wheel {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
        modifiers: u8,
    },
    Key {
        down: bool,
        key: String,
        code: String,
        repeat: bool,
        modifiers: u8,
        #[serde(default)]
        clipboard: Option<Clipboard>,
    },
    Ime {
        kind: String,
        text: String,
    },
    Select {
        id: u64,
        selected: Option<Vec<usize>>,
    },
    Color {
        id: u64,
        rgb: Option<[u8; 3]>,
    },
    Close,
}

#[derive(Serialize, Deserialize)]
pub enum Event {
    Ready,
    Message {
        source: String,
        wire: String,
    },
    Location {
        completed: Option<u64>,
        url: String,
        title: String,
        back: bool,
        forward: bool,
        loading: bool,
        error: bool,
    },
    Evaluated {
        id: u64,
        value: Result<serde_json::Value, String>,
    },
    Console {
        level: String,
        text: String,
    },
    Request {
        id: u64,
        url: String,
        method: String,
        kind: String,
    },
    Response {
        id: u64,
        status: u16,
    },
    RequestDone {
        id: u64,
        bytes: Option<u64>,
    },
    RequestFailed {
        id: u64,
    },
    Copy {
        id: u64,
        text: String,
    },
    Cursor(String),
    Ime(Option<[f32; 4]>),
    Picker(Option<Picker>),
    #[serde(skip)]
    Frame(image::RgbaImage),
    #[serde(skip)]
    Screenshot {
        id: u64,
        png: Vec<u8>,
    },
    Error(String),
    Closed,
}

pub fn frame_len(width: u32, height: u32) -> io::Result<usize> {
    // Bound dimensions before asking either GL or the GPUI texture atlas to allocate.
    if !(1..=8192).contains(&width)
        || !(1..=8192).contains(&height)
        || width * height > 16 * 1024 * 1024
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((width * height * 4) as usize)
}

fn number(r: &mut impl Read) -> io::Result<u32> {
    let mut bytes = [0; 4];
    r.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

/// Convert a received RGBA frame in place to the byte order of GPUI's atlas.
/// This runs only for frames which the active view can still use.
pub fn frame_to_bgra(mut image: image::RgbaImage) -> image::Frame {
    for pixel in image.as_mut().as_chunks_mut::<4>().0 {
        // Rotate red and blue together, leaving green and alpha in place.
        let rgba = u32::from_le_bytes(*pixel);
        *pixel = ((rgba & 0xff00_ff00) | (rgba & 0x00ff_00ff).rotate_left(16)).to_le_bytes();
    }
    image::Frame::new(image)
}

fn bytes(r: &mut impl Read, length: usize, max: usize) -> io::Result<Vec<u8>> {
    if length == 0 || length > max {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut buffer = vec![0; length];
    r.read_exact(&mut buffer)?;
    Ok(buffer)
}

fn read_json<T: DeserializeOwned>(r: &mut impl Read) -> io::Result<T> {
    let len = number(r)? as usize;
    Ok(serde_json::from_slice(&bytes(r, len, MAX_PACKET)?)?)
}

fn write_json(w: &mut impl Write, item: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(item)?;
    if bytes.len() > MAX_PACKET {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(&bytes)?;
    w.flush()
}

impl Command {
    pub fn write(&self, w: &mut impl Write) -> io::Result<()> {
        write_json(w, self)
    }

    pub fn read(r: &mut impl Read) -> io::Result<Self> {
        read_json(r)
    }
}

impl Event {
    pub fn write(&self, w: &mut impl Write) -> io::Result<()> {
        match self {
            Self::Frame(frame) => {
                let (width, height) = frame.dimensions();
                let len = frame_len(width, height)?;
                w.write_all(&[PIXELS])?;
                w.write_all(&width.to_le_bytes())?;
                w.write_all(&height.to_le_bytes())?;
                w.write_all(&frame.as_raw()[..len])?;
            }
            Self::Screenshot { id, png } => {
                if png.is_empty() || png.len() > MAX_PNG {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                w.write_all(&[PNG])?;
                w.write_all(&id.to_le_bytes())?;
                w.write_all(&(png.len() as u32).to_le_bytes())?;
                w.write_all(png)?;
            }
            _ => {
                w.write_all(&[JSON])?;
                return write_json(w, self);
            }
        }
        w.flush()
    }

    pub fn read(r: &mut impl Read) -> io::Result<Self> {
        let mut tag = [0];
        r.read_exact(&mut tag)?;
        match tag[0] {
            JSON => read_json(r),
            PIXELS => {
                let (width, height) = (number(r)?, number(r)?);
                let len = frame_len(width, height)?;
                let pixels = bytes(r, len, len)?;
                image::RgbaImage::from_raw(width, height, pixels)
                    .map(Self::Frame)
                    .ok_or_else(|| io::ErrorKind::InvalidData.into())
            }
            PNG => {
                let mut id = [0; 8];
                r.read_exact(&mut id)?;
                let len = number(r)? as usize;
                Ok(Self::Screenshot {
                    id: u64::from_le_bytes(id),
                    png: bytes(r, len, MAX_PNG)?,
                })
            }
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atlas_conversion_swaps_red_and_blue_across_odd_width_rows() {
        let image = image::RgbaImage::from_fn(17, 3, |x, y| {
            image::Rgba([x as u8, 45, y as u8, (x * 15) as u8])
        });
        let frame = frame_to_bgra(image);
        for (x, y, pixel) in frame.buffer().enumerate_pixels() {
            assert_eq!(pixel.0, [y as u8, 45, x as u8, (x * 15) as u8]);
        }
    }

    #[test]
    fn binary_frames_cannot_desynchronize_the_following_event() {
        let mut pipe = Vec::new();
        let frame = image::RgbaImage::from_pixel(17, 19, image::Rgba([0, 3, 255, 127]));
        Event::Frame(frame.clone()).write(&mut pipe).unwrap();
        Event::Screenshot {
            id: 9,
            png: vec![0, 1, 2, 3],
        }
        .write(&mut pipe)
        .unwrap();
        Event::Closed.write(&mut pipe).unwrap();
        let mut input = pipe.as_slice();
        assert!(matches!(Event::read(&mut input), Ok(Event::Frame(image)) if image == frame));
        assert!(
            matches!(Event::read(&mut input), Ok(Event::Screenshot { id:9, png }) if png == [0,1,2,3])
        );
        assert!(matches!(Event::read(&mut input), Ok(Event::Closed)));
        assert!(input.is_empty());
    }

    #[test]
    fn rejects_invalid_dimensions_lengths_and_truncation_before_dispatch() {
        for (w, h) in [(0, 1), (8193, 1), (8192, 8192), (u32::MAX, u32::MAX)] {
            assert!(frame_len(w, h).is_err());
        }
        assert_eq!(frame_len(3840, 2160).unwrap(), 3840 * 2160 * 4);
        for invalid in [
            &[0][..],
            &[JSON, 255, 255, 255, 255],
            &[PIXELS, 1, 0, 0, 0, 1, 0, 0, 0, 0],
        ] {
            assert!(Event::read(&mut &invalid[..]).is_err());
        }
        assert!(Command::read(&mut &[255, 255, 255, 255][..]).is_err());
    }

    #[test]
    fn preserves_large_documents_and_non_ascii_text() {
        let mut pipe = Vec::new();
        let doc = "\u{1f41a}\n".repeat(650_000);
        Command::Open {
            content: Content::Offline {
                shell: Shell::Card,
                document: doc.clone(),
            },
            width: 300,
            height: 400,
        }
        .write(&mut pipe)
        .unwrap();
        assert!(
            matches!(Command::read(&mut pipe.as_slice()),Ok(Command::Open { content: Content::Offline { document, .. }, .. }) if document == doc)
        );
    }
}
