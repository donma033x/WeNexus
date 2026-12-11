//! WeCom callback crypto.
//!
//! * signature = hex(sha1(sorted([token, timestamp, nonce, encrypt]).join("")))
//! * key = base64(EncodingAESKey + "="), 32 bytes; iv = key[..16]; AES-256-CBC, PKCS#7 with a 32-byte block
//! * plaintext = 16 random bytes | 4-byte big-endian length | message | receiveid

use aes::Aes256;
use base64::{
    alphabet,
    engine::{general_purpose::GeneralPurpose, DecodePaddingMode, GeneralPurposeConfig},
    Engine,
};
use cbc::cipher::{block_padding::NoPadding, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use rand::RngCore;
use sha1::{Digest, Sha1};
use subtle::ConstantTimeEq;

type Dec = cbc::Decryptor<Aes256>;
type Enc = cbc::Encryptor<Aes256>;

#[derive(Debug, PartialEq, Eq)]
pub enum CryptoError {
    BadKey,
    BadSignature,
    BadBase64,
    BadCiphertext,
    BadPadding,
    BadLength,
    ReceiveIdMismatch,
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self)
    }
}
impl std::error::Error for CryptoError {}

fn b64() -> GeneralPurpose {
    // The 43-char EncodingAESKey + "=" has non-zero trailing bits; be lenient like the official SDKs.
    GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::Indifferent),
    )
}

pub struct Crypto {
    token: String,
    key: [u8; 32],
    iv: [u8; 16],
    receive_id: String,
}

impl Crypto {
    pub fn new(token: &str, encoding_aes_key: &str, receive_id: &str) -> Result<Self, CryptoError> {
        if encoding_aes_key.len() != 43 {
            return Err(CryptoError::BadKey);
        }
        let raw = b64()
            .decode(format!("{encoding_aes_key}="))
            .map_err(|_| CryptoError::BadKey)?;
        let key: [u8; 32] = raw.try_into().map_err(|_| CryptoError::BadKey)?;
        let mut iv = [0u8; 16];
        iv.copy_from_slice(&key[..16]);
        Ok(Self { token: token.into(), key, iv, receive_id: receive_id.into() })
    }

    pub fn signature(&self, timestamp: &str, nonce: &str, encrypt: &str) -> String {
        let mut parts = [self.token.as_str(), timestamp, nonce, encrypt];
        parts.sort_unstable();
        let mut h = Sha1::new();
        h.update(parts.concat().as_bytes());
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn verify(&self, signature: &str, timestamp: &str, nonce: &str, encrypt: &str) -> Result<(), CryptoError> {
        let want = self.signature(timestamp, nonce, encrypt);
        if want.as_bytes().ct_eq(signature.as_bytes()).into() {
            Ok(())
        } else {
            Err(CryptoError::BadSignature)
        }
    }

    /// Decrypt the `Encrypt` field (base64) and return the inner message bytes.
    /// Checks the trailing receiveid against the configured one.
    pub fn decrypt(&self, encrypt_b64: &str) -> Result<Vec<u8>, CryptoError> {
        let mut buf = b64().decode(encrypt_b64.trim()).map_err(|_| CryptoError::BadBase64)?;
        if buf.is_empty() || buf.len() % 16 != 0 {
            return Err(CryptoError::BadCiphertext);
        }
        let plain = Dec::new_from_slices(&self.key, &self.iv)
            .map_err(|_| CryptoError::BadKey)?
            .decrypt_padded_mut::<NoPadding>(&mut buf)
            .map_err(|_| CryptoError::BadCiphertext)?;
        let pad = *plain.last().ok_or(CryptoError::BadPadding)? as usize;
        if pad == 0 || pad > 32 || pad > plain.len() {
            return Err(CryptoError::BadPadding);
        }
        let plain = &plain[..plain.len() - pad];
        if plain.len() < 20 {
            return Err(CryptoError::BadLength);
        }
        let len = u32::from_be_bytes([plain[16], plain[17], plain[18], plain[19]]) as usize;
        if 20 + len > plain.len() {
            return Err(CryptoError::BadLength);
        }
        let msg = &plain[20..20 + len];
        let rid = &plain[20 + len..];
        if !bool::from(rid.ct_eq(self.receive_id.as_bytes())) {
            return Err(CryptoError::ReceiveIdMismatch);
        }
        Ok(msg.to_vec())
    }

    pub fn encrypt(&self, msg: &[u8]) -> String {
        let mut plain = Vec::with_capacity(20 + msg.len() + self.receive_id.len() + 32);
        let mut rnd = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut rnd);
        plain.extend_from_slice(&rnd);
        plain.extend_from_slice(&(msg.len() as u32).to_be_bytes());
        plain.extend_from_slice(msg);
        plain.extend_from_slice(self.receive_id.as_bytes());
        let pad = 32 - plain.len() % 32;
        plain.extend(std::iter::repeat(pad as u8).take(pad));
        let n = plain.len();
        let ct = Enc::new_from_slices(&self.key, &self.iv)
            .expect("key/iv sizes are fixed")
            .encrypt_padded_mut::<NoPadding>(&mut plain, n)
            .expect("buffer is block aligned");
        b64().encode(ct)
    }

