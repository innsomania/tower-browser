//! Safe download file handling: names, collision-free paths, `.part` files,
//! the macOS quarantine flag and the default downloads folder.
//!
//! This crate is pure logic plus filesystem access. It does not transfer
//! bytes (the engine does) and it records nothing about where a file came
//! from: no telemetry, and no source URL in file metadata.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;
use url::Url;

/// Longest file name in bytes that most filesystems accept.
const MAX_NAME_BYTES: usize = 255;
/// Suffix of a file that is still being written.
const PART_SUFFIX: &str = ".part";
/// How many numbered names are tried before giving up.
const MAX_ATTEMPTS: u32 = 10_000;
/// Longest extension (in bytes) that the length cap keeps intact.
const MAX_KEPT_EXT_BYTES: usize = 100;
/// Name used when nothing usable remains.
const FALLBACK_NAME: &str = "download";
/// Extensions that are kept together as one unit.
const COMPOUND_EXTS: [&str; 4] = [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst"];
/// Extensions of files that can run code or change the system.
const DANGEROUS_EXTS: [&str; 22] = [
    "app",
    "pkg",
    "mpkg",
    "dmg",
    "command",
    "sh",
    "zsh",
    "bash",
    "terminal",
    "tool",
    "jar",
    "scpt",
    "applescript",
    "workflow",
    "action",
    "dylib",
    "kext",
    "plugin",
    "prefpane",
    "webloc",
    "inetloc",
    "fileloc",
];

/// Errors returned by this crate.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum DownloadError {
    /// A filesystem error.
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    /// No free file name was found after many attempts.
    #[error("no free file name found")]
    NoFreeName,
    /// The file was moved into place but the quarantine flag could not be
    /// set. The file stays at `path`.
    #[error("could not set the quarantine flag on {}: {source}", path.display())]
    Quarantine {
        /// Where the finished file is.
        path: PathBuf,
        /// The underlying error.
        source: io::Error,
    },
}

/// Turns a server-suggested name into a safe single file name.
///
/// Rules, in order:
/// 1. Only the last non-empty path component (split on `/` and `\`) is kept,
///    so `../../etc/passwd` becomes `passwd`.
/// 2. `:` and control characters are removed; `* ? " < > |` become `_`.
/// 3. Leading dots and spaces are trimmed (no hidden files), as are trailing
///    dots and spaces.
/// 4. If nothing is left, the last path segment of `url` (percent-decoded and
///    cleaned the same way) is used, and then `download`.
/// 5. If the name has no extension and `mime` is one of pdf, zip, png, jpeg,
///    gif, webp, plain text, html, json, mp4 or mp3, the extension is added.
/// 6. The name is cut to 255 UTF-8 bytes on a char boundary, keeping the
///    extension.
pub fn sanitize_file_name(suggested: &str, url: &Url, mime: Option<&str>) -> String {
    let mut name = clean(suggested);
    if name.is_empty() {
        let segment = url
            .path_segments()
            .and_then(|mut s| s.rfind(|p| !p.is_empty()))
            .map(percent_decode)
            .unwrap_or_default();
        name = clean(&segment);
    }
    if name.is_empty() {
        name = FALLBACK_NAME.to_owned();
    }
    if !name.contains('.')
        && let Some(ext) = mime.and_then(extension_for_mime)
    {
        name.push('.');
        name.push_str(ext);
    }
    cap_len(&name)
}

fn clean(raw: &str) -> String {
    let last = raw
        .rsplit(['/', '\\'])
        .find(|p| !p.is_empty())
        .unwrap_or("");
    let replaced: String = last
        .chars()
        .filter(|c| !c.is_control() && *c != ':')
        .map(|c| if "*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    replaced.trim_matches(|c| c == '.' || c == ' ').to_owned()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(v) = std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}

fn extension_for_mime(mime: &str) -> Option<&'static str> {
    let essence = mime.split(';').next()?.trim().to_ascii_lowercase();
    Some(match essence.as_str() {
        "application/pdf" => "pdf",
        "application/zip" => "zip",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "text/plain" => "txt",
        "text/html" => "html",
        "application/json" => "json",
        "video/mp4" => "mp4",
        "audio/mpeg" => "mp3",
        _ => return None,
    })
}

/// Splits a name into stem and extension (the extension keeps its dot).
/// Common compound endings such as `.tar.gz` stay together.
fn split_ext(name: &str) -> (&str, &str) {
    let lower = name.to_ascii_lowercase();
    for c in COMPOUND_EXTS {
        if lower.ends_with(c) && name.len() > c.len() {
            return name.split_at(name.len() - c.len());
        }
    }
    match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    }
}

