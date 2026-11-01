use super::*;
use core_tabs::Lifecycle::{Active, Background, Discarded, Frozen};
use engine_api::{ProcessMemory, ViewId};
use proptest::prelude::*;

const GIB: u64 = 1024 * MIB;

fn tab(id: u64, lifecycle: Lifecycle, last_active_ms: u64) -> TabState {
    TabState {
        id: TabId(id),
        lifecycle,
        pinned: false,
        loading: false,
        last_active_ms,
    }
}

fn mem_ok() -> SystemMemory {
    SystemMemory {
        total: 16 * GIB,
        available: 8 * GIB,
    }
}

fn custom(budget: Option<u64>, freeze: u64, discard: Option<u64>, grace: u64) -> ResourceMode {
    ResourceMode::Custom(ModeParams {
        budget_bytes: budget,
        freeze_after_ms: freeze,
        discard_after_ms: discard,
        grace_ms: grace,
    })
}

fn snap(mode: ResourceMode, tabs: Vec<TabState>) -> Snapshot {
    Snapshot {
        now_ms: 10_000_000,
        mode,
        system: mem_ok(),
        tabs,
        memory: None,
    }
}

fn proc(kind: ProcessKind, bytes: u64, views: &[u64]) -> ProcessMemory {
    ProcessMemory {
        kind,
        bytes,
        views: views.iter().map(|v| ViewId(*v)).collect(),
    }
}

#[test]
fn mode_params() {
    let total = 16 * GIB;
    let p = ResourceMode::Performance.params(total);
    assert_eq!(p.budget_bytes, None);
    assert_eq!(
        (p.freeze_after_ms, p.discard_after_ms, p.grace_ms),
        (600_000, None, 10_000)
    );
    let b = ResourceMode::Balanced.params(total);
    assert_eq!(b.budget_bytes, Some(4 * GIB));
    assert_eq!(
        (b.freeze_after_ms, b.discard_after_ms),
        (120_000, Some(1_200_000))
    );
    let a = ResourceMode::Aggressive.params(total);
    assert_eq!(a.budget_bytes, Some(2 * GIB));
    assert_eq!(
        (a.freeze_after_ms, a.discard_after_ms, a.grace_ms),
        (30_000, Some(300_000), 10_000)
    );
    assert_eq!(
        ResourceMode::Aggressive.params(2 * GIB).budget_bytes,
        Some(512 * MIB)
    );
    let c = custom(Some(MIB), 1, None, 2);
    assert_eq!(
        c.params(total),
        ModeParams {
            budget_bytes: Some(MIB),
            freeze_after_ms: 1,
            discard_after_ms: None,
            grace_ms: 2
        }
    );
}

#[test]
fn mode_string_round_trip() {
    for m in [
        ResourceMode::Performance,
        ResourceMode::Balanced,
        ResourceMode::Aggressive,
        custom(Some(1024 * MIB), 30_000, Some(300_000), 10_000),
        custom(None, 5_000, None, 0),
    ] {
        assert_eq!(m.to_string().parse::<ResourceMode>(), Ok(m));
    }
    assert_eq!(
        custom(None, 5_000, None, 0).to_string(),
        "custom:none:5:none:0"
    );
    assert_eq!(
        "custom:512:30:300:10".parse(),
        Ok(custom(Some(512 * MIB), 30_000, Some(300_000), 10_000))
    );
}

#[test]
fn mode_string_errors() {
    for bad in [
        "",
        "fast",
        "Balanced",
        "custom",
        "custom:1:2:3",
        "custom:a:2:3:4",
        "custom:1:2:3:4:5",
        "custom:1:-2:3:4",
        "custom:none:none:none:1",
        "custom:99999999999999999999:1:1:1",
        "custom:18446744073709551615:1:1:1",
    ] {
        assert!(bad.parse::<ResourceMode>().is_err(), "{bad}");
    }
}

#[test]
fn pressure_levels() {
    let p = |total, available| SystemMemory { total, available }.pressure();
    assert_eq!(p(0, 0), Pressure::Normal);
    assert_eq!(p(1000, 49), Pressure::Critical);
    assert_eq!(p(1000, 50), Pressure::High);
    assert_eq!(p(1000, 149), Pressure::High);
    assert_eq!(p(1000, 150), Pressure::Normal);
    assert_eq!(p(1000, 1000), Pressure::Normal);
}

#[test]
fn tab_state_from_tab() {
    let url = "https://example.com/".parse().unwrap();
    let t = Tab {
        id: TabId(3),
        url,
        title: String::new(),
        loading: true,
        can_go_back: false,
        can_go_forward: false,
        lifecycle: Frozen,
        pinned: true,
        crashed: false,
        last_error: None,
        last_active: 7,
        view_created: true,
    };
    let s = TabState::from(&t);
    assert_eq!(
        (s.id, s.lifecycle, s.pinned, s.loading, s.last_active_ms),
        (TabId(3), Frozen, true, true, 7)
    );
    assert_eq!(TabState::from_tab(&t, 99).last_active_ms, 99);
}

