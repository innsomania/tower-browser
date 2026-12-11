//! The in-app update: a background check that prepares an update in a cache, and the restart
//! that installs it. Logic only; the window and the timers are in `main.rs` / `ui.rs`.
//!
//! * **Check** ([`check_and_prepare`]): runs only when [`should_check`] says so (setting on, not
//!   `--smoke`, last check at least a day old). It removes the old cache, runs
//!   [`installer::prepare`] for the stable channel into `<profile>/update-cache/prepared`, and
//!   writes the time of the check to `<profile>/update-last-check` (unix seconds as text, written
//!   atomically) after every finished check, also after an error, so a broken server is asked once
//!   a day only. A missing or unreadable file means "never checked". Errors are only logged.
//! * **Where**: [`LAST_CHECK_FILE`] and [`CACHE_DIR`] inside the profile folder.
//! * **One update at a time**: a ready update is kept in a process-wide slot
//!   ([`set_pending`] / [`take_pending`]); while one waits, no new check runs.
//! * **Restart** ([`apply_and_relaunch`]): swaps the prepared app over the running bundle
//!   ([`installer::apply`], same rollback rules) and then calls the given `relaunch` closure
//!   once. With no running bundle (a development run, [`running_bundle`] is `None`) or nothing
//!   prepared nothing is installed.
//! * [`spawn_check`] runs the check on its own thread with its own small runtime: unpacking
//!   blocks, and the core runtime must stay free.
//!
//! The update server address and the trusted keys are the placeholders of `core_update` until the
//! server exists, so a real check fails cleanly (logged) today.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use core_update::{Channel, Version};
use installer::{APP_BUNDLE_NAME, InstallError, InstallOptions, PreparedUpdate};

use crate::update_notice::should_check;

/// Name of the last-check file in the profile folder.
pub const LAST_CHECK_FILE: &str = "update-last-check";
/// Name of the download cache folder in the profile folder.
pub const CACHE_DIR: &str = "update-cache";
/// Name of the prepared folder inside the cache.
const PREPARED_DIR: &str = "prepared";
/// How often the running app looks at whether a check is due (the real gate is
/// [`should_check`], so a check runs at most once a day).
pub const POLL_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// The cache folder of `profile`.
pub fn cache_dir(profile: &Path) -> PathBuf {
    profile.join(CACHE_DIR)
}

/// The time of the last finished check; a missing or unreadable file is `None` (never checked).
pub fn read_last_check(profile: &Path) -> Option<SystemTime> {
    let text = std::fs::read_to_string(profile.join(LAST_CHECK_FILE)).ok()?;
    let secs: u64 = text.trim().parse().ok()?;
    UNIX_EPOCH.checked_add(Duration::from_secs(secs))
}

/// Stores `when` as the time of the last check (temp file, then rename).
///
/// # Errors
/// The I/O error of writing or renaming.
pub fn write_last_check(profile: &Path, when: SystemTime) -> std::io::Result<()> {
    let secs = when.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    std::fs::create_dir_all(profile)?;
    let tmp = profile.join(format!("{LAST_CHECK_FILE}.tmp"));
    std::fs::write(&tmp, format!("{secs}\n"))?;
    std::fs::rename(&tmp, profile.join(LAST_CHECK_FILE)).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// The `.app` folder when `exe` is `<X>/<APP_BUNDLE_NAME>/Contents/MacOS/<bin>`; `None`
/// otherwise (a development `cargo run`).
pub fn running_bundle(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    let ok = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.file_name()? == APP_BUNDLE_NAME
        && exe.file_name().is_some();
    ok.then(|| bundle.to_path_buf())
}

/// The running app's bundle, from the path of the running executable.
pub fn current_bundle() -> Option<PathBuf> {
    running_bundle(&std::env::current_exe().ok()?)
}

/// Whether the value of `update.auto_check` means "check" (only `on`).
pub fn auto_check_enabled(value: &str) -> bool {
    value == "on"
}

/// Options for the real check: the built-in server and keys, the stable channel, the installed
/// version when known. The destination is only a place that holds no app (the check installs
/// nothing); the cache of `profile` is used.
pub fn production_options(profile: &Path, installed: Option<Version>) -> InstallOptions {
    let mut opts = InstallOptions::production(cache_dir(profile), Channel::Stable);
    opts.installed_version = installed;
    opts
}

/// Runs a check when one is due and prepares the update into the cache.
///
/// Returns the prepared update when a newer version is ready. Not due, not newer and every error
/// give `None` (errors are logged with `eprintln!`, never shown). A finished check, also a failed
/// one, stores `now` as the last check.
pub async fn check_and_prepare(
    profile: &Path,
    auto_check: bool,
    smoke: bool,
    now: SystemTime,
    opts: &InstallOptions,
) -> Option<PreparedUpdate> {
    if !should_check(auto_check, read_last_check(profile), now, smoke) {
        return None;
    }
    // One prepared update at a time: stale or partial folders go first.
    let cache = cache_dir(profile);
    if let Err(err) = std::fs::remove_dir_all(&cache)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("tower: update: cannot clear the cache: {err}");
    }
    let result = installer::prepare(opts, &cache.join(PREPARED_DIR), &|_| {}).await;
    if let Err(err) = write_last_check(profile, now) {
        eprintln!("tower: update: cannot store the check time: {err}");
    }
    match result {
        Ok(prepared) => match prepared.validate() {
            Ok(()) => Some(prepared),
            Err(err) => {
                eprintln!("tower: update: prepared update refused: {err}");
                let _ = std::fs::remove_dir_all(&cache);
                None
            }
        },
        Err(InstallError::NotNewer { .. }) => None,
        Err(err) => {
            eprintln!("tower: update check failed: {err}");
            None
        }
    }
}

