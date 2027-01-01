//! The Ed25519 relay identity is separate from the Noise host key.

use super::ResultOf;
use crate::desktop::account::{CredentialCipher, SecretBytes, SystemCredentialCipher};
use crate::desktop::hosting::fs_safe::{
    JsonRead, check_relay_files, prepare_hosting_folder, read_json_file,
};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::{ErrorKind, Write};
use std::path::Path;

pub(in super::super) struct Identity {
    pub(in super::super) id: String,
    pub(in super::super) id_bytes: [u8; 16],
    key: Ed25519KeyPair,
}

impl Identity {
    pub(super) fn from_seed(seed: &[u8]) -> ResultOf<Self> {
        let key = Ed25519KeyPair::from_seed_unchecked(seed).map_err(|_| "identity")?;
        let mut id_bytes = [0; 16];
        id_bytes.copy_from_slice(&Sha256::digest(key.public_key().as_ref())[..16]);
        let mut bits = u128::from_be_bytes(id_bytes);
        let mut id = String::with_capacity(26);
        for _ in 0..26 {
            id.push(b"abcdefghijklmnopqrstuvwxyz234567"[(bits >> 123) as usize] as char);
            bits <<= 5;
        }
        Ok(Self { id, id_bytes, key })
    }

    pub(super) fn sign_in(&self, origin: &str, nonce: &str, token: &str) -> String {
        let text = format!("kettu-relay/1\n{origin}\n{}\n{nonce}", self.id);
        let signature = self.key.sign(text.as_bytes());
        json!({
            "type":"sign-in",
            "publicKey":URL_SAFE_NO_PAD.encode(self.key.public_key().as_ref()),
            "signature":URL_SAFE_NO_PAD.encode(signature.as_ref()),
            "token":token,
        })
        .to_string()
    }
}

fn load(file: &Path) -> ResultOf<Option<Identity>> {
    let doc = match read_json_file(file, 16 * 1024) {
        JsonRead::Missing => return Ok(None),
        JsonRead::Invalid => return Err("identity"),
        JsonRead::Ok(doc) => doc,
    };
    if doc["version"] != 1 || doc["encrypted"] != true || doc["plainText"] != false {
        return Err("identity");
    }
    let stored = doc["privateKey"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 4096)
        .ok_or("identity")?;
    let sealed = STANDARD.decode(stored).map_err(|_| "identity")?;
    let plain = SecretBytes::new(
        SystemCredentialCipher
            .decrypt(&sealed)
            .map_err(|_| "identity")?,
    );
    let seed = SecretBytes::new(STANDARD.decode(plain.as_bytes()).map_err(|_| "identity")?);
    Identity::from_seed(seed.as_bytes()).map(Some)
}

pub(in super::super) fn identity(profile: &Path) -> ResultOf<Identity> {
    let cipher = SystemCredentialCipher;
    if !cipher.available() || cipher.plain_text() {
        return Err("identity");
    }
    check_relay_files(profile).map_err(|_| "identity")?;
    let remote = profile.join("remote");
    let file = remote.join("relay-key.json");
    if let Some(key) = load(&file)? {
        return Ok(key);
    }
    prepare_hosting_folder(profile).map_err(|_| "identity")?;
    let mut bytes = vec![0; 32];
    getrandom::fill(&mut bytes).map_err(|_| "identity")?;
    let seed = SecretBytes::new(bytes);
    let key = Identity::from_seed(seed.as_bytes())?;
    let plain = SecretBytes::new(STANDARD.encode(seed.as_bytes()).into_bytes());
    let sealed = cipher.encrypt(plain.as_bytes()).map_err(|_| "identity")?;
    if sealed.is_empty() {
        return Err("identity");
    }
    let doc = json!({
        "version":1, "encrypted":true, "plainText":false,
        "privateKey":STANDARD.encode(&sealed)
    });
    // Publish once. Concurrent region starts must all use the durable winner.
    let mut tmp = tempfile::NamedTempFile::new_in(remote).map_err(|_| "identity")?;
    writeln!(tmp, "{doc}")
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(|_| "identity")?;
    match tmp.persist_noclobber(&file) {
        Ok(_) => Ok(key),
        Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {
            load(&file)?.ok_or("identity")
        }
        Err(_) => Err("identity"),
    }
}
