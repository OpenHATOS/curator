//! AES-256-GCM sealing of GitHub tokens at rest. The key is derived from the
//! App's client secret with HKDF-SHA256, so no extra secret is needed.

use aes_gcm::{Aes256Gcm, KeyInit, Nonce, aead::Aead};
use anyhow::{Result, anyhow};
use base64::{Engine, engine::general_purpose::STANDARD};
use hkdf::Hkdf;
use sha2::Sha256;

const HKDF_INFO: &[u8] = b"curator/github-token";
const NONCE_LEN: usize = 12;

/// Seals and opens GitHub tokens. The stored form is
/// `base64(nonce ‖ ciphertext)`.
pub struct Sealer {
    cipher: Aes256Gcm,
}

impl std::fmt::Debug for Sealer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sealer").finish_non_exhaustive()
    }
}

impl Sealer {
    /// Derive the sealing key from the client secret.
    ///
    /// # Panics
    ///
    /// Never: 32 bytes is a valid HKDF-SHA256 output length.
    #[must_use]
    pub fn new(client_secret: &str) -> Self {
        let hkdf = Hkdf::<Sha256>::new(None, client_secret.as_bytes());
        let mut key = aes_gcm::Key::<Aes256Gcm>::default();
        hkdf.expand(HKDF_INFO, key.as_mut_slice())
            .expect("32 bytes is a valid HKDF-SHA256 output length");
        Self {
            cipher: Aes256Gcm::new(&key),
        }
    }

    /// Encrypt `plain` under a fresh random nonce.
    ///
    /// # Panics
    ///
    /// Never: AES-GCM encryption of an in-memory string does not fail.
    #[must_use]
    pub fn seal(&self, plain: &str) -> String {
        let nonce: [u8; NONCE_LEN] = rand::random();
        let ciphertext = self
            .cipher
            .encrypt(&Nonce::from(nonce), plain.as_bytes())
            .expect("AES-GCM encryption of an in-memory string does not fail");
        let mut raw = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        raw.extend_from_slice(&nonce);
        raw.extend_from_slice(&ciphertext);
        STANDARD.encode(raw)
    }

    /// Decrypt a value made by [`Sealer::seal`] with the same secret.
    ///
    /// # Errors
    ///
    /// Returns an error if the value is malformed or was sealed with another
    /// key. The message never includes the value.
    pub fn open(&self, sealed: &str) -> Result<String> {
        let raw = STANDARD
            .decode(sealed)
            .map_err(|_| anyhow!("stored GitHub token is not base64"))?;
        if raw.len() < NONCE_LEN {
            return Err(anyhow!("stored GitHub token is too short"));
        }
        let (nonce, ciphertext) = raw.split_at(NONCE_LEN);
        let nonce: [u8; NONCE_LEN] = nonce
            .try_into()
            .map_err(|_| anyhow!("stored GitHub token is malformed"))?;
        let plain = self
            .cipher
            .decrypt(&Nonce::from(nonce), ciphertext)
            .map_err(|_| anyhow!("stored GitHub token cannot be decrypted"))?;
        String::from_utf8(plain).map_err(|_| anyhow!("stored GitHub token is not UTF-8"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_round_trips() {
        let sealer = Sealer::new("client-secret");
        let stored = sealer.seal("gho_example_token");
        assert!(!stored.contains("gho_example_token"));
        assert_eq!(sealer.open(&stored).unwrap(), "gho_example_token");
    }

    #[test]
    fn seal_stores_nonce_then_ciphertext() {
        let sealed = Sealer::new("client-secret").seal("abc");
        let raw = STANDARD.decode(sealed).unwrap();
        // 12-byte nonce, the plaintext, and the 16-byte GCM tag.
        assert_eq!(raw.len(), NONCE_LEN + 3 + 16);
    }

    #[test]
    fn seal_uses_a_fresh_nonce_each_time() {
        let sealer = Sealer::new("client-secret");
        assert_ne!(sealer.seal("same"), sealer.seal("same"));
    }

    #[test]
    fn open_with_other_secret_fails() {
        let sealed = Sealer::new("old-secret").seal("gho_example_token");
        let error = Sealer::new("new-secret")
            .open(&sealed)
            .expect_err("a rotated secret must not open the token");
        assert!(!format!("{error:#}").contains("gho_example_token"));
    }

    #[test]
    fn open_rejects_malformed_input() {
        let sealer = Sealer::new("client-secret");
        assert!(sealer.open("not base64 !!").is_err());
        assert!(sealer.open(&STANDARD.encode(b"short")).is_err());
    }
}
