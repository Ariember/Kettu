use super::{Path, PathBuf, Ports, ResultOf};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Read, Write},
};
use subtle::ConstantTimeEq;

const INVALID: &str = "invalid_listener_file";
const EXTERNAL: &str = "external-mcp-token";

pub(super) fn random() -> ResultOf<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| "listener_random_failed")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub(super) fn matches(bytes: &[u8], expected: &str) -> bool {
    let actual = Sha256::digest(bytes);
    actual.ct_eq(&Sha256::digest(expected.as_bytes())).into()
}

fn check(meta: &fs::Metadata) -> ResultOf<()> {
    if !meta.is_file() || meta.len() > 256 {
        return Err(INVALID);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 || meta.mode() & 0o077 != 0 {
            return Err(INVALID);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(INVALID);
        }
    }
    Ok(())
}

fn read(file: &Path) -> ResultOf<Option<String>> {
    match fs::symlink_metadata(file) {
        Ok(meta) => check(&meta)?,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(INVALID),
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let source = options.open(file).map_err(|_| INVALID)?;
    check(&source.metadata().map_err(|_| INVALID)?)?;
    let mut text = String::new();
    source
        .take(257)
        .read_to_string(&mut text)
        .map_err(|_| INVALID)?;
    if text.len() > 256 {
        return Err(INVALID);
    }
    Ok(Some(text))
}

fn publish(file: &Path, text: &str, create: bool) -> ResultOf<()> {
    let mut temp = tempfile::NamedTempFile::new_in(file.parent().ok_or(INVALID)?)
        .map_err(|_| "listener_write_failed")?;
    temp.write_all(text.as_bytes())
        .map_err(|_| "listener_write_failed")?;
    if create {
        temp.persist_noclobber(file)
    } else {
        temp.persist(file)
    }
    .map_err(|_| "listener_write_failed")?;
    Ok(())
}

pub(super) fn external_token(profile: &Path) -> ResultOf<Option<String>> {
    let Some(text) = read(&profile.join(EXTERNAL))? else {
        return Ok(None);
    };
    let token = text.trim();
    let value = token.strip_prefix("kettu_mcp_").ok_or(INVALID)?;
    if !(32..=128).contains(&value.len())
        || !value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err(INVALID);
    }
    Ok(Some(token.to_owned()))
}

pub(super) fn rotate_external_token(profile: &Path) -> ResultOf<()> {
    let create = external_token(profile)?.is_none();
    publish(
        &profile.join(EXTERNAL),
        &format!("kettu_mcp_{}\n", random()?),
        create,
    )
}

pub(super) fn ensure_external_token(profile: &Path) -> ResultOf<()> {
    if external_token(profile)?.is_none() {
        publish(
            &profile.join(EXTERNAL),
            &format!("kettu_mcp_{}\n", random()?),
            true,
        )?;
    }
    Ok(())
}

pub(super) struct BridgeFile {
    path: PathBuf,
    content: String,
}

impl BridgeFile {
    fn content(ports: &Ports) -> String {
        format!(
            "kettu-mcp-bridge 1\nurl=http://127.0.0.1:{}\nkey={}\n",
            ports.port, ports.key
        )
    }

    pub(super) fn owned(profile: &Path, ports: &Ports) -> bool {
        read(&profile.join("mcp-bridge.txt"))
            .is_ok_and(|value| value.is_some_and(|s| matches(s.as_bytes(), &Self::content(ports))))
    }

    pub(super) fn publish(profile: &Path, ports: &Ports) -> ResultOf<Self> {
        let path = profile.join("mcp-bridge.txt");
        read(&path)?;
        let content = Self::content(ports);
        publish(&path, &content, false)?;
        Ok(Self { path, content })
    }

    pub(super) fn remove_if_owned(&self) {
        if let Ok(Some(text)) = read(&self.path)
            && text == self.content
            && let Err(error) = fs::remove_file(&self.path)
            && error.kind() != ErrorKind::NotFound
        {
            eprintln!("Failed to remove the desktop bridge address");
        }
    }
}
