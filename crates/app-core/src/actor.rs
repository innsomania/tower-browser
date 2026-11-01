//! The actor task: sole owner of the tab manager, storage and engine.

use std::sync::Arc;

use core_storage::{BookmarkId, HistoryEntry, Storage};
use core_tabs::{TabError, TabId, TabManager};
use engine_api::{BrowserEngine, EngineCommand, EngineError, EngineEvent, Url, ViewId};
use tokio::sync::{mpsc, oneshot};

use crate::input::resolve_input_for;
use crate::search::{DEFAULT_TEMPLATE, SearchChoice, builtin_engines};
use crate::{AppError, BrowserConfig, TabInfo};

/// Settings key holding the chosen search engine.
pub(crate) const SEARCH_KEY: &str = "search.engine";

type Reply<T> = oneshot::Sender<Result<T, AppError>>;

/// A request from a [`crate::BrowserHandle`] to the actor.
pub(crate) enum Request {
    Open {
        input: String,
        activate: bool,
        reply: Reply<TabId>,
    },
    Close {
        id: TabId,
        reply: Reply<()>,
    },
    Activate {
        id: TabId,
        reply: Reply<()>,
    },
    Navigate {
        id: TabId,
        input: String,
        reply: Reply<()>,
    },
    GoBack {
        id: TabId,
        reply: Reply<()>,
    },
    GoForward {
        id: TabId,
        reply: Reply<()>,
    },
    Reload {
        id: TabId,
        reply: Reply<()>,
    },
    Freeze {
        id: TabId,
        reply: Reply<()>,
    },
    Discard {
        id: TabId,
        reply: Reply<()>,
    },
    Tabs {
        reply: Reply<Vec<TabInfo>>,
    },
    SearchHistory {
        query: String,
        limit: usize,
        reply: Reply<Vec<HistoryEntry>>,
    },
    AddBookmark {
        title: String,
        url: Url,
        reply: Reply<BookmarkId>,
    },
    SearchEngine {
        reply: Reply<SearchChoice>,
    },
    SetSearchEngine {
        choice: SearchChoice,
        reply: Reply<()>,
    },
    Shutdown {
        reply: Reply<()>,
    },
}

/// Pick the search engine at start. A `search_template` in the config that
/// differs from the default is an explicit caller choice and wins; otherwise
/// the stored setting is used, and a missing or invalid one means the default.
fn initial_search(config: &BrowserConfig, storage: &Storage) -> SearchChoice {
    if config.search_template != DEFAULT_TEMPLATE {
        let choice = builtin_engines()
            .iter()
            .find(|e| e.template == config.search_template)
            .map_or_else(
                || SearchChoice::Custom {
                    name: "Custom".to_owned(),
                    template: config.search_template.clone(),
                },
                |e| SearchChoice::BuiltIn(e.id.to_owned()),
            );
        if choice.validate().is_ok() {
            return choice;
        }
        eprintln!("oxira: invalid search_template in config; using default");
        return SearchChoice::default();
    }
    match storage.get_setting(SEARCH_KEY) {
        Ok(None) => SearchChoice::default(),
        Ok(Some(value)) => SearchChoice::from_setting(&value).unwrap_or_else(|| {
            eprintln!("oxira: invalid stored search engine `{value}`; using default");
            SearchChoice::default()
        }),
        Err(err) => {
            eprintln!("oxira: reading search engine setting failed: {err}");
            SearchChoice::default()
        }
    }
}

pub(crate) struct Actor {
    config: BrowserConfig,
    search: SearchChoice,
    tabs: TabManager,
    storage: Storage,
    engine: Arc<dyn BrowserEngine>,
    events: mpsc::UnboundedReceiver<EngineEvent>,
    requests: mpsc::Receiver<Request>,
}

