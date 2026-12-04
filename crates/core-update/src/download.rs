//! Safe downloader for the signed manifest and the files it names.
//!
//! # What is downloaded, and from where
//!
//! * The manifest and its detached signature, from a fixed layout under the
//!   update base address ([`crate::UPDATE_BASE_URL`]):
//!   `<base>/<channel>/manifest.txt` and `<base>/<channel>/manifest.sig`,
//!   where `<channel>` is `stable` or `beta`.
//! * The app package and the engine (CEF) package, from the URLs inside the
//!   signed manifest. Both kinds go through the same [`download_file`].
//!
//! # Nothing is trusted until it is checked
//!
//! * The manifest bytes are never parsed before the Ed25519 signature is
//!   checked ([`crate::verify_manifest`] does both, in that order). Body reads
//!   stop at [`crate::MAX_MANIFEST_BYTES`] regardless of `Content-Length`.
//! * File bytes are untrusted until their SHA-256 equals the one in the signed
//!   manifest. They are streamed to `<name>.part` (never held in memory),
//!   hashed from disk, and only on a match renamed to the final name in the
//!   same directory. The final file is never created from unchecked bytes; on a
//!   mismatch the `.part` is deleted.
//! * The final name is fixed per [`FileKind`] (`app.zip`, `engine.zip`); it
//!   never comes from the URL or a server header.
//! * Size cap: the manifest size is the hard limit. A bigger `Content-Length`
//!   or more bytes than the size aborts the download and deletes the `.part`.
//!
//! # Resume rules
//!
//! * A `.part` smaller than the size is resumed with `Range: bytes=<len>-`.
//!   Bytes are appended only on `206` whose `Content-Range` starts exactly at
//!   `<len>` and names the expected total.
//! * On `200` the server ignored the range: the `.part` is truncated and the
//!   download starts over. Any other status is an error (`416` also deletes
//!   the `.part`).
//! * A `.part` larger than the size is deleted and the download restarts.
//!   A `.part` of exactly the size goes straight to the hash check.
//! * A dropped connection or short body keeps the `.part` so the next call can
//!   resume.
//!
//! # Client
//!
//! [`build_client`] is HTTPS only, follows a few redirects, keeps no cookies,
//! ignores system proxy settings and sends a fixed user agent.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::header::{CONTENT_RANGE, RANGE};
use reqwest::{Client, Response};

use crate::{
    Channel, FileEntry, FileKind, MAX_FILE_BYTES, MAX_MANIFEST_BYTES, Manifest, PublicKey,
    TRUSTED_KEYS, UPDATE_BASE_URL, UpdateError, check_sha256, verify_manifest,
};

const USER_AGENT: &str = concat!(engine_api::product_name!(), "-Updater");
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest silence while reading a body (not a limit on the whole download).
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_REDIRECTS: usize = 3;
/// A signature file is 128 hex characters plus an optional newline.
const MAX_SIG_BYTES: usize = 256;

/// Builds the HTTP client used for all update traffic (HTTPS only).
///
/// # Errors
/// [`UpdateError::Client`] if the TLS backend cannot be initialised.
pub fn build_client() -> Result<Client, UpdateError> {
    client_with(true)
}

fn client_with(https_only: bool) -> Result<Client, UpdateError> {
    Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .referer(false)
        .no_proxy()
        .https_only(https_only)
        .redirect(reqwest::redirect::Policy::limited(MAX_REDIRECTS))
        .build()
        .map_err(|e| UpdateError::Client(e.without_url().to_string()))
}

fn net(e: reqwest::Error) -> UpdateError {
    UpdateError::Network(e.without_url().to_string())
}

fn channel_dir(channel: Channel) -> &'static str {
    match channel {
        Channel::Stable => "stable",
        Channel::Beta => "beta",
    }
}

/// The fixed final file name for a kind.
pub fn final_name(kind: FileKind) -> &'static str {
    match kind {
        FileKind::App => "app.zip",
        FileKind::Engine => "engine.zip",
    }
}

/// Fetches and verifies the manifest of `channel` from [`UPDATE_BASE_URL`]
/// with [`TRUSTED_KEYS`].
///
/// # Errors
/// See [`fetch_manifest_from`].
pub async fn fetch_manifest(client: &Client, channel: Channel) -> Result<Manifest, UpdateError> {
    fetch_manifest_from(client, UPDATE_BASE_URL, channel, TRUSTED_KEYS).await
}

