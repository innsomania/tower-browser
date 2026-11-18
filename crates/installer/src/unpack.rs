//! Safe unpacking of a downloaded zip and the external tools it uses.
//!
//! Three layers, because the archive is untrusted even after its SHA-256
//! matched (the signer could have shipped a bad archive, and the tools are
//! not hardened):
//!
//! 1. the entry list (`zipinfo -1`) is checked *before* anything is written:
//!    no absolute path, no `..`/`.` or empty component, no backslash, no
//!    control character, and every entry under the one expected top item;
//! 2. extraction (`ditto -x -k`) goes into a fresh empty directory;
//! 3. the extracted tree is walked without following links: exactly one
//!    top-level item with the expected name; no device, fifo or socket; no
//!    setuid/setgid file; every symlink is relative, uses `..` only at the
//!    start, and does not climb above the top item.
//!
//! Why the symlink rule is strict: a target such as `../s/..` can leave the
//! tree when `s` is itself a link, even though it looks inside lexically.
//! Allowing `..` only up front means the rest of the path only goes down,
//! and every link on the way is checked by the same rule.

use std::ffi::OsStr;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use crate::InstallError;

const ZIPINFO: &str = "/usr/bin/zipinfo";
const DITTO: &str = "/usr/bin/ditto";
const MAX_LISTING_BYTES: usize = 64 * 1024 * 1024;
const MAX_DEPTH: usize = 128;

fn unsafe_archive(why: &str) -> InstallError {
    InstallError::UnsafeArchive(why.to_owned())
}

/// Runs an external tool by absolute path (never through a shell) and
/// returns its stdout.
pub(crate) fn run_tool(
    tool: &'static str,
    program: &str,
    args: &[&OsStr],
) -> Result<Vec<u8>, InstallError> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(InstallError::ToolFailed {
            tool,
            status: out.status.code(),
        });
    }
    Ok(out.stdout)
}

/// Copies a directory tree with `ditto` (keeps links and attributes).
pub(crate) fn ditto_copy(src: &Path, dst: &Path) -> Result<(), InstallError> {
    run_tool("ditto", DITTO, &[src.as_os_str(), dst.as_os_str()]).map(|_| ())
}

/// Unpacks `zip` into the new directory `out_dir` and returns the path of the
/// single top-level item `top` inside it.
///
/// # Errors
/// [`InstallError::UnsafeArchive`] for any rule above, tool and I/O errors.
pub(crate) fn unpack(zip: &Path, out_dir: &Path, top: &str) -> Result<PathBuf, InstallError> {
    let listing = run_tool("zipinfo", ZIPINFO, &[OsStr::new("-1"), zip.as_os_str()])?;
    if listing.len() > MAX_LISTING_BYTES {
        return Err(unsafe_archive("entry list too large"));
    }
    let listing =
        std::str::from_utf8(&listing).map_err(|_| unsafe_archive("entry name is not UTF-8"))?;
    check_listing(listing, top)?;

    std::fs::create_dir(out_dir)?;
    run_tool(
        "ditto",
        DITTO,
        &[
            OsStr::new("-x"),
            OsStr::new("-k"),
            zip.as_os_str(),
            out_dir.as_os_str(),
        ],
    )?;
    check_tree(out_dir, top)?;
    Ok(out_dir.join(top))
}

/// Checks the `zipinfo -1` output (one name per line).
pub(crate) fn check_listing(listing: &str, top: &str) -> Result<(), InstallError> {
    let mut count = 0usize;
    for name in listing.lines() {
        check_name(name, top)?;
        count += 1;
    }
    if count == 0 {
        return Err(unsafe_archive("archive is empty"));
    }
    Ok(())
}

fn check_name(name: &str, top: &str) -> Result<(), InstallError> {
    if name.is_empty() {
        return Err(unsafe_archive("empty entry name"));
    }
    if name.contains('\\') || name.chars().any(char::is_control) {
        return Err(unsafe_archive(
            "entry name has a backslash or control character",
        ));
    }
    if name.starts_with('/') {
        return Err(unsafe_archive("absolute path in archive"));
    }
    let trimmed = name.strip_suffix('/').unwrap_or(name);
    for (i, part) in trimmed.split('/').enumerate() {
        if part.is_empty() || part == "." || part == ".." {
            return Err(unsafe_archive("bad path component in archive"));
        }
        if i == 0 && part != top {
            return Err(unsafe_archive("entry outside the expected top-level item"));
        }
    }
    Ok(())
}

