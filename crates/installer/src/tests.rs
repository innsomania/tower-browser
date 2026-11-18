//! End-to-end tests against a local fake server (127.0.0.1 only).

use std::cell::RefCell;

use core_update::{Channel, FileKind, Version};

use crate::testkit::{
    FAKE_HOST, Package, TempDir, app_zip, engine_zip, plain_client, public_key, raw_zip, serve,
};
use crate::{APP_BUNDLE_NAME, ENGINE_FRAMEWORK_NAME, InstallError, InstallOptions, Progress};

fn opts(base: &str, dest: &std::path::Path, staging: &std::path::Path) -> InstallOptions {
    let mut o = InstallOptions::production(dest.to_path_buf(), Channel::Stable);
    o.base_url = base.to_owned();
    o.keys = vec![public_key()];
    o.client = Some(plain_client());
    o.url_prefix_map = Some((FAKE_HOST.to_owned(), base.to_owned()));
    o.staging_base = Some(staging.to_path_buf());
    o
}

fn packages(app: Vec<u8>, engine: Vec<u8>) -> Vec<Package> {
    vec![Package::new("app", app), Package::new("engine", engine)]
}

fn marker(dest: &std::path::Path) -> String {
    std::fs::read_to_string(dest.join(APP_BUNDLE_NAME).join("Contents/marker")).unwrap()
}

fn assert_clean(dest: &std::path::Path, staging: &std::path::Path) {
    assert!(!dest.join(format!(".{APP_BUNDLE_NAME}.new")).exists());
    assert!(!dest.join(format!(".{APP_BUNDLE_NAME}.old")).exists());
    // The staging base may not exist (failure before download); if it does, it is empty.
    if staging.exists() {
        assert_eq!(
            std::fs::read_dir(staging).unwrap().count(),
            0,
            "staging left"
        );
    }
}

#[tokio::test]
async fn full_install_into_empty_dest() {
    let t = TempDir::new();
    let (dest, staging) = (t.path().join("dest"), t.path().join("staging"));
    let base = serve("1.2.0", packages(app_zip("v1", None), engine_zip(None))).await;
    let steps = RefCell::new(Vec::new());
    let report = crate::install(&opts(&base, &dest, &staging), &|p| {
        steps.borrow_mut().push(p)
    })
    .await
    .unwrap();
    assert_eq!(report.version, Version::new(1, 2, 0));
    assert!(!report.replaced_existing);
    assert_eq!(marker(&dest), "v1");
    let fw = dest
        .join(APP_BUNDLE_NAME)
        .join("Contents/Frameworks")
        .join(ENGINE_FRAMEWORK_NAME);
    assert_eq!(
        std::fs::read_to_string(fw.join("Versions/A/lib")).unwrap(),
        "engine"
    );
    assert!(
        std::fs::symlink_metadata(fw.join("Versions/Current"))
            .unwrap()
            .is_symlink()
    );
    assert_clean(&dest, &staging);
    assert_eq!(
        *steps.borrow(),
        vec![
            Progress::Fetching,
            Progress::Downloading(FileKind::App),
            Progress::Downloading(FileKind::Engine),
            Progress::Unpacking(FileKind::App),
            Progress::Unpacking(FileKind::Engine),
            Progress::Installing,
            Progress::Done(Version::new(1, 2, 0)),
        ]
    );
}

#[tokio::test]
async fn existing_app_is_replaced() {
    let t = TempDir::new();
    let (dest, staging) = (t.path().join("dest"), t.path().join("staging"));
    let old = dest.join(APP_BUNDLE_NAME).join("Contents");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("marker"), "old").unwrap();
    std::fs::write(old.join("only-in-old"), "x").unwrap();
    let base = serve("2.0.0", packages(app_zip("v2", None), engine_zip(None))).await;
    let report = crate::install(&opts(&base, &dest, &staging), &|_| {})
        .await
        .unwrap();
    assert!(report.replaced_existing);
    assert_eq!(marker(&dest), "v2");
    assert!(
        !dest
            .join(APP_BUNDLE_NAME)
            .join("Contents/only-in-old")
            .exists()
    );
    assert_clean(&dest, &staging);
}

#[tokio::test]
async fn hash_mismatch_leaves_dest_untouched() {
    let t = TempDir::new();
    let (dest, staging) = (t.path().join("dest"), t.path().join("staging"));
    let old = dest.join(APP_BUNDLE_NAME).join("Contents");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("marker"), "old").unwrap();
    let mut pkgs = packages(app_zip("v2", None), engine_zip(None));
    pkgs[1].advertised = Some([9u8; 32]);
    let base = serve("2.0.0", pkgs).await;
    let err = crate::install(&opts(&base, &dest, &staging), &|_| {})
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        InstallError::Update(core_update::UpdateError::HashMismatch)
    ));
    assert_eq!(marker(&dest), "old");
    assert_clean(&dest, &staging);
}

