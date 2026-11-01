//! Deterministic synchronous fake engine for tests.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use engine_api::{
    BrowserEngine, EngineCapabilities, EngineCommand, EngineError, EngineEvent, EventSink,
    MemoryReport, ProcessKind, ProcessMemory, RequestDecision, RequestPolicy, ResourceRequest,
    ResourceType, ViewId,
};
use url::Url;

const MIB: u64 = 1024 * 1024;

/// Tunable behavior of the mock engine.
#[derive(Clone, Debug)]
pub struct MockConfig {
    /// Memory reported for the browser process.
    pub browser_bytes: u64,
    /// Memory reported per live renderer.
    pub renderer_bytes: u64,
    /// Percent of `renderer_bytes` a frozen renderer uses.
    pub frozen_percent: u8,
    /// Hosts whose loads fail.
    pub failing_hosts: HashSet<String>,
    /// Subresources requested when a page of the given host loads.
    pub subresources: HashMap<String, Vec<(Url, ResourceType)>>,
}

impl Default for MockConfig {
    fn default() -> Self {
        Self {
            browser_bytes: 80 * MIB,
            renderer_bytes: 150 * MIB,
            frozen_percent: 40,
            failing_hosts: HashSet::new(),
            subresources: HashMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewState {
    Live,
    Frozen,
    Discarded,
}

struct MockView {
    history: Vec<Url>,
    index: usize,
    state: ViewState,
    visible: bool,
}

impl MockView {
    fn current(&self) -> &Url {
        &self.history[self.index]
    }
}

/// Records emitted events; reusable by other crates' tests.
#[derive(Default)]
pub struct RecordingSink {
    events: Mutex<Vec<EngineEvent>>,
}

impl RecordingSink {
    /// Create an empty sink.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Remove and return all recorded events.
    pub fn take(&self) -> Vec<EngineEvent> {
        std::mem::take(&mut *lock(&self.events))
    }
}

impl EventSink for RecordingSink {
    fn emit(&self, event: EngineEvent) {
        lock(&self.events).push(event);
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Fake engine: events are emitted inside `execute` before it returns.
pub struct MockEngine {
    sink: Arc<dyn EventSink>,
    config: MockConfig,
    views: Mutex<BTreeMap<ViewId, MockView>>,
    policy: Mutex<Option<Arc<dyn RequestPolicy>>>,
}

impl MockEngine {
    /// Create a mock engine with default configuration.
    #[must_use]
    pub fn new(sink: Arc<dyn EventSink>) -> Self {
        Self::with_config(sink, MockConfig::default())
    }

    /// Create a mock engine with the given configuration.
    #[must_use]
    pub fn with_config(sink: Arc<dyn EventSink>, config: MockConfig) -> Self {
        Self {
            sink,
            config,
            views: Mutex::new(BTreeMap::new()),
            policy: Mutex::new(None),
        }
    }

    /// Append the events of loading the view's current entry.
    /// `url_changed` says whether the view's URL differs from before.
    fn load(
        &self,
        view: ViewId,
        v: &MockView,
        url_changed: bool,
        policy: Option<&Arc<dyn RequestPolicy>>,
        out: &mut Vec<EngineEvent>,
    ) {
        let url = v.current().clone();
        let host = url.host_str().unwrap_or("").to_owned();
        out.push(EngineEvent::LoadStarted {
            view,
            url: url.clone(),
        });
        if url_changed {
            out.push(EngineEvent::UrlChanged {
                view,
                url: url.clone(),
            });
        }
        if self.config.failing_hosts.contains(&host) {
            out.push(EngineEvent::LoadFailed {
                view,
                url,
                error: format!("mock: failed to load {host}"),
            });
            return;
        }
        if let (Some(policy), Some(subs)) = (policy, self.config.subresources.get(&host)) {
            for (sub_url, resource_type) in subs {
                let request = ResourceRequest {
                    view,
                    url: sub_url.clone(),
                    resource_type: *resource_type,
                    first_party: Some(url.clone()),
                };
                if policy.decide(&request) == RequestDecision::Block {
                    out.push(EngineEvent::ResourceBlocked {
                        view,
                        url: sub_url.clone(),
                    });
                }
            }
        }
        out.push(EngineEvent::TitleChanged {
            view,
            title: format!("Mock: {host}"),
        });
        out.push(EngineEvent::LoadProgress { view, percent: 100 });
        out.push(EngineEvent::LoadFinished { view, url });
        out.push(EngineEvent::NavigationStateChanged {
            view,
            can_go_back: v.index > 0,
            can_go_forward: v.index + 1 < v.history.len(),
        });
    }
}

fn get(views: &mut BTreeMap<ViewId, MockView>, view: ViewId) -> Result<&mut MockView, EngineError> {
    views.get_mut(&view).ok_or(EngineError::UnknownView(view))
}

impl BrowserEngine for MockEngine {
    fn name(&self) -> &str {
        "mock"
    }

    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            freeze: true,
            discard: true,
            request_interception: true,
            memory_report: true,
        }
    }

    fn execute(&self, command: EngineCommand) -> Result<(), EngineError> {
        let policy = lock(&self.policy).clone();
        let mut out = Vec::new();
        {
            let mut views = lock(&self.views);
            match command {
                EngineCommand::CreateView { view, url, visible } => {
                    if views.contains_key(&view) {
                        return Err(EngineError::ViewExists(view));
                    }
                    let v = MockView {
                        history: vec![url],
                        index: 0,
                        state: ViewState::Live,
                        visible,
                    };
                    out.push(EngineEvent::ViewCreated { view });
                    // A new view has no previous URL, so the URL counts as changed.
                    self.load(view, &v, true, policy.as_ref(), &mut out);
                    views.insert(view, v);
                }
                EngineCommand::Navigate { view, url } => {
                    let v = get(&mut views, view)?;
                    let changed = *v.current() != url;
                    v.history.truncate(v.index + 1);
                    v.history.push(url);
                    v.index += 1;
                    if v.state == ViewState::Discarded {
                        v.state = ViewState::Live;
                    }
                    self.load(view, v, changed, policy.as_ref(), &mut out);
                }
                EngineCommand::Reload { view } => {
                    let v = get(&mut views, view)?;
                    if v.state == ViewState::Discarded {
                        v.state = ViewState::Live;
                    }
                    self.load(view, v, false, policy.as_ref(), &mut out);
                }
                EngineCommand::GoBack { view } => {
                    let v = get(&mut views, view)?;
                    if v.index > 0 {
                        let before = v.current().clone();
                        v.index -= 1;
                        let changed = *v.current() != before;
                        self.load(view, v, changed, policy.as_ref(), &mut out);
                    }
                }
                EngineCommand::GoForward { view } => {
                    let v = get(&mut views, view)?;
                    if v.index + 1 < v.history.len() {
                        let before = v.current().clone();
                        v.index += 1;
                        let changed = *v.current() != before;
                        self.load(view, v, changed, policy.as_ref(), &mut out);
                    }
                }
                EngineCommand::Stop { view } => {
                    get(&mut views, view)?;
                }
                EngineCommand::SetVisible { view, visible } => {
                    get(&mut views, view)?.visible = visible;
                }
                EngineCommand::Freeze { view } => {
                    let v = get(&mut views, view)?;
                    if v.state == ViewState::Live {
                        v.state = ViewState::Frozen;
                    }
                }
                EngineCommand::Unfreeze { view } => {
                    let v = get(&mut views, view)?;
                    if v.state == ViewState::Frozen {
                        v.state = ViewState::Live;
                    }
                }
                EngineCommand::Discard { view } => {
                    get(&mut views, view)?.state = ViewState::Discarded;
                }
                EngineCommand::CloseView { view } => {
                    if views.remove(&view).is_none() {
                        return Err(EngineError::UnknownView(view));
                    }
                    out.push(EngineEvent::ViewClosed { view });
                }
                EngineCommand::RequestMemoryReport => {
                    let mut processes = vec![ProcessMemory {
                        kind: ProcessKind::Browser,
                        bytes: self.config.browser_bytes,
                        views: Vec::new(),
                    }];
                    for (id, v) in views.iter() {
                        let bytes = match v.state {
                            ViewState::Live => self.config.renderer_bytes,
                            ViewState::Frozen => {
                                self.config.renderer_bytes / 100
                                    * u64::from(self.config.frozen_percent)
                                    + self.config.renderer_bytes % 100
                                        * u64::from(self.config.frozen_percent)
                                        / 100
                            }
                            ViewState::Discarded => continue,
                        };
                        processes.push(ProcessMemory {
                            kind: ProcessKind::Renderer,
                            bytes,
                            views: vec![*id],
                        });
                    }
                    out.push(EngineEvent::MemoryReport(MemoryReport { processes }));
                }
                #[allow(unreachable_patterns)]
                _ => return Err(EngineError::Unsupported("command")),
            }
        }
        // Emit after releasing locks so a sink may call back into the engine.
        for event in out {
            self.sink.emit(event);
        }
        Ok(())
    }

    fn set_request_policy(&self, policy: Option<Arc<dyn RequestPolicy>>) {
        *lock(&self.policy) = policy;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn setup(config: MockConfig) -> (MockEngine, Arc<RecordingSink>) {
        let sink = Arc::new(RecordingSink::new());
        (MockEngine::with_config(sink.clone(), config), sink)
    }

    fn create(e: &MockEngine, id: u64, url: &str) {
        e.execute(EngineCommand::CreateView {
            view: ViewId(id),
            url: u(url),
            visible: true,
        })
        .unwrap();
    }

    fn report(e: &MockEngine, sink: &RecordingSink) -> MemoryReport {
        sink.take();
        e.execute(EngineCommand::RequestMemoryReport).unwrap();
        match sink.take().pop() {
            Some(EngineEvent::MemoryReport(r)) => r,
            other => panic!("expected report, got {other:?}"),
        }
    }

    struct BlockHost(&'static str);
    impl RequestPolicy for BlockHost {
        fn decide(&self, r: &ResourceRequest) -> RequestDecision {
            if r.url.host_str() == Some(self.0) {
                RequestDecision::Block
            } else {
                RequestDecision::Allow
            }
        }
    }

    #[test]
    fn successful_navigation_event_order() {
        let (e, sink) = setup(MockConfig::default());
        create(&e, 1, "https://a.test/");
        let v = ViewId(1);
        assert_eq!(
            sink.take(),
            vec![
                EngineEvent::ViewCreated { view: v },
                EngineEvent::LoadStarted {
                    view: v,
                    url: u("https://a.test/")
                },
                EngineEvent::UrlChanged {
                    view: v,
                    url: u("https://a.test/")
                },
                EngineEvent::TitleChanged {
                    view: v,
                    title: "Mock: a.test".into()
                },
                EngineEvent::LoadProgress {
                    view: v,
                    percent: 100
                },
                EngineEvent::LoadFinished {
                    view: v,
                    url: u("https://a.test/")
                },
                EngineEvent::NavigationStateChanged {
                    view: v,
                    can_go_back: false,
                    can_go_forward: false
                },
            ]
        );
        e.execute(EngineCommand::Navigate {
            view: v,
            url: u("https://b.test/"),
        })
        .unwrap();
        let ev = sink.take();
        assert_eq!(ev.len(), 6);
        assert!(matches!(ev[0], EngineEvent::LoadStarted { .. }));
        assert!(matches!(ev[1], EngineEvent::UrlChanged { .. }));
        assert!(matches!(
            ev[5],
            EngineEvent::NavigationStateChanged {
                can_go_back: true,
                can_go_forward: false,
                ..
            }
        ));
        e.execute(EngineCommand::Reload { view: v }).unwrap();
        assert!(
            !sink
                .take()
                .iter()
                .any(|x| matches!(x, EngineEvent::UrlChanged { .. }))
        );
    }

    #[test]
    fn failing_host_emits_load_failed_only() {
        let mut cfg = MockConfig::default();
        cfg.failing_hosts.insert("bad.test".into());
        let (e, sink) = setup(cfg);
        create(&e, 1, "https://bad.test/");
        let ev = sink.take();
        assert!(
            ev.iter()
                .any(|x| matches!(x, EngineEvent::LoadFailed { .. }))
        );
        assert!(
            !ev.iter()
                .any(|x| matches!(x, EngineEvent::LoadFinished { .. }))
        );
        assert!(matches!(ev.last(), Some(EngineEvent::LoadFailed { .. })));
    }

    #[test]
    fn back_forward_truncate_and_edges() {
        let (e, sink) = setup(MockConfig::default());
        let v = ViewId(1);
        create(&e, 1, "https://a.test/");
        for h in ["https://b.test/", "https://c.test/"] {
            e.execute(EngineCommand::Navigate { view: v, url: u(h) })
                .unwrap();
        }
        sink.take();
        e.execute(EngineCommand::GoBack { view: v }).unwrap();
        let ev = sink.take();
        assert!(ev.contains(&EngineEvent::UrlChanged {
            view: v,
            url: u("https://b.test/")
        }));
        assert!(matches!(
            ev.last(),
            Some(EngineEvent::NavigationStateChanged {
                can_go_back: true,
                can_go_forward: true,
                ..
            })
        ));
        // Navigate truncates forward history.
        e.execute(EngineCommand::Navigate {
            view: v,
            url: u("https://d.test/"),
        })
        .unwrap();
        sink.take();
        e.execute(EngineCommand::GoForward { view: v }).unwrap();
        assert!(sink.take().is_empty());
        e.execute(EngineCommand::GoBack { view: v }).unwrap();
        e.execute(EngineCommand::GoBack { view: v }).unwrap();
        sink.take();
        e.execute(EngineCommand::GoBack { view: v }).unwrap();
        assert!(sink.take().is_empty());
    }

    #[test]
    fn freeze_reduces_and_discard_removes_then_navigate_revives() {
        let (e, sink) = setup(MockConfig::default());
        let v = ViewId(1);
        create(&e, 1, "https://a.test/");
        let live = report(&e, &sink);
        assert_eq!(live.total_bytes(), 230 * MIB);
        e.execute(EngineCommand::Freeze { view: v }).unwrap();
        e.execute(EngineCommand::Freeze { view: v }).unwrap();
        let frozen = report(&e, &sink);
        assert_eq!(frozen.total_bytes(), 80 * MIB + 60 * MIB);
        e.execute(EngineCommand::Unfreeze { view: v }).unwrap();
        assert_eq!(report(&e, &sink).total_bytes(), 230 * MIB);
        e.execute(EngineCommand::Discard { view: v }).unwrap();
        e.execute(EngineCommand::Discard { view: v }).unwrap();
        let discarded = report(&e, &sink);
        assert_eq!(discarded.processes.len(), 1);
        assert_eq!(discarded.total_bytes(), 80 * MIB);
        e.execute(EngineCommand::Unfreeze { view: v }).unwrap();
        assert_eq!(report(&e, &sink).processes.len(), 1);
        e.execute(EngineCommand::Navigate {
            view: v,
            url: u("https://b.test/"),
        })
        .unwrap();
        let revived = report(&e, &sink);
        assert_eq!(revived.processes.len(), 2);
        assert_eq!(revived.processes[1].views, vec![v]);
        e.execute(EngineCommand::Discard { view: v }).unwrap();
        e.execute(EngineCommand::Reload { view: v }).unwrap();
        assert_eq!(report(&e, &sink).processes.len(), 2);
    }

    #[test]
    fn unknown_view_and_duplicate_create() {
        let (e, _sink) = setup(MockConfig::default());
        let v = ViewId(9);
        assert_eq!(
            e.execute(EngineCommand::Reload { view: v }),
            Err(EngineError::UnknownView(v))
        );
        create(&e, 9, "https://a.test/");
        assert_eq!(
            e.execute(EngineCommand::CreateView {
                view: v,
                url: u("https://a.test/"),
                visible: false
            }),
            Err(EngineError::ViewExists(v))
        );
    }

    #[test]
    fn policy_blocks_and_default_allows() {
        let mut cfg = MockConfig::default();
        cfg.subresources.insert(
            "a.test".into(),
            vec![
                (u("https://ads.test/x.js"), ResourceType::Script),
                (u("https://cdn.test/y.png"), ResourceType::Image),
            ],
        );
        let (e, sink) = setup(cfg);
        let v = ViewId(1);
        create(&e, 1, "https://a.test/");
        assert!(
            !sink
                .take()
                .iter()
                .any(|x| matches!(x, EngineEvent::ResourceBlocked { .. }))
        );
        e.set_request_policy(Some(Arc::new(BlockHost("ads.test"))));
        e.execute(EngineCommand::Reload { view: v }).unwrap();
        let ev = sink.take();
        let blocked: Vec<_> = ev
            .iter()
            .filter(|x| matches!(x, EngineEvent::ResourceBlocked { .. }))
            .collect();
        assert_eq!(
            blocked,
            vec![&EngineEvent::ResourceBlocked {
                view: v,
                url: u("https://ads.test/x.js")
            }]
        );
        assert!(
            ev.iter()
                .any(|x| matches!(x, EngineEvent::LoadFinished { .. }))
        );
        e.set_request_policy(None);
        e.execute(EngineCommand::Reload { view: v }).unwrap();
        assert!(
            !sink
                .take()
                .iter()
                .any(|x| matches!(x, EngineEvent::ResourceBlocked { .. }))
        );
    }

    #[test]
    fn closed_view_is_unknown() {
        let (e, sink) = setup(MockConfig::default());
        let v = ViewId(1);
        create(&e, 1, "https://a.test/");
        sink.take();
        e.execute(EngineCommand::CloseView { view: v }).unwrap();
        assert_eq!(sink.take(), vec![EngineEvent::ViewClosed { view: v }]);
        for c in [
            EngineCommand::Reload { view: v },
            EngineCommand::Freeze { view: v },
            EngineCommand::CloseView { view: v },
        ] {
            assert_eq!(e.execute(c), Err(EngineError::UnknownView(v)));
        }
    }

    #[test]
    fn capabilities_all_true() {
        let (e, _) = setup(MockConfig::default());
        let c = e.capabilities();
        assert!(c.freeze && c.discard && c.request_interception && c.memory_report);
        assert_eq!(e.name(), "mock");
    }
}
