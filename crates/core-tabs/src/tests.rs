use super::*;
use proptest::prelude::*;

fn u(s: &str) -> Url {
    Url::parse(&format!("https://{s}.test/")).unwrap()
}

fn vis(id: TabId, visible: bool) -> EngineCommand {
    EngineCommand::SetVisible {
        view: id.view(),
        visible,
    }
}

fn lc(m: &TabManager, id: TabId) -> Lifecycle {
    m.get(id).unwrap().lifecycle
}

fn state(m: &TabManager) -> Vec<Tab> {
    m.tabs().to_vec()
}

fn check_invariants(m: &TabManager, seen: &mut std::collections::HashSet<TabId>) {
    let actives = m
        .tabs()
        .iter()
        .filter(|t| t.lifecycle == Lifecycle::Active)
        .count();
    assert_eq!(actives, usize::from(!m.is_empty()), "exactly one active");
    if let Some(a) = m.active() {
        assert!(!matches!(
            a.lifecycle,
            Lifecycle::Frozen | Lifecycle::Discarded
        ));
    }
    let mut ids: Vec<_> = m.tabs().iter().map(|t| t.id).collect();
    let n = ids.len();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), n, "ids unique");
    for t in m.tabs() {
        seen.insert(t.id);
    }
}

#[test]
fn tab_id_maps_to_view() {
    assert_eq!(TabId(7).view(), ViewId(7));
}

#[test]
fn open_first_tab_is_active() {
    let mut m = TabManager::new();
    assert!(m.is_empty() && m.active().is_none());
    let (a, cmds) = m.open(u("a"), false);
    assert_eq!(
        cmds,
        vec![EngineCommand::CreateView {
            view: a.view(),
            window: WindowId(0),
            url: u("a"),
            visible: true
        }]
    );
    assert_eq!(lc(&m, a), Lifecycle::Active);
    assert!(m.get(a).unwrap().view_created);
    assert_eq!(m.len(), 1);
}

#[test]
fn open_background_inserts_after_active() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), true);
    let (c, cmds) = m.open(u("c"), false);
    assert_eq!(
        cmds,
        vec![EngineCommand::CreateView {
            view: c.view(),
            window: WindowId(0),
            url: u("c"),
            visible: false
        }]
    );
    let order: Vec<_> = m.tabs().iter().map(|t| t.id).collect();
    assert_eq!(order, vec![a, b, c]);
    assert_eq!(lc(&m, c), Lifecycle::Background);
    assert_eq!(m.active().unwrap().id, b);
}

#[test]
fn open_activate_demotes_old() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let (b, cmds) = m.open(u("b"), true);
    assert_eq!(
        cmds,
        vec![
            EngineCommand::CreateView {
                view: b.view(),
                window: WindowId(0),
                url: u("b"),
                visible: true
            },
            vis(a, false)
        ]
    );
    assert_eq!(lc(&m, a), Lifecycle::Background);
    assert_eq!(lc(&m, b), Lifecycle::Active);
    assert!(b > a);
}

#[test]
fn open_inserts_in_middle_after_active() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), false);
    m.activate(a).unwrap();
    let (c, _) = m.open(u("c"), false);
    let order: Vec<_> = m.tabs().iter().map(|t| t.id).collect();
    assert_eq!(order, vec![a, c, b]);
}

#[test]
fn activate_noop_when_active() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let before = state(&m);
    assert_eq!(m.activate(a).unwrap(), vec![]);
    assert_eq!(state(&m), before);
}

#[test]
fn activate_background_and_clock() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), false);
    let la = m.get(a).unwrap().last_active;
    let cmds = m.activate(b).unwrap();
    assert_eq!(cmds, vec![vis(a, false), vis(b, true)]);
    assert!(m.get(b).unwrap().last_active > la);
    assert_eq!(lc(&m, a), Lifecycle::Background);
}

#[test]
fn activate_frozen_unfreezes() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), false);
    m.freeze(b).unwrap();
    let cmds = m.activate(b).unwrap();
    assert_eq!(
        cmds,
        vec![
            vis(a, false),
            EngineCommand::Unfreeze { view: b.view() },
            vis(b, true)
        ]
    );
    assert_eq!(lc(&m, b), Lifecycle::Active);
}

#[test]
fn activate_discarded_with_view_reloads() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), false);
    m.discard(b).unwrap();
    let cmds = m.activate(b).unwrap();
    assert_eq!(
        cmds,
        vec![
            vis(a, false),
            EngineCommand::Reload { view: b.view() },
            vis(b, true)
        ]
    );
}