#[tokio::test]
async fn manifest_without_engine_is_an_error() {
    let t = TempDir::new();
    let (dest, staging) = (t.path().join("dest"), t.path().join("staging"));
    let base = serve("1.0.0", vec![Package::new("app", app_zip("v1", None))]).await;
    let err = crate::install(&opts(&base, &dest, &staging), &|_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, InstallError::MissingKind("engine")));
    assert!(!dest.join(APP_BUNDLE_NAME).exists());
}

async fn rejects(app: Vec<u8>, engine: Vec<u8>) {
    let t = TempDir::new();
    let (dest, staging) = (t.path().join("dest"), t.path().join("staging"));
    let base = serve("1.0.0", packages(app, engine)).await;
    let err = crate::install(&opts(&base, &dest, &staging), &|_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, InstallError::UnsafeArchive(_)), "{err:?}");
    assert!(!dest.join(APP_BUNDLE_NAME).exists());
    assert_clean(&dest, &staging);
}

#[tokio::test]
async fn zip_with_parent_dir_entry_is_rejected() {
    let evil = raw_zip(&[&format!("{APP_BUNDLE_NAME}/../../evil")]);
    rejects(evil, engine_zip(None)).await;
}

#[tokio::test]
async fn zip_with_absolute_path_is_rejected() {
    rejects(raw_zip(&["/tmp/evil"]), engine_zip(None)).await;
}

#[tokio::test]
async fn zip_with_wrong_top_level_item_is_rejected() {
    rejects(raw_zip(&["Other.app/Contents/x"]), engine_zip(None)).await;
    rejects(app_zip("v1", None), raw_zip(&["Wrong.framework/x"])).await;
}

#[tokio::test]
async fn escaping_symlink_is_rejected_but_internal_one_is_accepted() {
    // The engine fixture already has relative internal links
    // (`Versions/Current -> A`); those pass in the full install test.
    for target in ["../../../etc", "/etc", "Versions/../../x"] {
        rejects(app_zip("v1", None), engine_zip(Some(("evil", target)))).await;
    }
    // A link to a sibling inside the framework is fine.
    let t = TempDir::new();
    let (dest, staging) = (t.path().join("dest"), t.path().join("staging"));
    let base = serve(
        "1.0.0",
        packages(app_zip("v1", None), engine_zip(Some(("ok", "Versions/A")))),
    )
    .await;
    crate::install(&opts(&base, &dest, &staging), &|_| {})
        .await
        .unwrap();
}

#[tokio::test]
async fn not_newer_is_skipped_unless_forced() {
    let t = TempDir::new();
    let (dest, staging) = (t.path().join("dest"), t.path().join("staging"));
    let live = dest.join(APP_BUNDLE_NAME).join("Contents");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::write(live.join("marker"), "old").unwrap();
    std::fs::write(live.join("Info.plist"), crate::testkit::info_plist("1.5.0")).unwrap();
    assert_eq!(
        crate::read_bundle_version(&dest.join(APP_BUNDLE_NAME)),
        Some(Version::new(1, 5, 0))
    );
    let base = serve(
        "1.5.0",
        packages(app_zip("new", Some("1.5.0")), engine_zip(None)),
    )
    .await;

    let err = crate::install(&opts(&base, &dest, &staging), &|_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, InstallError::NotNewer { .. }));
    assert_eq!(marker(&dest), "old");

    let mut forced = opts(&base, &dest, &staging);
    forced.force = true;
    crate::install(&forced, &|_| {}).await.unwrap();
    assert_eq!(marker(&dest), "new");

    // A caller-supplied version wins over the plist; older installed → update.
    let mut known = opts(&base, &dest, &staging);
    known.installed_version = Some(Version::new(1, 4, 0));
    crate::install(&known, &|_| {}).await.unwrap();
    assert_clean(&dest, &staging);
}

#[tokio::test]
async fn leftover_old_from_a_crash_is_restored_when_install_fails() {
    let t = TempDir::new();
    let (dest, staging) = (t.path().join("dest"), t.path().join("staging"));
    let old = dest.join(format!(".{APP_BUNDLE_NAME}.old/Contents"));
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("marker"), "survivor").unwrap();
    let base = serve("1.0.0", vec![Package::new("app", app_zip("v1", None))]).await;
    let _ = crate::install(&opts(&base, &dest, &staging), &|_| {}).await;
    assert_eq!(marker(&dest), "survivor");
    assert_clean(&dest, &staging);
}

