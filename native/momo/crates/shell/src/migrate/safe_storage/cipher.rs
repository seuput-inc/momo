//! Chromium's OSCrypt v10 formats. This module has no access to a platform keystore.

use std::io::{Read, Write};

use aes_gcm::aead::{Aead, KeyInit};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

const V10: &[u8] = b"v10";
const NOT_V10: &str = "not a v10 value";
const MAC_IV: [u8; 16] = [b' '; 16];

/// Windows OSCrypt `v10`: nonce(12) + ciphertext + tag(16).
pub(super) fn decrypt_v10_gcm(key: &[u8], blob: &[u8]) -> Result<Vec<u8>, &'static str> {
    let body = blob.strip_prefix(V10).ok_or(NOT_V10)?;
    let (nonce, ciphertext) = body
        .split_first_chunk::<12>()
        .filter(|(_, ciphertext)| ciphertext.len() >= 16)
        .ok_or("a v10 value too short to hold a nonce and a tag")?;
    let cipher = aes_gcm::Aes256Gcm::new_from_slice(key).map_err(|_| "the key is not 32 bytes")?;
    cipher
        .decrypt(nonce.into(), ciphertext)
        .map_err(|_| "AES-GCM authentication failed")
}

/// macOS: the AES-128 key the keychain password makes.
fn mac_key(password: &[u8]) -> [u8; 16] {
    let mut key = [0u8; 16];
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, b"saltysalt", 1003, &mut key);
    key
}

/// macOS OSCrypt `v10`: AES-128-CBC, PKCS7, IV of 16 spaces.
fn decrypt_v10_cbc(password: &[u8], blob: &[u8]) -> Result<Vec<u8>, &'static str> {
    use aes::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};
    let body = blob.strip_prefix(V10).ok_or(NOT_V10)?;
    let key = mac_key(password);
    cbc::Decryptor::<aes::Aes128>::new(&key.into(), &MAC_IV.into())
        .decrypt_padded_vec::<Pkcs7>(body)
        .map_err(|_| "AES-CBC decryption failed")
}

/// A single operation with the already resolved key. The first stdin line is its base64;
/// the remaining bytes are the input, and stdout carries only the result, including an empty plaintext.
pub fn cli(args: &[String]) -> Option<i32> {
    if args.first().map(String::as_str) != Some("--safe-storage") {
        return None;
    }
    let [_, kind, operation] = args else {
        return Some(1);
    };
    // Never print child diagnostics: input and output can both contain private material.
    Some(match cipher_stdio(kind, operation) {
        Ok(()) => 0,
        Err(NOT_V10) => 2,
        Err(_) => 1,
    })
}

fn cipher_stdio(kind: &str, operation: &str) -> Result<(), &'static str> {
    let mut input = Vec::new();
    std::io::stdin()
        .lock()
        .read_to_end(&mut input)
        .map_err(|_| "read failed")?;
    let split = input
        .iter()
        .position(|b| *b == b'\n')
        .ok_or("missing key")?;
    let key = STANDARD
        .decode(&input[..split])
        .map_err(|_| "invalid key")?;
    let data = &input[split + 1..];
    let result = match (kind, operation) {
        ("win-v10", "decrypt") => decrypt_v10_gcm(&key, data)?,
        ("mac-v10", "decrypt") => decrypt_v10_cbc(&key, data)?,
        ("win-v10", "encrypt") => {
            let mut nonce = [0u8; 12];
            getrandom::fill(&mut nonce).map_err(|_| "random nonce failed")?;
            let cipher = aes_gcm::Aes256Gcm::new_from_slice(&key).map_err(|_| "invalid key")?;
            let sealed = cipher
                .encrypt((&nonce).into(), data)
                .map_err(|_| "encryption failed")?;
            [V10, &nonce, &sealed].concat()
        }
        ("mac-v10", "encrypt") => {
            use aes::cipher::{BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
            let cipher = cbc::Encryptor::<aes::Aes128>::new(&mac_key(&key).into(), &MAC_IV.into());
            [V10, &cipher.encrypt_padded_vec::<Pkcs7>(data)].concat()
        }
        _ => return Err("invalid operation"),
    };
    std::io::stdout()
        .lock()
        .write_all(&result)
        .map_err(|_| "write failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    // Vectors made with the original Node shim's createCipheriv: `bun` over key 0x01..0x20, nonce 0xa0.., text
    // "ghp_exampletoken-값".
    const GCM_KEY: &str = "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20";
    const GCM_BLOB: &str = "763130a0a1a2a3a4a5a6a7a8a9aaabdeb94d3998cd3b690f62c71f9eee45ea7a3d008bf602fb90a0659c96f955551307ad9271";
    const CBC_PASSWORD: &str = "5a6d3976596d4679596d463663585634"; // "Zm9vYmFyYmF6cXV4"
    const CBC_KEY: &str = "86d5ab176688dfd7718e471bb343e1d1";
    const CBC_BLOB: &str = "76313000544ab0e4d1a84dc8a082edb25eaf9936ff88e15bd0e00893e2c1b55861b991";

    #[test]
    fn a_windows_v10_value_from_node_crypto_reads() {
        assert_eq!(
            decrypt_v10_gcm(&hex(GCM_KEY), &hex(GCM_BLOB)).unwrap(),
            "ghp_exampletoken-값".as_bytes()
        );
    }

    #[test]
    fn a_tampered_or_foreign_windows_value_is_refused() {
        let key = hex(GCM_KEY);
        let mut blob = hex(GCM_BLOB);
        *blob.last_mut().unwrap() ^= 1;
        assert_eq!(
            decrypt_v10_gcm(&key, &blob),
            Err("AES-GCM authentication failed")
        );
        assert_eq!(decrypt_v10_gcm(&key, b"v11abc"), Err(NOT_V10));
        assert!(
            decrypt_v10_gcm(&key, b"v10short")
                .unwrap_err()
                .contains("too short")
        );
        assert_eq!(
            decrypt_v10_gcm(&[1; 16], &hex(GCM_BLOB)),
            Err("the key is not 32 bytes")
        );
    }

    #[test]
    fn the_mac_key_and_a_mac_v10_value_from_node_crypto_read() {
        assert_eq!(mac_key(&hex(CBC_PASSWORD)).to_vec(), hex(CBC_KEY));
        assert_eq!(
            decrypt_v10_cbc(&hex(CBC_PASSWORD), &hex(CBC_BLOB)).unwrap(),
            "smtp-password-ü".as_bytes()
        );
        assert!(decrypt_v10_cbc(b"another password", &hex(CBC_BLOB)).is_err());
    }
}
