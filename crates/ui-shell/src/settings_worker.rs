//! The settings window's worker: every read and write of a setting, a remembered site permission,
//! a saved login or an import runs here, on the core thread's runtime, never on the UI thread.
//!
//! The window is app-wide: it always works on the normal profile (`BrowserHandle`'s settings,
//! permissions and logins are the profile's, whichever window opened the settings). After every
//! change the worker answers with a fresh [`Snapshot`], so the window always shows what is stored.
//! Passwords are never read here (the core hands out user names only), and nothing but setting
//! keys and success or failure is logged.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use app_core::{
    BrowserHandle, ImportSource, ImportWhat, LoginSummary, PermissionKind, SitePermission,
};
use tokio::sync::mpsc;

use crate::panels::ImportOutcome;

/// Everything the settings window shows, read in one go.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// Setting key to effective value (the default when nothing is stored).
    pub values: BTreeMap<String, String>,
    /// Keys whose value is the default.
    pub defaults: Vec<String>,
    /// The built-in search engines: id and name.
    pub engines: Vec<(String, String)>,
    /// Remembered permission decisions.
    pub permissions: Vec<SitePermission>,
    /// Saved logins (origin and user name only).
    pub logins: Vec<LoginSummary>,
    /// Browsers found on this Mac.
    pub sources: Vec<ImportSource>,
    /// The folder downloads go to now.
    pub downloads_dir: String,
}

impl Snapshot {
    /// The value of `key` (empty when unknown).
    #[must_use]
    pub fn value(&self, key: &str) -> &str {
        self.values.get(key).map_or("", String::as_str)
    }

    /// Whether `key` has its default value.
    #[must_use]
    pub fn is_default(&self, key: &str) -> bool {
        self.defaults.iter().any(|k| k == key)
    }
}

/// What the window asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Read everything.
    Load,
    /// Store `value` for `key`.
    Set {
        /// The setting.
        key: String,
        /// The new value in storage format.
        value: String,
    },
    /// Put `key` back to its default.
    Reset(String),
    /// Forget one remembered decision.
    ResetPermission {
        /// The origin.
        origin: String,
        /// The permission.
        kind: PermissionKind,
    },
    /// Forget every remembered decision of an origin.
    ResetPermissions(String),
    /// Delete the saved login with this storage id.
    DeleteLogin(i64),
    /// Import from `source` through the window of tab `tab` (a normal window's).
    Import {
        /// A tab of a normal window.
        tab: u64,
        /// Where from.
        source: ImportSource,
        /// What to bring over.
        what: ImportWhat,
    },
}

/// What the worker answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// The current state; `error` is the text of the change that failed, if one did.
    Snapshot {
        /// What is stored now.
        snapshot: Box<Snapshot>,
        /// Why the last change failed.
        error: Option<String>,
    },
    /// An import ended.
    Import {
        /// Whether it was a password CSV import.
        csv: bool,
        /// How it went.
        outcome: ImportOutcome,
    },
}

/// Sends requests to the worker.
#[derive(Clone)]
pub struct RequestSender {
    tx: mpsc::UnboundedSender<Request>,
}

impl RequestSender {
    /// Queues `request`; requests are served in order.
    pub fn send(&self, request: Request) {
        let _ = self.tx.send(request);
    }
}

/// Reads everything the window shows.
async fn read(handle: &BrowserHandle) -> Snapshot {
    let mut snapshot = Snapshot::default();
    for info in handle.list_settings().await.unwrap_or_default() {
        if info.is_default {
            snapshot.defaults.push(info.key.to_owned());
        }
        snapshot.values.insert(info.key.to_owned(), info.value);
    }
    snapshot.engines = handle
        .search_engines()
        .iter()
        .map(|e| (e.id.to_owned(), e.name.to_owned()))
        .collect();
    snapshot.permissions = handle.site_permissions().await.unwrap_or_default();
    snapshot.logins = handle.saved_logins().await.unwrap_or_default();
    snapshot.sources = handle.import_sources().await;
    snapshot.downloads_dir = handle
        .downloads_dir()
        .await
        .map(|p: PathBuf| p.display().to_string())
        .unwrap_or_default();
    snapshot
}

/// Starts the worker on the current tokio runtime; `sink` gets every answer (on the worker's
/// thread: hand it to the UI thread).
pub fn spawn_worker(
    handle: BrowserHandle,
    sink: impl Fn(Reply) + Send + Sync + 'static,
) -> RequestSender {
    let (tx, mut rx) = mpsc::unbounded_channel::<Request>();
    let sink = Arc::new(sink);
    tokio::spawn(async move {
        while let Some(request) = rx.recv().await {
            let error = match request {
                Request::Load => None,
                Request::Set { key, value } => match handle.set_setting(&key, &value).await {
                    Ok(_) => None,
                    Err(err) => {
                        eprintln!("oxira: setting {key} was not changed");
                        Some(err.to_string())
                    }
                },
                Request::Reset(key) => match handle.reset_setting(&key).await {
                    Ok(_) => None,
                    Err(err) => {
                        eprintln!("oxira: setting {key} was not reset");
                        Some(err.to_string())
                    }
                },
                Request::ResetPermission { origin, kind } => {
                    match handle.reset_site_permission(&origin, kind).await {
                        Ok(()) => None,
                        Err(err) => {
                            eprintln!("oxira: a site permission was not reset");
                            Some(err.to_string())
                        }
                    }
                }
                Request::ResetPermissions(origin) => {
                    match handle.reset_site_permissions(&origin).await {
                        Ok(()) => None,
                        Err(err) => {
                            eprintln!("oxira: site permissions were not reset");
                            Some(err.to_string())
                        }
                    }
                }
                Request::DeleteLogin(id) => match handle.delete_login(id).await {
                    Ok(()) => None,
                    Err(err) => {
                        eprintln!("oxira: a saved login was not deleted");
                        Some(err.to_string())
                    }
                },
                Request::Import { tab, source, what } => {
                    // Runs beside the other requests; the window asks for a fresh snapshot when
                    // the answer arrives.
                    let handle = handle.clone();
                    let sink = Arc::clone(&sink);
                    tokio::spawn(async move {
                        let csv = matches!(source, ImportSource::PasswordCsv(_));
                        let view = app_core::TabId(tab).view();
                        let outcome =
                            ImportOutcome::from_result(handle.import(view, source, what).await);
                        (*sink)(Reply::Import { csv, outcome });
                    });
                    continue;
                }
            };
            let snapshot = Box::new(read(&handle).await);
            (*sink)(Reply::Snapshot { snapshot, error });
        }
    });
    RequestSender { tx }
}