/// Walks the extracted tree (links are never followed).
pub(crate) fn check_tree(root: &Path, top: &str) -> Result<(), InstallError> {
    let mut entries = std::fs::read_dir(root)?;
    let first = entries
        .next()
        .ok_or_else(|| unsafe_archive("nothing was extracted"))??;
    if entries.next().is_some() || first.file_name() != OsStr::new(top) {
        return Err(unsafe_archive("unexpected top-level items"));
    }
    let top_path = first.path();
    if !std::fs::symlink_metadata(&top_path)?.is_dir() {
        return Err(unsafe_archive("top-level item is not a directory"));
    }
    walk(&top_path, 0)
}

/// `depth` = number of directories between the top item and `dir`.
fn walk(dir: &Path, depth: usize) -> Result<(), InstallError> {
    if depth > MAX_DEPTH {
        return Err(unsafe_archive("directories nested too deep"));
    }
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let meta = std::fs::symlink_metadata(&path)?;
        let kind = meta.file_type();
        if kind.is_symlink() {
            check_link_target(&std::fs::read_link(&path)?, depth)?;
        } else if kind.is_dir() {
            walk(&path, depth + 1)?;
        } else if kind.is_file() {
            if meta.mode() & 0o6000 != 0 {
                return Err(unsafe_archive("setuid or setgid file"));
            }
        } else if kind.is_block_device()
            || kind.is_char_device()
            || kind.is_fifo()
            || kind.is_socket()
        {
            return Err(unsafe_archive("special file in archive"));
        } else {
            return Err(unsafe_archive("unknown file type in archive"));
        }
    }
    Ok(())
}

/// `depth` is how far the link's directory is below the top item.
fn check_link_target(target: &Path, depth: usize) -> Result<(), InstallError> {
    if target.as_os_str().is_empty() || target.is_absolute() {
        return Err(unsafe_archive("symlink with empty or absolute target"));
    }
    let mut up = 0usize;
    let mut seen_name = false;
    for part in target.components() {
        match part {
            Component::Normal(_) => seen_name = true,
            Component::CurDir => {}
            Component::ParentDir if !seen_name => up += 1,
            _ => return Err(unsafe_archive("symlink target not allowed")),
        }
    }
    if up > depth {
        return Err(unsafe_archive("symlink leaves the extracted folder"));
    }
    Ok(())
}

/// Moves the engine framework into `<app>/Contents/Frameworks/`, replacing an
/// existing copy. Writes nothing else into the bundle (a stray file would
/// break the code signature).
pub(crate) fn assemble(app: &Path, framework: &Path) -> Result<(), InstallError> {
    let frameworks = app.join("Contents").join("Frameworks");
    std::fs::create_dir_all(&frameworks)?;
    let name = framework
        .file_name()
        .ok_or_else(|| unsafe_archive("framework has no name"))?;
    let target = frameworks.join(name);
    remove_any(&target)?;
    std::fs::rename(framework, &target)?;
    Ok(())
}

/// Removes a file, link or directory tree if present (links are not followed).
pub(crate) fn remove_any(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bad(listing: &str) {
        assert!(
            matches!(
                check_listing(listing, "T.app"),
                Err(InstallError::UnsafeArchive(_))
            ),
            "should reject {listing:?}"
        );
    }

    #[test]
    fn listing_rules() {
        assert!(check_listing("T.app/\nT.app/a/b\nT.app/a/\n", "T.app").is_ok());
        bad("");
        bad("/etc/passwd\n");
        bad("T.app/../x\n");
        bad("T.app/./x\n");
        bad("../T.app/x\n");
        bad("T.app//x\n");
        bad("T.app\\x\n");
        bad("T.app/a\tb\n");
        bad("Other.app/x\n");
        bad("T.app/x\n\nT.app/y\n");
        bad("T.app/x\nOther/y\n");
    }

    #[test]
    fn link_target_rules() {
        assert!(check_link_target(Path::new("A"), 0).is_ok());
        assert!(check_link_target(Path::new("../x/y"), 1).is_ok());
        assert!(check_link_target(Path::new("./x"), 0).is_ok());
        assert!(check_link_target(Path::new("../x"), 0).is_err());
        assert!(check_link_target(Path::new("/etc"), 3).is_err());
        assert!(check_link_target(Path::new("../s/.."), 5).is_err());
        assert!(check_link_target(Path::new(""), 5).is_err());
    }
}
