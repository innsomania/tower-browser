//! Encrypted password storage building blocks: the key, the sealed blob
//! format and the origin rules for saving and filling.
//!
//! Nothing here touches the disk or the network. A [`KeyStore`] hands out the
//! one 32-byte key ([`KeychainKeyStore`] keeps it in the macOS keychain,
//! [`MemoryKeyStore`] only in memory for tests and `--mock-keychain`);
//! [`seal`] and [`open`] encrypt a password with AES-256-GCM; [`origin_of`]
//! and [`form_action_matches`] decide which pages may save and receive a
//! password. Passwords and keys are never printed: the [`Key`] type redacts
//! its `Debug` output and wipes its bytes on drop.

use std::fmt;

use aes_gcm::aead::{Aead, Generate, Nonce};
use aes_gcm::{Aes256Gcm, KeyInit};
use thiserror::Error;
use url::Url;
use zeroize::Zeroize;

#[cfg(target_os = "macos")]
mod keychain;
#[cfg(target_os = "macos")]
pub use keychain::KeychainKeyStore;

/// Keychain service name of the password key.
pub const KEYCHAIN_SERVICE: &str = "Tower Safe Storage";

/// Keychain account name of the password key.
pub const KEYCHAIN_ACCOUNT: &str = "Tower";

/// Keychain service name from before the product rename; only read.
pub const LEGACY_KEYCHAIN_SERVICE: &str = "Oxira Safe Storage";

/// Keychain account name from before the product rename; only read.
pub const LEGACY_KEYCHAIN_ACCOUNT: &str = "Oxira";

/// Length of the key in bytes (AES-256).
pub const KEY_LEN: usize = 32;

/// Version byte at the start of every sealed blob.
const BLOB_VERSION: u8 = 1;

/// Length of the random nonce (96 bit).
const NONCE_LEN: usize = 12;

/// Errors of the password store.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum PasswordError {
    /// The system random source failed.
    #[error("random source failed: {0}")]
    Random(String),
    /// The key store could not read or write the key.
    #[error("key store: {0}")]
    KeyStore(String),
    /// The stored key does not have the expected length.
    #[error("stored key has the wrong length")]
    BadKey,
    /// The sealed blob is too short or has an unknown version.
    #[error("sealed password has an unknown format")]
    BadBlob,
    /// Wrong key or the blob was changed.
    #[error("sealed password could not be decrypted")]
    Decrypt,
}

/// The 32-byte password key. Wiped on drop; `Debug` shows nothing.
#[derive(Clone)]
pub struct Key([u8; KEY_LEN]);

impl Key {
    /// A key from raw bytes.
    #[must_use]
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// A new random key from the system random source.
    ///
    /// # Errors
    /// [`PasswordError::Random`] if the system random source fails.
    pub fn generate() -> Result<Self, PasswordError> {
        let key = aes_gcm::Key::<Aes256Gcm>::try_generate()
            .map_err(|e| PasswordError::Random(e.to_string()))?;
        let mut bytes = [0u8; KEY_LEN];
        bytes.copy_from_slice(key.as_slice());
        Ok(Self(bytes))
    }

    /// The raw bytes, for a key store that persists them.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(<redacted>)")
    }
}

/// Where the password key lives.
pub trait KeyStore: Send + Sync {
    /// The key, created and stored on first use.
    ///
    /// # Errors
    /// [`PasswordError`] if the key cannot be read, created or stored.
    fn load_or_create_key(&self) -> Result<Key, PasswordError>;
}

/// The generic password items of a keychain.
pub trait KeyItems {
    /// The bytes of an item, `None` if there is no such item.
    ///
    /// # Errors
    /// [`PasswordError::KeyStore`] if the keychain cannot be read.
    fn read(&mut self, service: &str, account: &str) -> Result<Option<Vec<u8>>, PasswordError>;

    /// Stores an item.
    ///
    /// # Errors
    /// [`PasswordError::KeyStore`] if the keychain cannot be written.
    fn write(&mut self, service: &str, account: &str, bytes: &[u8]) -> Result<(), PasswordError>;
}