    /// Build the XML for an encrypted passive reply.
    pub fn encrypt_reply(&self, msg: &[u8], timestamp: &str, nonce: &str) -> String {
        let enc = self.encrypt(msg);
        let sig = self.signature(timestamp, nonce, &enc);
        format!(
            "<xml><Encrypt><![CDATA[{enc}]]></Encrypt><MsgSignature><![CDATA[{sig}]]></MsgSignature>\
             <TimeStamp>{timestamp}</TimeStamp><Nonce><![CDATA[{nonce}]]></Nonce></xml>"
        )
    }
}

impl Crypto {
    /// Encrypted passive reply for the smart-robot URL mode (JSON). Note the reply key is `msgsignature`
    /// (no underscore), unlike the callback URL parameter `msg_signature`.
    pub fn encrypt_reply_json(&self, msg: &[u8], timestamp: &str, nonce: &str) -> String {
        let enc = self.encrypt(msg);
        let sig = self.signature(timestamp, nonce, &enc);
        let ts: serde_json::Value = timestamp.parse::<i64>().map(serde_json::Value::from).unwrap_or_else(|_| timestamp.into());
        serde_json::json!({"encrypt": enc, "msgsignature": sig, "timestamp": ts, "nonce": nonce}).to_string()
    }
}

/// Decrypt a smart-robot long-connection media download. `aeskey` is the per-file key from the callback
/// (base64, with or without padding; a 64-char hex key is accepted too). AES-256-CBC, iv = key[..16],
/// PKCS#7 padding to a 32-byte multiple (padding bytes are validated leniently: 1..=32).
pub fn decrypt_media(aeskey: &str, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let k = aeskey.trim();
    let raw = if k.len() == 64 && k.chars().all(|c| c.is_ascii_hexdigit()) {
        (0..32).map(|i| u8::from_str_radix(&k[i * 2..i * 2 + 2], 16).unwrap()).collect::<Vec<u8>>()
    } else {
        b64().decode(k.trim_end_matches('=')).map_err(|_| CryptoError::BadKey)?
    };
    let key: [u8; 32] = raw.try_into().map_err(|_| CryptoError::BadKey)?;
    if data.is_empty() || data.len() % 16 != 0 {
        return Err(CryptoError::BadCiphertext);
    }
    let mut buf = data.to_vec();
    let plain = Dec::new_from_slices(&key, &key[..16]).map_err(|_| CryptoError::BadKey)?.decrypt_padded_mut::<NoPadding>(&mut buf).map_err(|_| CryptoError::BadCiphertext)?;
    let pad = *plain.last().ok_or(CryptoError::BadPadding)? as usize;
    if pad == 0 || pad > 32 || pad > plain.len() {
        return Err(CryptoError::BadPadding);
    }
    Ok(plain[..plain.len() - pad].to_vec())
}

