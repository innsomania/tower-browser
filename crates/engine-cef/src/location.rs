//! Where the Chromium Embedded Framework lives at run time.
//!
//! This is the one place that decides it. Resolution order:
//! 1. the folder named by the `TOWER_CEF_DIR` environment variable (a folder
//!    that directly contains `Chromium Embedded Framework.framework`), if set;
//! 2. the copy inside the app bundle (`Contents/Frameworks` next to the main
//!    program; three folders above a helper program).
//!
//! The helper programs inherit the environment of the main program, so both
//! agree. A later installer that downloads CEF from a server only has to put
//! it into a folder and point `TOWER_CEF_DIR` at it (or place it in the bundle).

use std::path::{Path, PathBuf};

/// Environment variable that overrides the CEF folder.
pub const CEF_DIR_ENV: &str = "TOWER_CEF_DIR";

/// File name of the framework folder.
pub const FRAMEWORK_DIR_NAME: &str = "Chromium Embedded Framework.framework";

/// Path of the framework's binary relative to the CEF folder.
pub const FRAMEWORK_BINARY: &str =
    "Chromium Embedded Framework.framework/Chromium Embedded Framework";

/// Which program asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The main browser program (`Tower Browser.app/Contents/MacOS/Tower Browser`).
    Browser,
    /// A helper program inside `Tower Browser.app/Contents/Frameworks/<name>.app`.
    Helper,
}

/// Why the CEF folder could not be found.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum LocationError {
    /// The program's own path is unknown.
    #[error("cannot find the path of the running program: {0}")]
    NoExe(String),
    /// The folder does not contain the framework.
    #[error("no `{FRAMEWORK_DIR_NAME}` in {0} (set {CEF_DIR_ENV} to a folder that contains it)")]
    Missing(PathBuf),
}

/// The folder that contains the framework, for the running program.
///
/// # Errors
/// [`LocationError`] when the folder or the framework in it does not exist.
pub fn cef_dir(role: Role) -> Result<PathBuf, LocationError> {
    let exe = std::env::current_exe().map_err(|e| LocationError::NoExe(e.to_string()))?;
    resolve(std::env::var_os(CEF_DIR_ENV).map(PathBuf::from), &exe, role)
}

/// [`cef_dir`] with the inputs passed in (testable without touching the process).
///
/// # Errors
/// [`LocationError::Missing`] when the chosen folder has no framework.
pub fn resolve(
    configured: Option<PathBuf>,
    exe: &Path,
    role: Role,
) -> Result<PathBuf, LocationError> {
    let dir = match configured {
        Some(dir) => dir,
        None => {
            let macos = exe.parent().unwrap_or(exe);
            match role {
                Role::Browser => macos.join("../Frameworks"),
                Role::Helper => macos.join("../../.."),
            }
        }
    };
    if dir.join(FRAMEWORK_DIR_NAME).is_dir() {
        // Resolve `..` so CEF gets a clean absolute path.
        Ok(dir.canonicalize().unwrap_or(dir))
    } else {
        Err(LocationError::Missing(dir))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_bundle(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("tower-loc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Tower Browser.app/Contents/MacOS")).unwrap();
        std::fs::create_dir_all(
            root.join("Tower Browser.app/Contents/Frameworks")
                .join(FRAMEWORK_DIR_NAME),
        )
        .unwrap();
        std::fs::create_dir_all(
            root.join(
                "Tower Browser.app/Contents/Frameworks/Tower Browser Helper.app/Contents/MacOS",
            ),
        )
        .unwrap();
        root
    }

    #[test]
    fn browser_and_helper_find_the_bundled_framework() {
        let root = fake_bundle("bundle");
        let frameworks = root
            .join("Tower Browser.app/Contents/Frameworks")
            .canonicalize()
            .unwrap();
        let main = root.join("Tower Browser.app/Contents/MacOS/Tower Browser");
        let helper =
            root.join("Tower Browser.app/Contents/Frameworks/Tower Browser Helper.app/Contents/MacOS/Tower Browser Helper");
        assert_eq!(resolve(None, &main, Role::Browser).unwrap(), frameworks);
        assert_eq!(resolve(None, &helper, Role::Helper).unwrap(), frameworks);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn configured_folder_wins_and_must_hold_the_framework() {
        let root = fake_bundle("env");
        let frameworks = root.join("Tower Browser.app/Contents/Frameworks");
        let exe = Path::new("/nowhere/Tower Browser");
        assert!(resolve(Some(frameworks.clone()), exe, Role::Browser).is_ok());
        let empty = root.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(
            resolve(Some(empty.clone()), exe, Role::Browser),
            Err(LocationError::Missing(empty))
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
