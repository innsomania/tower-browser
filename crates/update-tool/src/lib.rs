//! Release tool logic: make a signing key pair, hash files, write manifest
//! lines, sign a manifest and verify a signed one.
//!
//! The private key (a 32-byte Ed25519 seed as 64 hex characters) must live
//! outside the repository. This tool never prints, logs or puts secret
//! material in an error message. The signature it writes is the detached
//! `<manifest>.sig` format that `core_update::verify_manifest` accepts.

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};

const USAGE: &str = "usage:\n  \
update-tool keygen --out <path>\n  \
update-tool hash <file>\n  \
update-tool file-line <app|engine> <https-url> <file>\n  \
update-tool sign --key <path> [--force] <manifest>\n  \
update-tool verify --pubkey <64 hex> <manifest>";

/// A readable failure message. Never contains secret material.
#[derive(Debug)]
pub struct ToolError(String);

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ToolError {}

fn fail<T>(msg: impl Into<String>) -> Result<T, ToolError> {
    Err(ToolError(msg.into()))
}

fn io_err(what: &str, path: &Path, e: &std::io::Error) -> ToolError {
    ToolError(format!("{what} {}: {e}", path.display()))
}

/// Runs one command line (without the program name).
pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> Result<(), ToolError> {
    let Some((cmd, rest)) = args.split_first() else {
        return fail(USAGE);
    };
    match cmd.as_str() {
        "keygen" => keygen(rest, out),
        "hash" => hash(rest, out),
        "file-line" => file_line(rest, out),
        "sign" => sign(rest, out, err),
        "verify" => verify(rest, out),
        _ => fail(USAGE),
    }
}

pub fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Decodes exactly `N` bytes from hex (either case). Errors never echo the input.
fn hex_decode<const N: usize>(text: &str) -> Option<[u8; N]> {
    let bytes = text.as_bytes();
    if bytes.len() != N * 2 {
        return None;
    }
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut out = [0u8; N];
    let (pairs, _) = bytes.as_chunks::<2>();
    for (slot, pair) in out.iter_mut().zip(pairs) {
        *slot = nibble(pair[0])? << 4 | nibble(pair[1])?;
    }
    Some(out)
}

fn werr(e: &std::io::Error) -> ToolError {
    ToolError(format!("cannot write output: {e}"))
}

// ---------------------------------------------------------------- keygen

fn keygen(args: &[String], out: &mut dyn Write) -> Result<(), ToolError> {
    let mut path: Option<&String> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" if path.is_none() => path = it.next(),
            _ => return fail(USAGE),
        }
    }
    let Some(path) = path else {
        return fail("keygen needs --out <path> (a path outside the repository)");
    };
    let path = Path::new(path);
    refuse_inside_git_repo(path)?;

    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|_| ToolError("the OS random source failed".into()))?;
    let public = SigningKey::from_bytes(&seed).verifying_key().to_bytes();

    let mut line = hex_encode(&seed);
    line.push('\n');

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| io_err("cannot create key file", path, &e))?;
    file.write_all(line.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| io_err("cannot write key file", path, &e))?;
    line.clear();

    let pub_hex = hex_encode(&public);
    let items: Vec<String> = public.iter().map(|b| format!("0x{b:02x}")).collect();
    writeln!(out, "private key written to {} (mode 0600)", path.display()).map_err(|e| werr(&e))?;
    writeln!(out, "public key: {pub_hex}").map_err(|e| werr(&e))?;
    writeln!(
        out,
        "TRUSTED_KEYS line: pub const TRUSTED_KEYS: &[[u8; 32]] = &[[{}]];",
        items.join(", ")
    )
    .map_err(|e| werr(&e))
}

/// The private key must not live in a git repository: walk up from the
/// canonical parent directory looking for a `.git` entry.
fn refuse_inside_git_repo(path: &Path) -> Result<(), ToolError> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let canon =
        fs::canonicalize(&parent).map_err(|e| io_err("cannot open directory", &parent, &e))?;
    for dir in canon.ancestors() {
        if dir.join(".git").exists() {
            return fail(format!(
                "refusing to write the private key inside a git repository ({}): \
                 the private key must live outside the repo",
                dir.display()
            ));
        }
    }
    Ok(())
}

// ------------------------------------------------------------ hash helpers

fn hash_file(path: &Path) -> Result<(u64, [u8; 32]), ToolError> {
    let mut file = File::open(path).map_err(|e| io_err("cannot open", path, &e))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                hasher.update(&buf[..n]);
                size += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(io_err("cannot read", path, &e)),
        }
    }
    Ok((size, hasher.finalize().into()))
}

