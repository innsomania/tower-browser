//! Login forms and submits reported by pages, through the real actor with a
//! mock engine and in-memory keys (never the system keychain): the save
//! offer, the key button state and the fill command.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_core::{Browser, BrowserHandle, LoginOffer, TabId, TabInfo, Url};
use common::{Log, SinkSlot, TempDir, factory, offline};
use engine_api::{EngineCommand, EngineEvent, Secret};

const SITE: &str = "https://example.com/login";
const ORIGIN: &str = "https://example.com";
const PASSWORD: &str = "Tr0ub4dor&3-plain-unique";

async fn start(dir: &TempDir) -> (BrowserHandle, Log, SinkSlot) {
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let slot: SinkSlot = Arc::new(Mutex::new(None));
    let (handle, _) = Browser::start(
        offline(dir.path().to_path_buf()),
        factory(Arc::clone(&log), Arc::clone(&slot)),
    )
    .await
    .unwrap();
    (handle, log, slot)
}

fn emit(slot: &SinkSlot, event: EngineEvent) {
    slot.lock().unwrap().clone().unwrap().emit(event);
}

fn submit(slot: &SinkSlot, tab: TabId, url: &str, username: &str, password: &str) {
    emit(
        slot,
        EngineEvent::LoginSubmitted {
            view: tab.view(),
            url: Url::parse(url).unwrap(),
            username: username.into(),
            password: Secret::new(password),
        },
    );
}

async fn tab(handle: &BrowserHandle, id: TabId) -> TabInfo {
    handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.id == id)
        .expect("tab exists")
}

