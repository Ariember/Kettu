//! First-use grants and master key installation under the locked desktop profile.
use super::*;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use std::io::Write;

pub(super) fn create_private(file: &Path, bytes: &[u8]) -> ResultOf<()> {
    let mut tmp =
        tempfile::NamedTempFile::new_in(file.parent().ok_or("storage")?).map_err(|_| "storage")?;
    tmp.write_all(bytes).map_err(|_| "storage")?;
    tmp.as_file().sync_all().map_err(|_| "storage")?;
    tmp.persist_noclobber(file).map_err(|_| "storage")?;
    Ok(())
}

pub(super) fn device(profile: &Path) -> ResultOf<String> {
    if let Some(id) = store::read_device_id(profile)? {
        return Ok(id);
    }
    let mut random = [0; 24];
    getrandom::fill(&mut random).map_err(|_| "storage")?;
    let id = URL_SAFE_NO_PAD.encode(random);
    ensure_private_dir(profile, &profile.join("remote")).map_err(|_| "storage")?;
    create_private(
        &store::device_id_file(profile),
        &serde_json::to_vec(&json!({"version":1,"deviceId":id})).map_err(|_| "storage")?,
    )?;
    Ok(id)
}

pub(super) fn install(
    profile: &Path,
    id: &str,
    key: &SecretBytes,
    cipher: &dyn CredentialCipher,
) -> ResultOf<()> {
    if !cipher.available() || cipher.plain_text() || key.len() != 32 {
        return Err("key");
    }
    ensure_private_dir(profile, &profile.join("sync")).map_err(|_| "storage")?;
    check_sync_paths_readonly(profile, id)?;
    let plain = SecretBytes::new(STANDARD.encode(key.as_bytes()).into_bytes());
    let sealed = cipher.encrypt(plain.as_bytes()).map_err(|_| "storage")?;
    let doc =
        json!({"version":1,"encrypted":true,"plainText":false,"masterKey":STANDARD.encode(sealed)});
    let file = profile
        .join("sync")
        .join(format!("sync-key-{}.json", sync_key_hash(id)));
    create_private(&file, &serde_json::to_vec(&doc).map_err(|_| "storage")?)
}

pub(super) fn empty_vault(backend: &mut dyn Backend) -> ResultOf<u64> {
    fn empty(status: &Value) -> ResultOf<(u64, u64)> {
        if status["proRequired"] == true || status["enabled"] != true {
            return Err("permissions");
        }
        if status["usedBytes"] != 0 || status.get("itemCount").is_some_and(|n| *n != 0) {
            return Err("vault-not-empty");
        }
        let generation = json_safe_u64(&status["vaultGeneration"])
            .filter(|n| *n != 0)
            .ok_or("generation")?;
        Ok((
            generation,
            json_safe_u64(&status["cursor"]).ok_or("generation")?,
        ))
    }
    let first = empty(&backend.status()?)?;
    let list = backend.list(0)?;
    if list["items"]
        .as_array()
        .ok_or("sync")?
        .iter()
        .any(|v| v["deleted"] != true)
    {
        return Err("vault-not-empty");
    }
    if list["vaultGeneration"] != first.0
        || list["nextCursor"] != first.1
        || empty(&backend.status()?)? != first
    {
        return Err("generation");
    }
    Ok(first.0)
}

pub(super) fn verify(backend: &mut dyn Backend, binding: &Binding) -> ResultOf<u64> {
    let status = backend.status()?;
    if status["proRequired"] == true || status["enabled"] != true {
        return Err("permissions");
    }
    let generation = json_safe_u64(&status["vaultGeneration"])
        .filter(|n| *n > 0)
        .ok_or("generation")?;
    let list = backend.list(0)?;
    if list["vaultGeneration"] != generation {
        return Err("generation");
    }
    for item in list["items"]
        .as_array()
        .ok_or("sync")?
        .iter()
        .filter(|v| v["deleted"] == false && v["schemaVersion"] == 1)
        .take(5)
    {
        let domain = item["domain"].as_str().ok_or("sync")?;
        let name = item["itemId"].as_str().ok_or("sync")?;
        validate_target(domain, name)?;
        let mut data = backend.get(domain, name, generation, &Version::from_item(item)?)?;
        let authenticated = DomainKey::new(&binding.key, domain)?
            .open(&binding.id, name, &mut data)
            .is_ok();
        vault::zero_bytes(&mut data);
        if authenticated {
            return Ok(generation);
        }
    }
    Err("key")
}

const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

fn checksum(payload: &[u8]) -> [u8; 2] {
    use sha2::{Digest, Sha256};
    let hash = Sha256::new()
        .chain_update(b"kettu-sync/recovery/1\n")
        .chain_update(payload)
        .finalize();
    [hash[0], hash[1]]
}

pub(super) fn recovery(code: &str) -> ResultOf<SecretBytes> {
    let mut chars = code
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase());
    if !chars.by_ref().take(4).eq("KTSK".chars()) {
        return Err("key");
    }
    let mut out = [0; 35];
    let result = (|| {
        let mut bytes = 0;
        let mut bits = 0;
        let mut buffer: u16 = 0;
        for c in chars {
            let n = ALPHABET
                .iter()
                .position(|b| char::from(*b) == c)
                .ok_or("key")?;
            buffer = (buffer << 5) | n as u16;
            bits += 5;
            if bits >= 8 {
                bits -= 8;
                *out.get_mut(bytes).ok_or("key")? = (buffer >> bits) as u8;
                bytes += 1;
            }
        }
        if bytes != out.len() || bits != 0 || out[0] != 1 || out[33..] != checksum(&out[..33]) {
            return Err("key");
        }
        Ok(SecretBytes::new(out[1..33].to_vec()))
    })();
    vault::zero_bytes(&mut out);
    result
}

#[cfg(any(windows, test))]
pub(super) fn encode(key: &SecretBytes) -> ResultOf<SecretBytes> {
    if key.len() != 32 {
        return Err("key");
    }
    let mut payload = [0; 35];
    payload[0] = 1;
    payload[1..33].copy_from_slice(key.as_bytes());
    let check = checksum(&payload[..33]);
    payload[33..].copy_from_slice(&check);
    let mut code = Vec::with_capacity(74);
    code.extend_from_slice(b"KTSK");
    let mut buffer: u16 = 0;
    let mut bits = 0;
    for byte in &payload {
        buffer = (buffer << 8) | u16::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            if code.len() % 5 == 4 {
                code.push(b'-');
            }
            code.push(ALPHABET[usize::from((buffer >> bits) & 31)]);
        }
    }
    vault::zero_bytes(&mut payload);
    Ok(SecretBytes::new(code))
}

#[cfg(windows)]
pub(super) fn copy(key: &SecretBytes) -> ResultOf<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let code = encode(key)?;
    let system = std::env::var_os("SystemRoot").map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.ends_with("Windows") && p.components().count() == 3
            && matches!(p.components().next(), Some(std::path::Component::Prefix(prefix)) if matches!(prefix.kind(), std::path::Prefix::Disk(_))))
        .ok_or("clipboard")?;
    let mut child = Command::new(system.join("System32").join("clip.exe"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|_| "clipboard")?;
    let written = child
        .stdin
        .take()
        .is_some_and(|mut pipe| pipe.write_all(code.as_bytes()).is_ok());
    let deadline = Instant::now() + Duration::from_secs(5);
    while written && Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => return status.success().then_some(()).ok_or("clipboard"),
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Err("clipboard")
}

#[cfg(not(windows))]
pub(super) fn copy(_: &SecretBytes) -> ResultOf<()> {
    Err("clipboard")
}
