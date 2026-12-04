//! Signed update manifest: format, signature check, file hash check, version compare.
//!
//! The manifest is a small plain-text list that names the newest version, the
//! lowest version that can update in place, and the files to download (the app
//! and optionally the engine package), each with its size and SHA-256.
//!
//! **Nothing is trusted before the signature check.** [`verify_manifest`]
//! checks the size cap, then the detached Ed25519 signature (`manifest.sig`,
//! `verify_strict`) against the trusted keys, and only then parses the bytes.
//! Unsigned or badly signed bytes are never parsed. Downloaded files are then
//! checked against the SHA-256 in the signed manifest with [`check_sha256`].
//!
//! The update server address ([`UPDATE_BASE_URL`]) and the trusted public keys
//! ([`TRUSTED_KEYS`]) live in this file only. The private signing key never
//! enters the repository; tests sign with a fixed seed built inside the test.
//!
//! The [`download`] module adds the network side: fetching the manifest and a
//! safe, resumable file download that moves a file into place only after its
//! SHA-256 matches. Everything else in this file is pure logic.

mod download;

pub use download::{build_client, download_file, fetch_manifest, fetch_manifest_from, final_name};

use std::io::Read;

use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};

/// Base address of the update server. Placeholder until the real domain exists.
pub const UPDATE_BASE_URL: &str = "https://updates.example.invalid/";

/// Trusted Ed25519 public keys (several allowed, for key rotation).
///
/// PLACEHOLDER: the single entry below is not a real key. It is replaced at
/// release by the M5c tool. No real private key ever goes in the repository.
pub const TRUSTED_KEYS: &[[u8; 32]] = &[[0u8; 32]];

/// A raw Ed25519 public key.
pub type PublicKey = [u8; 32];

/// Largest accepted manifest, in bytes.
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;
/// Largest accepted file size, in bytes (2 GiB).
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

const MAX_URL_BYTES: usize = 2048;

/// First line of every manifest written now.
pub const HEADER: &str = "tower-update 1";
/// First line of manifests from before the product rename; still accepted.
pub const LEGACY_HEADER: &str = "oxira-update 1";

/// Everything that can go wrong while checking an update.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    /// The manifest is larger than [`MAX_MANIFEST_BYTES`], or a file is larger
    /// than its manifest size or [`MAX_FILE_BYTES`].
    #[error("too large")]
    TooLarge,
    /// The signature text is not 128 lower-case hex characters.
    #[error("signature is not 128 lower-case hex characters")]
    BadSignatureEncoding,
    /// No trusted key accepts the signature.
    #[error("signature check failed")]
    BadSignature,
    /// The manifest text is invalid.
    #[error("invalid manifest: {0}")]
    Invalid(&'static str),
    /// A file's SHA-256 differs from the manifest.
    #[error("file hash does not match")]
    HashMismatch,
    /// Reading or writing a file failed.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// The HTTP client could not be built.
    #[error("http client error: {0}")]
    Client(String),
    /// The request failed or the connection broke.
    #[error("network error: {0}")]
    Network(String),
    /// The server answered with an unusable status.
    #[error("http status {0}")]
    Http(u16),
    /// The server's answer broke the rules (for example a wrong `Content-Range`).
    #[error("bad server response: {0}")]
    BadResponse(&'static str),
    /// The body ended before the full size; a `.part` file is kept for resume.
    #[error("download incomplete")]
    Incomplete,
}

/// A version `major.minor.patch`; ordering is numeric.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Parses `x.y.z` (digits only, no leading zeros, at most 9 digits each).
    pub fn parse(text: &str) -> Result<Self, UpdateError> {
        let bad = UpdateError::Invalid("bad version");
        let mut parts = text.split('.');
        let mut next = || -> Option<u32> {
            let p = parts.next()?;
            let ok = !p.is_empty()
                && p.len() <= 9
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p == "0" || !p.starts_with('0'));
            if ok { p.parse().ok() } else { None }
        };
        let (Some(major), Some(minor), Some(patch)) = (next(), next(), next()) else {
            return Err(bad);
        };
        if parts.next().is_some() {
            return Err(bad);
        }
        Ok(Self::new(major, minor, patch))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Release channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Stable,
    Beta,
}

