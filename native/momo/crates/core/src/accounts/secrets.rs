//! Encrypted per-account secret vault (`0600` files inside `0700` `<userData>/accounts/.vault/`).
//!
//! - Uses AES-256-GCM authenticated encryption with a random 12-byte nonce per write.
//! - On Windows, the 32-byte vault master key is wrapped via Windows DPAPI (`CryptProtectData` with
//!   `CRYPTPROTECT_UI_FORBIDDEN`, zero interactive prompts) so secrets are bound to the OS user.
//! - On macOS/Linux, the 32-byte vault master key is stored with strict `0600` permissions inside
//!   the `0700` vault directory (never triggering macOS Keychain prompts).
//! - Secrets are NEVER stored in `accounts.json` and NEVER echoed in errors or `Debug` output.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};

use crate::disk::tree::write_atomic_if;

const VAULT_DIR_NAME: &str = ".vault";
const KEY_FILE_NAME: &str = "master.key";
const KEY_HEADER_DPAPI: &[u8] = b"MOMO_VAULT_DPAPI_V1\0";
const KEY_HEADER_RAW: &[u8] = b"MOMO_VAULT_KEY_V1\0";
const SECRET_HEADER: &[u8] = b"MOMO_SEC_V1\0";
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;

/// Encrypted secret vault rooted under `<userData>/accounts/.vault`.
#[derive(Debug, Clone)]
pub struct SecretVault {
    user_data: PathBuf,
    vault_dir: PathBuf,
}

impl SecretVault {
    pub fn in_user_data(user_data: &Path) -> Self {
        Self {
            user_data: user_data.to_path_buf(),
            vault_dir: user_data.join("accounts").join(VAULT_DIR_NAME),
        }
    }

    pub fn vault_dir(&self) -> &Path {
        &self.vault_dir
    }

