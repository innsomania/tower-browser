//! Downloads: CEF's download events turned into engine events, and the
//! download commands (`SetDownloadPath`, pause, resume, cancel, start).
//!
//! CEF calls the handler on its UI thread, and the commands run there too
//! (`pump`), so the table is only ever touched from one thread; the mutex is
//! for the `Sync` bound of `Inner`.
//!
//! The engine id of a download is CEF's own download id. A `StartDownload`
//! that cannot be started gets an id from a separate range (bit 63 set) so it
//! never clashes with a CEF id.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use cef::{
    BeforeDownloadCallback, Browser, CefString, DownloadHandler, DownloadInterruptReason,
    DownloadItem, DownloadItemCallback, ImplBeforeDownloadCallback, ImplBrowser, ImplBrowserHost,
    ImplDownloadItem, ImplDownloadItemCallback, *,
};
use engine_api::{DownloadId, EngineEvent, Url, ViewId};

use crate::{Inner, lock};

/// First id handed out for downloads that never reached CEF.
const LOCAL_ID_BASE: u64 = 1 << 63;
static NEXT_LOCAL: AtomicU64 = AtomicU64::new(0);

/// What a CEF download item looked like at one update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub received: u64,
    pub total: Option<u64>,
    pub state: Phase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Running,
    Paused,
    Complete,
    Cancelled,
    Interrupted {
        resumable: bool,
        reason: &'static str,
    },
}

/// One download the app knows about.
#[derive(Default)]
pub(crate) struct Entry {
    /// Where the app asked the bytes to go (`SetDownloadPath`).
    path: Option<PathBuf>,
    /// Kept until `SetDownloadPath` arrives.
    before: Option<BeforeDownloadCallback>,
    /// From the latest `on_download_updated`; used for pause/resume/cancel.
    control: Option<DownloadItemCallback>,
    last_received: Option<u64>,
    paused: bool,
    /// Failed with `resumable: true`: silent until `ResumeDownload`.
    failed: bool,
    resuming: bool,
}

impl Entry {
    /// Events for one CEF update, and whether the download has ended.
    pub(crate) fn update(&mut self, id: DownloadId, snap: Snapshot) -> (Vec<EngineEvent>, bool) {
        let mut out = Vec::new();
        if self.path.is_none() {
            // Nothing runs before the app gave a path.
            return (out, false);
        }
        if self.failed && !self.resuming && snap.state != Phase::Cancelled {
            return (out, false);
        }
        match snap.state {
            Phase::Running | Phase::Paused => {
                let now_paused = snap.state == Phase::Paused;
                if self.failed {
                    self.failed = false;
                    self.resuming = false;
                    self.paused = false;
                    out.push(EngineEvent::DownloadResumed { id });
                } else if now_paused && !self.paused {
                    self.paused = true;
                    out.push(EngineEvent::DownloadPaused { id });
                } else if !now_paused && self.paused {
                    self.paused = false;
                    self.resuming = false;
                    out.push(EngineEvent::DownloadResumed { id });
                }
                if self.last_received != Some(snap.received) {
                    self.last_received = Some(snap.received);
                    out.push(EngineEvent::DownloadProgress {
                        id,
                        received_bytes: snap.received,
                        total_bytes: snap.total,
                    });
                }
                (out, false)
            }
            Phase::Complete => {
                if self.last_received != Some(snap.received) {
                    out.push(EngineEvent::DownloadProgress {
                        id,
                        received_bytes: snap.received,
                        total_bytes: snap.total,
                    });
                }
                if let Some(path) = self.path.clone() {
                    out.push(EngineEvent::DownloadFinished { id, path });
                }
                (out, true)
            }
            Phase::Cancelled => {
                out.push(EngineEvent::DownloadCancelled { id });
                (out, true)
            }
            Phase::Interrupted { resumable, reason } => {
                if self.failed {
                    // Resume was tried and failed again.
                    self.resuming = false;
                }
                self.failed = resumable;
                out.push(EngineEvent::DownloadFailed {
                    id,
                    error: reason.to_owned(),
                    resumable,
                });
                (out, !resumable)
            }
        }
    }
}

/// All downloads by engine id.
#[derive(Default)]
pub(crate) struct Downloads {
    entries: HashMap<u64, Entry>,
}

fn reason_text(reason: &DownloadInterruptReason) -> (&'static str, bool) {
    let r = *reason;
    if r == DownloadInterruptReason::NETWORK_FAILED {
        ("network failure", true)
    } else if r == DownloadInterruptReason::NETWORK_TIMEOUT {
        ("network timeout", true)
    } else if r == DownloadInterruptReason::NETWORK_DISCONNECTED {
        ("network disconnected", true)
    } else if r == DownloadInterruptReason::NETWORK_SERVER_DOWN {
        ("server down", true)
    } else if r == DownloadInterruptReason::SERVER_UNREACHABLE {
        ("server unreachable", true)
    } else if r == DownloadInterruptReason::FILE_TRANSIENT_ERROR {
        ("temporary file error", true)
    } else if r == DownloadInterruptReason::FILE_ACCESS_DENIED {
        ("file access denied", false)
    } else if r == DownloadInterruptReason::FILE_NO_SPACE {
        ("not enough disk space", false)
    } else if r == DownloadInterruptReason::FILE_NAME_TOO_LONG {
        ("file name too long", false)
    } else if r == DownloadInterruptReason::FILE_FAILED {
        ("file error", false)
    } else if r == DownloadInterruptReason::SERVER_FORBIDDEN
        || r == DownloadInterruptReason::SERVER_UNAUTHORIZED
    {
        ("the server refused the download", false)
    } else if r == DownloadInterruptReason::SERVER_CERT_PROBLEM {
        ("certificate problem", false)
    } else {
        ("the download was interrupted", false)
    }
}

