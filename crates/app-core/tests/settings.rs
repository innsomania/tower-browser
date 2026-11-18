//! The settings registry through the real actor: live effect and persistence.

mod common;

use std::sync::Arc;

use app_core::{AppError, Browser, BrowserHandle, PrivacyMode, ResourceMode, known_settings};
use common::{TempDir, factory};

async fn start(dir: &TempDir) -> BrowserHandle {
    let cfg = common::offline(dir.path().to_path_buf());
    Browser::start(cfg, factory(Arc::default(), Arc::default()))
        .await
        .unwrap()
        .0
}

#[tokio::test]
async fn list_set_reset_apply_live_and_persist() {
    let dir = TempDir::new();
    let handle = start(&dir).await;
    let all = handle.list_settings().await.unwrap();
    assert_eq!(all.len(), known_settings().len());
    assert!(all.iter().all(|i| i.is_default));

    handle
        .set_setting("resource.mode", "aggressive")
        .await
        .unwrap();
    handle.set_setting("search.engine", "bing").await.unwrap();
    handle
        .set_setting("privacy.sites", "a.com=off")
        .await
        .unwrap();
    handle
        .set_setting("privacy.default", "strict")
        .await
        .unwrap();
    assert_eq!(
        handle.resource_mode().await.unwrap(),
        ResourceMode::Aggressive
    );
    assert_eq!(handle.search_engine().await.unwrap().name(), "Bing");
    assert_eq!(
        handle.privacy_overrides().await.unwrap(),
        vec![("a.com".to_owned(), PrivacyMode::Off)]
    );

    assert!(matches!(
        handle.set_setting("resource.mode", "turbo").await,
        Err(AppError::InvalidSetting { .. })
    ));
    assert!(matches!(
        handle.get_setting("nope").await,
        Err(AppError::UnknownSetting(_))
    ));
    handle.shutdown().await.unwrap();

    let handle = start(&dir).await;
    assert_eq!(
        handle.get_setting("privacy.default").await.unwrap().value,
        "strict"
    );
    assert_eq!(
        handle.resource_mode().await.unwrap(),
        ResourceMode::Aggressive
    );
    handle.reset_setting("resource.mode").await.unwrap();
    handle.reset_setting("privacy.sites").await.unwrap();
    assert_eq!(
        handle.resource_mode().await.unwrap(),
        ResourceMode::Balanced
    );
    assert!(handle.privacy_overrides().await.unwrap().is_empty());
    handle.shutdown().await.unwrap();
}

/// What the settings window does: set a value, list it back, reset it.
#[tokio::test]
async fn the_settings_window_round_trip_custom_engine_sites_and_accent() {
    let dir = TempDir::new();
    let handle = start(&dir).await;
    let value_of = |all: &[app_core::SettingInfo], key: &str| {
        all.iter()
            .find(|i| i.key == key)
            .map(|i| (i.value.clone(), i.is_default))
    };

    // A custom search engine: stored, listed, live, then back to the default.
    let custom = "custom:Mine|https://example.com/s?q={}";
    handle.set_setting("search.engine", custom).await.unwrap();
    let all = handle.list_settings().await.unwrap();
    assert_eq!(
        value_of(&all, "search.engine"),
        Some((custom.to_owned(), false))
    );
    assert_eq!(handle.search_engine().await.unwrap().name(), "Mine");
    // A template without {} is refused and the stored value stays.
    assert!(matches!(
        handle
            .set_setting("search.engine", "custom:Bad|https://example.com/")
            .await,
        Err(AppError::InvalidSetting { .. })
    ));
    assert_eq!(
        handle.get_setting("search.engine").await.unwrap().value,
        custom
    );
    handle.reset_setting("search.engine").await.unwrap();
    assert!(
        handle
            .get_setting("search.engine")
            .await
            .unwrap()
            .is_default
    );

    // Site exceptions: two added, one removed by storing the shorter list, the rest reset.
    handle
        .set_setting("privacy.sites", "a.com=off;b.com=strict")
        .await
        .unwrap();
    assert_eq!(handle.privacy_overrides().await.unwrap().len(), 2);
    handle
        .set_setting("privacy.sites", "b.com=strict")
        .await
        .unwrap();
    assert_eq!(
        handle.privacy_overrides().await.unwrap(),
        vec![("b.com".to_owned(), PrivacyMode::Strict)]
    );
    handle.set_setting("privacy.sites", "").await.unwrap();
    assert!(handle.privacy_overrides().await.unwrap().is_empty());

    // The accent: set, listed in lower case, reset to the theme's own.
    handle
        .set_setting("appearance.accent", "#D9A066")
        .await
        .unwrap();
    let all = handle.list_settings().await.unwrap();
    assert_eq!(
        value_of(&all, "appearance.accent"),
        Some(("#d9a066".to_owned(), false))
    );
    assert!(
        handle
            .set_setting("appearance.accent", "orange")
            .await
            .is_err()
    );
    handle.reset_setting("appearance.accent").await.unwrap();
    let all = handle.list_settings().await.unwrap();
    assert_eq!(
        value_of(&all, "appearance.accent"),
        Some((String::new(), true))
    );
    handle.shutdown().await.unwrap();
}
