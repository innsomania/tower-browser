//! The macOS keychain key store.

use security_framework::passwords::{get_generic_password, set_generic_password};

use crate::{Key, KeyItems, KeyStore, PasswordError, load_or_create_key_in};

/// `errSecItemNotFound`: the keychain has no such item yet.
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25_300;

/// Keeps the password key as one generic keychain item
/// ([`KEYCHAIN_SERVICE`](crate::KEYCHAIN_SERVICE),
/// [`KEYCHAIN_ACCOUNT`](crate::KEYCHAIN_ACCOUNT)). The first use copies the key
/// from before the product rename, or creates a random key if there is none
/// (see [`load_or_create_key_in`]); macOS may ask the user to allow access.
#[derive(Debug, Default)]
pub struct KeychainKeyStore;

impl KeychainKeyStore {
    /// A store for the app's keychain item. Nothing is read until the key is needed.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

/// The real macOS keychain.
struct MacKeychain;

impl KeyItems for MacKeychain {
    fn read(&mut self, service: &str, account: &str) -> Result<Option<Vec<u8>>, PasswordError> {
        match get_generic_password(service, account) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(e) => Err(PasswordError::KeyStore(e.to_string())),
        }
    }

    fn write(&mut self, service: &str, account: &str, bytes: &[u8]) -> Result<(), PasswordError> {
        set_generic_password(service, account, bytes)
            .map_err(|e| PasswordError::KeyStore(e.to_string()))
    }
}

impl KeyStore for KeychainKeyStore {
    fn load_or_create_key(&self) -> Result<Key, PasswordError> {
        load_or_create_key_in(&mut MacKeychain)
    }
}