impl Actor {
    pub(crate) fn new(
        config: BrowserConfig,
        storage: Storage,
        engine: Arc<dyn BrowserEngine>,
        events: mpsc::UnboundedReceiver<EngineEvent>,
        requests: mpsc::Receiver<Request>,
    ) -> Self {
        let search = initial_search(&config, &storage);
        Self {
            config,
            search,
            tabs: TabManager::new(),
            storage,
            engine,
            events,
            requests,
        }
    }

    /// Restore the saved session lazily, or open the home tab. Returns the
    /// number of restored tabs.
    pub(crate) fn init(&mut self) -> Result<usize, AppError> {
        let restored = match self.storage.load_session()? {
            Some(snapshot) if !snapshot.tabs.is_empty() => {
                let count = snapshot.tabs.len();
                let cmds = self.tabs.restore(snapshot);
                self.exec(cmds)?;
                count
            }
            _ => {
                let (_, cmds) = self.tabs.open(self.config.home_url.clone(), true);
                self.exec(cmds)?;
                0
            }
        };
        self.save()?;
        Ok(restored)
    }

    pub(crate) async fn run(mut self) {
        let mut events_open = true;
        loop {
            tokio::select! {
                request = self.requests.recv() => match request {
                    // Every handle was dropped: persist and stop.
                    None => {
                        self.drain_events();
                        self.log_save();
                        break;
                    }
                    Some(request) => {
                        // Engines may emit events synchronously inside `execute`; applying
                        // them first makes replies reflect all earlier commands.
                        self.drain_events();
                        if self.handle(request) {
                            break;
                        }
                    }
                },
                event = self.events.recv(), if events_open => match event {
                    Some(event) => self.on_event(event),
                    None => events_open = false,
                },
            }
        }
    }