#[test]
fn activate_discarded_without_view_creates() {
    let mut m = TabManager::new();
    m.restore(SessionSnapshot {
        tabs: vec![
            TabSnapshot {
                url: u("a"),
                title: "A".into(),
                pinned: false,
            },
            TabSnapshot {
                url: u("b"),
                title: "B".into(),
                pinned: false,
            },
        ],
        active_index: Some(0),
    });
    let a = m.tabs()[0].id;
    let b = m.tabs()[1].id;
    let cmds = m.activate(b).unwrap();
    assert_eq!(
        cmds,
        vec![
            vis(a, false),
            EngineCommand::CreateView {
                view: b.view(),
                window: WindowId(0),
                url: u("b"),
                visible: true
            },
            vis(b, true)
        ]
    );
    assert!(m.get(b).unwrap().view_created);
    assert_eq!(lc(&m, b), Lifecycle::Active);
}

#[test]
fn activate_clears_crashed() {
    let mut m = TabManager::new();
    let (_a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), false);
    m.apply_event(&EngineEvent::ViewCrashed { view: b.view() });
    assert!(m.get(b).unwrap().crashed);
    m.activate(b).unwrap();
    assert!(!m.get(b).unwrap().crashed);
}

#[test]
fn activate_unknown() {
    let mut m = TabManager::new();
    assert_eq!(m.activate(TabId(9)), Err(TabError::UnknownTab(TabId(9))));
}

#[test]
fn close_active_prefers_right_neighbor() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), true);
    let (c, _) = m.open(u("c"), true);
    m.activate(b).unwrap();
    let cmds = m.close(b).unwrap();
    assert_eq!(
        cmds,
        vec![EngineCommand::CloseView { view: b.view() }, vis(c, true)]
    );
    assert_eq!(m.active().unwrap().id, c);
    assert!(m.get(a).is_some());
}

#[test]
fn close_active_last_falls_back_left() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), true);
    let cmds = m.close(b).unwrap();
    assert_eq!(
        cmds,
        vec![EngineCommand::CloseView { view: b.view() }, vis(a, true)]
    );
    assert_eq!(m.active().unwrap().id, a);
}

#[test]
fn close_activating_neighbor_revives_it() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), false);
    m.freeze(b).unwrap();
    let cmds = m.close(a).unwrap();
    assert_eq!(
        cmds,
        vec![
            EngineCommand::CloseView { view: a.view() },
            EngineCommand::Unfreeze { view: b.view() },
            vis(b, true)
        ]
    );
}

#[test]
fn close_inactive_keeps_active_and_last_tab_empties() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), false);
    assert_eq!(
        m.close(b).unwrap(),
        vec![EngineCommand::CloseView { view: b.view() }]
    );
    assert_eq!(m.active().unwrap().id, a);
    m.close(a).unwrap();
    assert!(m.is_empty() && m.active().is_none());
}

#[test]
fn close_never_created_has_no_close_view() {
    let mut m = TabManager::new();
    m.restore(SessionSnapshot {
        tabs: vec![
            TabSnapshot {
                url: u("a"),
                title: String::new(),
                pinned: false,
            },
            TabSnapshot {
                url: u("b"),
                title: String::new(),
                pinned: false,
            },
        ],
        active_index: Some(0),
    });
    let b = m.tabs()[1].id;
    assert_eq!(m.close(b).unwrap(), vec![]);
}

#[test]
fn close_unknown() {
    let mut m = TabManager::new();
    assert_eq!(m.close(TabId(1)), Err(TabError::UnknownTab(TabId(1))));
}

#[test]
fn ids_never_reused() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    m.close(a).unwrap();
    let (b, _) = m.open(u("b"), true);
    assert!(b > a);
}

#[test]
fn navigate_reload_back_forward_emit_commands() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    assert_eq!(
        m.navigate(a, u("z")).unwrap(),
        vec![EngineCommand::Navigate {
            view: a.view(),
            url: u("z")
        }]
    );
    assert_eq!(m.get(a).unwrap().url, u("z"));
    assert_eq!(
        m.reload(a).unwrap(),
        vec![EngineCommand::Reload { view: a.view() }]
    );
    assert_eq!(
        m.go_back(a).unwrap(),
        vec![EngineCommand::GoBack { view: a.view() }]
    );
    assert_eq!(
        m.go_forward(a).unwrap(),
        vec![EngineCommand::GoForward { view: a.view() }]
    );
}

#[test]
fn navigate_reload_revive_discarded() {
    let mut m = TabManager::new();
    let (_a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), false);
    let (c, _) = m.open(u("c"), false);
    m.discard(b).unwrap();
    m.discard(c).unwrap();
    assert_eq!(
        m.navigate(b, u("z")).unwrap(),
        vec![EngineCommand::Navigate {
            view: b.view(),
            url: u("z")
        }]
    );
    assert_eq!(lc(&m, b), Lifecycle::Background);
    assert_eq!(
        m.reload(c).unwrap(),
        vec![EngineCommand::Reload { view: c.view() }]
    );
    assert_eq!(lc(&m, c), Lifecycle::Background);
}