/// What a downloadable file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    App,
    Engine,
}

/// One downloadable file named by the manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub kind: FileKind,
    pub url: String,
    pub size: u64,
    pub sha256: [u8; 32],
}

/// A parsed manifest. Only [`verify_manifest`] creates one from bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub channel: Channel,
    pub version: Version,
    pub min_version: Option<Version>,
    pub files: Vec<FileEntry>,
}

impl Manifest {
    /// True only when the manifest version is strictly higher than `current`.
    /// Equal or lower versions are "no update" (downgrade guard).
    pub fn is_newer_than(&self, current: &Version) -> bool {
        self.version > *current
    }

    /// True when `current` is below `min_version`, so an in-place update is
    /// not allowed and a full install is needed.
    pub fn requires_full_install(&self, current: &Version) -> bool {
        self.min_version.is_some_and(|min| *current < min)
    }

    /// The file entry of the given kind, if the manifest has one.
    pub fn file(&self, kind: FileKind) -> Option<&FileEntry> {
        self.files.iter().find(|f| f.kind == kind)
    }
}

/// Checks the detached signature over the exact manifest bytes against any of
/// `keys`, and only then parses the manifest.
pub fn verify_manifest(
    manifest: &[u8],
    sig_hex: &str,
    keys: &[PublicKey],
) -> Result<Manifest, UpdateError> {
    if manifest.len() > MAX_MANIFEST_BYTES {
        return Err(UpdateError::TooLarge);
    }
    let sig_bytes: [u8; 64] =
        decode_hex(sig_hex.trim_end_matches('\n')).ok_or(UpdateError::BadSignatureEncoding)?;
    let signature = Signature::from_bytes(&sig_bytes);
    let accepted = keys.iter().any(|key| {
        VerifyingKey::from_bytes(key).is_ok_and(|vk| vk.verify_strict(manifest, &signature).is_ok())
    });
    if !accepted {
        return Err(UpdateError::BadSignature);
    }
    parse_manifest(manifest)
}

/// Streams `reader` through SHA-256 and compares the whole digest.
pub fn check_sha256<R: Read>(mut reader: R, expected: &[u8; 32]) -> Result<(), UpdateError> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    let digest: [u8; 32] = hasher.finalize().into();
    if digest == *expected {
        Ok(())
    } else {
        Err(UpdateError::HashMismatch)
    }
}

/// Decodes exactly `N` bytes of lower-case hex; anything else is `None`.
fn decode_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let bytes = text.as_bytes();
    if bytes.len() != N * 2 {
        return None;
    }
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let mut out = [0u8; N];
    let (pairs, _) = bytes.as_chunks::<2>();
    for (slot, pair) in out.iter_mut().zip(pairs) {
        *slot = nibble(pair[0])? << 4 | nibble(pair[1])?;
    }
    Some(out)
}

/// Parses manifest text WITHOUT checking any signature.
///
/// For developer tools only (the release tool validates a manifest before it
/// signs it). Never use this on downloaded bytes: those must go through
/// [`verify_manifest`], which is the only path for untrusted input.
pub fn parse_unsigned(bytes: &[u8]) -> Result<Manifest, UpdateError> {
    parse_manifest(bytes)
}

