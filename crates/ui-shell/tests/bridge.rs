//! Bridge integration tests: real app-core actor with the mock engine, a real
//! view-model, no window.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_core::{Browser, BrowserConfig, EventSink};
use engine_api::EngineEvent;
use engine_mock::MockEngine;
use ui_shell::bridge::{Bridge, CommandSender, Event};
use ui_shell::view_model::{Command, TabView, ViewModel};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("tower-ui-bridge-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type SinkSlot = Arc<Mutex<Option<Arc<dyn EventSink>>>>;

/// App-core on a profile folder plus a bridge feeding a shared view-model.
struct Session {
    bridge: Bridge,
    send: CommandSender,
    vm: Arc<Mutex<ViewModel>>,
    sink: SinkSlot,
    restored: usize,
}

async fn open(dir: &Path) -> Session {
    let mut config = BrowserConfig::new(dir.to_path_buf());
    config.filter_auto_update = false;
    config.resource_tick = None;
    let sink: SinkSlot = Arc::default();
    let slot = sink.clone();
    let (handle, report) = Browser::start(config, move |s| {
        *slot.lock().unwrap() = Some(s.clone());
        Arc::new(MockEngine::new(s))
    })
    .await
    .unwrap();
    let vm = Arc::new(Mutex::new(ViewModel::new()));
    let vm_in = vm.clone();
    // One window: the first one's updates feed the view-model.
    let bridge = Bridge::spawn(handle, move |event| {
        if let Event::Updates { updates, .. } = event {
            let mut vm = vm_in.lock().unwrap();
            for u in updates {
                vm.apply(u);
            }
        }
    });
    Session {
        send: bridge.sender(),
        bridge,
        vm,
        sink,
        restored: report.restored_tabs,
    }
}

impl Session {
    /// Run the user action on the view-model and send the commands it returns.
    fn act(&self, f: impl FnOnce(&mut ViewModel) -> Vec<Command>) {
        let cmds = f(&mut self.vm.lock().unwrap());
        for c in cmds {
            self.send.send(c);
        }
    }

    fn tabs(&self) -> Vec<TabView> {
        self.vm.lock().unwrap().tabs().to_vec()
    }

    fn urls(&self) -> Vec<String> {
        self.tabs().into_iter().map(|t| t.url).collect()
    }
}

/// Wait (bounded) until the view-model satisfies `cond`.
async fn until(s: &Session, what: &str, cond: impl Fn(&ViewModel) -> bool) {
    for _ in 0..400 {
        if cond(&s.vm.lock().unwrap()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("timed out waiting for: {what}");
}

#[tokio::test]
async fn first_start_shows_one_blank_tab() {
    let dir = TempDir::new();
    let s = open(dir.path()).await;
    assert_eq!(s.restored, 0);
    until(&s, "home tab", |vm| vm.tabs().len() == 1).await;
    {
        let vm = s.vm.lock().unwrap();
        assert_eq!(vm.active_tab().unwrap().url, "");
        assert_eq!(vm.active_tab().unwrap().title, "New tab");
    }
    s.bridge.shutdown().await.unwrap();
}

#[tokio::test]
async fn open_navigate_back_forward_close_then_restore() {
    let dir = TempDir::new();
    let s = open(dir.path()).await;
    until(&s, "home tab", |vm| vm.tabs().len() == 1).await;

    // Second tab, navigate it by typed address, then to a full URL.
    s.act(ViewModel::new_tab);
    until(&s, "second tab active", |vm| {
        vm.tabs().len() == 2 && vm.active_id() == Some(vm.tabs()[1].id)
    })
    .await;
    s.act(|vm| vm.submit_address("example.com"));
    until(&s, "example loaded", |vm| {
        vm.active_tab()
            .is_some_and(|t| t.url == "https://example.com/")
    })
    .await;
    s.act(|vm| vm.submit_address("https://rust-lang.org/"));
    until(&s, "rust-lang loaded", |vm| {
        vm.active_tab()
            .is_some_and(|t| t.url == "https://rust-lang.org/" && t.can_go_back)
    })
    .await;
    assert!(!s.vm.lock().unwrap().can_go_forward());

    // Back and forward.
    s.act(ViewModel::back);
    until(&s, "back", |vm| {
        vm.active_tab()
            .is_some_and(|t| t.url == "https://example.com/" && t.can_go_forward)
    })
    .await;
    assert_eq!(s.vm.lock().unwrap().address(), "https://example.com/");
    s.act(ViewModel::forward);
    until(&s, "forward", |vm| {
        vm.active_tab()
            .is_some_and(|t| t.url == "https://rust-lang.org/" && !t.can_go_forward)
    })
    .await;

    // Third tab, then close the second one.
    s.act(ViewModel::new_tab);
    until(&s, "third tab", |vm| vm.tabs().len() == 3).await;
    let second = s.tabs()[1].id;
    s.act(|vm| vm.close_tab(second));
    until(&s, "second closed", |vm| {
        vm.tabs().len() == 2 && vm.tabs().iter().all(|t| t.id != second)
    })
    .await;
    assert_eq!(s.urls(), ["", ""]);

    // Give the first tab real content and make it active again.
    s.act(|vm| vm.activate_tab(vm.tabs()[0].id));
    until(&s, "first active", |vm| {
        vm.active_id() == Some(vm.tabs()[0].id)
    })
    .await;
    s.act(|vm| vm.submit_address("rust-lang.org"));
    until(&s, "first navigated", |vm| {
        vm.tabs()[0].url == "https://rust-lang.org/"
    })
    .await;

    let before = s.tabs();
    let before_active = s.vm.lock().unwrap().active_id();
    let before_pos = before.iter().position(|t| Some(t.id) == before_active);
    s.bridge.shutdown().await.unwrap();

    // Reopen app-core on the same profile.
    let s2 = open(dir.path()).await;
    assert_eq!(s2.restored, 2);
    until(&s2, "tabs restored", |vm| vm.tabs().len() == 2).await;
    assert_eq!(s2.urls(), ["https://rust-lang.org/", ""]);
    let after = s2.tabs();
    let after_active = s2.vm.lock().unwrap().active_id();
    assert_eq!(
        after.iter().position(|t| Some(t.id) == after_active),
        before_pos
    );
    assert_eq!(s2.vm.lock().unwrap().address(), "https://rust-lang.org/");
    s2.bridge.shutdown().await.unwrap();
}

#[tokio::test]
async fn closing_last_tab_leaves_a_blank_one() {
    let dir = TempDir::new();
    let s = open(dir.path()).await;
    until(&s, "home tab", |vm| vm.tabs().len() == 1).await;
    let only = s.tabs()[0].id;
    s.act(|vm| vm.close_tab(only));
    until(&s, "replacement tab", |vm| {
        vm.tabs().len() == 1 && vm.tabs()[0].id != only
    })
    .await;
    s.bridge.shutdown().await.unwrap();
}

#[tokio::test]
async fn engine_events_reach_the_view_model_without_a_command() {
    let dir = TempDir::new();
    let s = open(dir.path()).await;
    until(&s, "home tab", |vm| vm.tabs().len() == 1).await;
    s.act(|vm| vm.submit_address("example.com"));
    until(&s, "loaded", |vm| {
        vm.tabs()[0].url == "https://example.com/"
    })
    .await;
    let id = s.tabs()[0].id;
    let sink = s.sink.lock().unwrap().clone().unwrap();
    sink.emit(EngineEvent::TitleChanged {
        view: ui_shell::bridge::to_core(id).view(),
        title: "Hello".into(),
    });
    until(&s, "title", |vm| vm.tabs()[0].title == "Hello").await;
    s.bridge.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_favicon_reaches_the_view_model_and_goes_when_the_site_changes() {
    let dir = TempDir::new();
    let s = open(dir.path()).await;
    until(&s, "home tab", |vm| vm.tabs().len() == 1).await;
    s.act(|vm| vm.submit_address("example.com"));
    until(&s, "loaded", |vm| {
        vm.tabs()[0].url == "https://example.com/"
    })
    .await;
    let id = s.tabs()[0].id;
    let sink = s.sink.lock().unwrap().clone().unwrap();
    let favicon = engine_api::Favicon::new(1, 1, vec![9, 8, 7, 255]).unwrap();
    sink.emit(EngineEvent::FaviconChanged {
        view: ui_shell::bridge::to_core(id).view(),
        favicon: favicon.clone(),
    });
    until(&s, "icon", |vm| {
        vm.tabs()[0].favicon.as_ref() == Some(&favicon)
    })
    .await;
    s.act(|vm| vm.submit_address("other.com"));
    until(&s, "icon dropped on the other site", |vm| {
        vm.tabs()[0].url == "https://other.com/" && vm.tabs()[0].favicon.is_none()
    })
    .await;
    s.bridge.shutdown().await.unwrap();
}

#[tokio::test]
async fn commands_for_unknown_tabs_do_not_stop_the_bridge() {
    let dir = TempDir::new();
    let s = open(dir.path()).await;
    until(&s, "home tab", |vm| vm.tabs().len() == 1).await;
    s.send.send(Command::Back(9999));
    s.send.send(Command::Navigate {
        tab: 9999,
        input: "x.test".into(),
    });
    s.act(ViewModel::new_tab);
    until(&s, "new tab still works", |vm| vm.tabs().len() == 2).await;
    s.bridge.shutdown().await.unwrap();
}

/// Regression: the app keeps the bridge alive with `wait()` until the window
/// sends quit; commands sent after start must still reach app-core.
#[tokio::test]
async fn wait_serves_commands_until_a_sender_quits() {
    let dir = TempDir::new();
    let Session {
        bridge, send, vm, ..
    } = open(dir.path()).await;
    let waiting = tokio::spawn(bridge.wait());
    let wait_for = |what: &'static str, cond: fn(&ViewModel) -> bool| {
        let vm = vm.clone();
        async move {
            for _ in 0..400 {
                if cond(&vm.lock().unwrap()) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            panic!("timed out waiting for: {what}");
        }
    };
    wait_for("home tab", |vm| vm.tabs().len() == 1).await;
    let cmds = vm.lock().unwrap().submit_address("example.com");
    assert_eq!(cmds.len(), 1);
    for c in cmds {
        send.send(c);
    }
    wait_for("typed address navigates", |vm| {
        vm.active_tab()
            .is_some_and(|t| t.url == "https://example.com/")
    })
    .await;
    assert!(!waiting.is_finished(), "bridge stopped before quit");
    send.quit();
    waiting.await.unwrap().unwrap();
}

/// B9: a drag, a pin and ⌘⇧T go through the bridge, and pin and order survive a restart.
#[tokio::test]
async fn drag_pin_and_reopen_reach_the_core_and_survive_a_restart() {
    let dir = TempDir::new();
    let s = open(dir.path()).await;
    until(&s, "home tab", |vm| vm.tabs().len() == 1).await;
    for (n, url) in ["https://a.test/", "https://b.test/", "https://c.test/"]
        .into_iter()
        .enumerate()
    {
        s.act(ViewModel::new_tab);
        until(&s, "tab opened", |vm| {
            vm.tabs().len() == n + 2 && vm.active_id() == Some(vm.tabs()[n + 1].id)
        })
        .await;
        s.act(|vm| vm.submit_address(url));
        until(&s, "loaded", |vm| {
            vm.active_tab().is_some_and(|t| t.url == url)
        })
        .await;
    }
    let home = s.tabs()[0].id;
    s.act(|vm| vm.close_tab(home));
    until(&s, "home closed", |vm| vm.tabs().len() == 3).await;
    assert_eq!(
        s.urls(),
        ["https://a.test/", "https://b.test/", "https://c.test/"]
    );

    // Drag the last tile two places left: the core order follows.
    let groups = s.vm.lock().unwrap().groups().len();
    assert_eq!(groups, 3);
    s.act(|vm| vm.move_group(2, -2));
    until(&s, "c first", |vm| vm.tabs()[0].url == "https://c.test/").await;
    // Pin the second tab (a): it goes behind nothing else pinned, i.e. first.
    s.act(|vm| vm.pin_tab_at(1));
    until(&s, "a pinned first", |vm| {
        vm.tabs()[0].url == "https://a.test/" && vm.tabs()[0].pinned
    })
    .await;
    assert_eq!(
        s.urls(),
        ["https://a.test/", "https://c.test/", "https://b.test/"]
    );

    // Close b, then ⌘⇧T brings it back at the end.
    let b = s.tabs()[2].id;
    s.act(|vm| vm.close_tab(b));
    until(&s, "b closed", |vm| vm.tabs().len() == 2).await;
    s.act(ViewModel::reopen_closed);
    until(&s, "b reopened", |vm| {
        vm.tabs().len() == 3 && vm.active_tab().is_some_and(|t| t.url == "https://b.test/")
    })
    .await;
    s.bridge.shutdown().await.unwrap();

    let s2 = open(dir.path()).await;
    until(&s2, "restored", |vm| vm.tabs().len() == 3).await;
    assert_eq!(
        s2.urls(),
        ["https://a.test/", "https://c.test/", "https://b.test/"]
    );
    assert_eq!(
        s2.tabs().iter().map(|t| t.pinned).collect::<Vec<_>>(),
        [true, false, false]
    );
    s2.bridge.shutdown().await.unwrap();
}

type Cond = Box<dyn Fn(&[Event]) -> bool>;

/// Two windows through the bridge: each gets its own `WindowOpened` and its
/// own updates, a command carries its window, and a closed window is reported.
#[tokio::test]
async fn windows_get_their_own_events_and_closing_one_is_reported() {
    let dir = TempDir::new();
    let mut config = BrowserConfig::new(dir.path().to_path_buf());
    config.filter_auto_update = false;
    config.resource_tick = None;
    let (handle, _) = Browser::start(config, |s| Arc::new(MockEngine::new(s)))
        .await
        .unwrap();
    let events: Arc<Mutex<Vec<Event>>> = Arc::default();
    let sink = events.clone();
    let bridge = Bridge::spawn(handle, move |event| sink.lock().unwrap().push(event));
    let send = bridge.sender();
    let wait = |what: &'static str, cond: Cond| {
        let events = events.clone();
        async move {
            for _ in 0..400 {
                if cond(&events.lock().unwrap()) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            panic!("timed out waiting for: {what}");
        }
    };

    wait(
        "first window",
        Box::new(|e| {
            e.iter()
                .any(|x| matches!(x, Event::WindowOpened { private: false, .. }))
        }),
    )
    .await;
    send.send(Command::NewWindow { private: true });
    wait(
        "private window",
        Box::new(|e| {
            e.iter()
                .any(|x| matches!(x, Event::WindowOpened { private: true, .. }))
        }),
    )
    .await;
    let (normal, private) = {
        let e = events.lock().unwrap();
        let id = |want: bool| {
            e.iter()
                .find_map(|x| match x {
                    Event::WindowOpened { window, private } if *private == want => Some(*window),
                    _ => None,
                })
                .unwrap()
        };
        (id(false), id(true))
    };
    // Every window hears about its own tab only.
    wait(
        "a tab in each window",
        Box::new(move |e| {
            let has = |w| {
                e.iter().any(|x| {
                    matches!(x, Event::Updates { window, updates }
                        if *window == w && updates.iter().any(|u| matches!(u, ui_shell::view_model::Update::TabOpened { .. })))
                })
            };
            has(normal) && has(private)
        }),
    )
    .await;
    // A new tab from the private window opens in it.
    send.send_to(private, Command::NewTab);
    wait(
        "second private tab",
        Box::new(move |e| {
            e.iter()
                .filter(|x| {
                    matches!(x, Event::Updates { window, updates }
                        if *window == private && updates.iter().any(|u| matches!(u, ui_shell::view_model::Update::TabOpened { .. })))
                })
                .count()
                >= 2
        }),
    )
    .await;
    assert_eq!(
        events
            .lock()
            .unwrap()
            .iter()
            .filter(|x| matches!(x, Event::Updates { window, updates }
                if *window == normal && updates.iter().any(|u| matches!(u, ui_shell::view_model::Update::TabOpened { .. }))))
            .count(),
        1,
        "the first window did not get the private window's tab"
    );
    // Closing the window through its command is reported.
    send.send_to(private, Command::CloseWindow);
    wait(
        "window closed",
        Box::new(move |e| e.contains(&Event::WindowClosed(private))),
    )
    .await;
    bridge.shutdown().await.unwrap();
}
