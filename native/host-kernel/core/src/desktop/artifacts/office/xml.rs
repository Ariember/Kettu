use quick_xml::Reader;
use quick_xml::events::Event;

pub(crate) const MAX_XML_BYTES: usize = 8 * 1024 * 1024;
const MAX_XML_DEPTH: usize = 128;
const MAX_XML_NODES: usize = 250_000;
const MAX_XML_TEXT_BYTES: usize = 8 * 1024 * 1024;
const MAX_XML_ATTRS: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum XmlError {
    TooLarge,
    Unsafe,
    Malformed,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct XmlNode {
    pub(crate) prefix: Option<String>,
    pub(crate) name: String,
    pub(crate) attrs: Vec<(Option<String>, String, String)>,
    pub(crate) children: Vec<XmlNode>,
    pub(crate) text: String,
}

impl XmlNode {
    pub(crate) fn attr(&self, local: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(_, k, _)| k == local)
            .map(|(_, _, v)| v.as_str())
    }

    pub(crate) fn attr_prefixed(&self, prefix: &str, local: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(p, k, _)| p.as_deref() == Some(prefix) && k == local)
            .map(|(_, _, v)| v.as_str())
    }

    pub(crate) fn child(&self, local: &str) -> Option<&XmlNode> {
        self.children.iter().find(|c| c.name == local)
    }

    pub(crate) fn children<'a>(&'a self, local: &'a str) -> impl Iterator<Item = &'a XmlNode> {
        self.children.iter().filter(move |c| c.name == local)
    }

    pub(crate) fn find(&self, local: &str) -> Option<&XmlNode> {
        for c in &self.children {
            if c.name == local {
                return Some(c);
            }
            if let Some(found) = c.find(local) {
                return Some(found);
            }
        }
        None
    }

    pub(crate) fn find_all<'a>(&'a self, local: &str, out: &mut Vec<&'a XmlNode>) {
        for c in &self.children {
            if c.name == local {
                out.push(c);
            }
            c.find_all(local, out);
        }
    }

    pub(crate) fn collect_text(&self, out: &mut String) {
        out.push_str(&self.text);
        for c in &self.children {
            c.collect_text(out);
        }
    }

    pub(crate) fn all_text(&self) -> String {
        let mut out = String::new();
        self.collect_text(&mut out);
        out
    }
}

fn split_qname(raw: &[u8]) -> Result<(Option<String>, String), XmlError> {
    let s = std::str::from_utf8(raw).map_err(|_| XmlError::Malformed)?;
    if s.is_empty() {
        return Err(XmlError::Malformed);
    }
    Ok(match s.rfind(':') {
        Some(idx) => (Some(s[..idx].to_owned()), s[idx + 1..].to_owned()),
        None => (None, s.to_owned()),
    })
}

fn is_valid_xml_char(code: u32) -> bool {
    matches!(
        code,
        0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
    )
}

pub(crate) fn resolve_entity_strict(entity: &str) -> Result<String, XmlError> {
    match entity {
        "amp" => Ok("&".to_owned()),
        "lt" => Ok("<".to_owned()),
        "gt" => Ok(">".to_owned()),
        "quot" => Ok("\"".to_owned()),
        "apos" => Ok("'".to_owned()),
        _ if entity.starts_with('#') => {
            let rest = &entity[1..];
            let code = if let Some(hex) = rest.strip_prefix('x').or_else(|| rest.strip_prefix('X'))
            {
                if hex.is_empty() || hex.len() > 6 {
                    return Err(XmlError::Malformed);
                }
                u32::from_str_radix(hex, 16).map_err(|_| XmlError::Malformed)?
            } else {
                if rest.is_empty() || rest.len() > 7 {
                    return Err(XmlError::Malformed);
                }
                rest.parse::<u32>().map_err(|_| XmlError::Malformed)?
            };
            if !is_valid_xml_char(code) {
                return Err(XmlError::Malformed);
            }
            let ch = char::from_u32(code).ok_or(XmlError::Malformed)?;
            Ok(ch.to_string())
        }
        _ => Err(XmlError::Unsafe),
    }
}