fn prep_opts(base: &str, dest: &std::path::Path) -> InstallOptions {
    let mut o = opts(base, dest, dest);
    o.installed_version = Some(Version::new(1, 0, 0));
    o
}

#[tokio::test]
async fn prepare_keeps_the_folder_and_apply_swaps_it() {
    let t = TempDir::new();
    let (dest, cache) = (t.path().join("dest"), t.path().join("cache/prepared"));
    let live = dest.join(APP_BUNDLE_NAME).join("Contents");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::write(live.join("marker"), "old").unwrap();
    let base = serve(
        "2.0.0",
        packages(app_zip("v2", Some("2.0.0")), engine_zip(None)),
    )
    .await;
    let prepared = crate::prepare(&prep_opts(&base, &dest), &cache, &|_| {})
        .await
        .unwrap();
    assert_eq!(prepared.version, Version::new(2, 0, 0));
    assert!(prepared.app_path.starts_with(&cache));
    assert!(prepared.app_path.join("Contents/marker").exists());
    // Nothing was installed yet.
    assert_eq!(marker(&dest), "old");

    let report = crate::apply(&prepared, &dest).unwrap();
    assert!(report.replaced_existing);
    assert_eq!(report.version, Version::new(2, 0, 0));
    assert_eq!(marker(&dest), "v2");
    assert!(!cache.exists(), "prepared folder must be gone");
    assert!(!dest.join(format!(".{APP_BUNDLE_NAME}.new")).exists());
    assert!(!dest.join(format!(".{APP_BUNDLE_NAME}.old")).exists());
}

#[tokio::test]
async fn apply_refuses_a_changed_or_missing_bundle() {
    let t = TempDir::new();
    let (dest, cache) = (t.path().join("dest"), t.path().join("cache"));
    let live = dest.join(APP_BUNDLE_NAME).join("Contents");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::write(live.join("marker"), "old").unwrap();
    let base = serve(
        "2.0.0",
        packages(app_zip("v2", Some("2.0.0")), engine_zip(None)),
    )
    .await;
    let prepared = crate::prepare(&prep_opts(&base, &dest), &cache, &|_| {})
        .await
        .unwrap();

    // Version changed after the check.
    let plist = prepared.app_path.join("Contents/Info.plist");
    std::fs::write(&plist, crate::testkit::info_plist("9.9.9")).unwrap();
    let err = crate::apply(&prepared, &dest).unwrap_err();
    assert!(matches!(err, InstallError::PreparedInvalid(_)), "{err:?}");
    assert_eq!(marker(&dest), "old");
    assert!(cache.exists());

    // Plist gone.
    std::fs::remove_file(&plist).unwrap();
    assert!(matches!(
        crate::apply(&prepared, &dest).unwrap_err(),
        InstallError::PreparedInvalid(_)
    ));
    assert_eq!(marker(&dest), "old");

    // Bundle gone.
    std::fs::remove_dir_all(&prepared.app_path).unwrap();
    assert!(matches!(
        crate::apply(&prepared, &dest).unwrap_err(),
        InstallError::PreparedInvalid(_)
    ));
    assert_eq!(marker(&dest), "old");
    assert!(!dest.join(format!(".{APP_BUNDLE_NAME}.new")).exists());
}

#[tokio::test]
async fn prepare_failure_removes_its_folder() {
    let t = TempDir::new();
    let (dest, cache) = (t.path().join("dest"), t.path().join("cache"));
    let mut pkgs = packages(app_zip("v2", Some("2.0.0")), engine_zip(None));
    pkgs[1].advertised = Some([9u8; 32]);
    let base = serve("2.0.0", pkgs).await;
    let err = crate::prepare(&prep_opts(&base, &dest), &cache, &|_| {})
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        InstallError::Update(core_update::UpdateError::HashMismatch)
    ));
    assert!(!cache.exists());
}

#[tokio::test]
async fn prepare_not_newer_downloads_nothing() {
    let t = TempDir::new();
    let (dest, cache) = (t.path().join("dest"), t.path().join("cache"));
    let base = serve(
        "1.0.0",
        packages(app_zip("v1", Some("1.0.0")), engine_zip(None)),
    )
    .await;
    let err = crate::prepare(&prep_opts(&base, &dest), &cache, &|_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, InstallError::NotNewer { .. }));
    assert!(!cache.exists());
}