/// [`check_and_prepare`] on its own thread with its own small runtime, so the unpacking never
/// blocks the caller's runtime. Resolves when the check is done.
pub async fn spawn_check(
    profile: PathBuf,
    auto_check: bool,
    now: SystemTime,
    opts: InstallOptions,
) -> Option<PreparedUpdate> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("tower-update".into())
        .spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|err| eprintln!("tower: update: no runtime: {err}"))
                .ok()
                .and_then(|rt| {
                    rt.block_on(check_and_prepare(&profile, auto_check, false, now, &opts))
                });
            let _ = tx.send(result);
        });
    if spawned.is_err() {
        return None;
    }
    rx.await.ok().flatten()
}

static PENDING: Mutex<Option<PreparedUpdate>> = Mutex::new(None);

/// Keeps `prepared` as the update that "Restart" installs.
pub fn set_pending(prepared: PreparedUpdate) {
    if let Ok(mut slot) = PENDING.lock() {
        *slot = Some(prepared);
    }
}

/// Takes the update that "Restart" installs.
pub fn take_pending() -> Option<PreparedUpdate> {
    PENDING.lock().ok().and_then(|mut slot| slot.take())
}

/// The version of the update that waits, if any.
pub fn pending_version() -> Option<Version> {
    PENDING
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(|p| p.version))
}

/// What a restart request did.
#[derive(Debug, PartialEq, Eq)]
pub enum RestartOutcome {
    /// The new app is in place and `relaunch` was called.
    Relaunched,
    /// Nothing was prepared.
    NothingPrepared,
    /// Not running from an app bundle (a development run); nothing was installed.
    NoBundle,
    /// The install failed; the old app is still in place and `relaunch` was not called.
    Failed(String),
}

/// Installs `prepared` over `bundle` (the running app) and calls `relaunch(bundle)` once on
/// success. On a failure the old app stays and `relaunch` is not called. Without a bundle or
/// without a prepared update nothing is installed. Runs file work: call it off the UI thread.
pub fn apply_and_relaunch(
    prepared: Option<&PreparedUpdate>,
    bundle: Option<&Path>,
    relaunch: &dyn Fn(&Path),
) -> RestartOutcome {
    let Some(bundle) = bundle else {
        return RestartOutcome::NoBundle;
    };
    let Some(prepared) = prepared else {
        return RestartOutcome::NothingPrepared;
    };
    let Some(parent) = bundle.parent() else {
        return RestartOutcome::NoBundle;
    };
    match installer::apply(prepared, parent) {
        Ok(_) => {
            relaunch(bundle);
            RestartOutcome::Relaunched
        }
        Err(err) => RestartOutcome::Failed(err.to_string()),
    }
}