/// Loads the password key from `items`: the current item; else the item from
/// before the product rename, whose same bytes are stored under the current
/// names (the old item is kept); else, only when neither exists, a new random
/// key. Any read error stops here, so a new key never replaces an old one.
///
/// # Errors
/// [`PasswordError::BadKey`] for a stored key of the wrong length (nothing is
/// written); otherwise the errors of [`KeyItems`] and [`Key::generate`].
pub fn load_or_create_key_in(items: &mut impl KeyItems) -> Result<Key, PasswordError> {
    if let Some(bytes) = items.read(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)? {
        return key_from_slice(&bytes);
    }
    let key = match items.read(LEGACY_KEYCHAIN_SERVICE, LEGACY_KEYCHAIN_ACCOUNT)? {
        Some(mut bytes) => {
            let key = key_from_slice(&bytes);
            bytes.zeroize();
            key?
        }
        None => Key::generate()?,
    };
    items.write(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT, key.as_bytes())?;
    Ok(key)
}

fn key_from_slice(bytes: &[u8]) -> Result<Key, PasswordError> {
    let bytes: [u8; KEY_LEN] = bytes.try_into().map_err(|_| PasswordError::BadKey)?;
    Ok(Key::from_bytes(bytes))
}

/// A key kept only in memory: a fresh random key for the life of the value.
/// It never touches the keychain; used by tests and `--mock-keychain`.
#[derive(Default)]
pub struct MemoryKeyStore {
    key: std::sync::Mutex<Option<Key>>,
}

impl MemoryKeyStore {
    /// An empty store; the key is made on the first call.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A store holding exactly `key` (tests of a wrong key).
    #[must_use]
    pub fn with_key(key: Key) -> Self {
        Self {
            key: std::sync::Mutex::new(Some(key)),
        }
    }
}

impl fmt::Debug for MemoryKeyStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MemoryKeyStore")
    }
}

impl KeyStore for MemoryKeyStore {
    fn load_or_create_key(&self) -> Result<Key, PasswordError> {
        let mut slot = self
            .key
            .lock()
            .map_err(|_| PasswordError::KeyStore("poisoned".to_owned()))?;
        if let Some(key) = slot.as_ref() {
            return Ok(key.clone());
        }
        let key = Key::generate()?;
        *slot = Some(key.clone());
        Ok(key)
    }
}

fn cipher(key: &Key) -> Aes256Gcm {
    Aes256Gcm::new(&aes_gcm::Key::<Aes256Gcm>::from(key.0))
}

/// Encrypts `plaintext`: AES-256-GCM with a fresh random 96-bit nonce. The
/// blob is the version byte, the nonce, then the ciphertext with its tag.
///
/// # Errors
/// [`PasswordError::Random`] if no nonce can be made; [`PasswordError::Decrypt`]
/// if the cipher refuses the input.
pub fn seal(key: &Key, plaintext: &[u8]) -> Result<Vec<u8>, PasswordError> {
    let nonce =
        Nonce::<Aes256Gcm>::try_generate().map_err(|e| PasswordError::Random(e.to_string()))?;
    let ciphertext = cipher(key)
        .encrypt(&nonce, plaintext)
        .map_err(|_| PasswordError::Decrypt)?;
    let mut blob = Vec::with_capacity(1 + NONCE_LEN + ciphertext.len());
    blob.push(BLOB_VERSION);
    blob.extend_from_slice(nonce.as_slice());
    blob.extend_from_slice(&ciphertext);
    Ok(blob)
}

/// Decrypts a blob made by [`seal`].
///
/// # Errors
/// [`PasswordError::BadBlob`] for a short blob or unknown version;
/// [`PasswordError::Decrypt`] for a wrong key or a changed blob.
pub fn open(key: &Key, blob: &[u8]) -> Result<Vec<u8>, PasswordError> {
    let (&version, rest) = blob.split_first().ok_or(PasswordError::BadBlob)?;
    if version != BLOB_VERSION || rest.len() < NONCE_LEN {
        return Err(PasswordError::BadBlob);
    }
    let (nonce, ciphertext) = rest.split_at(NONCE_LEN);
    let nonce = Nonce::<Aes256Gcm>::try_from(nonce).map_err(|_| PasswordError::BadBlob)?;
    cipher(key)
        .decrypt(&nonce, ciphertext)
        .map_err(|_| PasswordError::Decrypt)
}