fn snapshot(item: &DownloadItem) -> Snapshot {
    let total = item.total_bytes();
    let state = if item.is_complete() == 1 {
        Phase::Complete
    } else if item.is_canceled() == 1 {
        Phase::Cancelled
    } else if item.is_interrupted() == 1 {
        let (reason, resumable) = reason_text(&item.interrupt_reason());
        Phase::Interrupted { resumable, reason }
    } else if item.is_paused() == 1 {
        Phase::Paused
    } else {
        Phase::Running
    };
    Snapshot {
        received: u64::try_from(item.received_bytes()).unwrap_or(0),
        total: u64::try_from(total).ok().filter(|t| *t > 0),
        state,
    }
}

fn string_of(s: &cef::CefStringUserfree) -> String {
    CefString::from(s).to_string()
}

wrap_download_handler! {
    pub struct OxiraDownloadHandler {
        view: ViewId,
        inner: Arc<Inner>,
    }

    impl DownloadHandler {
        fn can_download(
            &self,
            _browser: Option<&mut Browser>,
            _url: Option<&CefString>,
            _request_method: Option<&CefString>,
        ) -> ::std::os::raw::c_int {
            1
        }

        fn on_before_download(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> ::std::os::raw::c_int {
            let (Some(item), Some(callback)) = (download_item, callback) else {
                return 0;
            };
            let id = u64::from(item.id());
            let known_path = {
                let mut table = lock(&self.inner.downloads);
                match table.entries.get_mut(&id) {
                    // Seen already: never announce twice.
                    Some(entry) => match entry.path.clone() {
                        Some(path) => Some(path),
                        None => {
                            entry.before = Some(callback.clone());
                            return 1;
                        }
                    },
                    None => {
                        table.entries.insert(
                            id,
                            Entry {
                                before: Some(callback.clone()),
                                ..Entry::default()
                            },
                        );
                        None
                    }
                }
            };
            match known_path {
                Some(path) => {
                    callback.cont(Some(&CefString::from(path.to_string_lossy().as_ref())), 0);
                }
                None => self.announce(id, item, suggested_name),
            }
            1
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            callback: Option<&mut DownloadItemCallback>,
        ) {
            let Some(item) = download_item else { return };
            let id = u64::from(item.id());
            let snap = snapshot(item);
            let events = {
                let mut table = lock(&self.inner.downloads);
                let Some(entry) = table.entries.get_mut(&id) else {
                    return;
                };
                if let Some(callback) = callback {
                    entry.control = Some(callback.clone());
                }
                let (events, ended) = entry.update(DownloadId(id), snap);
                if ended {
                    let path = entry.path.clone();
                    table.entries.remove(&id);
                    if snap.state == Phase::Cancelled
                        && let Some(path) = path
                    {
                        let _ = std::fs::remove_file(path);
                    }
                }
                events
            };
            for event in events {
                self.inner.emit(event);
            }
        }
    }
}

impl OxiraDownloadHandler {
    /// Emits `DownloadRequested` for a new entry.
    fn announce(&self, id: u64, item: &DownloadItem, suggested: Option<&CefString>) {
        let url = Url::parse(&string_of(&item.url()))
            .or_else(|_| Url::parse(&string_of(&item.original_url())))
            .unwrap_or_else(|_| Url::parse("about:blank").expect("valid url"));
        let mime = string_of(&item.mime_type());
        let total = u64::try_from(item.total_bytes()).ok().filter(|t| *t > 0);
        let suggested_name = suggested
            .map(ToString::to_string)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| string_of(&item.suggested_file_name()));
        self.inner.emit(EngineEvent::DownloadRequested {
            id: DownloadId(id),
            view: Some(self.view),
            url,
            suggested_name,
            mime: (!mime.is_empty()).then_some(mime),
            total_bytes: total,
        });
    }
}

impl Inner {
    /// `SetDownloadPath`: continue the held CEF callback with the app's path.
    pub(crate) fn set_download_path(&self, id: DownloadId, path: &Path) {
        let callback = {
            let mut table = lock(&self.downloads);
            let Some(entry) = table.entries.get_mut(&id.0) else {
                return;
            };
            if entry.path.is_some() {
                return;
            }
            let Some(callback) = entry.before.take() else {
                return;
            };
            entry.path = Some(path.to_owned());
            callback
        };
        callback.cont(Some(&CefString::from(path.to_string_lossy().as_ref())), 0);
    }