#[test]
fn rule1_active_and_grace_and_loading() {
    let mode = custom(None, 0, Some(0), 10_000);
    let now = 10_000_000;
    let mut loading = tab(3, Background, 0);
    loading.loading = true;
    let tabs = vec![
        tab(1, Active, 0),
        tab(2, Background, now - 9_999), // inside grace
        loading,
        tab(4, Background, now - 10_000), // exactly at grace
    ];
    assert_eq!(plan(&snap(mode, tabs)), vec![Action::Discard(TabId(4))]);
}

#[test]
fn rule2_idle_freeze() {
    let mode = custom(None, 60_000, None, 0);
    let now = 10_000_000;
    let tabs = vec![
        tab(1, Background, now - 60_000),
        tab(2, Background, now - 59_999),
        tab(3, Frozen, 0),
        tab(4, Discarded, 0),
    ];
    assert_eq!(plan(&snap(mode, tabs)), vec![Action::Freeze(TabId(1))]);
}

#[test]
fn rule3_idle_discard_skips_pinned() {
    let mode = custom(None, 1_000, Some(100_000), 0);
    let now = 10_000_000;
    let mut pinned = tab(1, Background, 0);
    pinned.pinned = true;
    let tabs = vec![
        pinned,
        tab(2, Frozen, now - 100_000),
        tab(3, Background, now - 100_001),
        tab(4, Background, now - 99_999),
        tab(5, Discarded, 0),
    ];
    // Discard 3 is older than 2? 3: last_active smaller -> first. Tab 4 only freezes.
    assert_eq!(
        plan(&snap(mode, tabs)),
        vec![
            Action::Discard(TabId(3)),
            Action::Discard(TabId(2)),
            Action::Freeze(TabId(1)),
            Action::Freeze(TabId(4))
        ]
    );
}

#[test]
fn performance_never_discards_by_idle() {
    let tabs = vec![tab(1, Background, 0), tab(2, Frozen, 0)];
    assert_eq!(
        plan(&snap(ResourceMode::Performance, tabs)),
        vec![Action::Freeze(TabId(1))]
    );
}

#[test]
fn balanced_and_aggressive_idle_thresholds() {
    let now = 10_000_000;
    let tabs = vec![
        tab(1, Background, now - 30_000),
        tab(2, Background, now - 120_000),
        tab(3, Background, now - 1_200_000),
    ];
    assert_eq!(
        plan(&snap(ResourceMode::Balanced, tabs.clone())),
        vec![Action::Discard(TabId(3)), Action::Freeze(TabId(2))]
    );
    assert_eq!(
        plan(&snap(ResourceMode::Aggressive, tabs)),
        vec![
            Action::Discard(TabId(3)),
            Action::Freeze(TabId(1)),
            Action::Freeze(TabId(2))
        ]
    );
}

fn budget_snapshot(budget: u64) -> Snapshot {
    let mut s = snap(
        custom(Some(budget), u64::MAX, None, 0),
        vec![
            tab(1, Active, 100),
            tab(2, Background, 300),
            tab(3, Frozen, 200),
            tab(4, Background, 400),
        ],
    );
    s.memory = Some(MemoryReport {
        processes: vec![
            proc(ProcessKind::Browser, 100, &[]),
            proc(ProcessKind::Renderer, 300, &[1]),
            proc(ProcessKind::Renderer, 200, &[2]),
            proc(ProcessKind::Renderer, 200, &[3]),
            proc(ProcessKind::Renderer, 400, &[4, 5]),
        ],
    });
    s
}

#[test]
fn rule4_budget_discards_oldest_first() {
    // total 1200; view bytes: 1->300, 2->200, 3->200, 4->200.
    assert_eq!(plan(&budget_snapshot(1200)), vec![]);
    assert_eq!(
        plan(&budget_snapshot(1000)),
        vec![Action::Discard(TabId(3))]
    );
    assert_eq!(
        plan(&budget_snapshot(800)),
        vec![Action::Discard(TabId(3)), Action::Discard(TabId(2))]
    );
    // Cannot reach the budget: all candidates are discarded, active stays.
    assert_eq!(
        plan(&budget_snapshot(0)),
        vec![
            Action::Discard(TabId(3)),
            Action::Discard(TabId(2)),
            Action::Discard(TabId(4))
        ]
    );
}