/// The origin (`scheme://host[:port]`) a password belongs to, or `None` when
/// passwords must not be saved or filled there. Only `https` qualifies, and
/// `http` only for `localhost` and `127.0.0.1`; everything else (file, data,
/// about, other plain-`http` hosts, addresses without a host) gives `None`.
#[must_use]
pub fn origin_of(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    let host = url.host_str()?;
    match url.scheme() {
        "https" => {}
        "http" if host == "localhost" || host == "127.0.0.1" => {}
        _ => return None,
    }
    Some(match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    })
}

/// Whether a form posting to `action_url` may receive a password saved for
/// `origin`. An empty or relative action stays on the page's own origin and
/// matches; an absolute action must have exactly the same origin (and be a
/// fillable origin itself).
#[must_use]
pub fn form_action_matches(origin: &str, action_url: &str) -> bool {
    let Ok(base) = Url::parse(origin) else {
        return false;
    };
    let Ok(action) = base.join(action_url.trim()) else {
        return false;
    };
    origin_of(action.as_str()).is_some_and(|o| o == origin)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> Key {
        Key::generate().unwrap()
    }

    #[test]
    fn seal_open_round_trip() {
        let k = key();
        let blob = seal(&k, b"hunter2 \xc3\xa7").unwrap();
        assert_eq!(blob[0], BLOB_VERSION);
        assert_eq!(open(&k, &blob).unwrap(), b"hunter2 \xc3\xa7");
        assert_eq!(open(&k, &seal(&k, b"").unwrap()).unwrap(), b"");
    }

    #[test]
    fn blob_does_not_contain_plaintext() {
        let blob = seal(&key(), b"correct horse battery").unwrap();
        assert!(!blob.windows(7).any(|w| w == b"correct"));
    }

    #[test]
    fn wrong_key_fails() {
        let blob = seal(&key(), b"secret").unwrap();
        assert!(matches!(open(&key(), &blob), Err(PasswordError::Decrypt)));
    }

    #[test]
    fn tampered_blob_fails_everywhere() {
        let k = key();
        let blob = seal(&k, b"secret").unwrap();
        for i in 0..blob.len() {
            let mut bad = blob.clone();
            bad[i] ^= 1;
            assert!(open(&k, &bad).is_err(), "byte {i}");
        }
        assert!(matches!(open(&k, &[]), Err(PasswordError::BadBlob)));
        assert!(matches!(open(&k, &blob[..5]), Err(PasswordError::BadBlob)));
        assert!(open(&k, &blob[..blob.len() - 1]).is_err());
    }

    #[test]
    fn two_seals_of_the_same_text_differ() {
        let k = key();
        let a = seal(&k, b"same").unwrap();
        let b = seal(&k, b"same").unwrap();
        assert_ne!(a, b);
        assert_ne!(a[1..=NONCE_LEN], b[1..=NONCE_LEN]);
    }

    #[test]
    fn memory_store_returns_the_same_key() {
        let store = MemoryKeyStore::new();
        let a = store.load_or_create_key().unwrap();
        let b = store.load_or_create_key().unwrap();
        assert_eq!(a.as_bytes(), b.as_bytes());
        assert_ne!(
            a.as_bytes(),
            MemoryKeyStore::new()
                .load_or_create_key()
                .unwrap()
                .as_bytes()
        );
    }

    #[test]
    fn key_debug_is_redacted() {
        let k = Key::from_bytes([7; KEY_LEN]);
        assert_eq!(format!("{k:?}"), "Key(<redacted>)");
    }

    #[test]
    fn origin_of_cases() {
        assert_eq!(
            origin_of("https://Example.com/a?b#c").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            origin_of("https://example.com:8443/x").as_deref(),
            Some("https://example.com:8443")
        );
        assert_eq!(
            origin_of("https://example.com:443/x").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            origin_of("http://localhost:3000/").as_deref(),
            Some("http://localhost:3000")
        );
        assert_eq!(
            origin_of("http://127.0.0.1/").as_deref(),
            Some("http://127.0.0.1")
        );
        assert_eq!(origin_of("http://example.com/"), None);
        assert_eq!(origin_of("file:///tmp/a.html"), None);
        assert_eq!(origin_of("data:text/html,hi"), None);
        assert_eq!(origin_of("about:blank"), None);
        assert_eq!(origin_of("not a url"), None);
    }

    #[test]
    fn form_action_cases() {
        let o = "https://example.com";
        assert!(form_action_matches(o, ""));
        assert!(form_action_matches(o, "/login"));
        assert!(form_action_matches(o, "https://example.com/session"));
        assert!(!form_action_matches(o, "https://evil.test/steal"));
        assert!(!form_action_matches(o, "http://example.com/login"));
        assert!(!form_action_matches(o, "https://example.com:8443/login"));
        assert!(!form_action_matches(o, "javascript:void(0)"));
        assert!(!form_action_matches("nonsense", "/x"));
    }

    /// A keychain in memory.
    #[derive(Default)]
    struct FakeItems {
        items: Vec<(String, String, Vec<u8>)>,
        writes: usize,
        fail_read_of: Option<&'static str>,
    }

    impl FakeItems {
        fn with(service: &str, account: &str, bytes: &[u8]) -> Self {
            Self {
                items: vec![(service.to_owned(), account.to_owned(), bytes.to_vec())],
                ..Self::default()
            }
        }

        fn get(&self, service: &str, account: &str) -> Option<Vec<u8>> {
            self.items
                .iter()
                .find(|(s, a, _)| s == service && a == account)
                .map(|(_, _, b)| b.clone())
        }
    }

    impl KeyItems for FakeItems {
        fn read(&mut self, service: &str, account: &str) -> Result<Option<Vec<u8>>, PasswordError> {
            if self.fail_read_of == Some(service) {
                return Err(PasswordError::KeyStore("denied".to_owned()));
            }
            Ok(self.get(service, account))
        }

        fn write(
            &mut self,
            service: &str,
            account: &str,
            bytes: &[u8],
        ) -> Result<(), PasswordError> {
            self.writes += 1;
            self.items
                .push((service.to_owned(), account.to_owned(), bytes.to_vec()));
            Ok(())
        }
    }

    #[test]
    fn current_keychain_item_is_used() {
        let mut items = FakeItems::with(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT, &[7; KEY_LEN]);
        items.items.push((
            LEGACY_KEYCHAIN_SERVICE.to_owned(),
            LEGACY_KEYCHAIN_ACCOUNT.to_owned(),
            vec![9; KEY_LEN],
        ));
        let key = load_or_create_key_in(&mut items).unwrap();
        assert_eq!(key.as_bytes(), &[7; KEY_LEN]);
        assert_eq!(items.writes, 0);
    }

    #[test]
    fn legacy_keychain_item_is_copied_and_kept() {
        let old = [9; KEY_LEN];
        let mut items = FakeItems::with(LEGACY_KEYCHAIN_SERVICE, LEGACY_KEYCHAIN_ACCOUNT, &old);
        let key = load_or_create_key_in(&mut items).unwrap();
        assert_eq!(key.as_bytes(), &old);
        let new = items.get(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT).unwrap();
        assert_eq!(new, old);
        let kept = items.get(LEGACY_KEYCHAIN_SERVICE, LEGACY_KEYCHAIN_ACCOUNT);
        assert_eq!(kept.unwrap(), old);
        load_or_create_key_in(&mut items).unwrap();
        assert_eq!(items.writes, 1);
    }

    #[test]
    fn key_is_generated_only_without_any_item() {
        let mut items = FakeItems::default();
        let key = load_or_create_key_in(&mut items).unwrap();
        let stored = items.get(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT).unwrap();
        assert_eq!(stored, key.as_bytes());
        assert_eq!(items.writes, 1);
    }

    #[test]
    fn bad_length_key_writes_nothing() {
        for (service, account) in [
            (KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT),
            (LEGACY_KEYCHAIN_SERVICE, LEGACY_KEYCHAIN_ACCOUNT),
        ] {
            let mut items = FakeItems::with(service, account, b"short");
            assert!(matches!(
                load_or_create_key_in(&mut items),
                Err(PasswordError::BadKey)
            ));
            assert_eq!(items.writes, 0);
        }
    }

    #[test]
    fn unreadable_item_never_gets_a_new_key() {
        for service in [KEYCHAIN_SERVICE, LEGACY_KEYCHAIN_SERVICE] {
            let mut items = FakeItems {
                fail_read_of: Some(service),
                ..FakeItems::default()
            };
            assert!(matches!(
                load_or_create_key_in(&mut items),
                Err(PasswordError::KeyStore(_))
            ));
            assert_eq!(items.writes, 0);
        }
    }
}
