//! Builds the macOS app bundle CEF needs: `Tower Browser.app` with the framework in
//! `Contents/Frameworks` and the helper apps next to it (CEF's own
//! `build_util`). The framework is copied from the folder named by
//! [`location::CEF_DIR_ENV`](crate::location::CEF_DIR_ENV) when set, else from `CEF_PATH`.
//! The app icon comes from `resources/mac/Tower Browser.icns`.
//!
//! The main app's `Info.plist` also gets the location usage texts (CEF's
//! bundler sets the camera and microphone ones only); without them macOS
//! refuses location to the app, so a site's location permission could never work.
//! It also gets `CFBundleURLTypes` for the `http` and `https` schemes (one entry, role
//! Viewer): without it macOS does not list Tower Browser as a browser, so it could neither be made the
//! default browser nor open links clicked in other apps. The step is idempotent.
//! `CFBundleDocumentTypes` (HTML files) is not added.

use std::path::{Path, PathBuf};

use cef::build_util::mac::{BundleInfo, bundle};
use engine_api::brand;

/// Name of the app and of its main program.
pub const APP_NAME: &str = brand::PRODUCT_NAME;

/// File name of the helper program inside `stage`.
pub const HELPER_FILE: &str = "tower-helper";

/// Creates `<out>/Tower Browser.app`. `stage` must hold the main program as `Tower Browser`
/// and the helper program as `tower-helper`.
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
    // One source for the version: the package version. The updater reads it back from Info.plist.
    let version = semver::Version::parse(env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string())?;
    let info = BundleInfo::new(APP_NAME, brand::BUNDLE_ID, APP_NAME, "English", version);
    let resources = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources"));
    let app =
        bundle(out, stage, APP_NAME, HELPER_FILE, resources, info).map_err(|e| e.to_string())?;
    let plist_path = app.join("Contents").join("Info.plist");
    add_location_usage(&plist_path)?;
    add_url_types(&plist_path)?;
    Ok(app)
}

/// The text macOS shows when the app asks for the location.
const LOCATION_TEXT: &str = concat!(
    engine_api::product_name!(),
    " uses your location only when a website you allow asks for it."
);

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

/// The `CFBundleURLName` of the entry [`add_url_types`] writes.
const URL_NAME: &str = "Web site URL";

/// The schemes Tower Browser opens as a browser.
const URL_SCHEMES: [&str; 2] = ["http", "https"];

/// Adds `CFBundleURLTypes` with one entry (`CFBundleURLName` "Web site URL",
/// `CFBundleURLSchemes` `http` and `https`, `CFBundleTypeRole` "Viewer") to the
/// `Info.plist` at `path`, keeping every other key. When the key is already
/// there with an entry that lists both schemes nothing changes, so running it
/// twice adds nothing; other entries already present are kept.
///
/// # Errors
/// A message when the file cannot be read, is not a plist dictionary, or
/// cannot be written.
pub fn add_url_types(path: &Path) -> Result<(), String> {
    let mut value = plist::Value::from_file(path).map_err(|e| e.to_string())?;
    let dict = value
        .as_dictionary_mut()
        .ok_or_else(|| format!("{} is not a dictionary", path.display()))?;
    let mut types: Vec<plist::Value> = dict
        .get("CFBundleURLTypes")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let has_web = types.iter().any(|entry| {
        let schemes = entry
            .as_dictionary()
            .and_then(|d| d.get("CFBundleURLSchemes"))
            .and_then(|v| v.as_array());
        schemes.is_some_and(|list| {
            URL_SCHEMES
                .iter()
                .all(|s| list.iter().any(|v| v.as_string() == Some(s)))
        })
    });
    if has_web {
        return Ok(());
    }
    let mut entry = plist::Dictionary::new();
    entry.insert(
        "CFBundleURLName".to_owned(),
        plist::Value::String(URL_NAME.to_owned()),
    );
    entry.insert(
        "CFBundleURLSchemes".to_owned(),
        plist::Value::Array(
            URL_SCHEMES
                .iter()
                .map(|s| plist::Value::String((*s).to_owned()))
                .collect(),
        ),
    );
    entry.insert(
        "CFBundleTypeRole".to_owned(),
        plist::Value::String("Viewer".to_owned()),
    );
    types.push(plist::Value::Dictionary(entry));
    dict.insert("CFBundleURLTypes".to_owned(), plist::Value::Array(types));
    value.to_file_xml(path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_plist(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("tower-bundle-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("Info.plist")
    }

    #[test]
    fn the_location_keys_are_added_and_the_others_kept() {
        let path = temp_plist("add");
        let mut dict = plist::Dictionary::new();
        dict.insert(
            "CFBundleName".into(),
            plist::Value::String("Tower Browser".into()),
        );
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
            Some("Tower Browser")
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
        assert!(add_location_usage(Path::new("/nonexistent/tower/Info.plist")).is_err());
    }

    #[test]
    fn the_url_types_list_http_and_https_and_keep_the_other_keys() {
        let path = temp_plist("urltypes");
        let mut dict = plist::Dictionary::new();
        dict.insert(
            "CFBundleName".into(),
            plist::Value::String("Tower Browser".into()),
        );
        plist::Value::Dictionary(dict).to_file_xml(&path).unwrap();
        add_location_usage(&path).unwrap();
        add_url_types(&path).unwrap();

        let value = plist::Value::from_file(&path).unwrap();
        let dict = value.as_dictionary().unwrap();
        let types = dict.get("CFBundleURLTypes").unwrap().as_array().unwrap();
        assert_eq!(types.len(), 1);
        let entry = types[0].as_dictionary().unwrap();
        assert_eq!(
            entry.get("CFBundleURLName").and_then(|v| v.as_string()),
            Some("Web site URL")
        );
        assert_eq!(
            entry.get("CFBundleTypeRole").and_then(|v| v.as_string()),
            Some("Viewer")
        );
        let schemes: Vec<&str> = entry
            .get("CFBundleURLSchemes")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_string())
            .collect();
        assert_eq!(schemes, ["http", "https"]);
        assert_eq!(
            dict.get("CFBundleName").and_then(|v| v.as_string()),
            Some("Tower Browser")
        );
        assert!(dict.contains_key("NSLocationUsageDescription"));
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn running_the_url_step_twice_adds_nothing_and_other_entries_stay() {
        let path = temp_plist("urltwice");
        let mut other = plist::Dictionary::new();
        other.insert(
            "CFBundleURLSchemes".into(),
            plist::Value::Array(vec![plist::Value::String("tower".into())]),
        );
        let mut dict = plist::Dictionary::new();
        dict.insert(
            "CFBundleURLTypes".into(),
            plist::Value::Array(vec![plist::Value::Dictionary(other)]),
        );
        plist::Value::Dictionary(dict).to_file_xml(&path).unwrap();
        add_url_types(&path).unwrap();
        add_url_types(&path).unwrap();
        let value = plist::Value::from_file(&path).unwrap();
        let types = value
            .as_dictionary()
            .unwrap()
            .get("CFBundleURLTypes")
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(types.len(), 2);
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }
}