/// Starts a new instance of the app at `bundle` (`/usr/bin/open -n`, no shell).
///
/// # Errors
/// The error of starting `open`.
pub fn launch_new_instance(bundle: &Path) -> std::io::Result<()> {
    std::process::Command::new("/usr/bin/open")
        .arg("-n")
        .arg(bundle)
        .spawn()
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use installer::testkit::{
        FAKE_HOST, Package, TempDir, app_zip, engine_zip, info_plist, plain_client, public_key,
        serve,
    };
    use std::cell::RefCell;

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }
    const DAY: u64 = 24 * 60 * 60;

    fn fake_opts(base: &str, profile: &Path, installed: Option<Version>) -> InstallOptions {
        let mut o = production_options(profile, installed);
        o.base_url = base.to_owned();
        o.keys = vec![public_key()];
        o.client = Some(plain_client());
        o.url_prefix_map = Some((FAKE_HOST.to_owned(), base.to_owned()));
        o
    }

    async fn server(version: &str) -> String {
        serve(
            version,
            vec![
                Package::new("app", app_zip("new", Some(version))),
                Package::new("engine", engine_zip(None)),
            ],
        )
        .await
    }

    #[test]
    fn running_bundle_rules() {
        let exe = Path::new("/Applications/Tower Browser.app/Contents/MacOS/Tower Browser");
        assert_eq!(
            running_bundle(exe),
            Some(PathBuf::from("/Applications/Tower Browser.app"))
        );
        assert_eq!(running_bundle(Path::new("/x/target/debug/ui-shell")), None);
        assert_eq!(
            running_bundle(Path::new(
                "/Applications/Other.app/Contents/MacOS/Tower Browser"
            )),
            None
        );
        assert_eq!(
            running_bundle(Path::new(
                "/Applications/Tower Browser.app/Contents/Helpers/Tower Browser"
            )),
            None
        );
        assert_eq!(running_bundle(Path::new("tower")), None);
    }

    #[test]
    fn last_check_round_trip_and_garbage() {
        let t = TempDir::new();
        assert_eq!(read_last_check(t.path()), None);
        write_last_check(t.path(), at(1234)).unwrap();
        assert_eq!(read_last_check(t.path()), Some(at(1234)));
        assert!(!t.path().join("update-last-check.tmp").exists());
        std::fs::write(t.path().join(LAST_CHECK_FILE), "not a number").unwrap();
        assert_eq!(read_last_check(t.path()), None);
        std::fs::write(t.path().join(LAST_CHECK_FILE), "-5").unwrap();
        assert_eq!(read_last_check(t.path()), None);
    }

    #[test]
    fn auto_check_value() {
        assert!(auto_check_enabled("on"));
        assert!(!auto_check_enabled("off"));
        assert!(!auto_check_enabled(""));
    }

    #[tokio::test]
    async fn check_is_skipped_when_off_smoke_or_recent() {
        let t = TempDir::new();
        // Nothing listens at this address: a skipped check must not even try.
        let opts = fake_opts("http://127.0.0.1:9", t.path(), None);
        let now = at(10 * DAY);
        assert!(
            check_and_prepare(t.path(), false, false, now, &opts)
                .await
                .is_none()
        );
        assert!(
            check_and_prepare(t.path(), true, true, now, &opts)
                .await
                .is_none()
        );
        write_last_check(t.path(), at(10 * DAY - 3600)).unwrap();
        assert!(
            check_and_prepare(t.path(), true, false, now, &opts)
                .await
                .is_none()
        );
        // Skipped checks neither write the time nor touch the cache.
        assert_eq!(read_last_check(t.path()), Some(at(10 * DAY - 3600)));
        assert!(!cache_dir(t.path()).exists());
    }

    #[tokio::test]
    async fn check_prepares_a_newer_version_into_the_cache() {
        let t = TempDir::new();
        let base = server("2.0.0").await;
        // A stale cache from an earlier run goes away.
        let stale = cache_dir(t.path()).join("old-leftover");
        std::fs::create_dir_all(&stale).unwrap();
        let now = at(10 * DAY);
        let opts = fake_opts(&base, t.path(), Some(Version::new(1, 0, 0)));
        let prepared = check_and_prepare(t.path(), true, false, now, &opts)
            .await
            .expect("update ready");
        assert_eq!(prepared.version, Version::new(2, 0, 0));
        assert!(prepared.app_path.starts_with(cache_dir(t.path())));
        assert!(prepared.app_path.join("Contents/marker").exists());
        assert!(!stale.exists());
        assert_eq!(read_last_check(t.path()), Some(now));
        // Unknown installed version (development run) may still check.
        let t2 = TempDir::new();
        let opts = fake_opts(&base, t2.path(), None);
        assert!(
            check_and_prepare(t2.path(), true, false, now, &opts)
                .await
                .is_some()
        );
    }

    #[tokio::test]
    async fn check_not_newer_gives_none_and_still_stores_the_time() {
        let t = TempDir::new();
        let base = server("1.0.0").await;
        let now = at(10 * DAY);
        let opts = fake_opts(&base, t.path(), Some(Version::new(1, 0, 0)));
        assert!(
            check_and_prepare(t.path(), true, false, now, &opts)
                .await
                .is_none()
        );
        assert_eq!(read_last_check(t.path()), Some(now));
        assert!(!cache_dir(t.path()).join(PREPARED_DIR).exists());
    }

    #[tokio::test]
    async fn check_error_stores_the_time_too() {
        let t = TempDir::new();
        // Closed port: the manifest fetch fails.
        let opts = fake_opts("http://127.0.0.1:9", t.path(), None);
        let now = at(10 * DAY);
        assert!(
            check_and_prepare(t.path(), true, false, now, &opts)
                .await
                .is_none()
        );
        assert_eq!(read_last_check(t.path()), Some(now));
    }

    #[tokio::test]
    async fn spawn_check_runs_on_its_own_thread() {
        let t = TempDir::new();
        let base = server("2.0.0").await;
        let opts = fake_opts(&base, t.path(), Some(Version::new(1, 0, 0)));
        let prepared = spawn_check(t.path().to_path_buf(), true, at(10 * DAY), opts)
            .await
            .expect("update ready");
        assert_eq!(prepared.version, Version::new(2, 0, 0));
    }

    /// A fake installed bundle `<dir>/Tower Browser.app` and a prepared update for it.
    async fn installed_and_prepared(t: &TempDir) -> (PathBuf, PreparedUpdate) {
        let dest = t.path().join("apps");
        let bundle = dest.join(APP_BUNDLE_NAME);
        std::fs::create_dir_all(bundle.join("Contents")).unwrap();
        std::fs::write(bundle.join("Contents/marker"), "old").unwrap();
        std::fs::write(bundle.join("Contents/Info.plist"), info_plist("1.0.0")).unwrap();
        let profile = t.path().join("profile");
        let base = server("2.0.0").await;
        let opts = fake_opts(&base, &profile, Some(Version::new(1, 0, 0)));
        let prepared = check_and_prepare(&profile, true, false, at(10 * DAY), &opts)
            .await
            .expect("update ready");
        (bundle, prepared)
    }

    fn marker(bundle: &Path) -> String {
        std::fs::read_to_string(bundle.join("Contents/marker")).unwrap()
    }

    #[tokio::test]
    async fn restart_installs_and_relaunches_once() {
        let t = TempDir::new();
        let (bundle, prepared) = installed_and_prepared(&t).await;
        let calls = RefCell::new(Vec::new());
        let outcome = apply_and_relaunch(Some(&prepared), Some(&bundle), &|p| {
            calls.borrow_mut().push(p.to_path_buf());
        });
        assert_eq!(outcome, RestartOutcome::Relaunched);
        assert_eq!(*calls.borrow(), vec![bundle.clone()]);
        assert_eq!(marker(&bundle), "new");
        assert!(!prepared.root().exists());
    }

    #[tokio::test]
    async fn restart_failure_keeps_the_old_app_and_does_not_relaunch() {
        let t = TempDir::new();
        let (bundle, prepared) = installed_and_prepared(&t).await;
        // The prepared app changes after the check: apply refuses.
        std::fs::write(
            prepared.app_path.join("Contents/Info.plist"),
            info_plist("9.9.9"),
        )
        .unwrap();
        let calls = RefCell::new(0);
        let outcome = apply_and_relaunch(Some(&prepared), Some(&bundle), &|_| {
            *calls.borrow_mut() += 1;
        });
        assert!(matches!(outcome, RestartOutcome::Failed(_)), "{outcome:?}");
        assert_eq!(*calls.borrow(), 0);
        assert_eq!(marker(&bundle), "old");
    }

    #[tokio::test]
    async fn restart_without_bundle_or_update_installs_nothing() {
        let t = TempDir::new();
        let (bundle, prepared) = installed_and_prepared(&t).await;
        let calls = RefCell::new(0);
        let relaunch = |_: &Path| *calls.borrow_mut() += 1;
        assert_eq!(
            apply_and_relaunch(Some(&prepared), None, &relaunch),
            RestartOutcome::NoBundle
        );
        assert_eq!(
            apply_and_relaunch(None, Some(&bundle), &relaunch),
            RestartOutcome::NothingPrepared
        );
        assert_eq!(*calls.borrow(), 0);
        assert_eq!(marker(&bundle), "old");
        assert!(prepared.root().exists());
    }

    #[test]
    fn pending_slot_holds_one_update() {
        // The slot is process-wide: this is the only test that touches it.
        assert!(take_pending().is_none());
        let p = PreparedUpdate::new(
            Version::new(3, 0, 0),
            PathBuf::from("/nope"),
            PathBuf::from("/nope/Tower Browser.app"),
        );
        set_pending(p);
        assert_eq!(pending_version(), Some(Version::new(3, 0, 0)));
        assert!(take_pending().is_some());
        assert_eq!(pending_version(), None);
    }
}
