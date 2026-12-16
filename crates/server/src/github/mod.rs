//! Sign-in with a GitHub App: the HTTP client, token sealing and PKCE.

pub mod client;
pub mod crypto;

pub use client::{Answer, Client, GithubUser, OrgRole, SSO_REASON, TokenPair};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::distr::{Alphanumeric, SampleString};
use sha2::{Digest, Sha256};

const VERIFIER_LEN: usize = 64;

/// A PKCE pair: a random `code_verifier` and its S256 `code_challenge`
/// (RFC 7636).
#[must_use]
pub fn pkce() -> (String, String) {
    let verifier = Alphanumeric.sample_string(&mut rand::rng(), VERIFIER_LEN);
    let challenge = challenge_for(&verifier);
    (verifier, challenge)
}

/// The S256 challenge of a verifier: base64url, without padding, of its
/// SHA-256 digest.
#[must_use]
pub fn challenge_for(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_is_s256_of_verifier() {
        // RFC 7636, appendix B.
        assert_eq!(
            challenge_for("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let (verifier, challenge) = pkce();
        assert_eq!(verifier.len(), VERIFIER_LEN);
        assert_eq!(challenge, challenge_for(&verifier));
        assert_ne!(pkce().0, verifier, "verifiers must be random");
    }
}