    fn drain_events(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.on_event(event);
        }
    }

    /// Execute every command in order. A failing command does not stop the rest
    /// (the tab state already changed, so skipping would desynchronize the engine
    /// further); the first error is returned and the caller reports it.
    fn exec(&self, cmds: Vec<EngineCommand>) -> Result<(), AppError> {
        let mut first: Option<EngineError> = None;
        for cmd in cmds {
            if let Err(err) = self.engine.execute(cmd) {
                first.get_or_insert(err);
            }
        }
        first.map_or(Ok(()), |err| Err(AppError::Engine(err)))
    }

    fn save(&mut self) -> Result<(), AppError> {
        let snapshot = self.tabs.snapshot();
        self.storage.save_session(&snapshot)?;
        Ok(())
    }

    /// Used where no caller can receive the error (events, handle drop).
    fn log_save(&mut self) {
        if let Err(err) = self.save() {
            eprintln!("oxira: saving session failed: {err}");
        }
    }

    /// Run a tab operation, execute its commands, and persist if `persist`.
    /// The save happens even when the engine failed, since tab state changed.
    fn tab_op(
        &mut self,
        persist: bool,
        op: impl FnOnce(&mut TabManager) -> Result<Vec<EngineCommand>, TabError>,
    ) -> Result<(), AppError> {
        let cmds = op(&mut self.tabs)?;
        let executed = self.exec(cmds);
        let saved = if persist { self.save() } else { Ok(()) };
        executed.and(saved)
    }

    /// Returns `true` when the actor must stop.
    fn handle(&mut self, request: Request) -> bool {
        match request {
            Request::Open {
                input,
                activate,
                reply,
            } => {
                let url = resolve_input_for(&input, &self.search);
                let (id, cmds) = self.tabs.open(url, activate);
                let executed = self.exec(cmds);
                let saved = self.save();
                let _ = reply.send(executed.and(saved).map(|()| id));
            }
            Request::Close { id, reply } => {
                let _ = reply.send(self.tab_op(true, |t| t.close(id)));
            }
            Request::Activate { id, reply } => {
                let _ = reply.send(self.tab_op(true, |t| t.activate(id)));
            }
            Request::Navigate { id, input, reply } => {
                let url = resolve_input_for(&input, &self.search);
                let _ = reply.send(self.tab_op(true, |t| t.navigate(id, url)));
            }
            Request::GoBack { id, reply } => {
                let _ = reply.send(self.tab_op(false, |t| t.go_back(id)));
            }
            Request::GoForward { id, reply } => {
                let _ = reply.send(self.tab_op(false, |t| t.go_forward(id)));
            }
            Request::Reload { id, reply } => {
                let _ = reply.send(self.tab_op(false, |t| t.reload(id)));
            }
            Request::Freeze { id, reply } => {
                let _ = reply.send(self.tab_op(false, |t| t.freeze(id)));
            }
            Request::Discard { id, reply } => {
                let _ = reply.send(self.tab_op(false, |t| t.discard(id)));
            }
            Request::Tabs { reply } => {
                let _ = reply.send(Ok(self.tab_infos()));
            }
            Request::SearchHistory {
                query,
                limit,
                reply,
            } => {
                let result = self.storage.search_history(&query, limit);
                let _ = reply.send(result.map_err(AppError::from));
            }
            Request::AddBookmark { title, url, reply } => {
                let at = (self.config.clock)();
                let result = self.storage.add_bookmark(None, &title, &url, at);
                let _ = reply.send(result.map_err(AppError::from));
            }
            Request::SearchEngine { reply } => {
                let _ = reply.send(Ok(self.search.clone()));
            }
            Request::SetSearchEngine { choice, reply } => {
                let result = choice.validate().and_then(|()| {
                    self.storage
                        .set_setting(SEARCH_KEY, &choice.to_setting())
                        .map_err(AppError::from)
                });
                if result.is_ok() {
                    self.search = choice;
                }
                let _ = reply.send(result);
            }
            Request::Shutdown { reply } => {
                self.drain_events();
                let _ = reply.send(self.save());
                return true;
            }
        }
        false
    }

    fn tab_infos(&self) -> Vec<TabInfo> {
        self.tabs
            .tabs()
            .iter()
            .map(|t| TabInfo {
                id: t.id,
                url: t.url.clone(),
                title: t.title.clone(),
                lifecycle: t.lifecycle,
                pinned: t.pinned,
                loading: t.loading,
            })
            .collect()
    }

    /// Apply an engine event. Errors have no caller, so they go to stderr.
    ///
    /// History: `LoadFinished` records a visit with the tab's current title.
    /// A `TitleChanged` after the load finished updates the stored title without
    /// counting another visit.
    /// `about:` URLs are never recorded.
    fn on_event(&mut self, event: EngineEvent) {
        self.tabs.apply_event(&event);
        match &event {
            EngineEvent::LoadFinished { view, url } => {
                let title = self.title_of(*view);
                self.record(url, &title);
            }
            EngineEvent::TitleChanged { view, title } => {
                let settled = self
                    .tabs
                    .tabs()
                    .iter()
                    .find(|t| t.id.view() == *view)
                    .and_then(|t| (!t.loading).then(|| t.url.clone()));
                if let Some(url) = settled
                    && let Err(err) = self.storage.update_title(&url, title)
                {
                    eprintln!("oxira: updating history title failed: {err}");
                }
            }
            EngineEvent::UrlChanged { .. } => self.log_save(),
            EngineEvent::NewViewRequested { url, .. } => {
                let (_, cmds) = self.tabs.open(url.clone(), false);
                if let Err(err) = self.exec(cmds) {
                    eprintln!("oxira: opening requested view failed: {err}");
                }
                self.log_save();
            }
            _ => {}
        }
    }

    fn title_of(&self, view: ViewId) -> String {
        self.tabs
            .tabs()
            .iter()
            .find(|t| t.id.view() == view)
            .map(|t| t.title.clone())
            .unwrap_or_default()
    }

    fn record(&mut self, url: &Url, title: &str) {
        if url.scheme() == "about" {
            return;
        }
        let at = (self.config.clock)();
        if let Err(err) = self.storage.record_visit(url, title, at) {
            eprintln!("oxira: recording history failed: {err}");
        }
    }
}
