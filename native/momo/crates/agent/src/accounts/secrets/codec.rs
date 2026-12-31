//! Shared by SecretVault and the Preview host. The host supplies a separate OS-managed
//! key and authenticates the record's identity. Account files keep their v1 wire format.
use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

const SECRET_HEADER: &[u8] = b"MOMO_SEC_V1\0";
pub(super) const NONCE_LEN: usize = 12;
pub(super) const KEY_LEN: usize = 32;

pub(super) fn seal(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    binding: &[u8],
    secret: &str,
) -> Result<Vec<u8>, &'static str> {
    let cipher =
        Aes256Gcm::new_from_slice(key).map_err(|_| "vault cipher initialization failed")?;
    let ciphertext = cipher
        .encrypt(
            nonce.into(),
            Payload {
                msg: secret.as_bytes(),
                aad: binding,
            },
        )
        .map_err(|_| "vault secret encryption failed")?;
    Ok([SECRET_HEADER, nonce, &ciphertext].concat())
}

pub(super) fn open(
    key: &[u8; KEY_LEN],
    binding: &[u8],
    blob: &[u8],
) -> Result<String, &'static str> {
    let body = blob
        .strip_prefix(SECRET_HEADER)
        .ok_or("corrupt vault secret header")?;
    let (nonce, ciphertext) = body
        .split_first_chunk::<NONCE_LEN>()
        .filter(|(_, ciphertext)| ciphertext.len() >= 16)
        .ok_or("corrupt vault secret payload")?;
    let cipher =
        Aes256Gcm::new_from_slice(key).map_err(|_| "vault cipher initialization failed")?;
    let plaintext = cipher
        .decrypt(
            nonce.into(),
            Payload {
                msg: ciphertext,
                aad: binding,
            },
        )
        .map_err(|_| "vault secret decryption failed")?;
    String::from_utf8(plaintext).map_err(|_| "vault secret is not valid UTF-8")
}

/// Create only. Sync a private sibling before publishing it, never replacing a concurrent
/// winner. A collision opening the temporary file must not remove someone else's file.
pub(super) fn publish_new(path: &Path, tmp: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(tmp)?;
    let publish = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::hard_link(tmp, path)
    })();
    let _ = fs::remove_file(tmp);
    publish
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_account_files_keep_their_authenticated_v1_layout() {
        let key = [3; KEY_LEN];
        let nonce = [4; NONCE_LEN];
        let record = "synthetic-account";
        let ciphertext = Aes256Gcm::new_from_slice(&key)
            .unwrap()
            .encrypt((&nonce).into(), record.as_bytes())
            .unwrap();
        let legacy = [b"MOMO_SEC_V1\0".as_slice(), &nonce, &ciphertext].concat();
        assert!(open(&key, &[], &legacy).is_ok_and(|v| v == record));
        assert!(seal(&key, &nonce, &[], record).is_ok_and(|v| v == legacy));
        assert!(open(&key, b"preview-v1", &legacy).is_err());
    }

    #[test]
    fn preview_ciphertexts_cannot_be_swapped_between_references_or_profiles() {
        let key = [1; KEY_LEN];
        let binding = b"profile-a/one";
        let record = "synthetic-test-record";
        let blob = seal(&key, &[2; NONCE_LEN], binding, record).unwrap();
        assert!(open(&key, binding, &blob).is_ok_and(|v| v == record));
        for wrong in [b"profile-a/two".as_slice(), b"profile-b/one", b""] {
            assert!(open(&key, wrong, &blob).is_err());
        }
    }
}
