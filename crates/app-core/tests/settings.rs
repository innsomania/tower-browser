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