    /// Validates that `secret_ref` is a safe flat identifier (rejects traversal, separators, NUL/CR/LF).
    pub fn validate_secret_ref(secret_ref: &str) -> Result<(), String> {
        if secret_ref.is_empty() || secret_ref.len() > 128 {
            return Err("invalid secret reference length".to_owned());
        }
        if !secret_ref
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err("secret reference contains forbidden characters".to_owned());
        }
        Ok(())
    }

    fn secret_path(&self, secret_ref: &str) -> Result<PathBuf, String> {
        Self::validate_secret_ref(secret_ref)?;
        Ok(self.vault_dir.join(format!("{secret_ref}.enc")))
    }

    fn key_path(&self) -> PathBuf {
        self.vault_dir.join(KEY_FILE_NAME)
    }

    /// Verifies that `<userData>/accounts` and `<userData>/accounts/.vault` contain no symlinks
    /// and remain strictly contained under `<userData>/accounts` BEFORE any read or write.
    fn verify_vault_ancestors(&self) -> Result<(), String> {
        super::store::verify_no_symlink_escape(&self.user_data, &self.vault_dir)?;
        if let Ok(meta) = fs::symlink_metadata(&self.vault_dir) {
            if meta.file_type().is_symlink() {
                return Err("refusing to use symlinked vault directory".to_owned());
            }
            if !meta.is_dir() {
                return Err("vault path exists and is not a directory".to_owned());
            }
        }
        Ok(())
    }

    fn ensure_vault_dir(&self) -> Result<(), String> {
        self.verify_vault_ancestors()?;
        if let Ok(meta) = fs::symlink_metadata(&self.vault_dir) {
            if meta.file_type().is_symlink() {
                return Err("refusing to use symlinked vault directory".to_owned());
            }
            if !meta.is_dir() {
                return Err("vault path exists and is not a directory".to_owned());
            }
            return Ok(());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder
                .create(&self.vault_dir)
                .map_err(|err| format!("failed to create vault directory: {err}"))?;
        }
        #[cfg(not(unix))]
        {
            fs::create_dir_all(&self.vault_dir)
                .map_err(|err| format!("failed to create vault directory: {err}"))?;
        }
        self.verify_vault_ancestors()
    }

    fn load_or_create_key(&self) -> Result<[u8; KEY_LEN], String> {
        self.verify_vault_ancestors()?;
        let path = self.key_path();
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.file_type().is_symlink()
        {
            return Err("refusing to follow symlinked vault master key".to_owned());
        }
        match fs::read(&path) {
            Ok(bytes) => return decode_master_key(&bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            // Fail closed on permission / I/O errors — NEVER regenerate over an unreadable existing key!
            Err(err) => {
                return Err(format!(
                    "failed to read vault master key (refusing to overwrite): {err}"
                ));
            }
        }

        self.ensure_vault_dir()?;

        let mut raw_key = [0u8; KEY_LEN];
        crate::sys::random(&mut raw_key)
            .map_err(|err| format!("failed to generate vault master key: {err}"))?;
        let encoded = encode_master_key(&raw_key)?;

        // Write the fully encoded master key to a unique `0600` sibling temp file and sync_all
        // BEFORE atomically publishing to `master.key` via `hard_link`. That guarantees:
        // 1. Concurrent readers NEVER observe an empty or partially-written `master.key`.
        // 2. Mid-write failures NEVER leave a corrupt `master.key` behind.
        // 3. Concurrent first-run creators NEVER overwrite an existing `master.key` (`AlreadyExists`).
        let mut nonce = [0u8; 8];
        crate::sys::random(&mut nonce)
            .map_err(|err| format!("failed to generate temp master key name: {err}"))?;
        let tmp_path = self
            .vault_dir
            .join(format!(".{KEY_FILE_NAME}.{}.tmp", crate::hex(&nonce)));

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let write_result = (|| -> Result<(), String> {
            let mut file = opts
                .open(&tmp_path)
                .map_err(|err| format!("failed to create temp vault master key: {err}"))?;
            file.write_all(&encoded)
                .map_err(|err| format!("failed to write temp vault master key: {err}"))?;
            file.sync_all()
                .map_err(|err| format!("failed to sync temp vault master key: {err}"))?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }

        let publish = fs::hard_link(&tmp_path, &path);
        let _ = fs::remove_file(&tmp_path);

        match publish {
            Ok(()) => Ok(raw_key),
            // Concurrent first-run race: another caller atomically published `master.key` first.
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                self.verify_vault_ancestors()?;
                if let Ok(meta) = fs::symlink_metadata(&path)
                    && meta.file_type().is_symlink()
                {
                    return Err("refusing to follow symlinked vault master key".to_owned());
                }
                let bytes = fs::read(&path).map_err(|read_err| {
                    format!("failed to read concurrently created vault master key: {read_err}")
                })?;
                decode_master_key(&bytes)
            }
            Err(err) => Err(format!("failed to publish vault master key: {err}")),
        }
    }

    fn load_existing_key(&self) -> Result<Option<[u8; KEY_LEN]>, String> {
        self.verify_vault_ancestors()?;
        let path = self.key_path();
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.file_type().is_symlink()
        {
            return Err("refusing to follow symlinked vault master key".to_owned());
        }
        match fs::read(&path) {
            Ok(bytes) => decode_master_key(&bytes).map(Some),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(format!("failed to read vault master key: {err}")),
        }
    }

    /// Encrypts and atomically persists `secret` under `secret_ref` with `0600` file permissions.
    pub fn store(&self, secret_ref: &str, secret: &str) -> Result<(), String> {
        self.verify_vault_ancestors()?;
        let path = self.secret_path(secret_ref)?;
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.file_type().is_symlink()
        {
            return Err("refusing to overwrite symlinked vault secret".to_owned());
        }
        let key = self.load_or_create_key()?;
        let cipher = Aes256Gcm::new_from_slice(&key)
            .map_err(|_| "vault cipher initialization failed".to_owned())?;
        let mut nonce_bytes = [0u8; NONCE_LEN];
        crate::sys::random(&mut nonce_bytes)
            .map_err(|err| format!("failed to generate encryption nonce: {err}"))?;
        let nonce = Nonce::from(nonce_bytes);
        let ciphertext = cipher
            .encrypt(&nonce, secret.as_bytes())
            .map_err(|_| "vault secret encryption failed".to_owned())?;
        let mut blob = Vec::with_capacity(SECRET_HEADER.len() + NONCE_LEN + ciphertext.len());
        blob.extend_from_slice(SECRET_HEADER);
        blob.extend_from_slice(&nonce_bytes);
        blob.extend_from_slice(&ciphertext);
        write_atomic_if(&path, &blob, Some(0o600), 0o700, &|| true)
            .map_err(|fault| format!("failed to persist encrypted secret: {}", fault.message))?;
        Ok(())
    }

    /// Reads and decrypts the secret for `secret_ref`, returning `Ok(None)` when absent.
    pub fn load(&self, secret_ref: &str) -> Result<Option<String>, String> {
        self.verify_vault_ancestors()?;
        let path = self.secret_path(secret_ref)?;
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.file_type().is_symlink()
        {
            return Err("refusing to follow symlinked vault secret".to_owned());
        }
        let blob = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("failed to read encrypted secret: {err}")),
        };
        let Some(key) = self.load_existing_key()? else {
            return Err("vault master key missing".to_owned());
        };
        let body = blob
            .strip_prefix(SECRET_HEADER)
            .ok_or_else(|| "corrupt vault secret header".to_owned())?;
        if body.len() < NONCE_LEN + 16 {
            return Err("corrupt vault secret payload".to_owned());
        }
        let (nonce_slice, ciphertext) = body.split_at(NONCE_LEN);
        let nonce_arr: [u8; NONCE_LEN] = nonce_slice
            .try_into()
            .map_err(|_| "corrupt vault nonce".to_owned())?;
        let cipher = Aes256Gcm::new_from_slice(&key)
            .map_err(|_| "vault cipher initialization failed".to_owned())?;
        let plaintext = cipher
            .decrypt(&Nonce::from(nonce_arr), ciphertext)
            .map_err(|_| "vault secret decryption failed".to_owned())?;
        String::from_utf8(plaintext)
            .map(Some)
            .map_err(|_| "vault secret is not valid UTF-8".to_owned())
    }

    /// Returns `true` when an encrypted secret file exists and decrypts cleanly for `secret_ref`.
    pub fn has_secret(&self, secret_ref: &str) -> bool {
        self.load(secret_ref)
            .ok()
            .flatten()
            .is_some_and(|s| !s.trim().is_empty())
    }

    /// Removes the encrypted secret file for `secret_ref` (no-op if already absent).
    pub fn remove(&self, secret_ref: &str) -> Result<(), String> {
        self.verify_vault_ancestors()?;
        let path = self.secret_path(secret_ref)?;
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.file_type().is_symlink()
        {
            return Err("refusing to delete symlinked vault secret".to_owned());
        }
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(format!("failed to delete encrypted secret: {err}")),
        }
    }
}

