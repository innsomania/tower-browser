//! Atomic swap of the new app into the destination, with rollback.
//!
//! Names inside `<dest>`: the live app `<NAME>`, the staged copy `.<NAME>.new`
//! and the backup `.<NAME>.old`. Both hidden names are on the same
//! filesystem as the live app so every step is a rename.
//!
//! Steps: stage the new app as `.new`; move the live app (if any) to `.old`;
//! rename `.new` to `<NAME>`; remove `.old`. If a step fails after the live
//! app was moved away, the partial new app is removed and `.old` is renamed
//! back, then the error is returned. A crash between steps leaves at most a
//! `.new` and/or `.old`; [`recover_leftovers`] (run at the start of every
//! install) restores a lone `.old` and deletes the rest.

use std::path::{Path, PathBuf};

use crate::unpack::{ditto_copy, remove_any};
use crate::{APP_BUNDLE_NAME, InstallError};

/// Points where a test can inject a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SwapStage {
    /// The old app was moved to `.old`; the new one is not in place yet.
    AfterBackup,
    /// The new app is in place; the backup is not removed yet.
    AfterNewInPlace,
}

fn hidden(dest: &Path, suffix: &str) -> PathBuf {
    dest.join(format!(".{APP_BUNDLE_NAME}.{suffix}"))
}

fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Cleans what an earlier crashed run left behind: a `.old` with no live app
/// is restored first, any other `.old` and any `.new` are removed.
pub(crate) fn recover_leftovers(dest: &Path) -> Result<(), InstallError> {
    if !exists(dest) {
        return Ok(());
    }
    let live = dest.join(APP_BUNDLE_NAME);
    let old = hidden(dest, "old");
    let new = hidden(dest, "new");
    if exists(&old) && !exists(&live) {
        std::fs::rename(&old, &live)?;
    }
    remove_any(&old)?;
    remove_any(&new)?;
    Ok(())
}

/// Moves a directory; across volumes it copies with `ditto` then removes the
/// source.
fn move_dir(src: &Path, dst: &Path) -> Result<(), InstallError> {
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            if let Err(copy_err) = ditto_copy(src, dst) {
                let _ = remove_any(dst);
                return Err(copy_err);
            }
            remove_any(src)?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

/// Puts `new_app` (a finished bundle) at `<dest>/<APP_BUNDLE_NAME>`.
/// `hook` is called at each [`SwapStage`]; an error from it behaves like a
/// failing step (production passes a hook that never fails).
pub(crate) fn swap_into_place(
    dest: &Path,
    new_app: &Path,
    hook: &dyn Fn(SwapStage) -> std::io::Result<()>,
) -> Result<(), InstallError> {
    std::fs::create_dir_all(dest)?;
    let live = dest.join(APP_BUNDLE_NAME);
    let old = hidden(dest, "old");
    let new = hidden(dest, "new");
    recover_leftovers(dest)?;

    if let Err(e) = move_dir(new_app, &new) {
        let _ = remove_any(&new);
        return Err(e);
    }

    let had_old = exists(&live);
    if had_old && let Err(e) = std::fs::rename(&live, &old) {
        let _ = remove_any(&new);
        return Err(e.into());
    }

    let step = hook(SwapStage::AfterBackup)
        .and_then(|()| std::fs::rename(&new, &live))
        .and_then(|()| hook(SwapStage::AfterNewInPlace));
    if let Err(e) = step {
        // Roll back: drop whatever is at the live path, bring the backup back.
        let _ = remove_any(&live);
        if had_old {
            std::fs::rename(&old, &live)?;
        }
        let _ = remove_any(&new);
        return Err(e.into());
    }
    // The install is done; a failed cleanup is retried by the next run.
    let _ = remove_any(&old);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::TempDir;

    fn make_app(path: &Path, marker: &str) {
        std::fs::create_dir_all(path.join("Contents")).unwrap();
        std::fs::write(path.join("Contents/marker"), marker).unwrap();
    }

    fn marker(dest: &Path) -> String {
        std::fs::read_to_string(dest.join(APP_BUNDLE_NAME).join("Contents/marker")).unwrap()
    }

    fn no_leftovers(dest: &Path) {
        assert!(!exists(&hidden(dest, "new")));
        assert!(!exists(&hidden(dest, "old")));
    }

    #[test]
    fn swap_replaces_and_cleans() {
        let t = TempDir::new();
        let dest = t.path().join("dest");
        make_app(&dest.join(APP_BUNDLE_NAME), "old");
        let staged = t.path().join("staged.app");
        make_app(&staged, "new");
        swap_into_place(&dest, &staged, &|_| Ok(())).unwrap();
        assert_eq!(marker(&dest), "new");
        no_leftovers(&dest);
    }

    #[test]
    fn failure_after_backup_restores_old_app() {
        for stage in [SwapStage::AfterBackup, SwapStage::AfterNewInPlace] {
            let t = TempDir::new();
            let dest = t.path().join("dest");
            make_app(&dest.join(APP_BUNDLE_NAME), "old");
            let staged = t.path().join("staged.app");
            make_app(&staged, "new");
            let result = swap_into_place(&dest, &staged, &|s| {
                if s == stage {
                    Err(std::io::Error::other("injected"))
                } else {
                    Ok(())
                }
            });
            assert!(matches!(result, Err(InstallError::Io(_))), "{stage:?}");
            assert_eq!(marker(&dest), "old", "{stage:?}");
            no_leftovers(&dest);
        }
    }

    #[test]
    fn failure_on_first_install_leaves_no_app() {
        let t = TempDir::new();
        let dest = t.path().join("dest");
        let staged = t.path().join("staged.app");
        make_app(&staged, "new");
        let result = swap_into_place(&dest, &staged, &|s| {
            if s == SwapStage::AfterNewInPlace {
                Err(std::io::Error::other("injected"))
            } else {
                Ok(())
            }
        });
        assert!(result.is_err());
        assert!(!exists(&dest.join(APP_BUNDLE_NAME)));
        no_leftovers(&dest);
    }

    #[test]
    fn lone_old_from_a_crash_is_restored() {
        let t = TempDir::new();
        let dest = t.path().join("dest");
        make_app(&hidden(&dest, "old"), "survivor");
        make_app(&hidden(&dest, "new"), "half");
        recover_leftovers(&dest).unwrap();
        assert_eq!(marker(&dest), "survivor");
        no_leftovers(&dest);
    }

    #[test]
    fn stale_old_is_dropped_when_live_app_exists() {
        let t = TempDir::new();
        let dest = t.path().join("dest");
        make_app(&dest.join(APP_BUNDLE_NAME), "live");
        make_app(&hidden(&dest, "old"), "stale");
        recover_leftovers(&dest).unwrap();
        assert_eq!(marker(&dest), "live");
        no_leftovers(&dest);
        // A missing dest is fine.
        recover_leftovers(&t.path().join("nope")).unwrap();
    }
}
