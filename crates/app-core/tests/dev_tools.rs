//! Developer tools toggle through the actor, on the mock engine.

mod common;

use std::sync::{Arc, Mutex};

use app_core::Browser;
use common::{Log, TempDir, factory};
use engine_api::EngineCommand;
use url::Url;

fn dev_tools_commands(log: &Log) -> Vec<EngineCommand> {
    log.lock()
        .unwrap()
        .iter()
        .filter(|c| matches!(c, EngineCommand::ToggleDevTools { .. }))
        .cloned()
        .collect()
}

#[tokio::test]
async fn normal_tab_toggles_and_protected_tab_sends_nothing() {
    let dir = TempDir::new();
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let (handle, _) = Browser::start(
        common::offline(dir.path().to_path_buf()),
        factory(Arc::clone(&log), Arc::default()),
    )
    .await
    .unwrap();
    let tab = handle.open_tab("https://a.example/", true).await.unwrap();
    handle.toggle_dev_tools(tab).await.unwrap();
    assert_eq!(
        dev_tools_commands(&log),
        vec![EngineCommand::ToggleDevTools {
            view: tab.view(),
            inspect_at: None
        }]
    );

    let protected = handle
        .new_protected_window(Url::parse("https://room.example/").unwrap())
        .await
        .unwrap();
    let room = handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.window == protected)
        .unwrap()
        .id;
    handle.toggle_dev_tools(room).await.unwrap();
    assert_eq!(dev_tools_commands(&log).len(), 1);

    handle.close_tab(tab).await.unwrap();
    assert!(handle.toggle_dev_tools(tab).await.is_err());
    handle.shutdown().await.unwrap();
}
