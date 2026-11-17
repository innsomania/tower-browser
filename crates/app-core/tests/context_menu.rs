//! What the app does for the page context menu: the search engine name it
//! announces and the tab "Search ... for ..." opens.

mod common;

use std::sync::{Arc, Mutex};

use app_core::{Browser, Lifecycle, SearchChoice};
use common::TempDir;
use engine_api::{
    BrowserEngine, EngineCapabilities, EngineCommand, EngineError, EngineEvent, EventSink,
    RequestPolicy,
};
use engine_mock::MockEngine;

/// A mock engine that remembers every search engine name it was given.
struct NameEngine {
    inner: MockEngine,
    names: Arc<Mutex<Vec<String>>>,
}

impl BrowserEngine for NameEngine {
    fn name(&self) -> &str {
        "name-mock"
    }

    fn capabilities(&self) -> EngineCapabilities {
        self.inner.capabilities()
    }

    fn execute(&self, command: EngineCommand) -> Result<(), EngineError> {
        self.inner.execute(command)
    }

    fn set_request_policy(&self, policy: Option<Arc<dyn RequestPolicy>>) {
        self.inner.set_request_policy(policy);
    }

    fn set_search_engine_name(&self, name: &str) {
        self.names.lock().unwrap().push(name.to_owned());
    }
}

type Names = Arc<Mutex<Vec<String>>>;
type Slot = Arc<Mutex<Option<Arc<dyn EventSink>>>>;

async fn start(dir: &TempDir, names: &Names, slot: &Slot) -> app_core::BrowserHandle {
    let (names, slot) = (Arc::clone(names), Arc::clone(slot));
    Browser::start(
        common::offline(dir.path().to_path_buf()),
        move |sink: Arc<dyn EventSink>| -> Arc<dyn BrowserEngine> {
            *slot.lock().unwrap() = Some(Arc::clone(&sink));
            Arc::new(NameEngine {
                inner: MockEngine::new(sink),
                names,
            })
        },
    )
    .await
    .unwrap()
    .0
}

#[tokio::test]
async fn engine_hears_the_search_engine_name_at_start_and_on_change() {
    let dir = TempDir::new();
    let (names, slot) = (Names::default(), Slot::default());
    let handle = start(&dir, &names, &slot).await;
    assert_eq!(names.lock().unwrap().as_slice(), ["DuckDuckGo"]);
    handle
        .set_search_engine(SearchChoice::BuiltIn("bing".into()))
        .await
        .unwrap();
    handle
        .set_search_engine(SearchChoice::Custom {
            name: "Mine".into(),
            template: "https://example.org/s?q={}".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        names.lock().unwrap().as_slice(),
        ["DuckDuckGo", "Bing", "Mine"]
    );
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn search_request_opens_a_background_tab_with_the_chosen_engine() {
    let dir = TempDir::new();
    let (names, slot) = (Names::default(), Slot::default());
    let handle = start(&dir, &names, &slot).await;
    handle
        .set_search_engine(SearchChoice::BuiltIn("bing".into()))
        .await
        .unwrap();
    let a = handle.open_tab("https://example.com", true).await.unwrap();
    let sink = slot.lock().unwrap().clone().unwrap();
    sink.emit(EngineEvent::SearchRequested {
        opener: a.view(),
        text: "rust lang & more".to_owned(),
    });
    let tabs = handle.tabs().await.unwrap();
    let found = tabs
        .iter()
        .find(|t| t.url.as_str() == "https://www.bing.com/search?q=rust+lang+%26+more")
        .expect("search tab");
    assert_eq!(found.lifecycle, Lifecycle::Background);
    assert_eq!(
        tabs.iter().find(|t| t.id == a).unwrap().lifecycle,
        Lifecycle::Active
    );
    handle.shutdown().await.unwrap();
}
