//! Builds the macOS app bundle CEF needs: `Oxira.app` with the framework in
//! `Contents/Frameworks` and the helper apps next to it (CEF's own
//! `build_util`). The framework is copied from the folder named by
//! [`location::CEF_DIR_ENV`](crate::location::CEF_DIR_ENV) when set, else from `CEF_PATH`.
//! The app icon comes from `resources/mac/Oxira.icns`.

use std::path::{Path, PathBuf};

use cef::build_util::mac::{BundleInfo, bundle};

/// Name of the app and of its main program.
pub const APP_NAME: &str = "Oxira";

/// File name of the helper program inside `stage`.
pub const HELPER_FILE: &str = "oxira-helper";

/// Creates `<out>/Oxira.app`. `stage` must hold the main program as `Oxira`
/// and the helper program as `oxira-helper`.
///
/// # Errors
/// A message when a file is missing or the bundle cannot be written.
pub fn build(stage: &Path, out: &Path) -> Result<PathBuf, String> {
    for file in [APP_NAME, HELPER_FILE] {
        if !stage.join(file).is_file() {
            return Err(format!("{} is missing", stage.join(file).display()));
        }
    }
    if let Some(dir) = std::env::var_os(crate::location::CEF_DIR_ENV) {
        // CEF's bundler reads the source folder from `CEF_PATH`.
        // SAFETY: single-threaded tool; nothing else reads the environment now.
        unsafe { std::env::set_var("CEF_PATH", dir) };
    }
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let version = semver::Version::new(0, 1, 0);
    let info = BundleInfo::new(APP_NAME, "app.oxira.browser", APP_NAME, "English", version);
    let resources = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources"));
    bundle(out, stage, APP_NAME, HELPER_FILE, resources, info).map_err(|e| e.to_string())
}