/// Waits (briefly) until `f` holds for the tab; the event reaches the actor
/// asynchronously.
async fn until(handle: &BrowserHandle, id: TabId, f: impl Fn(&TabInfo) -> bool) -> TabInfo {
    for _ in 0..100 {
        let t = tab(handle, id).await;
        if f(&t) {
            return t;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tab(handle, id).await
}

/// Lets the actor handle events sent before this call.
async fn settle(handle: &BrowserHandle) {
    tokio::time::sleep(Duration::from_millis(60)).await;
    handle.tabs().await.unwrap();
}

fn offer(update: bool) -> Option<LoginOffer> {
    Some(LoginOffer {
        origin: ORIGIN.into(),
        username: "ann".into(),
        update,
    })
}

async fn saved(handle: &BrowserHandle) -> Vec<(String, String)> {
    handle
        .saved_logins()
        .await
        .unwrap()
        .into_iter()
        .map(|l| (l.origin, l.username))
        .collect()
}

fn fills(log: &Log) -> Vec<EngineCommand> {
    log.lock()
        .unwrap()
        .iter()
        .filter(|c| matches!(c, EngineCommand::FillLogin { .. }))
        .cloned()
        .collect()
}

#[tokio::test]
async fn a_submit_becomes_an_offer_without_the_password_and_save_stores_it() {
    let dir = TempDir::new();
    let (handle, _, slot) = start(&dir).await;
    let a = handle.open_tab(SITE, true).await.unwrap();
    assert_eq!(tab(&handle, a).await.login_offer, None);

    submit(&slot, a, SITE, "ann", PASSWORD);
    let t = until(&handle, a, |t| t.login_offer.is_some()).await;
    assert_eq!(t.login_offer, offer(false));
    assert!(!format!("{t:?}").contains(PASSWORD));
    // Nothing is stored before the user says so.
    assert!(saved(&handle).await.is_empty());

    assert!(handle.save_login_offer(a).await.unwrap());
    assert_eq!(
        saved(&handle).await,
        [(ORIGIN.to_owned(), "ann".to_owned())]
    );
    assert_eq!(tab(&handle, a).await.login_offer, None);
    // The stored password is the typed one.
    let entry = handle.logins_for(a.view(), SITE).await.unwrap().remove(0);
    assert_eq!(
        handle
            .login_password(a.view(), entry.id, SITE)
            .await
            .unwrap(),
        Some(PASSWORD.to_owned())
    );
    // Saving again with no offer does nothing.
    assert!(!handle.save_login_offer(a).await.unwrap());
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn not_now_drops_the_offer_and_stores_nothing() {
    let dir = TempDir::new();
    let (handle, _, slot) = start(&dir).await;
    let a = handle.open_tab(SITE, true).await.unwrap();
    submit(&slot, a, SITE, "ann", PASSWORD);
    until(&handle, a, |t| t.login_offer.is_some()).await;
    handle.dismiss_login_offer(a).await.unwrap();
    assert_eq!(tab(&handle, a).await.login_offer, None);
    assert!(saved(&handle).await.is_empty());
    assert!(!handle.save_login_offer(a).await.unwrap());
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_same_login_again_gets_no_offer_and_a_new_password_is_an_update() {
    let dir = TempDir::new();
    let (handle, _, slot) = start(&dir).await;
    let a = handle.open_tab(SITE, true).await.unwrap();
    assert!(
        handle
            .save_login(a.view(), SITE, "ann", PASSWORD)
            .await
            .unwrap()
    );

    submit(&slot, a, SITE, "ann", PASSWORD);
    settle(&handle).await;
    assert_eq!(tab(&handle, a).await.login_offer, None);

    submit(&slot, a, SITE, "ann", "another-password-9");
    let t = until(&handle, a, |t| t.login_offer.is_some()).await;
    assert_eq!(t.login_offer, offer(true));
    assert!(handle.save_login_offer(a).await.unwrap());
    // One row, with the new password.
    assert_eq!(saved(&handle).await.len(), 1);
    let entry = handle.logins_for(a.view(), SITE).await.unwrap().remove(0);
    assert_eq!(
        handle
            .login_password(a.view(), entry.id, SITE)
            .await
            .unwrap(),
        Some("another-password-9".to_owned())
    );

    // Another user name on the same site is a new login, not an update.
    submit(&slot, a, SITE, "bob", "bobs-password-1");
    let t = until(&handle, a, |t| t.login_offer.is_some()).await;
    assert_eq!(
        t.login_offer.map(|o| (o.username, o.update)),
        Some(("bob".into(), false))
    );
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn private_and_protected_windows_get_no_offer() {
    let dir = TempDir::new();
    let (handle, _, slot) = start(&dir).await;
    let private_window = handle.new_window(true).await.unwrap();
    let private_tab = handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.window == private_window)
        .unwrap()
        .id;
    handle.navigate(private_tab, SITE).await.unwrap();
    let protected_window = handle
        .new_protected_window(Url::parse(SITE).unwrap())
        .await
        .unwrap();
    let protected_tab = handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.window == protected_window)
        .unwrap()
        .id;

    for id in [private_tab, protected_tab] {
        submit(&slot, id, SITE, "ann", PASSWORD);
        emit(&slot, EngineEvent::LoginFormSeen { view: id.view() });
    }
    settle(&handle).await;
    for id in [private_tab, protected_tab] {
        let t = tab(&handle, id).await;
        assert_eq!(t.login_offer, None);
        assert!(!handle.save_login_offer(id).await.unwrap());
    }
    assert!(saved(&handle).await.is_empty());
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_offer_ends_on_another_origin_but_not_on_the_same_one() {
    let dir = TempDir::new();
    let (handle, _, slot) = start(&dir).await;
    let a = handle.open_tab(SITE, true).await.unwrap();
    submit(&slot, a, SITE, "ann", PASSWORD);
    until(&handle, a, |t| t.login_offer.is_some()).await;

    // The page after the login is on the same origin: the offer stays.
    handle
        .navigate(a, "https://example.com/home")
        .await
        .unwrap();
    assert_eq!(tab(&handle, a).await.login_offer, offer(false));

    handle.navigate(a, "https://other.example/").await.unwrap();
    assert_eq!(tab(&handle, a).await.login_offer, None);
    assert!(!handle.save_login_offer(a).await.unwrap());
    assert!(saved(&handle).await.is_empty());
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn closing_the_tab_or_the_window_ends_the_offer() {
    let dir = TempDir::new();
    let (handle, _, slot) = start(&dir).await;
    let a = handle.open_tab(SITE, true).await.unwrap();
    let b = handle.open_tab(SITE, true).await.unwrap();
    submit(&slot, a, SITE, "ann", PASSWORD);
    until(&handle, a, |t| t.login_offer.is_some()).await;
    handle.close_tab(a).await.unwrap();
    // The tab is gone, and so is its offer.
    assert!(handle.save_login_offer(a).await.is_err());
    assert!(saved(&handle).await.is_empty());

    let window = handle.new_window(false).await.unwrap();
    let c = handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.window == window)
        .unwrap()
        .id;
    handle.navigate(c, SITE).await.unwrap();
    submit(&slot, c, SITE, "ann", PASSWORD);
    until(&handle, c, |t| t.login_offer.is_some()).await;
    handle.close_window(window).await.unwrap();
    assert!(handle.tabs().await.unwrap().iter().all(|t| t.id != c));
    assert!(saved(&handle).await.is_empty());
    // The other tab is untouched.
    assert_eq!(tab(&handle, b).await.login_offer, None);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_key_needs_a_form_and_saved_logins_and_never_shows_when_protected() {
    let dir = TempDir::new();
    let (handle, _, slot) = start(&dir).await;
    let a = handle.open_tab(SITE, true).await.unwrap();

    // A form without saved logins: no key.
    emit(&slot, EngineEvent::LoginFormSeen { view: a.view() });
    settle(&handle).await;
    assert!(!tab(&handle, a).await.logins_available);

    // Saved logins without a form on this page: no key.
    assert!(
        handle
            .save_login(a.view(), SITE, "ann", PASSWORD)
            .await
            .unwrap()
    );
    assert!(tab(&handle, a).await.logins_available);
    handle
        .navigate(a, "https://example.com/other")
        .await
        .unwrap();
    assert!(
        !tab(&handle, a).await.logins_available,
        "a new load resets it"
    );

    emit(&slot, EngineEvent::LoginFormSeen { view: a.view() });
    let t = until(&handle, a, |t| t.logins_available).await;
    assert!(t.logins_available);

    // Another origin ends it, and so does deleting the last login.
    handle.navigate(a, "https://other.example/").await.unwrap();
    assert!(!tab(&handle, a).await.logins_available);
    handle.navigate(a, SITE).await.unwrap();
    emit(&slot, EngineEvent::LoginFormSeen { view: a.view() });
    until(&handle, a, |t| t.logins_available).await;
    let id = handle.saved_logins().await.unwrap()[0].id;
    handle.delete_login(id).await.unwrap();
    assert!(!tab(&handle, a).await.logins_available);

    // Protected: never, even with saved logins for the origin.
    assert!(
        handle
            .save_login(a.view(), SITE, "ann", PASSWORD)
            .await
            .unwrap()
    );
    let window = handle
        .new_protected_window(Url::parse(SITE).unwrap())
        .await
        .unwrap();
    let p = handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.window == window)
        .unwrap()
        .id;
    emit(&slot, EngineEvent::LoginFormSeen { view: p.view() });
    settle(&handle).await;
    assert!(!tab(&handle, p).await.logins_available);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn fill_sends_the_tabs_origin_and_refuses_other_logins_and_protected_tabs() {
    let dir = TempDir::new();
    let (handle, log, _) = start(&dir).await;
    let a = handle.open_tab(SITE, true).await.unwrap();
    assert!(
        handle
            .save_login(a.view(), SITE, "ann", PASSWORD)
            .await
            .unwrap()
    );
    let other = handle
        .open_tab("https://other.example/", true)
        .await
        .unwrap();
    assert!(
        handle
            .save_login(
                other.view(),
                "https://other.example/",
                "zed",
                "zeds-password-3"
            )
            .await
            .unwrap()
    );
    let mine = handle.logins_for(a.view(), SITE).await.unwrap().remove(0);
    let theirs = handle
        .logins_for(other.view(), "https://other.example/")
        .await
        .unwrap()
        .remove(0);

    assert!(handle.fill_login(a, mine.id).await.unwrap());
    let sent = fills(&log);
    assert_eq!(
        sent,
        [EngineCommand::FillLogin {
            view: a.view(),
            origin: ORIGIN.into(),
            username: "ann".into(),
            password: Secret::new(PASSWORD),
        }]
    );
    assert!(!format!("{sent:?}").contains(PASSWORD));

    // A login of another origin, and an unknown login, are refused.
    assert!(!handle.fill_login(a, theirs.id).await.unwrap());
    assert!(!handle.fill_login(a, 9_999).await.unwrap());
    assert_eq!(fills(&log).len(), 1);

    // Protected: always refused.
    let window = handle
        .new_protected_window(Url::parse(SITE).unwrap())
        .await
        .unwrap();
    let p = handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.window == window)
        .unwrap()
        .id;
    assert!(!handle.fill_login(p, mine.id).await.unwrap());
    assert_eq!(fills(&log).len(), 1);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_private_window_may_fill() {
    let dir = TempDir::new();
    let (handle, log, _) = start(&dir).await;
    let a = handle.open_tab(SITE, true).await.unwrap();
    assert!(
        handle
            .save_login(a.view(), SITE, "ann", PASSWORD)
            .await
            .unwrap()
    );
    let window = handle.new_window(true).await.unwrap();
    let p = handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.window == window)
        .unwrap()
        .id;
    handle.navigate(p, SITE).await.unwrap();
    let entry = handle.logins_for(p.view(), SITE).await.unwrap().remove(0);
    assert!(handle.fill_login(p, entry.id).await.unwrap());
    assert_eq!(fills(&log).len(), 1);
    handle.shutdown().await.unwrap();
}