pub(crate) fn unescape_xml_strict(raw: &str) -> Result<String, XmlError> {
    if !raw.contains('&') {
        return Ok(raw.to_owned());
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let semi = after.find(';').ok_or(XmlError::Malformed)?;
        let entity = &after[..semi];
        out.push_str(&resolve_entity_strict(entity)?);
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Strictly bounded XML parser built on `quick-xml` 0.41.
/// Rejects DOCTYPE/DTD declarations, unknown entities, excessive depth, and excessive node/text counts.
pub(crate) fn parse_xml(source: &str) -> Result<XmlNode, XmlError> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    if source.len() > MAX_XML_BYTES {
        return Err(XmlError::TooLarge);
    }

    let mut reader = Reader::from_str(source);
    let mut stack: Vec<XmlNode> = Vec::with_capacity(16);
    stack.push(XmlNode {
        prefix: None,
        name: "#root".to_owned(),
        attrs: Vec::new(),
        children: Vec::new(),
        text: String::new(),
    });
    let mut total_nodes = 0usize;
    let mut total_text = 0usize;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                if stack.len() > MAX_XML_DEPTH {
                    return Err(XmlError::TooLarge);
                }
                total_nodes += 1;
                if total_nodes > MAX_XML_NODES {
                    return Err(XmlError::TooLarge);
                }
                let (prefix, name) = split_qname(e.name().as_ref())?;
                let mut attrs = Vec::new();
                for attr_res in e.attributes() {
                    if attrs.len() >= MAX_XML_ATTRS {
                        return Err(XmlError::TooLarge);
                    }
                    let attr = attr_res.map_err(|_| XmlError::Malformed)?;
                    let (ap, ak) = split_qname(attr.key.as_ref())?;
                    let raw_val = std::str::from_utf8(attr.value.as_ref())
                        .map_err(|_| XmlError::Malformed)?;
                    let val = unescape_xml_strict(raw_val)?;
                    total_text = total_text.saturating_add(val.len());
                    if total_text > MAX_XML_TEXT_BYTES {
                        return Err(XmlError::TooLarge);
                    }
                    attrs.push((ap, ak, val));
                }
                stack.push(XmlNode {
                    prefix,
                    name,
                    attrs,
                    children: Vec::new(),
                    text: String::new(),
                });
            }
            Ok(Event::Empty(e)) => {
                if stack.len() > MAX_XML_DEPTH {
                    return Err(XmlError::TooLarge);
                }
                total_nodes += 1;
                if total_nodes > MAX_XML_NODES {
                    return Err(XmlError::TooLarge);
                }
                let (prefix, name) = split_qname(e.name().as_ref())?;
                let mut attrs = Vec::new();
                for attr_res in e.attributes() {
                    if attrs.len() >= MAX_XML_ATTRS {
                        return Err(XmlError::TooLarge);
                    }
                    let attr = attr_res.map_err(|_| XmlError::Malformed)?;
                    let (ap, ak) = split_qname(attr.key.as_ref())?;
                    let raw_val = std::str::from_utf8(attr.value.as_ref())
                        .map_err(|_| XmlError::Malformed)?;
                    let val = unescape_xml_strict(raw_val)?;
                    total_text = total_text.saturating_add(val.len());
                    if total_text > MAX_XML_TEXT_BYTES {
                        return Err(XmlError::TooLarge);
                    }
                    attrs.push((ap, ak, val));
                }
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(XmlNode {
                        prefix,
                        name,
                        attrs,
                        children: Vec::new(),
                        text: String::new(),
                    });
                }
            }
            Ok(Event::End(e)) => {
                let (_, end_local) = split_qname(e.name().as_ref())?;
                if stack.len() <= 1 {
                    return Err(XmlError::Malformed);
                }
                let node = stack.pop().ok_or(XmlError::Malformed)?;
                if node.name != end_local {
                    return Err(XmlError::Malformed);
                }
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                }
            }
            Ok(Event::Text(e)) => {
                let raw = std::str::from_utf8(e.as_ref()).map_err(|_| XmlError::Malformed)?;
                let decoded = unescape_xml_strict(raw)?;
                total_text = total_text.saturating_add(decoded.len());
                if total_text > MAX_XML_TEXT_BYTES {
                    return Err(XmlError::TooLarge);
                }
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&decoded);
                }
            }
            Ok(Event::GeneralRef(e)) => {
                let entity = std::str::from_utf8(e.as_ref()).map_err(|_| XmlError::Malformed)?;
                let resolved = resolve_entity_strict(entity)?;
                total_text = total_text.saturating_add(resolved.len());
                if total_text > MAX_XML_TEXT_BYTES {
                    return Err(XmlError::TooLarge);
                }
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&resolved);
                }
            }
            Ok(Event::CData(e)) => {
                let raw = std::str::from_utf8(e.as_ref()).map_err(|_| XmlError::Malformed)?;
                total_text = total_text.saturating_add(raw.len());
                if total_text > MAX_XML_TEXT_BYTES {
                    return Err(XmlError::TooLarge);
                }
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(raw);
                }
            }
            Ok(Event::DocType(_)) => return Err(XmlError::Unsafe),
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => return Err(XmlError::Malformed),
        }
    }

    if stack.len() != 1 {
        return Err(XmlError::Malformed);
    }
    let root = stack.pop().ok_or(XmlError::Malformed)?;
    root.children.into_iter().next().ok_or(XmlError::Malformed)
}