/// Parses manifest text. Private: downloaded bytes must go through [`verify_manifest`].
fn parse_manifest(bytes: &[u8]) -> Result<Manifest, UpdateError> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(UpdateError::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| UpdateError::Invalid("not UTF-8"))?;
    if text.contains('\r') {
        return Err(UpdateError::Invalid("CR character"));
    }
    let body = text
        .strip_suffix('\n')
        .ok_or(UpdateError::Invalid("missing final newline"))?;
    let mut lines = body.split('\n');
    if !matches!(lines.next(), Some(HEADER | LEGACY_HEADER)) {
        return Err(UpdateError::Invalid("bad header"));
    }

    let mut channel = None;
    let mut version = None;
    let mut min_version = None;
    let mut files: Vec<FileEntry> = Vec::new();

    for line in lines {
        let fields: Vec<&str> = line.split(' ').collect();
        match fields.as_slice() {
            ["channel", value] => {
                let parsed = match *value {
                    "stable" => Channel::Stable,
                    "beta" => Channel::Beta,
                    _ => return Err(UpdateError::Invalid("unknown channel")),
                };
                set_once(&mut channel, parsed)?;
            }
            ["version", value] => set_once(&mut version, Version::parse(value)?)?,
            ["min_version", value] => set_once(&mut min_version, Version::parse(value)?)?,
            ["file", kind, url, size, sha] => {
                let kind = match *kind {
                    "app" => FileKind::App,
                    "engine" => FileKind::Engine,
                    _ => return Err(UpdateError::Invalid("unknown file kind")),
                };
                if files.iter().any(|f| f.kind == kind) {
                    return Err(UpdateError::Invalid("duplicate file kind"));
                }
                check_url(url)?;
                let size = parse_size(size)?;
                let sha256 = decode_hex::<32>(sha).ok_or(UpdateError::Invalid("bad sha256"))?;
                files.push(FileEntry {
                    kind,
                    url: (*url).to_string(),
                    size,
                    sha256,
                });
            }
            [key, ..] if matches!(*key, "channel" | "version" | "min_version" | "file") => {
                return Err(UpdateError::Invalid("wrong field count"));
            }
            _ => return Err(UpdateError::Invalid("unknown or empty line")),
        }
    }

    Ok(Manifest {
        channel: channel.ok_or(UpdateError::Invalid("missing channel"))?,
        version: version.ok_or(UpdateError::Invalid("missing version"))?,
        min_version,
        files: if files.is_empty() {
            return Err(UpdateError::Invalid("no file lines"));
        } else {
            files
        },
    })
}

fn set_once<T>(slot: &mut Option<T>, value: T) -> Result<(), UpdateError> {
    if slot.is_some() {
        return Err(UpdateError::Invalid("duplicate key"));
    }
    *slot = Some(value);
    Ok(())
}

fn parse_size(text: &str) -> Result<u64, UpdateError> {
    let ok = !text.is_empty() && text.len() <= 10 && text.bytes().all(|b| b.is_ascii_digit());
    let size: u64 =
        if ok { text.parse().ok() } else { None }.ok_or(UpdateError::Invalid("bad size"))?;
    if size == 0 || size > MAX_FILE_BYTES {
        return Err(UpdateError::Invalid("size out of range"));
    }
    Ok(size)
}

