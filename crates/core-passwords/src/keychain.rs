//! The macOS keychain key store.

use security_framework::passwords::{get_generic_password, set_generic_password};

use crate::{KEY_LEN, KEYCHAIN_ACCOUNT, KEYCHAIN_SERVICE, Key, KeyStore, PasswordError};

/// `errSecItemNotFound`: the keychain has no such item yet.
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25_300;

/// Keeps the password key as one generic keychain item
/// ([`KEYCHAIN_SERVICE`], [`KEYCHAIN_ACCOUNT`]). The first use creates a random
/// key; macOS may ask the user once to allow access.
#[derive(Debug, Default)]
pub struct KeychainKeyStore;

impl KeychainKeyStore {
    /// A store for the app's keychain item. Nothing is read until the key is needed.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl KeyStore for KeychainKeyStore {
    fn load_or_create_key(&self) -> Result<Key, PasswordError> {
        match get_generic_password(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT) {
            Ok(bytes) => {
                let bytes: [u8; KEY_LEN] = bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| PasswordError::BadKey)?;
                Ok(Key::from_bytes(bytes))
            }
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => {
                let key = Key::generate()?;
                set_generic_password(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT, key.as_bytes())
                    .map_err(|e| PasswordError::KeyStore(e.to_string()))?;
                Ok(key)
            }
            Err(e) => Err(PasswordError::KeyStore(e.to_string())),
        }
    }
}
