//! Signs the short-lived tokens Google and Apple take in place of a password (JSON Web Tokens).

use skutrix_books_core::{CoreError, CoreResult};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, RsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING, RSA_PKCS1_SHA256};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use serde_json::{json, Value};

pub(crate) enum Key {
    Rs256(RsaKeyPair),
    Es256(EcdsaKeyPair),
}

fn bad(what: &str) -> CoreError {
    // The key itself is never repeated.
    CoreError::Invalid(what.into())
}

/// The bytes inside a "PRIVATE KEY" block. The lines may have been run together when it was pasted.
fn unwrap_pem(pem: &str) -> CoreResult<Vec<u8>> {
    let inner = pem.split_once("-----BEGIN PRIVATE KEY-----").and_then(|(_, rest)| rest.split_once("-----END PRIVATE KEY-----")).map(|(inner, _)| inner);
    let Some(inner) = inner else { return Err(bad("the private key should be the whole block, from -----BEGIN PRIVATE KEY----- to -----END PRIVATE KEY-----")) };
    let packed: String = inner.chars().filter(|c| !c.is_whitespace()).collect();
    STANDARD.decode(packed).map_err(|_| bad("the private key is damaged; copy it again"))
}

impl Key {
    pub fn rsa(pem: &str) -> CoreResult<Key> {
        RsaKeyPair::from_pkcs8(&unwrap_pem(pem)?).map(Key::Rs256).map_err(|_| bad("the private key cannot be read; copy the whole file again"))
    }

    pub fn p256(pem: &str) -> CoreResult<Key> {
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &unwrap_pem(pem)?).map(Key::Es256).map_err(|_| bad("the private key cannot be read; copy the whole file again"))
    }

    /// `key_id` names the key to the service where it needs that.
    pub fn sign(&self, key_id: Option<&str>, claims: &Value) -> CoreResult<String> {
        let mut header = json!({ "typ": "JWT", "alg": match self { Key::Rs256(_) => "RS256", Key::Es256(_) => "ES256" } });
        if let Some(id) = key_id {
            header["kid"] = id.into();
        }
        let signed = format!("{}.{}", URL_SAFE_NO_PAD.encode(header.to_string()), URL_SAFE_NO_PAD.encode(claims.to_string()));
        let random = SystemRandom::new();
        let failed = |_| bad("the token could not be signed");
        let signature = match self {
            Key::Rs256(key) => {
                let mut out = vec![0; key.public_modulus_len()];
                key.sign(&RSA_PKCS1_SHA256, &random, signed.as_bytes(), &mut out).map_err(failed)?;
                out
            }
            Key::Es256(key) => key.sign(&random, signed.as_bytes()).map_err(failed)?.as_ref().to_vec(),
        };
        Ok(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }
}