#[test]
fn navigate_reload_revive_never_created() {
    let mut m = TabManager::new();
    m.restore(SessionSnapshot {
        tabs: vec![
            TabSnapshot {
                url: u("a"),
                title: String::new(),
                pinned: false,
            },
            TabSnapshot {
                url: u("b"),
                title: String::new(),
                pinned: false,
            },
            TabSnapshot {
                url: u("c"),
                title: String::new(),
                pinned: false,
            },
        ],
        active_index: Some(0),
    });
    let b = m.tabs()[1].id;
    let c = m.tabs()[2].id;
    assert_eq!(
        m.navigate(b, u("z")).unwrap(),
        vec![EngineCommand::CreateView {
            view: b.view(),
            window: WindowId(0),
            url: u("z"),
            visible: false
        }]
    );
    assert!(m.get(b).unwrap().view_created);
    assert_eq!(
        m.reload(c).unwrap(),
        vec![EngineCommand::CreateView {
            view: c.view(),
            window: WindowId(0),
            url: u("c"),
            visible: false
        }]
    );
    assert_eq!(lc(&m, c), Lifecycle::Background);
}

#[test]
fn history_on_discarded_is_invalid() {
    let mut m = TabManager::new();
    let (_a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), false);
    m.discard(b).unwrap();
    let want = TabError::InvalidTransition {
        tab: b,
        from: Lifecycle::Discarded,
        to: Lifecycle::Background,
    };
    assert_eq!(m.go_back(b), Err(want));
    assert!(m.go_forward(b).is_err());
    assert_eq!(lc(&m, b), Lifecycle::Discarded);
}

#[test]
fn unknown_tab_errors_everywhere() {
    let mut m = TabManager::new();
    let x = TabId(5);
    let e = Err(TabError::UnknownTab(x));
    assert_eq!(m.navigate(x, u("a")), e);
    assert_eq!(m.reload(x), e);
    assert_eq!(m.go_back(x), e);
    assert_eq!(m.go_forward(x), e);
    assert_eq!(m.freeze(x), e);
    assert_eq!(m.unfreeze(x), e);
    assert_eq!(m.discard(x), e);
    assert_eq!(m.move_tab(x, 0), Err(TabError::UnknownTab(x)));
    assert_eq!(m.set_pinned(x, true), Err(TabError::UnknownTab(x)));
}

#[test]
fn freeze_unfreeze_discard_sequences() {
    let mut m = TabManager::new();
    let (_a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), false);
    assert_eq!(
        m.freeze(b).unwrap(),
        vec![EngineCommand::Freeze { view: b.view() }]
    );
    assert_eq!(lc(&m, b), Lifecycle::Frozen);
    assert_eq!(m.freeze(b).unwrap(), vec![]);
    assert_eq!(
        m.unfreeze(b).unwrap(),
        vec![EngineCommand::Unfreeze { view: b.view() }]
    );
    assert_eq!(lc(&m, b), Lifecycle::Background);
    assert_eq!(m.unfreeze(b).unwrap(), vec![]);
    m.freeze(b).unwrap();
    assert_eq!(
        m.discard(b).unwrap(),
        vec![EngineCommand::Discard { view: b.view() }]
    );
    assert_eq!(lc(&m, b), Lifecycle::Discarded);
    assert_eq!(m.discard(b).unwrap(), vec![]);
}

#[test]
fn every_invalid_transition() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), false);
    let err = |tab, from, to| Err(TabError::InvalidTransition { tab, from, to });
    // Active -> Frozen / Discarded
    assert_eq!(m.freeze(a), err(a, Lifecycle::Active, Lifecycle::Frozen));
    assert_eq!(
        m.discard(a),
        err(a, Lifecycle::Active, Lifecycle::Discarded)
    );
    // Discarded -> Frozen / Background
    m.discard(b).unwrap();
    assert_eq!(m.freeze(b), err(b, Lifecycle::Discarded, Lifecycle::Frozen));
    assert_eq!(
        m.unfreeze(b),
        err(b, Lifecycle::Discarded, Lifecycle::Background)
    );
    assert_eq!(lc(&m, a), Lifecycle::Active);
    assert_eq!(lc(&m, b), Lifecycle::Discarded);
}