#[test]
fn rule4_ties_by_id_and_zero_byte_candidates_skipped() {
    let mut s = budget_snapshot(1000);
    s.tabs = vec![
        tab(9, Background, 5),
        tab(7, Background, 5),
        tab(2, Background, 5),
    ];
    s.memory = Some(MemoryReport {
        processes: vec![
            proc(ProcessKind::Renderer, 500, &[7]),
            proc(ProcessKind::Renderer, 500, &[9]),
            proc(ProcessKind::Browser, 500, &[2]),
        ],
    });
    // total 1500, budget 1000: tab 2 has 0 estimated bytes (browser process), tab 7 first.
    assert_eq!(plan(&s), vec![Action::Discard(TabId(7))]);
}

#[test]
fn rule4_pinned_loading_and_grace_not_candidates() {
    let mut s = budget_snapshot(0);
    s.tabs[1].pinned = true;
    s.tabs[2].loading = true;
    s.mode = custom(Some(0), u64::MAX, None, 5_000_000);
    s.tabs[3].last_active_ms = 9_999_999;
    s.tabs[1].last_active_ms = 0;
    assert_eq!(plan(&s), vec![]);
}

#[test]
fn rule5_high_pressure_freezes_and_caps_budget() {
    let mut s = budget_snapshot(10_000);
    s.system = SystemMemory {
        total: 1000,
        available: 100,
    };
    s.mode = custom(Some(10_000), u64::MAX, None, 0);
    // Cap = 75% of 1200 = 900: discard tab 3 (200) -> 1000, tab 2 (200) -> 800.
    assert_eq!(
        plan(&s),
        vec![
            Action::Discard(TabId(3)),
            Action::Discard(TabId(2)),
            Action::Freeze(TabId(4))
        ]
    );
    // Without memory report, only freezing.
    s.memory = None;
    assert_eq!(
        plan(&s),
        vec![Action::Freeze(TabId(2)), Action::Freeze(TabId(4))]
    );
}

#[test]
fn rule5_high_pressure_respects_grace_and_loading() {
    let mut s = snap(
        custom(None, u64::MAX, None, 10_000),
        vec![tab(1, Background, 9_999_999), tab(2, Background, 0)],
    );
    s.tabs[1].loading = true;
    s.system = SystemMemory {
        total: 1000,
        available: 100,
    };
    assert_eq!(plan(&s), vec![]);
}

#[test]
fn rule6_critical_discards_everything_but_active() {
    let mut s = snap(
        custom(None, u64::MAX, None, 10_000_000),
        vec![
            tab(1, Active, 0),
            tab(2, Background, 9_999_999),
            tab(3, Frozen, 5),
            tab(4, Discarded, 0),
            tab(5, Background, 7),
        ],
    );
    s.tabs[1].pinned = true;
    s.tabs[4].loading = true;
    s.system = SystemMemory {
        total: 1000,
        available: 10,
    };
    assert_eq!(
        plan(&s),
        vec![
            Action::Discard(TabId(3)),
            Action::Discard(TabId(5)),
            Action::Discard(TabId(2))
        ]
    );
}

#[test]
fn discard_supersedes_freeze() {
    let mode = custom(None, 0, Some(0), 0);
    let tabs = vec![tab(1, Background, 0)];
    assert_eq!(plan(&snap(mode, tabs)), vec![Action::Discard(TabId(1))]);
}

#[test]
fn scenario_twenty_tabs_one_gib() {
    let mut tabs = vec![tab(1, Active, 9_999_000)];
    let mut processes = vec![proc(ProcessKind::Browser, 80 * MIB, &[])];
    processes.push(proc(ProcessKind::Renderer, 150 * MIB, &[1]));
    for id in 2..=20u64 {
        tabs.push(tab(id, Background, id * 1000));
        processes.push(proc(ProcessKind::Renderer, 150 * MIB, &[id]));
    }
    let report = MemoryReport { processes };
    assert_eq!(report.total_bytes(), 3080 * MIB);
    let s = Snapshot {
        now_ms: 10_000_000,
        mode: custom(Some(GIB), 30_000, Some(300_000), 10_000),
        system: mem_ok(),
        tabs,
        memory: Some(report.clone()),
    };
    let actions = plan(&s);
    let mut projected = report.total_bytes();
    for a in &actions {
        assert_ne!(*a, Action::Discard(TabId(1)));
        assert_ne!(*a, Action::Freeze(TabId(1)));
        if let Action::Discard(id) = a {
            projected -= view_bytes(&report, *id);
        }
    }
    assert!(projected <= GIB, "projected {projected}");
}

// ---- property tests ----

fn arb_mode() -> impl Strategy<Value = ResourceMode> {
    prop_oneof![
        Just(ResourceMode::Performance),
        Just(ResourceMode::Balanced),
        Just(ResourceMode::Aggressive),
        (
            proptest::option::of(0u64..8 * GIB),
            0u64..600_000,
            proptest::option::of(0u64..1_200_000),
            0u64..100_000,
        )
            .prop_map(|(b, f, d, g)| custom(b, f, d, g)),
    ]
}