fn encode_master_key(raw_key: &[u8; KEY_LEN]) -> Result<Vec<u8>, String> {
    #[cfg(windows)]
    {
        let wrapped = crate::sys::dpapi_protect(raw_key)?;
        let mut out = Vec::with_capacity(KEY_HEADER_DPAPI.len() + wrapped.len());
        out.extend_from_slice(KEY_HEADER_DPAPI);
        out.extend_from_slice(&wrapped);
        Ok(out)
    }
    #[cfg(not(windows))]
    {
        let mut out = Vec::with_capacity(KEY_HEADER_RAW.len() + KEY_LEN);
        out.extend_from_slice(KEY_HEADER_RAW);
        out.extend_from_slice(raw_key);
        Ok(out)
    }
}

fn decode_master_key(bytes: &[u8]) -> Result<[u8; KEY_LEN], String> {
    if let Some(wrapped) = bytes.strip_prefix(KEY_HEADER_DPAPI) {
        #[cfg(windows)]
        {
            let plain = crate::sys::dpapi_unprotect(wrapped)?;
            return plain
                .try_into()
                .map_err(|_| "DPAPI unwrapped master key has invalid length".to_owned());
        }
        #[cfg(not(windows))]
        {
            let _ = wrapped;
            return Err("DPAPI-wrapped vault key cannot be opened on this OS".to_owned());
        }
    }
    if let Some(raw) = bytes.strip_prefix(KEY_HEADER_RAW) {
        return raw
            .try_into()
            .map_err(|_| "vault master key has invalid length".to_owned());
    }
    Err("unrecognized vault master key format".to_owned())
}
