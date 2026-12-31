//! Binary KTSY v1 envelopes shared with host-services/sync/crypto.ts.
use super::{ResultOf, SecretBytes};
use ring::{aead, hkdf};
use serde_json::Value;

const HEADER: &[u8] = b"KTSY\x01\x00";
const KEY_ERROR: &str = "key";

pub(super) struct DomainKey {
    key: aead::LessSafeKey,
    domain: String,
}

impl DomainKey {
    pub(super) fn new(master: &SecretBytes, domain: &str) -> ResultOf<Self> {
        if master.len() != 32 || !super::CONFIG_SYNC_DOMAINS.contains(&domain) {
            return Err(KEY_ERROR);
        }
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, b"kettu-sync/hkdf-salt/1");
        let secret = salt.extract(master.as_bytes());
        let purpose = format!("kettu-sync/domain/1/{domain}");
        let info = [purpose.as_bytes()];
        let key = secret
            .expand(&info, &aead::AES_256_GCM)
            .map_err(|_| KEY_ERROR)?;
        Ok(Self {
            key: aead::LessSafeKey::new(key.into()),
            domain: domain.into(),
        })
    }

    fn aad(&self, account: &str, group: &str) -> ResultOf<aead::Aad<String>> {
        if [account, group]
            .iter()
            .any(|id| id.is_empty() || id.contains(['\0', '\r', '\n']))
        {
            return Err(KEY_ERROR);
        }
        Ok(aead::Aad::from(format!(
            "kettu-sync/1\n{account}\n{}\n1\n{group}",
            self.domain
        )))
    }

    pub(super) fn seal(&self, account: &str, group: &str, payload: &Value) -> ResultOf<Vec<u8>> {
        let mut iv = [0; 12];
        getrandom::fill(&mut iv).map_err(|_| KEY_ERROR)?;
        let mut bytes = serde_json::to_vec(payload).map_err(|_| "sync")?;
        self.key
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(iv),
                self.aad(account, group)?,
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
            .key
            .open_in_place(
                aead::Nonce::try_assume_unique_for_key(iv).map_err(|_| KEY_ERROR)?,
                self.aad(account, group)?,
                body,
            )
            .map_err(|_| KEY_ERROR)?;
        serde_json::from_slice(payload).map_err(|_| "sync")
    }
}
