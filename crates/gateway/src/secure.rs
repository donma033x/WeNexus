//! Secret encryption (AES-256-GCM, AAD binds purpose + row id), API key hashing, HMAC signing.

use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub struct Keys(pub BTreeMap<i64, [u8; 32]>);

fn aad(purpose: &str, id: &str) -> Vec<u8> {
    // This historical AAD domain is part of the ciphertext format; changing it breaks decryption.
    format!("wecom-gateway|{purpose}|v1|{id}").into_bytes()
}

impl Keys {
    pub fn current(&self) -> i64 {
        *self.0.keys().max().expect("at least one master key")
    }

    pub fn encrypt(&self, version: i64, plain: &[u8], purpose: &str, id: &str) -> Vec<u8> {
        let key = self.0.get(&version).expect("master key version");
        let mut nonce = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce);
        let ct = Aes256Gcm::new(key.into())
            .encrypt(Nonce::from_slice(&nonce), Payload { msg: plain, aad: &aad(purpose, id) })
            .expect("encrypt");
        let mut out = nonce.to_vec();
        out.extend(ct);
        out
    }

    pub fn decrypt(&self, version: i64, blob: &[u8], purpose: &str, id: &str) -> anyhow::Result<Vec<u8>> {
        let key = self.0.get(&version).ok_or_else(|| anyhow::anyhow!("master key version {version} is not configured"))?;
        if blob.len() < 12 + 16 {
            anyhow::bail!("ciphertext too short");
        }
        let (nonce, ct) = blob.split_at(12);
        Aes256Gcm::new(key.into())
            .decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad: &aad(purpose, id) })
            .map_err(|_| anyhow::anyhow!("decrypt failed (wrong key or tampered row)"))
    }

    pub fn decrypt_string(&self, version: i64, blob: &[u8], purpose: &str, id: &str) -> anyhow::Result<String> {
        Ok(String::from_utf8(self.decrypt(version, blob, purpose, id)?)?)
    }
}

pub fn sha256(data: &[u8]) -> Vec<u8> {
    Sha256::digest(data).to_vec()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(sha256(data))
}

pub fn fingerprint(secret: &str) -> String {
    sha256_hex(secret.as_bytes())[..16].to_string()
}

pub fn hmac_sha256_hex(key: &[u8], data: &[u8]) -> String {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("hmac key");
    m.update(data);
    hex::encode(m.finalize().into_bytes())
}

pub fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

pub fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", random_hex(12))
}

pub fn new_api_key() -> String {
    format!("wk_live_{}", random_hex(32))
}

pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    a.ct_eq(b).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn keys() -> Keys {
        let mut m = BTreeMap::new();
        m.insert(1, [1u8; 32]);
        m.insert(2, [2u8; 32]);
        Keys(m)
    }
    #[test]
    fn aead_binds_row_and_version() {
        let k = keys();
        let blob = k.encrypt(1, b"secret", "secret", "app_a");
        assert_eq!(k.decrypt(1, &blob, "secret", "app_a").unwrap(), b"secret");
        assert!(k.decrypt(1, &blob, "secret", "app_b").is_err());
        assert!(k.decrypt(1, &blob, "other", "app_a").is_err());
        assert!(k.decrypt(2, &blob, "secret", "app_a").is_err());
        assert!(k.decrypt(9, &blob, "secret", "app_a").is_err());
    }
    #[test]
    fn rotation_old_rows_still_decrypt() {
        let k = keys();
        let old = k.encrypt(1, b"x", "p", "i");
        assert_eq!(k.current(), 2);
        assert_eq!(k.decrypt(1, &old, "p", "i").unwrap(), b"x");
    }
    #[test]
    fn hmac_stable() {
        assert_eq!(hmac_sha256_hex(b"k", b"d"), hmac_sha256_hex(b"k", b"d"));
        assert_ne!(hmac_sha256_hex(b"k", b"d"), hmac_sha256_hex(b"k2", b"d"));
    }
}