fn arb_lifecycle() -> impl Strategy<Value = Lifecycle> {
    prop_oneof![
        Just(Active),
        Just(Background),
        Just(Frozen),
        Just(Discarded)
    ]
}

fn arb_snapshot() -> impl Strategy<Value = Snapshot> {
    let tabs = proptest::collection::vec(
        (
            arb_lifecycle(),
            any::<bool>(),
            any::<bool>(),
            0u64..2_000_000,
        ),
        0..12,
    );
    let procs = proptest::collection::vec(
        (0u8..4, 0u64..GIB, proptest::collection::vec(1u64..14, 0..4)),
        0..10,
    );
    (
        arb_mode(),
        1_000_000u64..3_000_000,
        1u64..32 * GIB,
        0u64..=1000,
        tabs,
        proptest::option::of(procs),
    )
        .prop_map(
            |(mode, now_ms, total, avail_permille, tabs, procs)| Snapshot {
                now_ms,
                mode,
                system: SystemMemory {
                    total,
                    available: total / 1000 * avail_permille,
                },
                tabs: tabs
                    .into_iter()
                    .enumerate()
                    .map(
                        |(i, (lifecycle, pinned, loading, last_active_ms))| TabState {
                            id: TabId(i as u64 + 1),
                            lifecycle,
                            pinned,
                            loading,
                            last_active_ms,
                        },
                    )
                    .collect(),
                memory: procs.map(|ps| MemoryReport {
                    processes: ps
                        .into_iter()
                        .map(|(k, bytes, views)| {
                            let kind = match k {
                                0 => ProcessKind::Browser,
                                1 => ProcessKind::Gpu,
                                2 => ProcessKind::Utility,
                                _ => ProcessKind::Renderer,
                            };
                            ProcessMemory {
                                kind,
                                bytes,
                                views: views.into_iter().map(ViewId).collect(),
                            }
                        })
                        .collect(),
                }),
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn plan_invariants(s in arb_snapshot()) {
        let actions = plan(&s);
        let params = s.mode.params(s.system.total);
        let pressure = s.system.pressure();
        let mut seen = HashSet::new();
        let mut seen_discard = false;
        let mut last_freeze: Option<TabId> = None;
        for a in &actions {
            let (id, is_discard) = match a { Action::Freeze(i) => (*i, false), Action::Discard(i) => (*i, true) };
            prop_assert!(seen.insert(id), "duplicate action for {:?}", id);
            let t = s.tabs.iter().find(|t| t.id == id).unwrap();
            prop_assert_ne!(t.lifecycle, Active);
            if is_discard {
                prop_assert!(!seen_discard || last_freeze.is_none(), "discard after freeze");
                prop_assert_ne!(t.lifecycle, Discarded);
                prop_assert!(!t.pinned || pressure == Pressure::Critical);
            } else {
                last_freeze = Some(id);
                prop_assert_eq!(t.lifecycle, Background);
            }
            seen_discard |= is_discard;
            if pressure != Pressure::Critical {
                prop_assert!(!t.loading);
                prop_assert!(s.now_ms.saturating_sub(t.last_active_ms) >= params.grace_ms);
            }
        }
        // Freezes are sorted by id.
        let freezes: Vec<TabId> = actions.iter().filter_map(|a| if let Action::Freeze(i) = a { Some(*i) } else { None }).collect();
        prop_assert!(freezes.windows(2).all(|w| w[0] < w[1]));
        // Deterministic.
        prop_assert_eq!(plan(&s), actions);
    }

    #[test]
    fn budget_met_when_candidates_suffice(s in arb_snapshot()) {
        let params = s.mode.params(s.system.total);
        let pressure = s.system.pressure();
        prop_assume!(pressure != Pressure::Critical);
        let Some(report) = &s.memory else { return Ok(()); };
        let total = report.total_bytes();
        let mut budget = params.budget_bytes;
        if pressure == Pressure::High {
            let cap = (u128::from(total) * 3 / 4) as u64;
            budget = Some(budget.map_or(cap, |b| b.min(cap)));
        }
        let Some(budget) = budget else { return Ok(()); };
        let candidate_sum: u64 = s.tabs.iter()
            .filter(|t| matches!(t.lifecycle, Background | Frozen) && !t.pinned && !t.loading
                && s.now_ms.saturating_sub(t.last_active_ms) >= params.grace_ms)
            .map(|t| view_bytes(report, t.id))
            .sum();
        prop_assume!(total.saturating_sub(candidate_sum) <= budget);
        let freed: u64 = plan(&s).iter()
            .filter_map(|a| if let Action::Discard(i) = a { Some(view_bytes(report, *i)) } else { None })
            .sum();
        prop_assert!(total.saturating_sub(freed) <= budget);
    }
}