    pub(crate) fn pause_download(&self, id: DownloadId) {
        let control = {
            let table = lock(&self.downloads);
            table
                .entries
                .get(&id.0)
                .filter(|e| e.path.is_some() && !e.paused && !e.failed)
                .and_then(|e| e.control.clone())
        };
        if let Some(control) = control {
            control.pause();
        }
    }

    pub(crate) fn resume_download(&self, id: DownloadId) {
        let control = {
            let mut table = lock(&self.downloads);
            let Some(entry) = table.entries.get_mut(&id.0) else {
                return;
            };
            if !(entry.paused || entry.failed) {
                return;
            }
            entry.resuming = true;
            entry.control.clone()
        };
        if let Some(control) = control {
            control.resume();
        }
    }

    pub(crate) fn cancel_download(&self, id: DownloadId) {
        let entry = lock(&self.downloads).entries.remove(&id.0);
        let Some(entry) = entry else { return };
        // A held `BeforeDownloadCallback` is dropped here, which makes CEF
        // cancel a download that never got a path.
        drop(entry.before);
        if let Some(control) = &entry.control {
            control.cancel();
        }
        if let Some(path) = &entry.path {
            let _ = std::fs::remove_file(path);
        }
        self.emit(EngineEvent::DownloadCancelled { id });
    }

    /// `StartDownload`: through the view's browser, else any browser.
    pub(crate) fn start_download(&self, view: Option<ViewId>, url: &Url) {
        let browser = match view {
            Some(view) => self.views.browser(view),
            None => self.views.all().into_iter().next().map(|(_, b)| b),
        };
        match browser.and_then(|b| b.host()) {
            Some(host) => host.start_download(Some(&CefString::from(url.as_str()))),
            None => {
                let id = DownloadId(LOCAL_ID_BASE | NEXT_LOCAL.fetch_add(1, Ordering::Relaxed));
                self.emit(EngineEvent::DownloadFailed {
                    id,
                    error: "no page is open to start the download from".to_owned(),
                    resumable: false,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: DownloadId = DownloadId(7);

    fn snap(received: u64, state: Phase) -> Snapshot {
        Snapshot {
            received,
            total: Some(100),
            state,
        }
    }

    fn entry() -> Entry {
        Entry {
            path: Some(PathBuf::from("/tmp/a.part")),
            ..Entry::default()
        }
    }

    #[test]
    fn silent_until_a_path_is_set() {
        let mut e = Entry::default();
        let (events, ended) = e.update(ID, snap(5, Phase::Running));
        assert!(events.is_empty() && !ended);
    }

    #[test]
    fn progress_is_not_repeated_for_the_same_bytes() {
        let mut e = entry();
        assert_eq!(e.update(ID, snap(10, Phase::Running)).0.len(), 1);
        assert!(e.update(ID, snap(10, Phase::Running)).0.is_empty());
        assert_eq!(e.update(ID, snap(20, Phase::Running)).0.len(), 1);
    }

    #[test]
    fn pause_then_resume() {
        let mut e = entry();
        e.update(ID, snap(10, Phase::Running));
        let (ev, _) = e.update(ID, snap(10, Phase::Paused));
        assert_eq!(ev, vec![EngineEvent::DownloadPaused { id: ID }]);
        assert!(e.update(ID, snap(10, Phase::Paused)).0.is_empty());
        let (ev, _) = e.update(ID, snap(10, Phase::Running));
        assert_eq!(ev, vec![EngineEvent::DownloadResumed { id: ID }]);
    }

    #[test]
    fn finish_ends_the_download() {
        let mut e = entry();
        let (ev, ended) = e.update(ID, snap(100, Phase::Complete));
        assert!(ended);
        assert_eq!(
            ev.last(),
            Some(&EngineEvent::DownloadFinished {
                id: ID,
                path: PathBuf::from("/tmp/a.part")
            })
        );
    }

    #[test]
    fn resumable_failure_is_silent_until_resume() {
        let mut e = entry();
        let failed = Phase::Interrupted {
            resumable: true,
            reason: "network failure",
        };
        let (ev, ended) = e.update(ID, snap(10, failed));
        assert!(!ended);
        assert!(matches!(
            ev[..],
            [EngineEvent::DownloadFailed {
                resumable: true,
                ..
            }]
        ));
        // Repeated interrupts and stray updates say nothing.
        assert!(e.update(ID, snap(10, failed)).0.is_empty());
        assert!(e.update(ID, snap(12, Phase::Running)).0.is_empty());
        e.resuming = true;
        let (ev, _) = e.update(ID, snap(12, Phase::Running));
        assert_eq!(ev[0], EngineEvent::DownloadResumed { id: ID });
    }

    #[test]
    fn permanent_failure_ends() {
        let mut e = entry();
        let (_, ended) = e.update(
            ID,
            snap(
                1,
                Phase::Interrupted {
                    resumable: false,
                    reason: "file error",
                },
            ),
        );
        assert!(ended);
    }
}