/// Fetches `<base_url>/<channel>/manifest.txt` and `manifest.sig`, then checks
/// the signature against `keys` before parsing. A manifest that names another
/// channel than the one requested is rejected.
///
/// # Errors
/// Network, HTTP status, size cap, signature and format errors.
pub async fn fetch_manifest_from(
    client: &Client,
    base_url: &str,
    channel: Channel,
    keys: &[PublicKey],
) -> Result<Manifest, UpdateError> {
    let base = base_url.trim_end_matches('/');
    let dir = channel_dir(channel);
    let manifest = get_capped(
        client,
        &format!("{base}/{dir}/manifest.txt"),
        MAX_MANIFEST_BYTES,
    )
    .await?;
    let sig = get_capped(client, &format!("{base}/{dir}/manifest.sig"), MAX_SIG_BYTES).await?;
    let sig = std::str::from_utf8(&sig).map_err(|_| UpdateError::BadSignatureEncoding)?;
    let parsed = verify_manifest(&manifest, sig, keys)?;
    if parsed.channel != channel {
        return Err(UpdateError::Invalid("channel mismatch"));
    }
    Ok(parsed)
}

/// GET `url`, status 200 only, body read stopped at `cap` bytes.
async fn get_capped(client: &Client, url: &str, cap: usize) -> Result<Vec<u8>, UpdateError> {
    let mut resp = client.get(url).send().await.map_err(net)?;
    if resp.status().as_u16() != 200 {
        return Err(UpdateError::Http(resp.status().as_u16()));
    }
    if resp.content_length().is_some_and(|l| l > cap as u64) {
        return Err(UpdateError::TooLarge);
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(net)? {
        if out.len() + chunk.len() > cap {
            return Err(UpdateError::TooLarge);
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Downloads `entry` into `dest_dir`, resuming a `.part` when possible,
/// and moves it to its fixed final name only after the SHA-256 matches.
/// Returns the final path.
///
/// # Errors
/// Network, HTTP status, size cap, short body, hash mismatch and I/O errors.
pub async fn download_file(
    client: &Client,
    entry: &FileEntry,
    dest_dir: &Path,
) -> Result<PathBuf, UpdateError> {
    if entry.size == 0 || entry.size > MAX_FILE_BYTES {
        return Err(UpdateError::TooLarge);
    }
    std::fs::create_dir_all(dest_dir)?;
    let name = final_name(entry.kind);
    let final_path = dest_dir.join(name);
    let part = dest_dir.join(format!("{name}.part"));

    let have = existing_part_len(&part, entry.size)?;
    if have < entry.size {
        stream_into(client, entry, &part, have).await?;
    }

    let file = File::open(&part)?;
    let expected = entry.sha256;
    let checked = tokio::task::spawn_blocking(move || check_sha256(file, &expected))
        .await
        .map_err(|e| UpdateError::Io(std::io::Error::other(e.to_string())))?;
    if let Err(e) = checked {
        if matches!(e, UpdateError::HashMismatch) {
            let _ = std::fs::remove_file(&part);
        }
        return Err(e);
    }
    std::fs::rename(&part, &final_path)?;
    if let Ok(dir) = File::open(dest_dir) {
        let _ = dir.sync_all();
    }
    Ok(final_path)
}

/// Length of a usable `.part` (0 when none). Too-large or non-file leftovers
/// are deleted.
fn existing_part_len(part: &Path, size: u64) -> Result<u64, UpdateError> {
    match std::fs::symlink_metadata(part) {
        Ok(m) if m.is_file() && m.len() <= size => Ok(m.len()),
        Ok(_) => {
            std::fs::remove_file(part)?;
            Ok(0)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e.into()),
    }
}

/// Requests the file (from `offset` when resuming) and streams it into `part`
/// until exactly `entry.size` bytes are there.
async fn stream_into(
    client: &Client,
    entry: &FileEntry,
    part: &Path,
    offset: u64,
) -> Result<(), UpdateError> {
    let mut request = client.get(&entry.url);
    if offset > 0 {
        request = request.header(RANGE, format!("bytes={offset}-"));
    }
    let mut resp: Response = request.send().await.map_err(net)?;
    let status = resp.status().as_u16();
    let start = match status {
        206 if offset > 0 => {
            check_content_range(&resp, offset, entry.size)?;
            offset
        }
        206 => return Err(UpdateError::BadResponse("unexpected partial content")),
        200 => 0,
        416 => {
            let _ = std::fs::remove_file(part);
            return Err(UpdateError::Http(416));
        }
        other => return Err(UpdateError::Http(other)),
    };
    let remaining = entry.size - start;
    if resp.content_length().is_some_and(|l| l > remaining) {
        return Err(UpdateError::TooLarge);
    }

    let mut file = if start == 0 {
        File::create(part)?
    } else {
        OpenOptions::new().append(true).open(part)?
    };
    let mut received = start;
    loop {
        let chunk = match resp.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(e) => {
                let _ = file.flush();
                return Err(net(e));
            }
        };
        if received + chunk.len() as u64 > entry.size {
            drop(file);
            let _ = std::fs::remove_file(part);
            return Err(UpdateError::TooLarge);
        }
        file.write_all(&chunk)?;
        received += chunk.len() as u64;
    }
    file.flush()?;
    file.sync_all()?;
    if received < entry.size {
        return Err(UpdateError::Incomplete);
    }
    Ok(())
}

/// `Content-Range: bytes <start>-<end>/<total>` must start at `offset`, end
/// inside the file, and (if the total is known) equal `size`.
fn check_content_range(resp: &Response, offset: u64, size: u64) -> Result<(), UpdateError> {
    let bad = UpdateError::BadResponse("bad Content-Range");
    let text = resp
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .ok_or(UpdateError::BadResponse("missing Content-Range"))?;
    let (first, last, total) = parse_content_range(text).ok_or(bad)?;
    let total_ok = total.is_none_or(|t| t == size);
    if first != offset || last < first || last >= size || !total_ok {
        return Err(UpdateError::BadResponse("bad Content-Range"));
    }
    Ok(())
}

/// Parses `bytes <first>-<last>/<total|*>`.
fn parse_content_range(text: &str) -> Option<(u64, u64, Option<u64>)> {
    let rest = text.strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (first, last) = range.split_once('-')?;
    let total = if total == "*" {
        None
    } else {
        Some(total.parse().ok()?)
    };
    Some((first.parse().ok()?, last.parse().ok()?, total))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use ed25519_dalek::{Signer, SigningKey};
    use sha2::{Digest, Sha256};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    // ---- helpers ----

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "core-update-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[derive(Clone, Debug)]
    struct Seen {
        path: String,
        headers: HashMap<String, String>,
    }

    type Handler = Arc<dyn Fn(&Seen) -> Vec<u8> + Send + Sync>;

    struct Server {
        base: String,
        seen: Arc<Mutex<Vec<Seen>>>,
    }

    impl Server {
        async fn start(handler: impl Fn(&Seen) -> Vec<u8> + Send + Sync + 'static) -> Self {
            let handler: Handler = Arc::new(handler);
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
            let log = seen.clone();
            tokio::spawn(async move {
                loop {
                    let Ok((mut sock, _)) = listener.accept().await else {
                        return;
                    };
                    let (handler, log) = (handler.clone(), log.clone());
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut tmp = [0u8; 1024];
                        while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            match sock.read(&mut tmp).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                            }
                        }
                        let text = String::from_utf8_lossy(&buf).into_owned();
                        let mut lines = text.split("\r\n");
                        let first = lines.next().unwrap_or_default();
                        let path = first.split(' ').nth(1).unwrap_or_default().to_owned();
                        let headers = lines
                            .filter_map(|l| l.split_once(':'))
                            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
                            .collect();
                        let req = Seen { path, headers };
                        log.lock().unwrap().push(req.clone());
                        let reply = handler(&req);
                        let _ = sock.write_all(&reply).await;
                        let _ = sock.shutdown().await;
                    });
                }
            });
            Self { base, seen }
        }

        fn url(&self, path: &str) -> String {
            format!("{}{path}", self.base)
        }

        fn requests(&self) -> Vec<Seen> {
            self.seen.lock().unwrap().clone()
        }
    }

    /// Raw HTTP reply; `Content-Length` is added unless `announce` overrides it.
    fn reply(
        status: &str,
        extra: &[(&str, String)],
        announce: Option<usize>,
        body: &[u8],
    ) -> Vec<u8> {
        let mut head = format!("HTTP/1.1 {status}\r\nConnection: close\r\n");
        if let Some(len) = announce {
            head.push_str(&format!("Content-Length: {len}\r\n"));
        }
        for (k, v) in extra {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        let mut out = head.into_bytes();
        out.extend_from_slice(body);
        out
    }

    fn ok(body: &[u8]) -> Vec<u8> {
        reply("200 OK", &[], Some(body.len()), body)
    }

    fn client() -> Client {
        client_with(false).unwrap()
    }

    fn data(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    fn entry(kind: FileKind, url: String, bytes: &[u8]) -> FileEntry {
        FileEntry {
            kind,
            url,
            size: bytes.len() as u64,
            sha256: Sha256::digest(bytes).into(),
        }
    }

    fn signing_key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn public() -> PublicKey {
        signing_key().verifying_key().to_bytes()
    }

    fn sign_hex(bytes: &[u8]) -> String {
        signing_key()
            .sign(bytes)
            .to_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn manifest_text(channel: &str) -> String {
        format!(
            "tower-update 1\nchannel {channel}\nversion 1.4.2\n\
             file app https://h/app 10 {SHA_A}\n"
        )
    }

    fn manifest_server(text: String, sig: String) -> impl Fn(&Seen) -> Vec<u8> {
        move |req| match req.path.as_str() {
            "/stable/manifest.txt" => ok(text.as_bytes()),
            "/stable/manifest.sig" => ok(sig.as_bytes()),
            _ => reply("404 Not Found", &[], Some(0), b""),
        }
    }

    // ---- manifest ----

    #[tokio::test]
    async fn manifest_fetch_and_verify() {
        let text = manifest_text("stable");
        let server = Server::start(manifest_server(text.clone(), sign_hex(text.as_bytes()))).await;
        let m = fetch_manifest_from(&client(), &server.base, Channel::Stable, &[public()])
            .await
            .unwrap();
        assert_eq!(m.version, crate::Version::new(1, 4, 2));
        let reqs = server.requests();
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].headers["user-agent"], USER_AGENT);
        assert!(!reqs[0].headers.contains_key("cookie"));
        // A trailing slash on the base gives the same layout.
        let base = format!("{}/", server.base);
        assert!(
            fetch_manifest_from(&client(), &base, Channel::Stable, &[public()])
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn bad_signature_is_rejected_and_never_parsed() {
        // Signed by another key; the text is also not a valid manifest, so a
        // parse would give `Invalid`, not `BadSignature`.
        let text = "garbage that is not a manifest\n".to_owned();
        let other = SigningKey::from_bytes(&[9u8; 32]);
        let sig: String = other
            .sign(text.as_bytes())
            .to_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let server = Server::start(manifest_server(text, sig)).await;
        let r = fetch_manifest_from(&client(), &server.base, Channel::Stable, &[public()]).await;
        assert!(matches!(r, Err(UpdateError::BadSignature)), "{r:?}");
    }

    #[tokio::test]
    async fn oversized_manifest_body_is_rejected() {
        let big = vec![b'x'; MAX_MANIFEST_BYTES + 1];
        // Announced length too big.
        let announced = big.clone();
        let server = Server::start(move |req| match req.path.as_str() {
            "/stable/manifest.txt" => ok(&announced),
            _ => ok(b""),
        })
        .await;
        let r = fetch_manifest_from(&client(), &server.base, Channel::Stable, &[public()]).await;
        assert!(matches!(r, Err(UpdateError::TooLarge)), "{r:?}");

        // No Content-Length: the read itself must stop at the cap.
        let server = Server::start(move |req| match req.path.as_str() {
            "/stable/manifest.txt" => reply("200 OK", &[], None, &big),
            _ => ok(b""),
        })
        .await;
        let r = fetch_manifest_from(&client(), &server.base, Channel::Stable, &[public()]).await;
        assert!(matches!(r, Err(UpdateError::TooLarge)), "{r:?}");
    }

    #[tokio::test]
    async fn manifest_status_and_channel_checks() {
        let server = Server::start(|_| reply("500 Oops", &[], Some(0), b"")).await;
        let r = fetch_manifest_from(&client(), &server.base, Channel::Stable, &[public()]).await;
        assert!(matches!(r, Err(UpdateError::Http(500))), "{r:?}");

        // A signed beta manifest served on the stable path is refused.
        let text = manifest_text("beta");
        let server = Server::start(manifest_server(text.clone(), sign_hex(text.as_bytes()))).await;
        let r = fetch_manifest_from(&client(), &server.base, Channel::Stable, &[public()]).await;
        assert!(
            matches!(r, Err(UpdateError::Invalid("channel mismatch"))),
            "{r:?}"
        );
    }

    // ---- files ----

    #[tokio::test]
    async fn file_download_ok_and_moved_into_place() {
        let bytes = data(300_000);
        let body = bytes.clone();
        let server = Server::start(move |_| ok(&body)).await;
        let dir = TempDir::new();
        let e = entry(FileKind::App, server.url("/whatever/evil..name"), &bytes);
        let path = download_file(&client(), &e, &dir.0).await.unwrap();
        assert_eq!(path, dir.0.join("app.zip"));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(!dir.0.join("app.zip.part").exists());
        assert!(!server.requests()[0].headers.contains_key("range"));
    }

    #[tokio::test]
    async fn engine_kind_uses_same_path_and_fixed_name() {
        let bytes = data(5000);
        let body = bytes.clone();
        let server = Server::start(move |_| ok(&body)).await;
        let dir = TempDir::new();
        let e = entry(FileKind::Engine, server.url("/x"), &bytes);
        let path = download_file(&client(), &e, &dir.0).await.unwrap();
        assert_eq!(path, dir.0.join("engine.zip"));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(!dir.0.join("app.zip").exists());
    }

    #[tokio::test]
    async fn final_name_never_comes_from_url_or_header() {
        let bytes = data(100);
        let body = bytes.clone();
        let server = Server::start(move |_| {
            reply(
                "200 OK",
                &[(
                    "Content-Disposition",
                    "attachment; filename=\"../../escape.zip\"".to_owned(),
                )],
                Some(body.len()),
                &body,
            )
        })
        .await;
        let dir = TempDir::new();
        let inner = dir.0.join("inner");
        let e = entry(FileKind::App, server.url("/..%2f..%2fescape.zip"), &bytes);
        let path = download_file(&client(), &e, &inner).await.unwrap();
        assert_eq!(path, inner.join("app.zip"));
        let mut names: Vec<_> = std::fs::read_dir(&dir.0)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["inner"]);
        assert!(!dir.0.join("escape.zip").exists());
    }

    #[tokio::test]
    async fn hash_mismatch_leaves_no_final_file_and_no_part() {
        let bytes = data(4000);
        let mut wrong = bytes.clone();
        wrong[10] ^= 1;
        let server = Server::start(move |_| ok(&wrong)).await;
        let dir = TempDir::new();
        let e = entry(FileKind::App, server.url("/f"), &bytes);
        let r = download_file(&client(), &e, &dir.0).await;
        assert!(matches!(r, Err(UpdateError::HashMismatch)), "{r:?}");
        assert!(!dir.0.join("app.zip").exists());
        assert!(!dir.0.join("app.zip.part").exists());
    }

    #[tokio::test]
    async fn body_larger_than_size_is_aborted() {
        let bytes = data(1000);
        let mut bigger = bytes.clone();
        bigger.extend_from_slice(&data(100));
        let dir = TempDir::new();
        let e = entry(FileKind::App, String::new(), &bytes);

        // Announced Content-Length too big.
        let body = bigger.clone();
        let server = Server::start(move |_| ok(&body)).await;
        let e1 = FileEntry {
            url: server.url("/f"),
            ..e.clone()
        };
        let r = download_file(&client(), &e1, &dir.0).await;
        assert!(matches!(r, Err(UpdateError::TooLarge)), "{r:?}");

        // No Content-Length: the streaming cap must catch it.
        let server = Server::start(move |_| reply("200 OK", &[], None, &bigger)).await;
        let e2 = FileEntry {
            url: server.url("/f"),
            ..e
        };
        let r = download_file(&client(), &e2, &dir.0).await;
        assert!(matches!(r, Err(UpdateError::TooLarge)), "{r:?}");
        assert!(!dir.0.join("app.zip").exists());
        assert!(!dir.0.join("app.zip.part").exists());
    }

    #[tokio::test]
    async fn size_beyond_hard_cap_is_refused_without_a_request() {
        let server = Server::start(|_| ok(b"")).await;
        let dir = TempDir::new();
        let e = FileEntry {
            kind: FileKind::App,
            url: server.url("/f"),
            size: MAX_FILE_BYTES + 1,
            sha256: [0; 32],
        };
        let r = download_file(&client(), &e, &dir.0).await;
        assert!(matches!(r, Err(UpdateError::TooLarge)));
        assert!(server.requests().is_empty());
    }

    #[tokio::test]
    async fn short_body_keeps_part_for_resume() {
        let bytes = data(2000);
        let head = bytes[..800].to_vec();
        let server = Server::start(move |_| reply("200 OK", &[], Some(2000), &head)).await;
        let dir = TempDir::new();
        let e = entry(FileKind::App, server.url("/f"), &bytes);
        let r = download_file(&client(), &e, &dir.0).await;
        assert!(r.is_err());
        assert!(!dir.0.join("app.zip").exists());
        assert_eq!(
            std::fs::metadata(dir.0.join("app.zip.part")).unwrap().len(),
            800
        );

        // Without Content-Length a clean close at 800 bytes is Incomplete.
        let head = bytes[..800].to_vec();
        let server = Server::start(move |_| reply("200 OK", &[], None, &head)).await;
        let e = FileEntry {
            url: server.url("/f"),
            ..e
        };
        let r = download_file(&client(), &e, &dir.0).await;
        assert!(matches!(r, Err(UpdateError::Incomplete)), "{r:?}");
    }

    #[tokio::test]
    async fn resume_with_206_appends_and_verifies() {
        let bytes = data(10_000);
        let body = bytes.clone();
        let server = Server::start(move |req| {
            let from: usize = req.headers["range"]
                .strip_prefix("bytes=")
                .and_then(|r| r.strip_suffix('-'))
                .unwrap()
                .parse()
                .unwrap();
            reply(
                "206 Partial Content",
                &[(
                    "Content-Range",
                    format!("bytes {from}-{}/{}", body.len() - 1, body.len()),
                )],
                Some(body.len() - from),
                &body[from..],
            )
        })
        .await;
        let dir = TempDir::new();
        std::fs::write(dir.0.join("app.zip.part"), &bytes[..4000]).unwrap();
        let e = entry(FileKind::App, server.url("/f"), &bytes);
        let path = download_file(&client(), &e, &dir.0).await.unwrap();
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert_eq!(server.requests()[0].headers["range"], "bytes=4000-");
        assert!(!dir.0.join("app.zip.part").exists());
    }

    #[tokio::test]
    async fn resume_with_200_restarts_cleanly() {
        let bytes = data(6000);
        let body = bytes.clone();
        let server = Server::start(move |_| ok(&body)).await;
        let dir = TempDir::new();
        // Stale, different bytes: a plain append would corrupt the file.
        std::fs::write(dir.0.join("app.zip.part"), vec![0xeeu8; 2500]).unwrap();
        let e = entry(FileKind::App, server.url("/f"), &bytes);
        let path = download_file(&client(), &e, &dir.0).await.unwrap();
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert_eq!(server.requests()[0].headers["range"], "bytes=2500-");
    }

    #[tokio::test]
    async fn wrong_content_range_is_rejected() {
        let bytes = data(1000);
        let dir = TempDir::new();
        let part = dir.0.join("app.zip.part");
        for range in [
            "bytes 0-999/1000".to_owned(),    // wrong start
            "bytes 501-999/1000".to_owned(),  // wrong start
            "bytes 500-999/2000".to_owned(),  // wrong total
            "bytes 500-1000/1000".to_owned(), // end beyond file
            "items 500-999/1000".to_owned(),
            "nonsense".to_owned(),
        ] {
            std::fs::write(&part, &bytes[..500]).unwrap();
            let body = bytes[500..].to_vec();
            let server = Server::start(move |_| {
                reply(
                    "206 Partial Content",
                    &[("Content-Range", range.clone())],
                    Some(body.len()),
                    &body,
                )
            })
            .await;
            let e = entry(FileKind::App, server.url("/f"), &bytes);
            let r = download_file(&client(), &e, &dir.0).await;
            assert!(matches!(r, Err(UpdateError::BadResponse(_))), "{r:?}");
            assert!(!dir.0.join("app.zip").exists());
            // The old bytes were not touched.
            assert_eq!(std::fs::read(&part).unwrap(), &bytes[..500]);
        }

        // Missing header, and 206 without a Range request.
        std::fs::write(&part, &bytes[..500]).unwrap();
        let server = Server::start(|_| reply("206 Partial Content", &[], Some(0), b"")).await;
        let e = entry(FileKind::App, server.url("/f"), &bytes);
        assert!(matches!(
            download_file(&client(), &e, &dir.0).await,
            Err(UpdateError::BadResponse(_))
        ));
        std::fs::remove_file(&part).unwrap();
        assert!(matches!(
            download_file(&client(), &e, &dir.0).await,
            Err(UpdateError::BadResponse(_))
        ));
    }

    #[tokio::test]
    async fn part_larger_than_size_is_restarted() {
        let bytes = data(3000);
        let body = bytes.clone();
        let server = Server::start(move |_| ok(&body)).await;
        let dir = TempDir::new();
        std::fs::write(dir.0.join("app.zip.part"), vec![1u8; 9000]).unwrap();
        let e = entry(FileKind::App, server.url("/f"), &bytes);
        let path = download_file(&client(), &e, &dir.0).await.unwrap();
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert!(!server.requests()[0].headers.contains_key("range"));
    }

    #[tokio::test]
    async fn complete_part_is_verified_without_a_request() {
        let bytes = data(3000);
        let server = Server::start(|_| ok(b"")).await;
        let dir = TempDir::new();
        std::fs::write(dir.0.join("app.zip.part"), &bytes).unwrap();
        let e = entry(FileKind::App, server.url("/f"), &bytes);
        let path = download_file(&client(), &e, &dir.0).await.unwrap();
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert!(server.requests().is_empty());
    }

    #[tokio::test]
    async fn non_2xx_status_is_an_error() {
        let bytes = data(100);
        let dir = TempDir::new();
        for (status, code) in [("404 Not Found", 404), ("500 Oops", 500), ("403 No", 403)] {
            let server = Server::start(move |_| reply(status, &[], Some(0), b"")).await;
            let e = entry(FileKind::App, server.url("/f"), &bytes);
            let r = download_file(&client(), &e, &dir.0).await;
            assert!(matches!(r, Err(UpdateError::Http(c)) if c == code), "{r:?}");
            assert!(!dir.0.join("app.zip").exists());
        }
        // 416 on resume deletes the unusable part.
        let server = Server::start(|_| reply("416 Range", &[], Some(0), b"")).await;
        std::fs::write(dir.0.join("app.zip.part"), &bytes[..50]).unwrap();
        let e = entry(FileKind::App, server.url("/f"), &bytes);
        let r = download_file(&client(), &e, &dir.0).await;
        assert!(matches!(r, Err(UpdateError::Http(416))), "{r:?}");
        assert!(!dir.0.join("app.zip.part").exists());
    }

    #[tokio::test]
    async fn production_client_refuses_plain_http() {
        let bytes = data(100);
        let body = bytes.clone();
        let server = Server::start(move |_| ok(&body)).await;
        let dir = TempDir::new();
        let e = entry(FileKind::App, server.url("/f"), &bytes);
        let prod = build_client().unwrap();
        let r = download_file(&prod, &e, &dir.0).await;
        assert!(matches!(r, Err(UpdateError::Network(_))), "{r:?}");
        assert!(server.requests().is_empty());
        assert!(!dir.0.join("app.zip").exists());
    }

    #[test]
    fn content_range_parsing() {
        assert_eq!(parse_content_range("bytes 5-9/10"), Some((5, 9, Some(10))));
        assert_eq!(parse_content_range("bytes 5-9/*"), Some((5, 9, None)));
        for bad in [
            "",
            "bytes",
            "bytes 5/10",
            "bytes a-b/c",
            "bytes 5-9",
            "bytes -5-9/10",
        ] {
            assert_eq!(parse_content_range(bad), None, "{bad}");
        }
    }
}