fn hash(args: &[String], out: &mut dyn Write) -> Result<(), ToolError> {
    let [file] = args else { return fail(USAGE) };
    let (size, digest) = hash_file(Path::new(file))?;
    writeln!(out, "{size} {}", hex_encode(&digest)).map_err(|e| werr(&e))
}

fn file_line(args: &[String], out: &mut dyn Write) -> Result<(), ToolError> {
    let [kind, url, file] = args else {
        return fail(USAGE);
    };
    let (size, digest) = hash_file(Path::new(file))?;
    let line = format!("file {kind} {url} {size} {}", hex_encode(&digest));
    // Same rules as the app applies, so a bad kind or url is caught here.
    let probe = format!(
        "{}\nchannel stable\nversion 0.0.0\n{line}\n",
        core_update::HEADER
    );
    core_update::parse_unsigned(probe.as_bytes()).map_err(|e| {
        ToolError(format!(
            "this line would not be a valid manifest entry: {e}"
        ))
    })?;
    writeln!(out, "{line}").map_err(|e| werr(&e))
}

// -------------------------------------------------------------------- sign

fn load_signing_key(path: &Path, err: &mut dyn Write) -> Result<SigningKey, ToolError> {
    let meta = fs::metadata(path).map_err(|e| io_err("cannot read key file", path, &e))?;
    if meta.permissions().mode() & 0o077 != 0 {
        let _ = writeln!(
            err,
            "warning: key file {} is readable by others; run chmod 600 on it",
            path.display()
        );
    }
    let mut text = String::new();
    File::open(path)
        .and_then(|f| f.take(1024).read_to_string(&mut text))
        .map_err(|e| io_err("cannot read key file", path, &e))?;
    let decoded = hex_decode::<32>(text.trim_end_matches('\n'));
    text.clear();
    match decoded {
        Some(seed) => Ok(SigningKey::from_bytes(&seed)),
        None => fail("key file must hold exactly 64 hex characters (a 32-byte seed)"),
    }
}

fn sign(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> Result<(), ToolError> {
    let mut key: Option<&String> = None;
    let mut manifest: Option<&String> = None;
    let mut force = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--key" if key.is_none() => key = it.next(),
            "--force" => force = true,
            s if !s.starts_with("--") && manifest.is_none() => manifest = Some(a),
            _ => return fail(USAGE),
        }
    }
    let (Some(key), Some(manifest)) = (key, manifest) else {
        return fail(USAGE);
    };
    let manifest = Path::new(manifest);
    let bytes = fs::read(manifest).map_err(|e| io_err("cannot read", manifest, &e))?;
    core_update::parse_unsigned(&bytes)
        .map_err(|e| ToolError(format!("manifest is not valid, not signing: {e}")))?;

    // The key lives only inside this call; only the signature leaves it.
    let signature = hex_encode(
        &load_signing_key(Path::new(key), err)?
            .sign(&bytes)
            .to_bytes(),
    );

    let mut sig_name = manifest.as_os_str().to_owned();
    sig_name.push(".sig");
    let sig_path = PathBuf::from(sig_name);
    let mut opts = OpenOptions::new();
    opts.write(true);
    if force {
        opts.create(true).truncate(true);
    } else {
        opts.create_new(true);
    }
    let mut file = opts.open(&sig_path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            ToolError(format!(
                "{} already exists; use --force to replace it",
                sig_path.display()
            ))
        } else {
            io_err("cannot write", &sig_path, &e)
        }
    })?;
    file.write_all(format!("{signature}\n").as_bytes())
        .map_err(|e| io_err("cannot write", &sig_path, &e))?;
    writeln!(out, "signature written to {}", sig_path.display()).map_err(|e| werr(&e))
}

// ------------------------------------------------------------------ verify

