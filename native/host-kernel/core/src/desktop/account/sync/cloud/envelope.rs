//! Binary KTSY v1 settings envelopes shared with host-services/sync/crypto.ts.
use super::{ResultOf, SecretBytes};
use ring::{aead, hkdf};
use serde_json::Value;

const HEADER: &[u8] = b"KTSY\x01\x00";
const KEY_ERROR: &str = "key";

pub(super) struct SettingsKey(aead::LessSafeKey);

impl SettingsKey {
    pub(super) fn new(master: &SecretBytes) -> ResultOf<Self> {
        if master.len() != 32 {
            return Err(KEY_ERROR);
        }
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, b"kettu-sync/hkdf-salt/1");
        let secret = salt.extract(master.as_bytes());
        let key = secret
            .expand(&[b"kettu-sync/domain/1/settings"], &aead::AES_256_GCM)
            .map_err(|_| KEY_ERROR)?;
        Ok(Self(aead::LessSafeKey::new(key.into())))
    }

    fn aad(account: &str, group: &str) -> ResultOf<aead::Aad<String>> {
        if [account, group]
            .iter()
            .any(|id| id.is_empty() || id.contains(['\0', '\r', '\n']))
        {
            return Err(KEY_ERROR);
        }
        Ok(aead::Aad::from(format!(
            "kettu-sync/1\n{account}\nsettings\n1\n{group}"
        )))
    }

    pub(super) fn seal(&self, account: &str, group: &str, payload: &Value) -> ResultOf<Vec<u8>> {
        let mut iv = [0; 12];
        getrandom::fill(&mut iv).map_err(|_| KEY_ERROR)?;
        let mut bytes = serde_json::to_vec(payload).map_err(|_| "sync")?;
        self.0
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(iv),
                Self::aad(account, group)?,
                &mut bytes,
            )
            .map_err(|_| KEY_ERROR)?;
        Ok([HEADER, &iv, &bytes].concat())
    }

    pub(super) fn open(&self, account: &str, group: &str, envelope: &mut [u8]) -> ResultOf<Value> {
        if !envelope.starts_with(HEADER) {
            return Err(KEY_ERROR);
        }
        let (iv, body) = envelope[HEADER.len()..]
            .split_at_mut_checked(12)
            .ok_or(KEY_ERROR)?;
        let payload = self
            .0
            .open_in_place(
                aead::Nonce::try_assume_unique_for_key(iv).map_err(|_| KEY_ERROR)?,
                Self::aad(account, group)?,
                body,
            )
            .map_err(|_| KEY_ERROR)?;
        serde_json::from_slice(payload).map_err(|_| "sync")
    }
}