#[test]
fn lifecycle_table_matches_spec() {
    use Lifecycle::{Active, Background, Discarded, Frozen};
    let all = [Active, Background, Frozen, Discarded];
    let valid = [
        (Active, Background),
        (Background, Active),
        (Background, Frozen),
        (Background, Discarded),
        (Frozen, Active),
        (Frozen, Background),
        (Frozen, Discarded),
        (Discarded, Active),
    ];
    for f in all {
        for t in all {
            assert_eq!(
                f.can_become(t),
                f == t || valid.contains(&(f, t)),
                "{f:?}->{t:?}"
            );
        }
    }
}

#[test]
fn discard_never_created_sends_nothing() {
    let mut m = TabManager::new();
    m.restore(SessionSnapshot {
        tabs: vec![
            TabSnapshot {
                url: u("a"),
                title: String::new(),
                pinned: false,
            },
            TabSnapshot {
                url: u("b"),
                title: String::new(),
                pinned: false,
            },
        ],
        active_index: None,
    });
    let b = m.tabs()[1].id;
    assert_eq!(m.discard(b).unwrap(), vec![]);
    assert_eq!(lc(&m, b), Lifecycle::Discarded);
}

#[test]
fn move_and_pin() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), false);
    let (c, _) = m.open(u("c"), false);
    m.move_tab(c, 0).unwrap();
    let order: Vec<_> = m.tabs().iter().map(|t| t.id).collect();
    assert_eq!(order, vec![c, a, b]);
    let before = state(&m);
    assert_eq!(m.move_tab(a, 3), Err(TabError::IndexOutOfRange(3)));
    assert_eq!(state(&m), before);
    m.set_pinned(b, true).unwrap();
    assert!(m.get(b).unwrap().pinned);
    m.set_pinned(b, false).unwrap();
    assert!(!m.get(b).unwrap().pinned);
    assert_eq!(m.active().unwrap().id, a);
}

#[test]
fn apply_event_effects() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let v = a.view();
    m.apply_event(&EngineEvent::LoadFailed {
        view: v,
        url: u("a"),
        error: "boom".into(),
    });
    assert_eq!(m.get(a).unwrap().last_error.as_deref(), Some("boom"));
    m.apply_event(&EngineEvent::LoadStarted {
        view: v,
        url: u("a"),
    });
    let t = m.get(a).unwrap();
    assert!(t.loading && t.last_error.is_none());
    m.apply_event(&EngineEvent::LoadFinished {
        view: v,
        url: u("a"),
    });
    assert!(!m.get(a).unwrap().loading);
    m.apply_event(&EngineEvent::LoadStarted {
        view: v,
        url: u("a"),
    });
    m.apply_event(&EngineEvent::LoadFailed {
        view: v,
        url: u("a"),
        error: "x".into(),
    });
    let t = m.get(a).unwrap();
    assert!(!t.loading && t.last_error.is_some());
    m.apply_event(&EngineEvent::UrlChanged {
        view: v,
        url: u("q"),
    });
    m.apply_event(&EngineEvent::TitleChanged {
        view: v,
        title: "T".into(),
    });
    m.apply_event(&EngineEvent::NavigationStateChanged {
        view: v,
        can_go_back: true,
        can_go_forward: true,
    });
    let t = m.get(a).unwrap();
    assert_eq!(t.url, u("q"));
    assert_eq!(t.title, "T");
    assert!(t.can_go_back && t.can_go_forward);
    m.apply_event(&EngineEvent::LoadStarted {
        view: v,
        url: u("q"),
    });
    m.apply_event(&EngineEvent::ViewCrashed { view: v });
    let t = m.get(a).unwrap();
    assert!(t.crashed && !t.loading);
}

fn icon(n: u8) -> Favicon {
    Favicon::new(1, 1, vec![n, n, n, 255]).unwrap()
}

#[test]
fn favicon_is_stored_and_replaced_by_the_latest() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    assert_eq!(m.favicon(a), None);
    m.apply_event(&EngineEvent::FaviconChanged {
        view: a.view(),
        favicon: icon(1),
    });
    assert_eq!(m.favicon(a), Some(&icon(1)));
    m.apply_event(&EngineEvent::FaviconChanged {
        view: a.view(),
        favicon: icon(2),
    });
    assert_eq!(m.favicon(a), Some(&icon(2)));
    // An unknown view changes nothing.
    let before = state(&m);
    m.apply_event(&EngineEvent::FaviconChanged {
        view: ViewId(99),
        favicon: icon(3),
    });
    assert_eq!(state(&m), before);
    assert_eq!(m.favicon(a), Some(&icon(2)));
    // Closing the tab drops the icon.
    m.close(a).unwrap();
    assert_eq!(m.favicon(a), None);
}