/// Escapes text for XML elements and double-quoted attributes, stripping illegal XML 1.0 control chars.
pub(crate) fn escape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if is_valid_xml_char(c as u32) => out.push(c),
            _ => {}
        }
    }
    out
}

/// Inspects PNG, JPEG, or GIF header bytes and returns `(ext, width, height)` for safe image dimensions.
pub(crate) fn inspect_image(bytes: &[u8]) -> Option<(&'static str, u32, u32)> {
    const MAX_DIM: u32 = 8_192;
    const MAX_PIXELS: u64 = 16_777_216;
    let ok = |w: u32, h: u32| {
        w >= 1
            && h >= 1
            && w <= MAX_DIM
            && h <= MAX_DIM
            && u64::from(w) * u64::from(h) <= MAX_PIXELS
    };
    if bytes.len() >= 24
        && &bytes[..8] == b"\x89PNG\r\n\x1a\n"
        && bytes.get(12..16) == Some(b"IHDR".as_slice())
    {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return ok(w, h).then_some(("png", w, h));
    }
    if bytes.len() >= 10 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        let w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
        let h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        return ok(w, h).then_some(("gif", w, h));
    }
    if bytes.len() >= 4 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff {
        let mut pos = 2usize;
        let mut chunks = 0usize;
        while pos + 1 < bytes.len() && chunks < 512 {
            chunks += 1;
            if bytes[pos] != 0xff {
                pos += 1;
                continue;
            }
            while pos < bytes.len() && bytes[pos] == 0xff {
                pos += 1;
            }
            if pos >= bytes.len() {
                break;
            }
            let marker = bytes[pos];
            pos += 1;
            if marker == 0xd9 || marker == 0xda {
                break;
            }
            if (0xd0..=0xd7).contains(&marker) || marker == 0x01 {
                continue;
            }
            if pos + 2 > bytes.len() {
                break;
            }
            let seg_len = usize::from(u16::from_be_bytes([bytes[pos], bytes[pos + 1]]));
            if seg_len < 2 || pos.saturating_add(seg_len) > bytes.len() {
                break;
            }
            let is_sof = matches!(
                marker,
                0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf
            );
            if is_sof && seg_len >= 7 {
                let h = u32::from(u16::from_be_bytes([bytes[pos + 3], bytes[pos + 4]]));
                let w = u32::from(u16::from_be_bytes([bytes[pos + 5], bytes[pos + 6]]));
                return ok(w, h).then_some(("jpg", w, h));
            }
            pos += seg_len;
        }
    }
    None
}
