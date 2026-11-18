//! Copying the user's own new tab wallpaper into the profile folder.
//!
//! The Customize sheet lets the user pick an image file. It is COPIED to
//! `newtab-wallpaper.<ext>` in the profile's data folder (a HEIC image is converted to a JPEG on
//! the way, with the system's `sips`), so the wallpaper keeps working when the original moves; the
//! `newtab.wallpaper` setting stores the path of the copy. It runs on a worker thread (never the UI
//! thread) and writes nothing but this one file name. An image over
//! [`crate::newtab::WALLPAPER_MAX_BYTES`] is refused and nothing changes.

use std::path::{Path, PathBuf};

use crate::newtab::{wallpaper_file_name, wallpaper_size_ok};

/// The name every copied wallpaper starts with (before `.<ext>`).
const STEM: &str = "newtab-wallpaper";

/// The text shown under the swatches when an image is refused.
pub const TOO_BIG: &str = "That image is larger than 20 MB.";
/// The text shown when the file type is not one of the allowed ones.
pub const WRONG_TYPE: &str = "Choose a PNG, JPEG, WebP or HEIC image.";
/// The text shown when copying failed.
pub const COPY_FAILED: &str = "The image could not be used.";

/// Copies `source` into `dir` as `newtab-wallpaper.<ext>` (see [`wallpaper_file_name`]) and
/// returns the path of the copy; an older copy with another extension is removed afterwards.
/// `max_bytes` is the size limit (the real one is [`WALLPAPER_MAX_BYTES`]).
///
/// # Errors
/// The text to show the user: the type is not allowed, the file is too big or empty, or it could
/// not be copied (or, for HEIC, converted). Nothing is changed then.
pub fn copy_into(source: &Path, dir: &Path, max_bytes: u64) -> Result<PathBuf, String> {
    let name = wallpaper_file_name(source).ok_or_else(|| WRONG_TYPE.to_owned())?;
    let size = std::fs::metadata(source)
        .map_err(|_| COPY_FAILED.to_owned())?
        .len();
    if size > max_bytes {
        return Err(TOO_BIG.to_owned());
    }
    if !wallpaper_size_ok(size) {
        return Err(COPY_FAILED.to_owned());
    }
    std::fs::create_dir_all(dir).map_err(|_| COPY_FAILED.to_owned())?;
    let target = dir.join(&name);
    let temp = dir.join(format!(".{name}.tmp"));
    let is_heic = source
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("heic"));
    let made = if is_heic {
        convert_heic(source, &temp)
    } else {
        std::fs::copy(source, &temp)
            .map(|_| ())
            .map_err(|_| COPY_FAILED.to_owned())
    };
    let checked = made.and_then(|()| {
        let copied = std::fs::metadata(&temp)
            .map_err(|_| COPY_FAILED.to_owned())?
            .len();
        if copied > max_bytes {
            Err(TOO_BIG.to_owned())
        } else {
            Ok(())
        }
    });
    if let Err(e) = checked {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    if std::fs::rename(&temp, &target).is_err() {
        let _ = std::fs::remove_file(&temp);
        return Err(COPY_FAILED.to_owned());
    }
    remove_old_copies(dir, &name);
    Ok(target)
}

/// Removes `newtab-wallpaper.*` files in `dir` other than `keep`.
fn remove_old_copies(dir: &Path, keep: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file = entry.file_name();
        let Some(file) = file.to_str() else { continue };
        if file != keep && file.starts_with(&format!("{STEM}.")) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Converts a HEIC image to a JPEG with the system's `sips` (macOS).
#[cfg(target_os = "macos")]
fn convert_heic(source: &Path, out: &Path) -> Result<(), String> {
    let status = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "jpeg"])
        .arg(source)
        .arg("--out")
        .arg(out)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|_| COPY_FAILED.to_owned())?;
    if status.success() {
        Ok(())
    } else {
        Err(COPY_FAILED.to_owned())
    }
}

/// HEIC cannot be converted off macOS.
#[cfg(not(target_os = "macos"))]
fn convert_heic(_source: &Path, _out: &Path) -> Result<(), String> {
    Err(COPY_FAILED.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::newtab::WALLPAPER_MAX_BYTES;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oxira-wall-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_image_is_copied_into_the_profile_folder_and_keeps_working_when_the_original_goes() {
        let root = temp("copy");
        let src = root.join("My Photo.PNG");
        std::fs::write(&src, b"png-bytes").unwrap();
        let profile = root.join("profile");
        let copy = copy_into(&src, &profile, WALLPAPER_MAX_BYTES).unwrap();
        assert_eq!(copy, profile.join("newtab-wallpaper.png"));
        std::fs::remove_file(&src).unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), b"png-bytes");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_new_image_replaces_the_old_copy_even_with_another_extension() {
        let root = temp("replace");
        let profile = root.join("profile");
        let a = root.join("a.png");
        let b = root.join("b.jpg");
        std::fs::write(&a, b"one").unwrap();
        std::fs::write(&b, b"two").unwrap();
        let first = copy_into(&a, &profile, WALLPAPER_MAX_BYTES).unwrap();
        let second = copy_into(&b, &profile, WALLPAPER_MAX_BYTES).unwrap();
        assert!(!first.exists());
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
        let again = copy_into(&a, &profile, WALLPAPER_MAX_BYTES).unwrap();
        assert_eq!(std::fs::read(&again).unwrap(), b"one");
        assert!(!second.exists());
        // Nothing else was left in the folder.
        assert_eq!(std::fs::read_dir(&profile).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_too_big_image_a_wrong_type_and_a_missing_file_are_refused_without_a_change() {
        let root = temp("refuse");
        let profile = root.join("profile");
        let keep = root.join("keep.png");
        std::fs::write(&keep, b"keep").unwrap();
        let kept = copy_into(&keep, &profile, WALLPAPER_MAX_BYTES).unwrap();

        let big = root.join("big.jpg");
        std::fs::write(&big, vec![0_u8; 2048]).unwrap();
        assert_eq!(copy_into(&big, &profile, 1024), Err(TOO_BIG.to_owned()));
        let text = root.join("note.txt");
        std::fs::write(&text, b"x").unwrap();
        assert_eq!(
            copy_into(&text, &profile, WALLPAPER_MAX_BYTES),
            Err(WRONG_TYPE.to_owned())
        );
        let gone = root.join("gone.png");
        assert!(copy_into(&gone, &profile, WALLPAPER_MAX_BYTES).is_err());
        let empty = root.join("empty.png");
        std::fs::write(&empty, b"").unwrap();
        assert!(copy_into(&empty, &profile, WALLPAPER_MAX_BYTES).is_err());
        // The earlier copy is untouched and no temp file is left behind.
        assert_eq!(std::fs::read(&kept).unwrap(), b"keep");
        assert_eq!(std::fs::read_dir(&profile).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}