#[test]
fn favicon_is_cleared_when_the_host_changes() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    m.apply_event(&EngineEvent::FaviconChanged {
        view: a.view(),
        favicon: icon(1),
    });
    m.apply_event(&EngineEvent::UrlChanged {
        view: a.view(),
        url: u("b"),
    });
    assert_eq!(m.favicon(a), None);
    // The new page reports its own icon afterwards.
    m.apply_event(&EngineEvent::FaviconChanged {
        view: a.view(),
        favicon: icon(2),
    });
    assert_eq!(m.favicon(a), Some(&icon(2)));
}

#[test]
fn favicon_is_cleared_when_navigating_to_another_host() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    m.apply_event(&EngineEvent::FaviconChanged {
        view: a.view(),
        favicon: icon(1),
    });
    m.navigate(a, Url::parse("https://a.test/page").unwrap())
        .unwrap();
    assert_eq!(m.favicon(a), Some(&icon(1)));
    m.navigate(a, u("b")).unwrap();
    assert_eq!(m.favicon(a), None);
}

#[test]
fn favicon_is_kept_by_events_of_the_same_page() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let v = a.view();
    m.apply_event(&EngineEvent::FaviconChanged {
        view: v,
        favicon: icon(1),
    });
    m.apply_event(&EngineEvent::UrlChanged {
        view: v,
        url: Url::parse("https://a.test/other?x=1#top").unwrap(),
    });
    m.apply_event(&EngineEvent::TitleChanged {
        view: v,
        title: "T".into(),
    });
    m.apply_event(&EngineEvent::LoadStarted {
        view: v,
        url: u("a"),
    });
    m.apply_event(&EngineEvent::LoadFinished {
        view: v,
        url: u("a"),
    });
    assert_eq!(m.favicon(a), Some(&icon(1)));
}

#[test]
fn apply_event_ignores_unknown_closed_and_other() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let before = state(&m);
    m.apply_event(&EngineEvent::TitleChanged {
        view: ViewId(99),
        title: "x".into(),
    });
    m.apply_event(&EngineEvent::ViewClosed { view: a.view() });
    m.apply_event(&EngineEvent::LoadProgress {
        view: a.view(),
        percent: 50,
    });
    m.apply_event(&EngineEvent::ViewCreated { view: a.view() });
    assert_eq!(state(&m), before);
}

#[test]
fn load_progress_follows_the_load_of_its_own_tab() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), false);
    assert_eq!(m.progress(a), 0);
    m.apply_event(&EngineEvent::LoadStarted {
        view: a.view(),
        url: u("a"),
    });
    assert!(m.tabs()[0].loading);
    assert_eq!(m.progress(a), 0);
    m.apply_event(&EngineEvent::LoadProgress {
        view: a.view(),
        percent: 40,
    });
    assert_eq!(m.progress(a), 40);
    // Another view's progress does not touch this tab.
    m.apply_event(&EngineEvent::LoadStarted {
        view: b.view(),
        url: u("b"),
    });
    m.apply_event(&EngineEvent::LoadProgress {
        view: b.view(),
        percent: 70,
    });
    assert_eq!((m.progress(a), m.progress(b)), (40, 70));
    // Finished: not loading, full bar.
    m.apply_event(&EngineEvent::LoadFinished {
        view: a.view(),
        url: u("a"),
    });
    assert!(!m.tabs()[0].loading);
    assert_eq!(m.progress(a), 100);
    // A late progress event after the end changes nothing; a new load restarts at 0.
    m.apply_event(&EngineEvent::LoadProgress {
        view: a.view(),
        percent: 30,
    });
    assert_eq!(m.progress(a), 100);
    m.apply_event(&EngineEvent::LoadStarted {
        view: a.view(),
        url: u("a"),
    });
    assert_eq!(m.progress(a), 0);
    // Stop ends the load and keeps the value; closing drops it.
    m.apply_event(&EngineEvent::LoadProgress {
        view: a.view(),
        percent: 55,
    });
    m.stop(a).unwrap();
    assert!(!m.tabs()[0].loading);
    assert_eq!(m.progress(a), 55);
    m.close(a).unwrap();
    assert_eq!(m.progress(a), 0);
}

#[test]
fn snapshot_round_trip_and_lazy_restore() {
    let mut m = TabManager::new();
    let (_a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), true);
    let (_c, _) = m.open(u("c"), false);
    m.set_pinned(b, true).unwrap();
    m.apply_event(&EngineEvent::TitleChanged {
        view: b.view(),
        title: "B".into(),
    });
    let snap = m.snapshot();
    assert_eq!(snap.active_index, Some(1));
    assert_eq!(snap.tabs.len(), 3);

    let mut r = TabManager::new();
    let cmds = r.restore(snap.clone());
    assert_eq!(r.len(), 3);
    let ids: Vec<_> = r.tabs().iter().map(|t| t.id).collect();
    assert_eq!(
        cmds,
        vec![EngineCommand::CreateView {
            view: ids[1].view(),
            window: WindowId(0),
            url: u("b"),
            visible: true
        }]
    );
    for (i, t) in r.tabs().iter().enumerate() {
        if i == 1 {
            assert_eq!(t.lifecycle, Lifecycle::Active);
            assert!(t.view_created);
        } else {
            assert_eq!(t.lifecycle, Lifecycle::Discarded);
            assert!(!t.view_created);
        }
    }
    assert_eq!(r.snapshot(), snap);
}

