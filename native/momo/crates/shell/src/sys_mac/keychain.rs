// Verified on macOS 15 and 26 runners by the update move (scripts/shell-move/move-mac.sh, shell-batch-checks tauri-move).
//! Electron's `safeStorage` key on macOS: the login keychain's generic password the app's Chromium (OSCrypt) made.
//! Reading it can prompt the person and fails on a locked or denied keychain, so the shell never reads it at launch:
//! Node's shim runs the shell once as `--keychain-key <userData>` when a secret is first needed (`cli`).
//!
//! Service and account, as the released Electron app (v0.131.0, Electron 36) writes them: service `momo Safe
//! Storage`, account `momo Key` (`app_name + " Key"`). Observed in the item the released app made on the macOS move
//! check (16 Nov 2026, run 43853143147): reading account `momo` instead found nothing, so a second item with a new
//! password was made and the stored token no longer decrypted.
//! - Chromium `components/os_crypt/sync/keychain_password_mac.mm`: `KeychainPassword::GetPassword` calls
//!   `FindGenericPassword(GetServiceName(), GetAccountName())` and returns the item's data bytes as they are (a base64
//!   string of 16 random bytes, made by `AddRandomPasswordToKeychain` when the item is missing); `os_crypt_mac.mm`
//!   `DeriveKey` feeds exactly those bytes to PBKDF2-HMAC-SHA1 (salt "saltysalt", 1003 rounds), which is
//!   `migrate/safe_storage/cipher.rs` in this shell.
use std::path::Path;
use std::sync::Mutex;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use security_framework::os::macos::keychain::SecKeychain;
use security_framework::passwords::{get_generic_password, set_generic_password};
use serde_json::{Value, json};

// SecKeychain's interaction setting is process-wide. A guard must restore the
// previous state before another operation can start, including the migration CLI.
static INTERACTION: Mutex<()> = Mutex::new(());

const SERVICE: &str = "momo Safe Storage";
const ACCOUNT: &str = "momo Key";

// OSStatus codes worth naming to the person.
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;
const ERR_SEC_USER_CANCELED: i32 = -128;
const ERR_SEC_AUTH_FAILED: i32 = -25293;
const ERR_SEC_INTERACTION_NOT_ALLOWED: i32 = -25308;

/// What the one-shot answers when a read would show a keychain dialog (the item's access list does not include this
/// process, the keychain is locked): the shim keys on this exact string and asks the person to enter the secret again.
pub const WOULD_ASK: &str = "keychain-would-ask";

/// Chromium's `AddRandomPasswordToKeychain`: 16 random bytes as base64, the password OSCrypt derives its key from.
fn make_item() -> Result<Vec<u8>, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|e| format!("no random bytes for a new keychain item: {e}"))?;
    let password = STANDARD.encode(bytes).into_bytes();
    set_generic_password(SERVICE, ACCOUNT, &password)
        .map_err(|e| format!("creating the keychain item \"{SERVICE}\" failed: {e}"))?;
    Ok(password)
}

fn without_user_interaction<G, E: std::fmt::Display>(
    disabled: Result<G, E>,
    read: impl FnOnce() -> Value,
) -> Value {
    let _guard = match disabled {
        Ok(guard) => guard,
        Err(error) => {
            return json!({
                "unavailable": format!("keychain interaction could not be disabled: {error}")
            });
        }
    };
    read()
}

/// `{"kind":"mac-v10","password":"<base64>"}` (the item's password bytes) or `{"unavailable":"<why>"}`. The profile
/// folder is not needed: macOS keeps the key in the keychain, not beside the profile. User interaction is switched off
/// for the read, so a read that would show a dialog fails with `errSecInteractionNotAllowed` and answers
/// `unavailable: "keychain-would-ask"`: no dialog is ever shown by this process. A missing item is created, as
/// Chromium's OSCrypt does (creating one never asks).
pub fn key_json(_user_data: &Path) -> Value {
    let Ok(_interaction) = INTERACTION.lock() else {
        return json!({"unavailable": WOULD_ASK});
    };
    without_user_interaction(SecKeychain::disable_user_interaction(), || {
        let found = match get_generic_password(SERVICE, ACCOUNT) {
            Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => make_item().map_err(Err),
            Ok(password) => Ok(password),
            Err(error) => Err(Ok(error)),
        };
        match found {
            Ok(password) => json!({ "kind": "mac-v10", "password": STANDARD.encode(password) }),
            Err(Err(why)) => json!({ "unavailable": why }),
            Err(Ok(error)) => {
                let why = match error.code() {
                    ERR_SEC_INTERACTION_NOT_ALLOWED | ERR_SEC_AUTH_FAILED => WOULD_ASK.to_string(),
                    ERR_SEC_USER_CANCELED => {
                        format!("access to the keychain item \"{SERVICE}\" was denied")
                    }
                    code => format!(
                        "reading the keychain item \"{SERVICE}\" failed: {error} (OSStatus {code})"
                    ),
                };
                json!({ "unavailable": why })
            }
        }
    })
}

/// The one-shot mode: `args` (the process's arguments without the executable) is `["--keychain-key", "<userData>"]` →
/// prints `key_json` as one JSON line on stdout and answers `Some(0)`; anything else answers `None` and the shell
/// starts as usual. Runs before any window, logging, the single-instance listener and Node.
pub fn cli(args: &[String]) -> Option<i32> {
    match args {
        [flag, user_data] if flag == "--keychain-key" => {
            println!("{}", key_json(Path::new(user_data)));
            Some(0)
        }
        _ => None,
    }
}

/// A separate Keychain identity for Preview. Neither the migration CLI nor Chromium's
/// Safe Storage item has access to it. A denied read never creates a replacement.
pub(crate) fn preview_key(account: &str, create: bool) -> Option<[u8; 32]> {
    const PREVIEW_SERVICE: &str = "Momo Preview Vault";
    let _interaction = INTERACTION.lock().ok()?;
    let _guard = SecKeychain::disable_user_interaction().ok()?;
    match get_generic_password(PREVIEW_SERVICE, account) {
        Ok(bytes) => bytes.try_into().ok(),
        Err(error) if create && error.code() == ERR_SEC_ITEM_NOT_FOUND => {
            let mut key = [0; 32];
            getrandom::fill(&mut key).ok()?;
            set_generic_password(PREVIEW_SERVICE, account, &key).ok()?;
            Some(key)
        }
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn failed_interaction_control_never_accesses_the_keychain() {
        let accessed = Cell::new(false);
        let result = without_user_interaction(Err::<(), _>("refused"), || {
            accessed.set(true);
            json!({ "kind": "mac-v10" })
        });
        assert_eq!(
            result,
            json!({ "unavailable": "keychain interaction could not be disabled: refused" })
        );
        assert!(!accessed.get());
    }

    #[test]
    fn interaction_control_lives_through_the_read_and_is_restored_afterward() {
        struct Guard<'a>(&'a Cell<bool>);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let disabled = Cell::new(true);
        let result = without_user_interaction(Ok::<_, &str>(Guard(&disabled)), || {
            assert!(disabled.get());
            json!({ "unavailable": WOULD_ASK })
        });
        assert_eq!(result, json!({ "unavailable": WOULD_ASK }));
        assert!(!disabled.get());
    }
}