fn verify(args: &[String], out: &mut dyn Write) -> Result<(), ToolError> {
    let (pubkey, manifest) = match args {
        [flag, pubkey, manifest] if flag == "--pubkey" => (pubkey, manifest),
        _ => return fail(USAGE),
    };
    let Some(public) = hex_decode::<32>(pubkey) else {
        return fail("--pubkey must be 64 hex characters");
    };
    let manifest = Path::new(manifest);
    let bytes = fs::read(manifest).map_err(|e| io_err("cannot read", manifest, &e))?;
    let mut sig_name = manifest.as_os_str().to_owned();
    sig_name.push(".sig");
    let sig_path = PathBuf::from(sig_name);
    let sig = fs::read_to_string(&sig_path).map_err(|e| io_err("cannot read", &sig_path, &e))?;
    let parsed = core_update::verify_manifest(&bytes, &sig, &[public])
        .map_err(|e| ToolError(format!("verification failed: {e}")))?;
    writeln!(out, "signature OK").map_err(|e| werr(&e))?;
    writeln!(out, "version {}", parsed.version).map_err(|e| werr(&e))?;
    for f in &parsed.files {
        writeln!(
            out,
            "file {:?} {} {} {}",
            f.kind,
            f.url,
            f.size,
            hex_encode(&f.sha256)
        )
        .map_err(|e| werr(&e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    const ABC_SHA: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn temp_dir() -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "update-tool-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(dir).unwrap()
    }

    fn call(args: &[&str]) -> (Result<(), ToolError>, String) {
        let args: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let r = run(&args, &mut out, &mut err);
        let mut text = String::from_utf8(out).unwrap();
        text.push_str(&String::from_utf8(err).unwrap());
        (r, text)
    }

    fn s(p: &Path) -> &str {
        p.to_str().unwrap()
    }

    fn manifest_text() -> String {
        format!(
            "{}\nchannel stable\nversion 1.2.3\n\
             file app https://updates.example.invalid/app.zip 3 {ABC_SHA}\n",
            core_update::HEADER
        )
    }

    /// Makes a key in a fresh dir; returns (dir, key path, public hex, seed hex).
    fn make_key() -> (PathBuf, PathBuf, String, String) {
        let dir = temp_dir();
        let key = dir.join("signing.key");
        let (r, text) = call(&["keygen", "--out", s(&key)]);
        r.unwrap();
        let public = text
            .lines()
            .find_map(|l| l.strip_prefix("public key: "))
            .unwrap()
            .to_string();
        let seed = fs::read_to_string(&key).unwrap().trim_end().to_string();
        (dir, key, public, seed)
    }

    #[test]
    fn keygen_sign_verify_round_trip() {
        let (dir, key, public, seed) = make_key();
        let manifest = dir.join("manifest.txt");
        fs::write(&manifest, manifest_text()).unwrap();
        let (r, text) = call(&["sign", "--key", s(&key), s(&manifest)]);
        r.unwrap();
        assert!(!text.contains(&seed));

        let sig = fs::read_to_string(dir.join("manifest.txt.sig")).unwrap();
        assert_eq!(sig.len(), 129);
        let pk = hex_decode::<32>(&public).unwrap();
        let m = core_update::verify_manifest(manifest_text().as_bytes(), &sig, &[pk]).unwrap();
        assert_eq!(m.version.to_string(), "1.2.3");

        let (r, text) = call(&["verify", "--pubkey", &public, s(&manifest)]);
        r.unwrap();
        assert!(text.contains("1.2.3") && text.contains("app.zip"));
        assert!(!text.contains(&seed));
    }

    #[test]
    fn keygen_file_mode_and_no_overwrite() {
        let (dir, key, public, seed) = make_key();
        assert_eq!(
            fs::metadata(&key).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(seed.len(), 64);
        assert_eq!(public.len(), 64);
        let (r, text) = call(&["keygen", "--out", s(&key)]);
        let msg = r.unwrap_err().to_string();
        assert!(!msg.contains(&seed) && !text.contains(&seed));
        assert_eq!(fs::read_to_string(&key).unwrap().trim_end(), seed);
        drop(dir);
    }

    #[test]
    fn keygen_prints_trusted_keys_line_and_needs_out() {
        let (dir, _, public, seed) = make_key();
        let key2 = dir.join("second.key");
        let (r, text) = call(&["keygen", "--out", s(&key2)]);
        r.unwrap();
        assert!(text.contains("TRUSTED_KEYS"));
        assert!(!text.contains(&seed));
        assert!(!text.contains(&fs::read_to_string(&key2).unwrap().trim_end().to_string()));
        assert!(call(&["keygen"]).0.is_err());
        let _ = public;
    }

    #[test]
    fn keygen_refuses_path_inside_git_repo() {
        let dir = temp_dir();
        fs::create_dir(dir.join(".git")).unwrap();
        let sub = dir.join("deep");
        fs::create_dir(&sub).unwrap();
        for target in [dir.join("k.key"), sub.join("k.key")] {
            let msg = call(&["keygen", "--out", s(&target)])
                .0
                .unwrap_err()
                .to_string();
            assert!(msg.contains("outside the repo"), "{msg}");
            assert!(!target.exists());
        }
    }

    #[test]
    fn sign_refuses_invalid_manifest() {
        let (dir, key, _, _) = make_key();
        let manifest = dir.join("bad.txt");
        fs::write(&manifest, "not a manifest\n").unwrap();
        let (r, _) = call(&["sign", "--key", s(&key), s(&manifest)]);
        assert!(r.is_err());
        assert!(!dir.join("bad.txt.sig").exists());
    }

    #[test]
    fn sign_refuses_overwrite_without_force() {
        let (dir, key, public, _) = make_key();
        let manifest = dir.join("manifest.txt");
        fs::write(&manifest, manifest_text()).unwrap();
        call(&["sign", "--key", s(&key), s(&manifest)]).0.unwrap();
        let first = fs::read_to_string(dir.join("manifest.txt.sig")).unwrap();
        let msg = call(&["sign", "--key", s(&key), s(&manifest)])
            .0
            .unwrap_err()
            .to_string();
        assert!(msg.contains("--force"));
        // A new manifest, signed again with --force, replaces the signature.
        fs::write(&manifest, manifest_text().replace("1.2.3", "1.2.4")).unwrap();
        call(&["sign", "--key", s(&key), "--force", s(&manifest)])
            .0
            .unwrap();
        assert_ne!(
            fs::read_to_string(dir.join("manifest.txt.sig")).unwrap(),
            first
        );
        call(&["verify", "--pubkey", &public, s(&manifest)])
            .0
            .unwrap();
    }

    #[test]
    fn bad_seed_files_are_rejected_without_echo() {
        let dir = temp_dir();
        let manifest = dir.join("manifest.txt");
        fs::write(&manifest, manifest_text()).unwrap();
        let secretish = "zz".repeat(32);
        for content in ["", "abcd\n", &secretish, &"a".repeat(66), &"a".repeat(63)] {
            let key = dir.join("bad.key");
            fs::write(&key, content).unwrap();
            let (r, text) = call(&["sign", "--key", s(&key), s(&manifest)]);
            let msg = r.unwrap_err().to_string();
            assert!(!msg.contains(&secretish) && !text.contains(&secretish));
            assert!(!dir.join("manifest.txt.sig").exists());
        }
    }

    #[test]
    fn wide_key_mode_warns() {
        let (dir, key, _, _) = make_key();
        fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
        let manifest = dir.join("manifest.txt");
        fs::write(&manifest, manifest_text()).unwrap();
        let (r, text) = call(&["sign", "--key", s(&key), s(&manifest)]);
        r.unwrap();
        assert!(text.contains("warning"));
    }

    #[test]
    fn hash_and_file_line_match_known_sha256() {
        let dir = temp_dir();
        let file = dir.join("abc.bin");
        fs::write(&file, "abc").unwrap();
        let (r, text) = call(&["hash", s(&file)]);
        r.unwrap();
        assert_eq!(text.trim(), format!("3 {ABC_SHA}"));
        let url = "https://updates.example.invalid/app.zip";
        let (r, text) = call(&["file-line", "app", url, s(&file)]);
        r.unwrap();
        assert_eq!(text.trim(), format!("file app {url} 3 {ABC_SHA}"));
        assert!(call(&["file-line", "other", url, s(&file)]).0.is_err());
        assert!(
            call(&["file-line", "app", "http://x/y", s(&file)])
                .0
                .is_err()
        );
    }

    #[test]
    fn signature_from_another_key_fails_verify() {
        let (dir, key, _, _) = make_key();
        let (_, _, other_public, _) = make_key();
        let manifest = dir.join("manifest.txt");
        fs::write(&manifest, manifest_text()).unwrap();
        call(&["sign", "--key", s(&key), s(&manifest)]).0.unwrap();
        let msg = call(&["verify", "--pubkey", &other_public, s(&manifest)])
            .0
            .unwrap_err()
            .to_string();
        assert!(msg.contains("verification failed"));
        assert!(
            call(&["verify", "--pubkey", "abc", s(&manifest)])
                .0
                .is_err()
        );
    }

    #[test]
    fn tampered_manifest_fails_verify() {
        let (dir, key, public, _) = make_key();
        let manifest = dir.join("manifest.txt");
        fs::write(&manifest, manifest_text()).unwrap();
        call(&["sign", "--key", s(&key), s(&manifest)]).0.unwrap();
        fs::write(&manifest, manifest_text().replace("1.2.3", "9.9.9")).unwrap();
        assert!(
            call(&["verify", "--pubkey", &public, s(&manifest)])
                .0
                .is_err()
        );
    }
}