#[test]
fn restore_active_index_fallbacks() {
    let tabs = vec![
        TabSnapshot {
            url: u("a"),
            title: String::new(),
            pinned: false,
        },
        TabSnapshot {
            url: u("b"),
            title: String::new(),
            pinned: false,
        },
    ];
    for idx in [None, Some(5)] {
        let mut m = TabManager::new();
        m.restore(SessionSnapshot {
            tabs: tabs.clone(),
            active_index: idx,
        });
        assert_eq!(m.snapshot().active_index, Some(0));
    }
}

#[test]
fn restore_on_non_empty_or_empty_snapshot_is_noop() {
    let mut m = TabManager::new();
    assert_eq!(
        m.restore(SessionSnapshot {
            tabs: vec![],
            active_index: None
        }),
        vec![]
    );
    assert!(m.is_empty());
    m.open(u("a"), true);
    let before = state(&m);
    let cmds = m.restore(SessionSnapshot {
        tabs: vec![TabSnapshot {
            url: u("x"),
            title: String::new(),
            pinned: false,
        }],
        active_index: Some(0),
    });
    assert_eq!(cmds, vec![]);
    assert_eq!(state(&m), before);
}

#[derive(Clone, Debug)]
enum Op {
    Open(u8, bool),
    Close(u8),
    Activate(u8),
    Freeze(u8),
    Unfreeze(u8),
    Discard(u8),
    Navigate(u8),
    Reload(u8),
    Back(u8),
    Move(u8, u8),
    Pin(u8, bool),
    Event(u8, u8),
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        (any::<u8>(), any::<bool>()).prop_map(|(a, b)| Op::Open(a, b)),
        any::<u8>().prop_map(Op::Close),
        any::<u8>().prop_map(Op::Activate),
        any::<u8>().prop_map(Op::Freeze),
        any::<u8>().prop_map(Op::Unfreeze),
        any::<u8>().prop_map(Op::Discard),
        any::<u8>().prop_map(Op::Navigate),
        any::<u8>().prop_map(Op::Reload),
        any::<u8>().prop_map(Op::Back),
        (any::<u8>(), any::<u8>()).prop_map(|(a, b)| Op::Move(a, b)),
        (any::<u8>(), any::<bool>()).prop_map(|(a, b)| Op::Pin(a, b)),
        (any::<u8>(), any::<u8>()).prop_map(|(a, b)| Op::Event(a, b)),
    ]
}

/// Pick an existing id for most selectors, an unknown id otherwise.
fn pick(m: &TabManager, sel: u8) -> TabId {
    if sel % 8 == 7 || m.is_empty() {
        TabId(1_000 + u64::from(sel))
    } else {
        m.tabs()[usize::from(sel) % m.len()].id
    }
}

