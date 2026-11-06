//! Proves the real Chromium Embedded Framework is loaded and answers calls.
//!
//! The framework directory comes from the `cef-dll-sys` crate's own lookup
//! (`get_cef_dir`, driven by `CEF_PATH`, set in `.cargo/config.toml`).
//! If the framework is missing, this test fails; it is never skipped.

#[cfg(target_os = "macos")]
#[test]
fn framework_loads_and_reports_its_api_version() {
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt;

    let cef_dir = cef::sys::get_cef_dir().expect("CEF distribution not found (CEF_PATH)");
    let framework = cef_dir
        .join(cef::sys::FRAMEWORK_PATH)
        .canonicalize()
        .expect("Chromium Embedded Framework binary not found");
    let path = CString::new(framework.as_os_str().as_bytes()).expect("path has a NUL byte");

    // SAFETY: `path` is a valid NUL-terminated string that outlives the call.
    let loaded = unsafe { cef::sys::cef_load_library(path.as_ptr().cast()) };
    assert_eq!(
        loaded,
        1,
        "cef_load_library failed for {}",
        framework.display()
    );

    // Real values read from the loaded framework.
    let hash_ptr = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
    assert!(!hash_ptr.is_null(), "cef_api_hash returned null");
    // SAFETY: a non-null pointer from cef_api_hash is a static NUL-terminated string.
    let hash = unsafe { CStr::from_ptr(hash_ptr) }
        .to_string_lossy()
        .into_owned();
    assert!(!hash.is_empty(), "empty API hash");

    // SAFETY: the library is loaded; the call takes no arguments.
    let api_version = unsafe { cef::sys::cef_api_version() };
    assert_eq!(api_version, cef::sys::CEF_API_VERSION_LAST);
    eprintln!("CEF api version {api_version}, hash {hash}");
}
