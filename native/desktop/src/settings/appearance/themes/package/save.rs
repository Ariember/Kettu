//! Transfer a single approved package in bounded, sequential chunks. Only
//! the OS picker supplies an absolute destination. A failed export removes
//! solely the new files and empty directories created by this operation.
use super::*;
use crate::base64::decode_base64;
use std::{
    collections::HashSet,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const MIB: usize = 1024 * 1024;
const PAGE_BYTES: usize = 2 * MIB;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Format {
    Folder,
    Zip,
}

impl Format {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Zip => "zip",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub(super) path: String,
    pub(super) size: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Bundle {
    pub(super) ticket: String,
    pub(super) id: String,
    pub(super) slug: String,
    pub(super) name: String,
    pub(super) version: Option<String>,
    pub(super) format: Format,
    pub(super) files: Vec<Entry>,
    pub(super) bytes: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chunk {
    ticket: String,
    offset: usize,
    bytes: String,
}

pub(super) struct Transfer {
    pub(super) info: Bundle,
    target: PathBuf,
    data: Vec<u8>,
}

fn safe_part(part: &str) -> bool {
    if part.is_empty()
        || part.ends_with(['.', ' '])
        || part
            .chars()
            .any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c))
    {
        return false;
    }
    let base = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        base.as_str(),
        "CON" | "AUX" | "NUL" | "PRN" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        base.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

pub(super) fn inventory(files: &[Entry]) -> Option<usize> {
    if files.is_empty() || files.len() > 500 {
        return None;
    }
    let mut paths = HashSet::new();
    let mut bytes = 0usize;
    for file in files {
        let path = &file.path;
        if !(path == "theme.json" || path == "theme.css" || path.starts_with("assets/"))
            || path.encode_utf16().count() > 512
            || !path.split('/').all(safe_part)
            || !paths.insert(path.to_lowercase())
        {
            return None;
        }
        if path == "theme.json" && !(1..=256 * 1024).contains(&file.size) {
            return None;
        }
        bytes = bytes.checked_add(file.size)?;
        if bytes > 25 * MIB {
            return None;
        }
    }
    paths.contains("theme.json").then_some(bytes)
}

impl Bundle {
    pub(super) fn checked(data: Value, id: &str, format: Format) -> Option<Self> {
        let info: Self = serde_json::from_value(data).ok()?;
        let bytes = inventory(&info.files)?;
        if info.id != id
            || info.format != format
            || info.ticket.is_empty()
            || info.ticket.len() > 96
            || info.slug.len() > 96
            || info.name.is_empty()
            || info.name.encode_utf16().count() > 64
            || !info
                .slug
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            || info.bytes == 0
            || info.bytes > 27 * MIB
            || (format == Format::Folder && info.bytes != bytes)
        {
            return None;
        }
        Some(info)
    }

    pub(super) fn stem(&self) -> &str {
        if !safe_part(&self.slug) {
            "theme"
        } else {
            &self.slug
        }
    }
}

impl Transfer {
    pub(super) fn new(info: Bundle, target: PathBuf) -> Self {
        Self {
            info,
            target,
            data: Vec::new(),
        }
    }

    pub(super) fn action(&self) -> Value {
        json!({"action":"themePackagePage","ticket":self.info.ticket,"id":self.info.id,"offset":self.data.len()})
    }

    pub(super) fn append(&mut self, data: Value) -> Option<bool> {
        let chunk: Chunk = serde_json::from_value(data).ok()?;
        let expected = (self.info.bytes.checked_sub(self.data.len())?).min(PAGE_BYTES);
        if expected == 0 || chunk.ticket != self.info.ticket || chunk.offset != self.data.len() {
            return None;
        }
        let bytes = decode_base64(&chunk.bytes, expected)?;
        if bytes.len() != expected {
            return None;
        }
        self.data.extend(bytes);
        Some(self.data.len() == self.info.bytes)
    }

    pub(super) fn save(mut self) -> io::Result<(Bundle, PathBuf)> {
        if !self.target.is_absolute() || self.data.len() != self.info.bytes {
            return Err(io::Error::other("Incomplete theme transfer"));
        }
        if self.info.format == Format::Zip {
            if self.target.extension().is_none() {
                self.target.set_extension("zip");
            }
            if !self.data.starts_with(b"PK\x03\x04")
                || !self
                    .target
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
            {
                return Err(io::Error::other("Expected a ZIP archive"));
            }
            write_new(&self.target, &self.data)?;
            return Ok((self.info, self.target));
        }
        if inventory(&self.info.files) != Some(self.data.len())
            || !fs::symlink_metadata(&self.target)?.is_dir()
        {
            return Err(io::Error::other("Invalid theme folder"));
        }
        let root = new_dir(&self.target, self.info.stem())?;
        let mut created = Vec::new();
        let mut dirs = vec![root.clone()];
        let mut offset = 0;
        let mut write = || -> io::Result<()> {
            for entry in &self.info.files {
                let mut path = root.clone();
                let mut parts = entry.path.split('/').peekable();
                while let Some(part) = parts.next() {
                    path.push(part);
                    if parts.peek().is_some() {
                        if !dirs.contains(&path) {
                            fs::create_dir(&path)?;
                            dirs.push(path.clone());
                        }
                        if !fs::symlink_metadata(&path)?.is_dir() {
                            return Err(io::Error::other("Invalid theme folder"));
                        }
                    }
                }
                let bytes = &self.data[offset..offset + entry.size];
                if entry.path == "theme.json" {
                    let theme: Value = serde_json::from_slice(bytes)?;
                    if theme["kettuTheme"] != 2 || theme["name"] != self.info.name {
                        return Err(io::Error::other("Wrong theme manifest"));
                    }
                }
                write_new(&path, bytes)?;
                created.push(path);
                offset += entry.size;
            }
            Ok(())
        };
        if let Err(error) = write() {
            for path in created.into_iter().rev() {
                fs::remove_file(path)?;
            }
            for path in dirs.into_iter().rev() {
                fs::remove_dir(path)?;
            }
            return Err(error);
        }
        Ok((self.info, root))
    }
}

fn new_dir(parent: &Path, stem: &str) -> io::Result<PathBuf> {
    for index in 1..=10000 {
        let target = if index == 1 {
            parent.join(stem)
        } else {
            parent.join(format!("{stem}-{index}"))
        };
        match fs::create_dir(&target) {
            Ok(()) => return Ok(target),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

fn write_new(target: &Path, data: &[u8]) -> io::Result<()> {
    let mut file = fs::File::create_new(target)?;
    if let Err(error) = file.write_all(data).and_then(|_| file.flush()) {
        drop(file);
        fs::remove_file(target)?;
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &[u8] = br#"{"kettuTheme":2,"name":"Sample"}"#;
    fn description() -> Value {
        json!({
            "id":"sample","ticket":"approved","format":"folder","name":"Sample","slug":"sample",
            "files":[{"path":"theme.json","size":MANIFEST.len()},{"path":"assets/sub/image.png","size":3}],
            "bytes":MANIFEST.len()+3
        })
    }

    fn row(path: &str) -> Entry {
        Entry {
            path: path.into(),
            size: 5,
        }
    }

    fn temp() -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "kettu-theme-package-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        root
    }

    fn page(data: &[u8]) -> Value {
        json!({"ticket":"approved","offset":0,"bytes":crate::base64::encode_base64(data)})
    }

    #[test]
    fn packages_reject_cross_platform_path_aliases_and_unexpected_top_level_files() {
        for path in [
            "assets/../oops",
            "../theme.json",
            "assets/./bad",
            "assets//bad",
            "C:/bad",
            "assets/Bad:stream",
            "assets/aux.png",
            "assets/COM1",
            "assets/x. ",
            "assets/NUL.png",
            "assets\\folder\\image.png",
            "assets/hi\0",
            "assets/",
            "run.exe",
            "theme.json",
        ] {
            assert!(
                inventory(&[row("theme.json"), row(path)]).is_none(),
                "{path}"
            );
        }
        assert!(inventory(&[row("theme.json"), row("assets/x"), row("assets/X")]).is_none());
        assert!(inventory(&[row("theme.json"), row("assets/图标 1.svg")]).is_some());
        let mut description = description();
        description["target"] = json!("unsafe");
        assert!(Bundle::checked(description, "sample", Format::Folder).is_none());
    }
    #[test]
    fn transfer_binds_its_ticket_and_offset_and_rolls_back_invalid_new_folders() {
        let root = temp();
        let info = Bundle::checked(description(), "sample", Format::Folder).unwrap();
        let mut transfer = Transfer::new(info, root.clone());
        let bytes = vec![0; MANIFEST.len() + 3];
        for (key, value) in [
            ("ticket", json!("earlier")),
            ("offset", json!(1)),
            ("bytes", json!("eA==")),
        ] {
            let mut data = page(&bytes);
            data[key] = value;
            assert_eq!(transfer.append(data), None);
        }
        assert_eq!(transfer.append(page(&bytes)), Some(true));
        assert!(transfer.save().is_err());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn directory_and_archive_export_leave_existing_user_entries_untouched() {
        let root = temp();
        let taken = root.join("sample");
        fs::write(&taken, "mine").unwrap();
        let info = Bundle::checked(description(), "sample", Format::Folder).unwrap();
        let mut transfer = Transfer::new(info, root.clone());
        let bytes = [MANIFEST, &[1, 2, 3]].concat();
        assert_eq!(transfer.append(page(&bytes)), Some(true));
        let (_, target) = transfer.save().unwrap();
        assert_eq!(fs::read_to_string(&taken).unwrap(), "mine");
        assert_eq!(fs::read(target.join("theme.json")).unwrap(), MANIFEST);
        assert_eq!(
            fs::read(target.join("assets/sub/image.png")).unwrap(),
            vec![1, 2, 3]
        );
        let archive = root.join("picked.zip");
        let save = || {
            let mut data = description();
            data["format"] = json!("zip");
            data["bytes"] = json!(4);
            let info = Bundle::checked(data, "sample", Format::Zip).unwrap();
            let mut transfer = Transfer::new(info, archive.clone());
            assert_eq!(transfer.append(page(b"PK\x03\x04")), Some(true));
            transfer.save()
        };
        assert_eq!(save().unwrap().1, archive);
        assert_eq!(save().err().unwrap().kind(), io::ErrorKind::AlreadyExists);
        fs::remove_file(archive).unwrap();
        fs::remove_file(taken).unwrap();
        fs::remove_file(target.join("theme.json")).unwrap();
        fs::remove_file(target.join("assets/sub/image.png")).unwrap();
        fs::remove_dir(target.join("assets/sub")).unwrap();
        fs::remove_dir(target.join("assets")).unwrap();
        fs::remove_dir(target).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