fn event(view: ViewId, kind: u8) -> EngineEvent {
    match kind % 8 {
        0 => EngineEvent::LoadStarted { view, url: u("e") },
        1 => EngineEvent::LoadFinished { view, url: u("e") },
        2 => EngineEvent::LoadFailed {
            view,
            url: u("e"),
            error: "err".into(),
        },
        3 => EngineEvent::UrlChanged { view, url: u("e") },
        4 => EngineEvent::TitleChanged {
            view,
            title: "t".into(),
        },
        5 => EngineEvent::NavigationStateChanged {
            view,
            can_go_back: true,
            can_go_forward: false,
        },
        6 => EngineEvent::ViewCrashed { view },
        _ => EngineEvent::ViewClosed { view },
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn random_sequences_keep_invariants(ops in prop::collection::vec(op_strategy(), 1..60)) {
        let mut m = TabManager::new();
        let mut seen = std::collections::HashSet::new();
        let mut max_id: Option<TabId> = None;
        for op in ops {
            let before = state(&m);
            let before_snap = m.snapshot();
            let failed = match op {
                Op::Open(n, act) => {
                    let (id, _) = m.open(u(&format!("t{n}")), act);
                    assert!(max_id.is_none_or(|p| id > p), "ids increase");
                    assert!(!seen.contains(&id), "id reused");
                    max_id = Some(id);
                    false
                }
                Op::Close(s) => { let id = pick(&m, s); m.close(id).is_err() }
                Op::Activate(s) => { let id = pick(&m, s); m.activate(id).is_err() }
                Op::Freeze(s) => { let id = pick(&m, s); m.freeze(id).is_err() }
                Op::Unfreeze(s) => { let id = pick(&m, s); m.unfreeze(id).is_err() }
                Op::Discard(s) => { let id = pick(&m, s); m.discard(id).is_err() }
                Op::Navigate(s) => { let id = pick(&m, s); m.navigate(id, u("nav")).is_err() }
                Op::Reload(s) => { let id = pick(&m, s); m.reload(id).is_err() }
                Op::Back(s) => { let id = pick(&m, s); m.go_back(id).is_err() }
                Op::Move(s, i) => { let id = pick(&m, s); m.move_tab(id, usize::from(i % 8)).is_err() }
                Op::Pin(s, p) => { let id = pick(&m, s); m.set_pinned(id, p).is_err() }
                Op::Event(s, k) => { m.apply_event(&event(pick(&m, s).view(), k)); false }
            };
            check_invariants(&m, &mut seen);
            if failed {
                assert_eq!(state(&m), before, "failed op changed state");
                assert_eq!(m.snapshot(), before_snap);
            }
        }
    }
}

#[test]
fn navigation_on_frozen_tab_thaws_it_first() {
    let mut m = TabManager::new();
    let (_a, _) = m.open(u("a"), true);
    let (b, _) = m.open(u("b"), false);
    let view = b.view();

    m.freeze(b).unwrap();
    assert_eq!(
        m.navigate(b, u("c")).unwrap(),
        vec![
            EngineCommand::Unfreeze { view },
            EngineCommand::Navigate { view, url: u("c") },
        ]
    );
    assert_eq!(lc(&m, b), Lifecycle::Background);

    m.freeze(b).unwrap();
    assert_eq!(
        m.reload(b).unwrap(),
        vec![
            EngineCommand::Unfreeze { view },
            EngineCommand::Reload { view }
        ]
    );
    assert_eq!(lc(&m, b), Lifecycle::Background);

    m.freeze(b).unwrap();
    assert_eq!(
        m.go_back(b).unwrap(),
        vec![
            EngineCommand::Unfreeze { view },
            EngineCommand::GoBack { view }
        ]
    );
    assert_eq!(lc(&m, b), Lifecycle::Background);
}

fn data_page() -> Url {
    Url::parse("data:text/html;charset=utf-8,error").unwrap()
}

#[test]
fn failed_load_keeps_its_url_and_shows_the_site_as_title() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let v = a.view();
    let failed = Url::parse("https://www.gone.test/page").unwrap();
    m.apply_event(&EngineEvent::TitleChanged {
        view: v,
        title: "Old page".into(),
    });
    m.apply_event(&EngineEvent::LoadStarted {
        view: v,
        url: failed.clone(),
    });
    m.apply_event(&EngineEvent::LoadFailed {
        view: v,
        url: failed.clone(),
        error: "ERR_NAME_NOT_RESOLVED (-105)".into(),
    });
    // The engine's error page follows: address, load, title, end.
    for ev in [
        EngineEvent::LoadStarted {
            view: v,
            url: data_page(),
        },
        EngineEvent::UrlChanged {
            view: v,
            url: data_page(),
        },
        EngineEvent::TitleChanged {
            view: v,
            title: "This site can't be reached".into(),
        },
        EngineEvent::LoadFinished {
            view: v,
            url: data_page(),
        },
    ] {
        assert!(m.is_error_page_event(&ev), "{ev:?}");
        m.apply_event(&ev);
    }
    let t = m.get(a).unwrap();
    assert_eq!(t.url, failed);
    assert_eq!(t.title, "gone.test");
    assert!(!t.loading);
    assert!(t.last_error.is_some());
    // The saved session has the failed URL, never the error page.
    assert_eq!(m.snapshot().tabs[0].url, failed);
}

#[test]
fn end_of_the_failed_load_is_not_a_finished_page() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let v = a.view();
    let failed = u("bad");
    m.apply_event(&EngineEvent::LoadFailed {
        view: v,
        url: failed.clone(),
        error: "x".into(),
    });
    let end = EngineEvent::LoadFinished {
        view: v,
        url: failed.clone(),
    };
    assert!(m.is_error_page_event(&end));
    // A retry starts a normal load: its end counts again.
    m.apply_event(&EngineEvent::LoadStarted {
        view: v,
        url: failed,
    });
    assert!(!m.is_error_page_event(&end));
    assert!(m.get(a).unwrap().loading);
}