fn check_url(url: &str) -> Result<(), UpdateError> {
    let rest = url
        .strip_prefix("https://")
        .ok_or(UpdateError::Invalid("url is not https"))?;
    if url.len() > MAX_URL_BYTES || !url.bytes().all(|b| b.is_ascii_graphic()) || url.contains('\\')
    {
        return Err(UpdateError::Invalid("bad url characters"));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return Err(UpdateError::Invalid("url has no host"));
    }
    if authority.contains('@') {
        return Err(UpdateError::Invalid("url has user info"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use proptest::prelude::*;

    const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn public(seed: u8) -> PublicKey {
        key(seed).verifying_key().to_bytes()
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn sign(manifest: &str, seed: u8) -> String {
        hex(&key(seed).sign(manifest.as_bytes()).to_bytes())
    }

    fn good() -> String {
        format!(
            "tower-update 1\nchannel stable\nversion 1.4.2\nmin_version 1.0.0\n\
             file app https://updates.example.invalid/1.4.2/app.zip 123456789 {SHA_A}\n\
             file engine https://updates.example.invalid/cef/156.2.0/cef.zip 234567890 {SHA_A}\n"
        )
    }

    fn verify(text: &str) -> Result<Manifest, UpdateError> {
        verify_manifest(text.as_bytes(), &sign(text, 7), &[public(7)])
    }

    fn invalid(text: &str) {
        assert!(
            matches!(verify(text), Err(UpdateError::Invalid(_))),
            "should be invalid: {text}"
        );
    }

    #[test]
    fn round_trip() {
        let m = verify(&good()).unwrap();
        assert_eq!(m.channel, Channel::Stable);
        assert_eq!(m.version, Version::new(1, 4, 2));
        assert_eq!(m.min_version, Some(Version::new(1, 0, 0)));
        assert_eq!(m.files.len(), 2);
        let app = m.file(FileKind::App).unwrap();
        assert_eq!(app.size, 123_456_789);
        assert_eq!(app.sha256, [0xaa; 32]);
        assert!(m.file(FileKind::Engine).is_some());
    }

    #[test]
    fn minimal_manifest_and_beta() {
        let text = format!(
            "tower-update 1\nchannel beta\nversion 0.0.1\nfile app https://h/x 1 {SHA_A}\n"
        );
        let m = verify(&text).unwrap();
        assert_eq!(m.channel, Channel::Beta);
        assert_eq!(m.min_version, None);
        assert!(m.file(FileKind::Engine).is_none());
    }

    #[test]
    fn current_and_legacy_headers_are_accepted() {
        assert!(good().starts_with("tower-update 1\n"));
        let current = verify(&good()).unwrap();
        let legacy = good().replacen("tower-update 1", "oxira-update 1", 1);
        assert_eq!(verify(&legacy).unwrap(), current);
        invalid(&legacy.replacen("oxira-update 1", "oxira-update 2", 1));
    }

    #[test]
    fn wrong_key_rejected() {
        let text = good();
        let r = verify_manifest(text.as_bytes(), &sign(&text, 7), &[public(8)]);
        assert!(matches!(r, Err(UpdateError::BadSignature)));
        let r = verify_manifest(text.as_bytes(), &sign(&text, 7), &[]);
        assert!(matches!(r, Err(UpdateError::BadSignature)));
    }

    #[test]
    fn flipped_manifest_byte_rejected() {
        let text = good();
        let sig = sign(&text, 7);
        let mut bytes = text.into_bytes();
        bytes[20] ^= 1;
        let r = verify_manifest(&bytes, &sig, &[public(7)]);
        assert!(matches!(r, Err(UpdateError::BadSignature)));
    }

    #[test]
    fn flipped_signature_byte_rejected() {
        let text = good();
        let mut sig = sign(&text, 7).into_bytes();
        sig[10] = if sig[10] == b'0' { b'1' } else { b'0' };
        let sig = String::from_utf8(sig).unwrap();
        let r = verify_manifest(text.as_bytes(), &sig, &[public(7)]);
        assert!(matches!(r, Err(UpdateError::BadSignature)));
    }

    #[test]
    fn bad_signature_text_rejected() {
        let text = good();
        let good_sig = sign(&text, 7);
        for sig in [
            String::new(),
            "abc".to_string(),
            good_sig[..127].to_string(),
            format!("{good_sig}0"),
            good_sig.to_uppercase(),
            format!("{}g", &good_sig[..127]),
        ] {
            let r = verify_manifest(text.as_bytes(), &sig, &[public(7)]);
            assert!(matches!(r, Err(UpdateError::BadSignatureEncoding)), "{sig}");
        }
    }

    #[test]
    fn trailing_newline_in_sig_file_is_accepted() {
        let text = good();
        let sig = format!("{}\n", sign(&text, 7));
        assert!(verify_manifest(text.as_bytes(), &sig, &[public(7)]).is_ok());
    }

    #[test]
    fn key_rotation_accepts_second_key() {
        let text = good();
        let keys = [public(1), public(2)];
        assert!(verify_manifest(text.as_bytes(), &sign(&text, 2), &keys).is_ok());
        assert!(verify_manifest(text.as_bytes(), &sign(&text, 1), &keys).is_ok());
        assert!(verify_manifest(text.as_bytes(), &sign(&text, 3), &keys).is_err());
    }

    #[test]
    fn invalid_key_bytes_are_skipped_not_fatal() {
        let text = good();
        let keys = [[0xffu8; 32], public(7)];
        assert!(verify_manifest(text.as_bytes(), &sign(&text, 7), &keys).is_ok());
    }

    #[test]
    fn oversized_manifest_rejected_before_anything_else() {
        let big = vec![b'x'; MAX_MANIFEST_BYTES + 1];
        let r = verify_manifest(&big, "zz", &[public(7)]);
        assert!(matches!(r, Err(UpdateError::TooLarge)));
    }

    #[test]
    fn signed_garbage_is_invalid_not_ok() {
        invalid("hello\n");
        invalid("");
    }

    #[test]
    fn manifest_at_size_cap_is_parsed_not_too_large() {
        let mut text = good();
        text.push_str(&"x".repeat(MAX_MANIFEST_BYTES - text.len()));
        assert_eq!(text.len(), MAX_MANIFEST_BYTES);
        assert!(matches!(verify(&text), Err(UpdateError::Invalid(_))));
    }

    #[test]
    fn reject_rules() {
        let g = good();
        // header
        invalid(&g.replace("tower-update 1", "tower-update 2"));
        invalid(&format!("\n{g}"));
        // unknown / duplicate / missing keys
        invalid(&format!("{g}extra yes\n"));
        invalid(&format!("{g}channel beta\n"));
        invalid(&format!("{g}version 9.9.9\n"));
        invalid(&format!("{g}min_version 1.0.0\n"));
        invalid(&g.replace("channel stable\n", ""));
        invalid(&g.replace("version 1.4.2\n", ""));
        invalid(&g.replace("channel stable", "channel nightly"));
        invalid("tower-update 1\nchannel stable\nversion 1.0.0\n");
        // trailing junk, blank lines, no final newline, CR
        invalid(&format!("{g}\n"));
        invalid(&format!("{g}junk"));
        invalid(g.trim_end());
        invalid(&g.replace('\n', "\r\n"));
        invalid(&g.replace("channel stable\n", "channel stable \n"));
        invalid(&g.replace("channel stable", "channel  stable"));
    }

    #[test]
    fn reject_bad_files() {
        let line = |url: &str, size: &str, sha: &str| {
            format!("tower-update 1\nchannel stable\nversion 1.0.0\nfile app {url} {size} {sha}\n")
        };
        assert!(verify(&line("https://h/x", "10", SHA_A)).is_ok());
        invalid(&line("http://h/x", "10", SHA_A));
        invalid(&line("ftp://h/x", "10", SHA_A));
        invalid(&line("https://", "10", SHA_A));
        invalid(&line("https:///x", "10", SHA_A));
        invalid(&line("https://user@h/x", "10", SHA_A));
        invalid(&line("https://user:pw@h/x", "10", SHA_A));
        invalid(&line("https://h/x\\y", "10", SHA_A));
        invalid(&line("https://h/é", "10", SHA_A));
        invalid(&line("https://h/x", "0", SHA_A));
        invalid(&line("https://h/x", "2147483649", SHA_A));
        invalid(&line("https://h/x", "99999999999", SHA_A));
        invalid(&line("https://h/x", "-5", SHA_A));
        invalid(&line("https://h/x", "+5", SHA_A));
        invalid(&line("https://h/x", "1x", SHA_A));
        assert!(verify(&line("https://h/x", "2147483648", SHA_A)).is_ok());
        invalid(&line("https://h/x", "10", &SHA_A[..63]));
        invalid(&line("https://h/x", "10", &format!("{SHA_A}a")));
        invalid(&line("https://h/x", "10", &SHA_A.to_uppercase()));
        invalid(&line("https://h/x", "10", &SHA_A.replace('a', "g")));
        // user info after the path is not user info
        assert!(verify(&line("https://h/x@y", "10", SHA_A)).is_ok());
        // kind
        let g = good();
        invalid(&g.replace("file engine", "file driver"));
        invalid(&g.replace("file engine", "file app"));
        invalid(&g.replace("file app", "file"));
        invalid(&format!("{g}file app https://h/x 1\n"));
    }

    #[test]
    fn manifest_needs_a_file() {
        invalid("tower-update 1\nchannel stable\nversion 1.0.0\n");
    }

    #[test]
    fn version_parsing() {
        assert_eq!(Version::parse("1.2.3").unwrap(), Version::new(1, 2, 3));
        assert_eq!(Version::parse("0.0.0").unwrap(), Version::new(0, 0, 0));
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "01.2.3",
            "1..3",
            "-1.2.3",
            "+1.2.3",
            "1.2.3-beta",
            "1.2.3 ",
            "1234567890.0.0",
            "v1.2.3",
        ] {
            assert!(Version::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(Version::new(1, 4, 2).to_string(), "1.4.2");
    }

    #[test]
    fn version_ordering_is_numeric() {
        assert!(Version::new(1, 10, 0) > Version::new(1, 9, 9));
        assert!(Version::new(2, 0, 0) > Version::new(1, 99, 99));
        assert!(Version::new(1, 0, 10) > Version::new(1, 0, 9));
    }

    #[test]
    fn newer_and_downgrade_guard() {
        let m = verify(&good()).unwrap(); // 1.4.2
        assert!(m.is_newer_than(&Version::new(1, 4, 1)));
        assert!(m.is_newer_than(&Version::new(1, 3, 99)));
        assert!(!m.is_newer_than(&Version::new(1, 4, 2)), "same version");
        assert!(!m.is_newer_than(&Version::new(1, 4, 3)), "downgrade");
        assert!(!m.is_newer_than(&Version::new(2, 0, 0)), "downgrade");
    }

    #[test]
    fn min_version_requires_full_install() {
        let mut m = verify(&good()).unwrap(); // min 1.0.0
        assert!(m.requires_full_install(&Version::new(0, 9, 9)));
        assert!(!m.requires_full_install(&Version::new(1, 0, 0)));
        assert!(!m.requires_full_install(&Version::new(1, 3, 0)));
        m.min_version = None;
        assert!(!m.requires_full_install(&Version::new(0, 0, 1)));
    }

    #[test]
    fn sha256_match_and_mismatch_over_reader() {
        // SHA-256 of "abc"
        let expected: [u8; 32] =
            decode_hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad").unwrap();
        assert!(check_sha256(&b"abc"[..], &expected).is_ok());
        assert!(matches!(
            check_sha256(&b"abd"[..], &expected),
            Err(UpdateError::HashMismatch)
        ));
        assert!(matches!(
            check_sha256(&b""[..], &expected),
            Err(UpdateError::HashMismatch)
        ));
    }

    #[test]
    fn sha256_streams_across_buffer_boundaries() {
        let data = vec![0x5au8; 3 * 64 * 1024 + 17];
        let expected: [u8; 32] = Sha256::digest(&data).into();
        assert!(check_sha256(&data[..], &expected).is_ok());
        let mut wrong = expected;
        wrong[31] ^= 1;
        assert!(check_sha256(&data[..], &wrong).is_err());
    }

    #[test]
    fn sha256_read_error_is_reported() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("boom"))
            }
        }
        assert!(matches!(
            check_sha256(Broken, &[0; 32]),
            Err(UpdateError::Io(_))
        ));
    }

    #[test]
    fn placeholder_constants_are_https_and_nonempty() {
        assert!(UPDATE_BASE_URL.starts_with("https://"));
        assert!(UPDATE_BASE_URL.ends_with('/'));
        assert_eq!(TRUSTED_KEYS.len(), 1);
    }

    proptest! {
        #[test]
        fn random_bytes_never_panic(
            bytes in proptest::collection::vec(any::<u8>(), 0..2048),
            sig in ".{0,140}",
        ) {
            let _ = verify_manifest(&bytes, &sig, &[public(7)]);
            let _ = parse_manifest(&bytes);
        }

        #[test]
        fn random_text_never_panics_parser(text in "(tower-update 1\n)?[ -~\n]{0,300}") {
            let _ = parse_manifest(text.as_bytes());
        }
    }
}