fn cut_to(s: &str, max: usize) -> &str {
    let mut end = max.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Cuts `stem + ext` to `max` bytes by shortening the stem.
fn shorten(stem: &str, ext: &str, max: usize) -> String {
    let ext = if ext.len() > MAX_KEPT_EXT_BYTES {
        ""
    } else {
        ext
    };
    let cut = cut_to(stem, max.saturating_sub(ext.len())).trim_end_matches(['.', ' ']);
    if cut.is_empty() {
        format!("{FALLBACK_NAME}{ext}")
    } else {
        format!("{cut}{ext}")
    }
}

fn cap_len(name: &str) -> String {
    if name.len() <= MAX_NAME_BYTES {
        return name.to_owned();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    };
    shorten(stem, ext, MAX_NAME_BYTES)
}

/// Returns true for executable or installer file types (case-insensitive
/// extension match). A UI should warn before opening such a file.
pub fn is_dangerous(name: &str) -> bool {
    match name.rsplit_once('.') {
        Some((_, ext)) => DANGEROUS_EXTS.iter().any(|d| ext.eq_ignore_ascii_case(d)),
        None => false,
    }
}

/// Builds candidate `n` (0 is the name itself, `n > 0` adds ` (n)` before the
/// extension), short enough that the `.part` file name also fits.
fn candidate(stem: &str, ext: &str, n: u32) -> String {
    let budget = MAX_NAME_BYTES - PART_SUFFIX.len();
    if n == 0 {
        if stem.len() + ext.len() <= budget {
            return format!("{stem}{ext}");
        }
        return shorten(stem, ext, budget);
    }
    let tag = format!(" ({n})");
    let stem = cut_to(stem, budget.saturating_sub(ext.len() + tag.len()));
    format!("{stem}{tag}{ext}")
}

fn part_name(final_name: &str) -> String {
    format!("{final_name}{PART_SUFFIX}")
}

fn taken(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Picks a free `(final, part)` path pair in `dir` and reserves it.
///
/// Tries `name`, `name (1).ext`, `name (2).ext`, and so on until neither the
/// final file nor its `.part` file exists. The part path is
/// `<final file name>.part`. Compound endings (`.tar.gz`, `.tar.bz2`,
/// `.tar.xz`, `.tar.zst`) stay together. The slot is reserved by atomically
/// creating the empty `.part` file (`create_new`); if another process wins the
/// race the next number is tried. Names too long for the `.part` file to fit
/// in 255 bytes are shortened. Fails if `dir` cannot be written or no free
/// name is found.
pub fn unique_paths(dir: &Path, name: &str) -> Result<(PathBuf, PathBuf), DownloadError> {
    let (stem, ext) = split_ext(name);
    for n in 0..MAX_ATTEMPTS {
        let final_name = candidate(stem, ext, n);
        let final_path = dir.join(&final_name);
        let part_path = dir.join(part_name(&final_name));
        if taken(&final_path) || taken(&part_path) {
            continue;
        }
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part_path)
        {
            Ok(_) => return Ok((final_path, part_path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    Err(DownloadError::NoFreeName)
}

/// Moves the finished `.part` file to its final name and quarantines it.
///
/// `part` is renamed to `final_path` without overwriting anything; if
/// `final_path` exists by now, the next free `name (n).ext` is used. The real
/// final path is returned.
///
/// On macOS the quarantine attribute `com.apple.quarantine` is then set to
/// `0081;<unix seconds in lowercase hex>;Tower Browser;` (no UUID). Nothing else is
/// written: in particular no `kMDItemWhereFroms`. `source_url` is accepted for
/// future use only and is never stored in file metadata. If setting the flag
/// fails, [`DownloadError::Quarantine`] is returned and the file stays at the
/// final path given in the error. On other systems this step does nothing.
pub fn finalize(
    part: &Path,
    final_path: &Path,
    source_url: &Url,
    now_ms: i64,
) -> Result<PathBuf, DownloadError> {
    let _ = source_url;
    let target = move_into_place(part, final_path)?;
    quarantine(&target, now_ms)?;
    Ok(target)
}

fn move_into_place(part: &Path, final_path: &Path) -> Result<PathBuf, DownloadError> {
    let dir = final_path.parent().unwrap_or_else(|| Path::new(""));
    let name = final_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| FALLBACK_NAME.to_owned());
    let (stem, ext) = split_ext(&name);
    for n in 0..MAX_ATTEMPTS {
        let target = if n == 0 {
            final_path.to_path_buf()
        } else {
            dir.join(candidate(stem, ext, n))
        };
        if taken(&target) {
            continue;
        }
        // A hard link fails if the target exists, so nothing is overwritten.
        match std::fs::hard_link(part, &target) {
            Ok(()) => {
                discard_part(part)?;
                return Ok(target);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => {
                // Filesystem without hard links: plain rename.
                if !taken(&target) {
                    std::fs::rename(part, &target)?;
                    return Ok(target);
                }
            }
        }
    }
    Err(DownloadError::NoFreeName)
}

#[cfg(target_os = "macos")]
fn quarantine(path: &Path, now_ms: i64) -> Result<(), DownloadError> {
    let secs = now_ms.max(0) / 1000;
    let value = format!("0081;{secs:x};{};", engine_api::brand::PRODUCT_NAME);
    xattr::set(path, "com.apple.quarantine", value.as_bytes()).map_err(|source| {
        DownloadError::Quarantine {
            path: path.to_path_buf(),
            source,
        }
    })
}

#[cfg(not(target_os = "macos"))]
#[allow(clippy::unnecessary_wraps)]
fn quarantine(_path: &Path, _now_ms: i64) -> Result<(), DownloadError> {
    Ok(())
}

/// Removes a `.part` file; a file that is already gone is not an error.
pub fn discard_part(part: &Path) -> Result<(), DownloadError> {
    match std::fs::remove_file(part) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// The user's `~/Downloads` folder, from the `HOME` environment variable.
///
/// Returns `None` if `HOME` is unset or empty. The folder is never created
/// here and may not exist.
pub fn default_downloads_dir() -> Option<PathBuf> {
    downloads_dir_from(std::env::var_os("HOME"))
}

fn downloads_dir_from(home: Option<OsString>) -> Option<PathBuf> {
    home.filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join("Downloads"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("tower-downloads-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            TempDir(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn san(s: &str) -> String {
        sanitize_file_name(s, &url("https://x.test/"), None)
    }

    #[test]
    fn traversal_and_windows_paths() {
        assert_eq!(san("../../etc/passwd"), "passwd");
        assert_eq!(san("..\\a.exe"), "a.exe");
        assert_eq!(san("C:\\dir\\b.txt"), "b.txt");
        assert_eq!(san("dir/"), "dir");
    }

    #[test]
    fn hidden_and_special_characters() {
        assert_eq!(san(".bashrc"), "bashrc");
        assert_eq!(san("  ..x.txt. . "), "x.txt");
        assert_eq!(san("a\u{0}b\u{7}c\nd.txt"), "abcd.txt");
        assert_eq!(san("a*b?c\"d<e>f|g.txt"), "a_b_c_d_e_f_g.txt");
        assert_eq!(san("a:b.txt"), "ab.txt");
    }

    #[test]
    fn long_name_keeps_multibyte_extension() {
        let name = format!("{}.résumé€", "é".repeat(400));
        let out = san(&name);
        assert!(out.len() <= 255, "{}", out.len());
        assert!(out.ends_with(".résumé€"));
        let ascii = format!("{}.pdf", "a".repeat(1000));
        let out = san(&ascii);
        assert_eq!(out.len(), 255);
        assert!(out.ends_with(".pdf"));
    }

    #[test]
    fn empty_name_falls_back() {
        let u = url("https://x.test/files/report%20v2.pdf?x=1");
        assert_eq!(sanitize_file_name("", &u, None), "report v2.pdf");
        assert_eq!(sanitize_file_name("..", &u, None), "report v2.pdf");
        let root = url("https://x.test/");
        assert_eq!(sanitize_file_name("", &root, None), "download");
        assert_eq!(sanitize_file_name("///", &root, None), "download");
    }

    #[test]
    fn mime_fills_missing_extension() {
        let u = url("https://x.test/");
        assert_eq!(
            sanitize_file_name("doc", &u, Some("application/pdf")),
            "doc.pdf"
        );
        assert_eq!(
            sanitize_file_name("pic", &u, Some("Image/JPEG; q=1")),
            "pic.jpg"
        );
        assert_eq!(sanitize_file_name("doc", &u, Some("x/unknown")), "doc");
        assert_eq!(
            sanitize_file_name("a.bin", &u, Some("application/pdf")),
            "a.bin"
        );
        assert_eq!(
            sanitize_file_name("", &u, Some("text/html")),
            "download.html"
        );
    }

    #[test]
    fn dangerous_types() {
        for n in ["a.app", "A.PKG", "x.Sh", "x.dmg", "l.webloc", "k.kext"] {
            assert!(is_dangerous(n), "{n}");
        }
        for n in ["a.pdf", "app", "x.tar.gz", "shell", ".sh.txt", ""] {
            assert!(!is_dangerous(n), "{n}");
        }
    }

    #[test]
    fn unique_paths_numbers_names() {
        let d = TempDir::new();
        let (f0, p0) = unique_paths(d.path(), "a.pdf").unwrap();
        assert_eq!(f0, d.path().join("a.pdf"));
        assert_eq!(p0, d.path().join("a.pdf.part"));
        assert!(p0.exists());
        let (f1, _) = unique_paths(d.path(), "a.pdf").unwrap();
        assert_eq!(f1, d.path().join("a (1).pdf"));
        let (f2, p2) = unique_paths(d.path(), "a.pdf").unwrap();
        assert_eq!(f2, d.path().join("a (2).pdf"));
        assert_eq!(p2, d.path().join("a (2).pdf.part"));
    }

    #[test]
    fn existing_final_or_part_is_taken() {
        let d = TempDir::new();
        std::fs::write(d.path().join("b.txt"), b"x").unwrap();
        std::fs::write(d.path().join("b (1).txt.part"), b"x").unwrap();
        let (f, _) = unique_paths(d.path(), "b.txt").unwrap();
        assert_eq!(f, d.path().join("b (2).txt"));
    }

    #[test]
    fn compound_and_missing_extensions() {
        let d = TempDir::new();
        unique_paths(d.path(), "x.tar.gz").unwrap();
        let (f, _) = unique_paths(d.path(), "x.tar.gz").unwrap();
        assert_eq!(f, d.path().join("x (1).tar.gz"));
        unique_paths(d.path(), "README").unwrap();
        let (f, _) = unique_paths(d.path(), "README").unwrap();
        assert_eq!(f, d.path().join("README (1)"));
    }

    #[test]
    fn unique_paths_errors_on_missing_dir_and_fits_part_suffix() {
        let d = TempDir::new();
        assert!(unique_paths(&d.path().join("nope"), "a").is_err());
        let long = format!("{}.pdf", "a".repeat(251));
        let (f, p) = unique_paths(d.path(), &long).unwrap();
        assert!(p.file_name().unwrap().len() <= 255);
        assert!(f.to_string_lossy().ends_with(".pdf"));
    }

    #[test]
    fn finalize_renames_and_keeps_content() {
        let d = TempDir::new();
        let (f, p) = unique_paths(d.path(), "c.txt").unwrap();
        std::fs::write(&p, b"hello").unwrap();
        let out = finalize(&p, &f, &url("https://x.test/c"), 1_700_000_000_000).unwrap();
        assert_eq!(out, f);
        assert_eq!(std::fs::read(&out).unwrap(), b"hello");
        assert!(!p.exists());
    }

    #[test]
    fn finalize_picks_new_name_when_final_appeared() {
        let d = TempDir::new();
        let (f, p) = unique_paths(d.path(), "c.txt").unwrap();
        std::fs::write(&p, b"new").unwrap();
        std::fs::write(&f, b"other").unwrap();
        let out = finalize(&p, &f, &url("https://x.test/c"), 0).unwrap();
        assert_eq!(out, d.path().join("c (1).txt"));
        assert_eq!(std::fs::read(&out).unwrap(), b"new");
        assert_eq!(std::fs::read(&f).unwrap(), b"other");
    }

    #[test]
    fn finalize_missing_part_is_an_error() {
        let d = TempDir::new();
        let r = finalize(
            &d.path().join("none.part"),
            &d.path().join("none"),
            &url("https://x.test/"),
            0,
        );
        assert!(r.is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn finalize_sets_quarantine_without_source_url() {
        let d = TempDir::new();
        let (f, p) = unique_paths(d.path(), "q.txt").unwrap();
        std::fs::write(&p, b"q").unwrap();
        let out = finalize(&p, &f, &url("https://secret.test/path"), 1_700_000_000_000).unwrap();
        let v = xattr::get(&out, "com.apple.quarantine").unwrap().unwrap();
        let v = String::from_utf8(v).unwrap();
        assert!(v.starts_with("0081;"), "{v}");
        assert!(v.contains(";Tower Browser;"), "{v}");
        assert_eq!(v, "0081;6553f100;Tower Browser;");
        assert!(
            xattr::get(&out, "com.apple.metadata:kMDItemWhereFroms")
                .unwrap()
                .is_none()
        );
        let all: Vec<_> = xattr::list(&out).unwrap().collect();
        assert!(
            all.iter()
                .all(|n| n != "com.apple.metadata:kMDItemWhereFroms")
        );
    }

    #[test]
    fn discard_part_ignores_missing() {
        let d = TempDir::new();
        discard_part(&d.path().join("missing.part")).unwrap();
        let p = d.path().join("x.part");
        std::fs::write(&p, b"1").unwrap();
        discard_part(&p).unwrap();
        assert!(!p.exists());
    }

    #[test]
    fn downloads_dir_from_home() {
        assert_eq!(
            downloads_dir_from(Some("/home/u".into())),
            Some(PathBuf::from("/home/u/Downloads"))
        );
        assert_eq!(downloads_dir_from(Some("".into())), None);
        assert_eq!(downloads_dir_from(None), None);
    }
}