#[test]
fn data_pages_and_titles_count_again_after_a_new_navigation() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    let v = a.view();
    // Without a failure a data: address is an ordinary address.
    let ev = EngineEvent::UrlChanged {
        view: v,
        url: data_page(),
    };
    assert!(!m.is_error_page_event(&ev));
    m.apply_event(&EngineEvent::LoadFailed {
        view: v,
        url: u("bad"),
        error: "x".into(),
    });
    m.apply_event(&EngineEvent::LoadStarted {
        view: v,
        url: data_page(),
    });
    let title = EngineEvent::TitleChanged {
        view: v,
        title: "T".into(),
    };
    assert!(m.is_error_page_event(&title));
    // The user goes elsewhere: the error page is over.
    m.apply_event(&EngineEvent::LoadStarted {
        view: v,
        url: u("ok"),
    });
    assert!(!m.is_error_page_event(&title));
    m.apply_event(&title);
    assert_eq!(m.get(a).unwrap().title, "T");
}

#[test]
fn reload_after_a_failure_reloads_the_tab() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    m.apply_event(&EngineEvent::LoadFailed {
        view: a.view(),
        url: u("bad"),
        error: "x".into(),
    });
    assert_eq!(
        m.reload(a).unwrap(),
        vec![EngineCommand::Reload { view: a.view() }]
    );
}

#[test]
fn stop_ends_loading_and_asks_the_engine() {
    let mut m = TabManager::new();
    let (a, _) = m.open(u("a"), true);
    m.apply_event(&EngineEvent::LoadStarted {
        view: a.view(),
        url: u("a"),
    });
    assert!(m.get(a).unwrap().loading);
    assert_eq!(
        m.stop(a).unwrap(),
        vec![EngineCommand::Stop { view: a.view() }]
    );
    assert!(!m.get(a).unwrap().loading);
    assert_eq!(m.stop(TabId(99)), Err(TabError::UnknownTab(TabId(99))));
    // A restored (discarded, view-less) tab has nothing to stop.
    let snap = SessionSnapshot {
        tabs: vec![
            TabSnapshot {
                url: u("x"),
                title: String::new(),
                pinned: false,
            },
            TabSnapshot {
                url: u("y"),
                title: String::new(),
                pinned: false,
            },
        ],
        active_index: Some(0),
    };
    let mut r = TabManager::new();
    r.restore(snap);
    let second = r.tabs()[1].id;
    assert!(r.stop(second).unwrap().is_empty());
}

#[test]
fn sibling_managers_share_ids_and_create_views_in_their_own_window() {
    let mut a = TabManager::new();
    let mut b = a.sibling(WindowId(7));
    assert_eq!((a.window(), b.window()), (WindowId(0), WindowId(7)));
    let (first, _) = a.open(u("a"), true);
    let (second, cmds) = b.open(u("b"), true);
    let (third, _) = a.open(u("c"), true);
    assert_eq!((first, second, third), (TabId(0), TabId(1), TabId(2)));
    assert_eq!(
        cmds,
        vec![EngineCommand::CreateView {
            view: second.view(),
            window: WindowId(7),
            url: u("b"),
            visible: true,
        }]
    );
    // Closing a tab in one window leaves the other window's tabs alone.
    b.close(second).unwrap();
    assert!(b.is_empty());
    assert_eq!(a.len(), 2);
    // A restored lazy tab creates its view in the manager's own window.
    let mut c = a.sibling(WindowId(9));
    let cmds = c.restore(SessionSnapshot {
        tabs: vec![TabSnapshot {
            url: u("d"),
            title: String::new(),
            pinned: false,
        }],
        active_index: Some(0),
    });
    assert!(matches!(
        cmds.as_slice(),
        [EngineCommand::CreateView {
            window: WindowId(9),
            ..
        }]
    ));
}

#[test]
fn page_opened_background_tab_is_created_hidden_and_the_active_tab_is_never_frozen() {
    let mut m = TabManager::new();
    let (first, _) = m.open(u("https://a.test/"), true);
    // A tab the page opened (popup, target=_blank) is a background tab.
    let (second, cmds) = m.open(u("https://b.test/"), false);
    assert!(matches!(
        cmds.as_slice(),
        [EngineCommand::CreateView { visible: false, .. }]
    ));
    assert_eq!(lc(&m, first), Lifecycle::Active);
    assert_eq!(lc(&m, second), Lifecycle::Background);
    // The engine must keep that view hidden: only the background one may freeze.
    assert!(m.freeze(first).is_err());
    assert_eq!(lc(&m, first), Lifecycle::Active);
    assert_eq!(
        m.freeze(second).unwrap(),
        vec![EngineCommand::Freeze {
            view: second.view()
        }]
    );
}
