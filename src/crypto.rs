//! Secrets at rest: XChaCha20-Poly1305 under a per-user key derived from APP_SECRET.

use anyhow::{Result, anyhow, bail};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce, aead::Aead};
use hkdf::Hkdf;
use sha2::{Digest, Sha256};

const NONCE: usize = 24;

fn cipher(secret: &str, user_id: i64) -> Result<XChaCha20Poly1305> {
    let hk = Hkdf::<Sha256>::new(Some(b"taskobot.v1"), secret.as_bytes());
    let mut key = [0u8; 32];
    hk.expand(format!("user:{user_id}").as_bytes(), &mut key)
        .map_err(|_| anyhow!("key derivation failed"))?;
    Ok(XChaCha20Poly1305::new(&key.into()))
}

pub fn encrypt(secret: &str, user_id: i64, plain: &[u8]) -> Result<Vec<u8>> {
    let nonce: [u8; NONCE] = rand::random();
    let sealed = cipher(secret, user_id)?
        .encrypt(&XNonce::from(nonce), plain)
        .map_err(|_| anyhow!("encryption failed"))?;
    Ok([nonce.as_slice(), &sealed].concat())
}

pub fn decrypt(secret: &str, user_id: i64, data: &[u8]) -> Result<Vec<u8>> {
    if data.len() <= NONCE {
        bail!("stored secret is truncated");
    }
    let (nonce, sealed) = data.split_at(NONCE);
    let nonce: [u8; NONCE] = nonce.try_into()?;
    cipher(secret, user_id)?
        .decrypt(&XNonce::from(nonce), sealed)
        .map_err(|_| anyhow!("cannot decrypt a stored secret: was APP_SECRET changed?"))
}

/// A random URL-safe token.
pub fn token() -> String {
    hex::encode(rand::random::<[u8; 24]>())
}

pub fn sha256_hex(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_is_bound_to_user_and_secret() {
        let sealed = encrypt("secret-a", 1, b"hello").unwrap();
        assert_eq!(decrypt("secret-a", 1, &sealed).unwrap(), b"hello");
        assert!(decrypt("secret-a", 2, &sealed).is_err());
        assert!(decrypt("secret-b", 1, &sealed).is_err());
        assert!(decrypt("secret-a", 1, &sealed[..10]).is_err());
    }
}
