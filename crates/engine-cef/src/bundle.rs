//! Builds the macOS app bundle CEF needs: `Oxira.app` with the framework in
//! `Contents/Frameworks` and the helper apps next to it (CEF's own
//! `build_util`). The framework is copied from the folder named by
//! [`location::CEF_DIR_ENV`](crate::location::CEF_DIR_ENV) when set, else from `CEF_PATH`.
//! The app icon comes from `resources/mac/Oxira.icns`.
//!
//! The main app's `Info.plist` also gets the location usage texts (CEF's
//! bundler sets the camera and microphone ones only); without them macOS
//! refuses location to the app, so a site's location permission could never work.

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
    let app =
        bundle(out, stage, APP_NAME, HELPER_FILE, resources, info).map_err(|e| e.to_string())?;
    add_location_usage(&app.join("Contents").join("Info.plist"))?;
    Ok(app)
}

/// The text macOS shows when the app asks for the location.
const LOCATION_TEXT: &str = "Oxira uses your location only when a website you allow asks for it.";

/// Adds `NSLocationWhenInUseUsageDescription` and `NSLocationUsageDescription`
/// to the `Info.plist` at `path`, keeping every other key (and a location text
/// that is already there).
///
/// # Errors
/// A message when the file cannot be read, is not a plist dictionary, or
/// cannot be written.
pub fn add_location_usage(path: &Path) -> Result<(), String> {
    let mut value = plist::Value::from_file(path).map_err(|e| e.to_string())?;
    let dict = value
        .as_dictionary_mut()
        .ok_or_else(|| format!("{} is not a dictionary", path.display()))?;
    for key in [
        "NSLocationWhenInUseUsageDescription",
        "NSLocationUsageDescription",
    ] {
        if !dict.contains_key(key) {
            dict.insert(
                key.to_owned(),
                plist::Value::String(LOCATION_TEXT.to_owned()),
            );
        }
    }
    value.to_file_xml(path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_plist(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("oxira-bundle-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("Info.plist")
    }

    #[test]
    fn the_location_keys_are_added_and_the_others_kept() {
        let path = temp_plist("add");
        let mut dict = plist::Dictionary::new();
        dict.insert("CFBundleName".into(), plist::Value::String("Oxira".into()));
        dict.insert(
            "NSCameraUsageDescription".into(),
            plist::Value::String("camera text".into()),
        );
        plist::Value::Dictionary(dict).to_file_xml(&path).unwrap();

        add_location_usage(&path).unwrap();
        let value = plist::Value::from_file(&path).unwrap();
        let dict = value.as_dictionary().unwrap();
        for key in [
            "NSLocationWhenInUseUsageDescription",
            "NSLocationUsageDescription",
        ] {
            assert_eq!(
                dict.get(key).and_then(|v| v.as_string()),
                Some(LOCATION_TEXT)
            );
        }
        assert_eq!(
            dict.get("CFBundleName").and_then(|v| v.as_string()),
            Some("Oxira")
        );
        assert_eq!(
            dict.get("NSCameraUsageDescription")
                .and_then(|v| v.as_string()),
            Some("camera text")
        );
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn an_existing_location_text_is_not_replaced_and_running_twice_is_fine() {
        let path = temp_plist("keep");
        let mut dict = plist::Dictionary::new();
        dict.insert(
            "NSLocationUsageDescription".into(),
            plist::Value::String("mine".into()),
        );
        plist::Value::Dictionary(dict).to_file_xml(&path).unwrap();
        add_location_usage(&path).unwrap();
        add_location_usage(&path).unwrap();
        let value = plist::Value::from_file(&path).unwrap();
        let dict = value.as_dictionary().unwrap();
        assert_eq!(
            dict.get("NSLocationUsageDescription")
                .and_then(|v| v.as_string()),
            Some("mine")
        );
        assert!(dict.contains_key("NSLocationWhenInUseUsageDescription"));
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn a_missing_file_is_an_error() {
        assert!(add_location_usage(Path::new("/nonexistent/oxira/Info.plist")).is_err());
    }
}
