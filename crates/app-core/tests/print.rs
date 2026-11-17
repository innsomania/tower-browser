//! Print (Cmd+P) through the actor, on the mock engine.

mod common;

use std::sync::{Arc, Mutex};

use app_core::Browser;
use common::{Log, TempDir, factory};
use engine_api::EngineCommand;

#[tokio::test]
async fn print_sends_the_print_command_for_that_tab() {
    let dir = TempDir::new();
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let (handle, _) = Browser::start(
        common::offline(dir.path().to_path_buf()),
        factory(Arc::clone(&log), Arc::default()),
    )
    .await
    .unwrap();
    let a = handle.open_tab("https://a.example/", false).await.unwrap();
    let b = handle.open_tab("https://b.example/", true).await.unwrap();
    handle.print(b).await.unwrap();
    let prints: Vec<EngineCommand> = log
        .lock()
        .unwrap()
        .iter()
        .filter(|c| matches!(c, EngineCommand::Print { .. }))
        .cloned()
        .collect();
    assert_eq!(prints, vec![EngineCommand::Print { view: b.view() }]);

    handle.close_tab(a).await.unwrap();
    assert!(handle.print(a).await.is_err());
    handle.shutdown().await.unwrap();
}
