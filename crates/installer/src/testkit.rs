//! Test helpers: temp dirs, a local fake server, zip builders, signing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A fresh directory under the system temp folder, removed on drop.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub(crate) fn new() -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "oxira-installer-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn signing_key() -> SigningKey {
    SigningKey::from_bytes(&[5u8; 32])
}

pub(crate) fn public_key() -> [u8; 32] {
    signing_key().verifying_key().to_bytes()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn plain_client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

/// Host named in test manifests (https, as the format requires); mapped to
/// the local server through `InstallOptions::url_prefix_map`.
pub(crate) const FAKE_HOST: &str = "https://updates.test";

/// One manifest file line source.
pub(crate) struct Package {
    pub(crate) kind: &'static str,
    pub(crate) bytes: Vec<u8>,
    /// Hash advertised in the manifest (the real one unless overridden).
    pub(crate) advertised: Option<[u8; 32]>,
}

impl Package {
    pub(crate) fn new(kind: &'static str, bytes: Vec<u8>) -> Self {
        Self {
            kind,
            bytes,
            advertised: None,
        }
    }
}

/// Starts a fake server serving a signed manifest for `version` and the
/// packages. Returns the base URL.
pub(crate) async fn serve(version: &str, packages: Vec<Package>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut routes: HashMap<String, Vec<u8>> = HashMap::new();
    let mut manifest = format!("oxira-update 1\nchannel stable\nversion {version}\n");
    for p in &packages {
        let hash: [u8; 32] = p
            .advertised
            .unwrap_or_else(|| Sha256::digest(&p.bytes).into());
        manifest.push_str(&format!(
            "file {} {FAKE_HOST}/files/{}.zip {} {}\n",
            p.kind,
            p.kind,
            p.bytes.len(),
            hex(&hash)
        ));
        routes.insert(format!("/files/{}.zip", p.kind), p.bytes.clone());
    }
    let sig = hex(&signing_key().sign(manifest.as_bytes()).to_bytes());
    routes.insert("/stable/manifest.txt".into(), manifest.into_bytes());
    routes.insert("/stable/manifest.sig".into(), sig.into_bytes());
    let routes = Arc::new(routes);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let routes = Arc::clone(&routes);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&buf).into_owned();
                let path = head.split(' ').nth(1).unwrap_or("").to_owned();
                let reply = match routes.get(&path) {
                    Some(body) => {
                        let mut r = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .into_bytes();
                        r.extend_from_slice(body);
                        r
                    }
                    None => {
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_vec()
                    }
                };
                let _ = stream.write_all(&reply).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    base
}

/// Zips `<src_parent>/<item>` with `ditto -c -k --keepParent` (keeps links).
pub(crate) fn ditto_zip(src_parent: &Path, item: &str) -> Vec<u8> {
    let out = src_parent.join("out.zip");
    let status = std::process::Command::new("/usr/bin/ditto")
        .args(["-c", "-k", "--keepParent"])
        .arg(src_parent.join(item))
        .arg(&out)
        .status()
        .unwrap();
    assert!(status.success());
    let bytes = std::fs::read(&out).unwrap();
    std::fs::remove_file(&out).unwrap();
    bytes
}

/// Builds an app zip. `marker` ends up in `Contents/marker`; `version`
/// (if any) in `Info.plist`.
pub(crate) fn app_zip(marker: &str, version: Option<&str>) -> Vec<u8> {
    let t = TempDir::new();
    let app = t.path().join(crate::APP_BUNDLE_NAME);
    std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    std::fs::write(app.join("Contents/marker"), marker).unwrap();
    std::fs::write(app.join("Contents/MacOS/run"), "x").unwrap();
    if let Some(v) = version {
        std::fs::write(app.join("Contents/Info.plist"), info_plist(v)).unwrap();
    }
    ditto_zip(t.path(), crate::APP_BUNDLE_NAME)
}

pub(crate) fn info_plist(version: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
         <key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>\n"
    )
}

/// Builds an engine zip shaped like a macOS framework (with a relative
/// `Versions/Current` link). `extra_link` adds one more symlink at the top.
pub(crate) fn engine_zip(extra_link: Option<(&str, &str)>) -> Vec<u8> {
    use std::os::unix::fs::symlink;
    let t = TempDir::new();
    let fw = t.path().join(crate::ENGINE_FRAMEWORK_NAME);
    std::fs::create_dir_all(fw.join("Versions/A")).unwrap();
    std::fs::write(fw.join("Versions/A/lib"), "engine").unwrap();
    symlink("A", fw.join("Versions/Current")).unwrap();
    symlink("Versions/Current/lib", fw.join("lib")).unwrap();
    if let Some((name, target)) = extra_link {
        symlink(target, fw.join(name)).unwrap();
    }
    ditto_zip(t.path(), crate::ENGINE_FRAMEWORK_NAME)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A hand-built stored zip with the given raw entry names (empty files),
/// for names that `ditto` would never produce.
pub(crate) fn raw_zip(names: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for name in names {
        let offset = out.len() as u32;
        let crc = crc32(b"");
        let n = name.as_bytes();
        out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(n.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(n);

        central.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02, 20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&(n.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0u8; 12]);
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(n);
    }
    let cd_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0]);
    out.extend_from_slice(&(names.len() as u16).to_le_bytes());
    out.extend_from_slice(&(names.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}