/// Test/helper: the inverse of `decrypt_media`.
pub fn encrypt_media(aeskey_b64: &str, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let raw = b64().decode(aeskey_b64.trim_end_matches('=')).map_err(|_| CryptoError::BadKey)?;
    let key: [u8; 32] = raw.try_into().map_err(|_| CryptoError::BadKey)?;
    let mut plain = data.to_vec();
    let pad = 32 - plain.len() % 32;
    plain.extend(std::iter::repeat(pad as u8).take(pad));
    let n = plain.len();
    let ct = Enc::new_from_slices(&key, &key[..16]).map_err(|_| CryptoError::BadKey)?.encrypt_padded_mut::<NoPadding>(&mut plain, n).map_err(|_| CryptoError::BadCiphertext)?;
    Ok(ct.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEY: &str = "jWmYm7qr5nMoAUwZRjGtBxmz3KA1tkAj3ykkR6q2B2C";

    fn c() -> Crypto {
        Crypto::new("QDG6eK", KEY, "wx5823bf96d3bd56c7").unwrap()
    }

    #[test]
    fn roundtrip() {
        let c = c();
        for msg in ["", "hello", "<xml><Content>你好 world</Content></xml>"] {
            let enc = c.encrypt(msg.as_bytes());
            assert_eq!(c.decrypt(&enc).unwrap(), msg.as_bytes());
        }
    }

    #[test]
    fn roundtrip_many_lengths() {
        let c = c();
        for n in 0..200 {
            let msg = vec![b'a'; n];
            assert_eq!(c.decrypt(&c.encrypt(&msg)).unwrap(), msg);
        }
    }

    #[test]
    fn wrong_receive_id_rejected() {
        let enc = c().encrypt(b"x");
        let other = Crypto::new("QDG6eK", KEY, "wxOTHER").unwrap();
        assert_eq!(other.decrypt(&enc), Err(CryptoError::ReceiveIdMismatch));
    }

    #[test]
    fn signature_is_order_independent_and_verified() {
        let c = c();
        let sig = c.signature("1409659589", "263014780", "ENC");
        assert_eq!(sig.len(), 40);
        assert!(c.verify(&sig, "1409659589", "263014780", "ENC").is_ok());
        assert_eq!(c.verify(&sig, "1409659590", "263014780", "ENC"), Err(CryptoError::BadSignature));
        assert_eq!(c.verify("0000", "1409659589", "263014780", "ENC"), Err(CryptoError::BadSignature));
    }

    #[test]
    fn signature_known_value() {
        // sha1("ENCQDG6eK14096595892630147" sorted) computed independently:
        // sorted = ["1409659589","263014780","ENC","QDG6eK"]
        let c = c();
        use sha1::{Digest, Sha1};
        let mut h = Sha1::new();
        h.update(b"1409659589263014780ENCQDG6eK");
        let want: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(c.signature("1409659589", "263014780", "ENC"), want);
    }

    #[test]
    fn tampered_ciphertext_fails() {
        let c = c();
        let enc = c.encrypt(b"hello");
        assert!(c.decrypt("AAAA").is_err());
        assert!(c.decrypt("!!!").is_err());
        let mut bytes = enc.into_bytes();
        bytes[5] = if bytes[5] == b'A' { b'B' } else { b'A' };
        // may fail on padding/length/receiveid, but never succeed with the same message
        let r = c.decrypt(&String::from_utf8(bytes).unwrap());
        assert!(r.map(|m| m != b"hello").unwrap_or(true));
    }

    #[test]
    fn bad_key_rejected() {
        assert!(Crypto::new("t", "short", "id").is_err());
    }

    #[test]
    fn reply_xml_contains_valid_signature() {
        let c = c();
        let xml = c.encrypt_reply(b"<xml/>", "123", "n");
        let enc = xml.split("<Encrypt><![CDATA[").nth(1).unwrap().split("]]>").next().unwrap();
        let sig = xml.split("<MsgSignature><![CDATA[").nth(1).unwrap().split("]]>").next().unwrap();
        assert!(c.verify(sig, "123", "n", enc).is_ok());
        assert_eq!(c.decrypt(enc).unwrap(), b"<xml/>");
    }

    #[test]
    fn empty_receive_id_for_smart_robot() {
        let c = Crypto::new("tok", KEY, "").unwrap();
        for msg in ["", "echo-123", r#"{"msgtype":"text","text":{"content":"你好"}}"#] {
            assert_eq!(c.decrypt(&c.encrypt(msg.as_bytes())).unwrap(), msg.as_bytes());
        }
        // A ciphertext made for a corp receiveid must not open with an empty one, and vice versa.
        assert_eq!(c.decrypt(&Crypto::new("tok", KEY, "wxA").unwrap().encrypt(b"x")), Err(CryptoError::ReceiveIdMismatch));
        assert_eq!(Crypto::new("tok", KEY, "wxA").unwrap().decrypt(&c.encrypt(b"x")), Err(CryptoError::ReceiveIdMismatch));
    }

    #[test]
    fn json_reply_shape_and_signature() {
        let c = Crypto::new("tok", KEY, "").unwrap();
        let v: serde_json::Value = serde_json::from_str(&c.encrypt_reply_json(b"{}", "1641002400", "nn")).unwrap();
        assert_eq!(v["timestamp"], 1641002400);
        assert_eq!(v["nonce"], "nn");
        assert!(c.verify(v["msgsignature"].as_str().unwrap(), "1641002400", "nn", v["encrypt"].as_str().unwrap()).is_ok());
        assert_eq!(c.decrypt(v["encrypt"].as_str().unwrap()).unwrap(), b"{}");
    }

    #[test]
    fn media_roundtrip_base64_and_hex_keys() {
        let key = "jWmYm7qr5nMoAUwZRjGtBxmz3KA1tkAj3ykkR6q2B2C"; // 32 bytes once decoded
        for n in [0usize, 1, 31, 32, 33, 1000] {
            let data = vec![7u8; n];
            let ct = encrypt_media(key, &data).unwrap();
            assert_eq!(decrypt_media(key, &ct).unwrap(), data);
            assert_eq!(decrypt_media(&format!("{key}="), &ct).unwrap(), data);
        }
        let raw = b64().decode(key).unwrap();
        let hexk: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let ct = encrypt_media(key, b"hello").unwrap();
        assert_eq!(decrypt_media(&hexk, &ct).unwrap(), b"hello");
        assert!(decrypt_media("short", &ct).is_err());
    }
}
